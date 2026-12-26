use super::*;
use crate::ast::{BlockItem, Decl, Stmt};

#[test]
fn lowers_functions_and_typed_expressions() {
    let (program, diagnostics) =
        crate::parser::parse(b"int add(int a, int b) { return a + b; }", "ir-test.c");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let (module, _) = lower(program).expect("lowering should succeed");
    validate(&module).expect("validation should succeed");
    assert_eq!(module.functions.len(), 1);
    assert!(matches!(
        module.functions[0].body[0].expressions[0].kind,
        ExprKind::Binary(BinOp::Add)
    ));
    assert_eq!(
        module.functions[0].body[0].expressions[0].ty,
        ValueType::Integer {
            bits: 32,
            signed: true
        }
    );
}

#[test]
fn static_key_residual_decl_becomes_extern_global() {
    let src = b"_DECLARE_STATIC_KEY_0(init_on_alloc);\nint main(void) { return 0; }\n";
    let (program, diagnostics) = crate::parser::parse(src, "static-key.c");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(program.decls.len(), 2);
    if let Decl::Var(v) = &program.decls[0] {
        assert!(v.is_extern);
        assert_eq!(v.name.name, "init_on_alloc");
        assert!(matches!(v.ty, Type::Struct(ref n, _, _, _, _) if n == "static_key_false"));
    } else {
        panic!("expected VarDecl, got {:?}", program.decls[0]);
    }
    let (module, _) = lower(program).expect("static key should lower");
    validate(&module).expect("static key global should validate");
    assert_eq!(module.globals.len(), 1);
    assert_eq!(module.globals[0].name, "init_on_alloc");
}

#[test]
fn static_key_is_enabled_form_becomes_extern_global() {
    let src =
        b"_DECLARE_STATIC_KEY_IS_ENABLED(CFG)(init_on_alloc);\nint main(void) { return 0; }\n";
    let (program, diagnostics) = crate::parser::parse(src, "static-key-is-enabled.c");
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    if let Decl::Var(v) = &program.decls[0] {
        assert!(v.is_extern);
        assert_eq!(v.name.name, "init_on_alloc");
    } else {
        panic!("expected VarDecl");
    }
    let _ = lower(program).expect("IS_ENABLED static key form should lower");
}

#[test]
fn vector_global_initializer_is_static() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     v4si g = {1, 2, 3, 4};\n\
                     int main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "vector-global.c");
    let _ = lower(program).expect("vector global init should be constant");
}

#[test]
fn non_constant_global_init_reports_e1006() {
    let src = b"int g = main();\nint main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "e1006.c");
    let err = lower(program).expect_err("runtime call init must fail");
    assert!(err.iter().any(|d| d.code == "E1006"), "{err:?}");
    // `D734`：那句必须抄 gcc 的本子，落在初值表达式自己身上。
    let d = err.iter().find(|d| d.code == "E1006").unwrap();
    assert_eq!(d.msg, "initializer element is not constant", "{d:?}");
    assert_eq!((d.span.line, d.span.col), (1, 9), "{d:?}");
}

/// `D734` 行为本：值位上的复合字面量 ⇒ gcc 拒、那句、不落产物（rc 与产物两格由
/// `.work_tmp/st_d734/b/c1.sh` + `c2.sh` 在 CLI 上锁，这里锁 code + 报文 + 落点）。
/// `Some(col)` = 本站实测与 gcc 同位；`None` = 报文对、列差在「表达式 span 落在尾
/// token」那一格 ⇒ 归新登的 ⚪ `D741`，不许在这里顺手改全局 span。
#[test]
fn d734_value_position_compound_lit_is_refused_with_gccs_sentence() {
    let cases: &[(&str, Option<u32>)] = &[
        // gcc 收不了、本站原先静默交 .o 的形（四本 + 五本）
        ("long v = (int){7};", Some(10)),
        ("double v = (float){1.5};", Some(12)),
        ("int v = (int[2]){1,2}[0];", Some(9)),
        ("int v = -(int){7};", Some(9)),
        ("int v = !(int){7};", Some(9)),
        ("long v = (long)(int){7};", Some(10)),
        ("struct S { int a; }; int v = (struct S){1}.a;", Some(30)),
        ("int v = (int){7} + 1;", None),
        ("double v = (double){1.5} * 2;", None),
        ("int v = (int){7} * 2;", None),
        ("int v = 2 * (int){7};", None),
        ("int v = (int){7} + (long){8};", None),
        ("int v = sizeof (int){7} + (int){7};", None),
        ("int v = (int){7} == 7 ? 1 : 2;", None),
        ("int v = ((int){7}, 1);", None),
        ("struct S { int a; }; struct S s = { .a = (int){1} + 1 };", None),
        ("struct T { int a; }; struct T t = { (int){1} + 1 };", None),
        ("int arr[2] = { { (int){1} + 1 } };", None),
        ("int arr[4] = { (int[2]){ (int){1} + 1 }, 2 };", None),
        // 原有的「初值不是常量」那一格：本站只换本子，不新抢格子
        ("int f(void); int v = f();", Some(22)),
        ("int a[2]; int v = a[0];", Some(19)),
        ("char *p = \"abc\"; int v = p[0];", Some(26)),
    ];
    for (src, col) in cases {
        let (program, perr) = crate::parser::parse(src.as_bytes(), "d734.c");
        assert!(
            perr.iter().all(|d| d.sev != Severity::Error),
            "解析侧不许抢这一格: {src} => {perr:?}"
        );
        let err = lower(program).expect_err("值位的复合字面量必须拒");
        let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
        assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
        assert_eq!(hits[0].msg, "initializer element is not constant", "一句一抄本: {src}");
        if let Some(c) = col {
            assert_eq!((hits[0].span.line, hits[0].span.col), (1, *c), "落点: {src}");
        }
    }
}

/// `D734` 反面：gcc 收的形一枚都不许多拒。裸复合字面量**直接**落在花括号列上
/// gcc 收；`&`/`sizeof`/`alignof` 不求值；同一枚类型的整枚初值早在解析侧折成
/// 初始化列（`D730`）、指针吃数组折成 `&`（`D735`）。
#[test]
fn d734_forms_gcc_accepts_stay_clean() {
    let ok: &[&str] = &[
        "int arr[2] = { (int){1}, (int){2} };",
        "int v = (int){7};",
        "struct T { int *q; }; struct T t = { &(int){3} };",
        "int *w = (int[]){1, 2};",
        "struct S { int a; } s = { (int){5} };",
        "struct S { long a; }; struct S s2 = { (int){5} };",
        "struct S { int a; }; struct S s3 = { (long){5} };",
        "int arr[2] = { (int){1}, 2 };",
        "int v = sizeof (int){7};",
        "int *p = &(int){7};",
        "float v = (float){1.0f};",
        "int arr[2] = (int[]){1, 2};",
        "struct S { int a; }; struct S s4 = (struct S){1};",
        "struct S { int a; }; struct S *sp = &(struct S){1};",
        "struct S { int a; }; int *p = &((struct S){1}.a);",
        "int v = __alignof__ ((int){7});",
        "int g; int *q = &g;",
        "int a[4]; int *p8 = a + 1;",
        "void f(void); void (*fp)(void) = f;",
        "int v = 1 + 2 * 3;",
    ];
    for src in ok {
        let (program, perr) = crate::parser::parse(src.as_bytes(), "d734-ok.c");
        assert!(perr.iter().all(|d| d.sev != Severity::Error), "解析侧: {src} => {perr:?}");
        match lower(program) {
            Ok(_) => {},
            Err(err) => panic!(
                "gcc 收的形被多拒: {src} => {:?}",
                err.iter().map(|d| (d.code, &d.msg)).collect::<Vec<_>>()
            ),
        }
    }
}

/// `D734` 形状本：这一问只许一座（值位算子的递归本体）+ 一处读者（初值那一格），
/// 旧本子「global initializer for ... is not a supported constant expression」不许留在原地。
#[test]
fn d734_value_compound_lit_seat_has_one_seat_and_one_reader() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d734_eats_cl_value(").count(),
        1,
        "D734: 值位那一问只许一座"
    );
    assert_eq!(
        code_only.matches("d734_offense(init)").count(),
        1,
        "D734: 读者只此一处（文件作用域初值那一格）"
    );
    assert_eq!(
        code_only
            .matches("\"initializer element is not constant\".to_string()")
            .count(),
        1,
        "D734: 一句一抄本"
    );
    assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D734: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("not a supported constant expression")
            .count(),
        0,
        "D734: 本站自造的本子不许留在原地"
    );
}

#[test]
fn float_mod_lowers_and_validates() {
    let src = b"int main(void) { float a = 1, b = 2; return (int)(a % b); }\n";
    let (program, _) = crate::parser::parse(src, "float_mod.c");
    let (module, _) = lower(program).expect("lower float mod");
    validate(&module).expect("float mod should pass validation");
}

#[test]
fn vector_bitwise_or_validates() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si a, b; a | b; return 0; }\n";
    let (program, _) = crate::parser::parse(src, "vector-or.c");
    let (module, _) = lower(program).expect("lower vector or");
    validate(&module).expect("vector or should validate");
}

#[test]
fn vector_cast_to_int_reports_e1007() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; return (int)v; }\n";
    let (program, _) = crate::parser::parse(src, "vector-cast.c");
    let (module, _) = lower(program).expect("lower despite vector cast");
    let err = validate(&module).expect_err("vector cast must fail validation");
    assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
}

#[test]
fn vector_assign_binop_validates() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si a={1,2,3,4}, b={5,6,7,8}; a = a + b; return 0; }\n";
    let (program, _) = crate::parser::parse(src, "vector-assign.c");
    let (module, _) = lower(program).expect("vector assign binop should lower");
    validate(&module).expect("vector assign from binop should validate");
}

#[test]
fn vector_cast_from_initializer_validates() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = (v4si){1,2,3,4}; return v[0]; }\n";
    let (program, _) = crate::parser::parse(src, "vector-cast-init.c");
    let (module, _) = lower(program).expect("vector initializer cast should lower");
    validate(&module).expect("vector initializer cast should validate");
}

#[test]
fn same_size_vector_and_complex_casts_validate() {
    let src = b"typedef int v2si __attribute__((vector_size(8)));\n\
                     int main(void) {\n\
                         v2si v = {0x3f800000, 0x40000000};\n\
                         float _Complex z = (float _Complex)v;\n\
                         v2si w = (v2si)z;\n\
                         unsigned long long bits = (unsigned long long)w;\n\
                         return (int)bits;\n\
                     }\n";
    let (program, _) = crate::parser::parse(src, "complex-vector-cast.c");
    let (module, _) = lower(program).expect("same-size vector/complex casts should lower");
    validate(&module).expect("same-size vector/complex casts should validate");
}

#[test]
fn same_size_vector_scalar_casts_validate() {
    let src = b"typedef unsigned char v8qi __attribute__((vector_size(8)));\n\
                     int main(void) {\n\
                         v8qi v = {1,2,3,4,5,6,7,8};\n\
                         unsigned long long bits = (unsigned long long)v;\n\
                         v8qi w = (v8qi)bits;\n\
                         return w[0];\n\
                     }\n";
    let (program, _) = crate::parser::parse(src, "vector-scalar-cast.c");
    let (module, _) = lower(program).expect("same-size vector/scalar casts should lower");
    validate(&module).expect("same-size vector/scalar casts should validate");
}

#[test]
fn different_size_vector_scalar_cast_reports_e1007() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; return (long long)v; }\n";
    let (program, _) = crate::parser::parse(src, "vector-scalar-size-mismatch.c");
    let (module, _) = lower(program).expect("lower despite vector/scalar mismatch");
    let err = validate(&module).expect_err("different-size vector/scalar cast must fail");
    assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
}

#[test]
fn unsupported_same_size_vector_pointer_cast_reports_e1007() {
    let src = b"typedef long long v1di __attribute__((vector_size(8)));\n\
                     int main(void) { v1di v = {1}; return (long)(void *)v; }\n";
    let (program, _) = crate::parser::parse(src, "vector-pointer-cast.c");
    let (module, _) = lower(program).expect("lower despite vector/pointer cast");
    let err = validate(&module).expect_err("vector/pointer cast must fail validation");
    assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
}

#[test]
fn different_size_complex_vector_cast_reports_e1007_and_e1008() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { float _Complex z = 1; v4si v = (v4si)z; return v[0]; }\n";
    let (program, _) = crate::parser::parse(src, "complex-vector-size-mismatch.c");
    let (module, _) = lower(program).expect("lower despite complex/vector mismatch");
    let err = validate(&module).expect_err("different-size complex/vector cast must fail");
    assert!(err.iter().any(|d| d.code == "E1007"), "{err:?}");
    assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
}

#[test]
fn unsupported_complex_int128_cast_reports_e1008() {
    let src = b"int main(void) { _Complex double z = 1; return (int)((__int128)z); }\n";
    let (program, _) = crate::parser::parse(src, "complex-int128-cast.c");
    let (module, _) = lower(program).expect("lower despite complex/int128 cast");
    let err = validate(&module).expect_err("complex to int128 cast must fail validation");
    assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
}

#[test]
fn complex_to_signed_integer_casts_validate() {
    let src = b"int main(void) {\n\
                         _Complex double z = 1;\n\
                         return (signed char)z + (short)z + (int)z + (long)z;\n\
                     }\n";
    let (program, _) = crate::parser::parse(src, "complex-signed-int-cast.c");
    let (module, _) = lower(program).expect("complex to signed integer casts should lower");
    validate(&module).expect("complex to signed integer casts should validate");
}

#[test]
fn float_to_pointer_cast_reports_e1003() {
    let src = b"int main(void) { float f = 1; return (int)(long)(void *)f; }\n";
    let (program, _) = crate::parser::parse(src, "float-cast.c");
    let (module, _) = lower(program).expect("lower despite float pointer cast");
    let err = validate(&module).expect_err("float pointer cast must fail validation");
    assert!(err.iter().any(|d| d.code == "E1003"), "{err:?}");
}

#[test]
fn vector_unary_plus_validates() {
    let src = b"typedef int v4si __attribute__((vector_size(16)));\n\
                     int main(void) { v4si v = {1,2,3,4}; +v; return 0; }\n";
    let (program, _) = crate::parser::parse(src, "vector-unary.c");
    let (module, _) = lower(program).expect("lower vector unary plus");
    validate(&module).expect("vector unary plus should validate");
}

#[test]
fn complex_to_unsigned_integer_casts_validate() {
    // D336：这条轴的判据在 codegen 只有一份，IR 闸门原先只放行**有符号**整型，
    // 于是 `(unsigned)z` 发 E1008 而 gcc 收并给 1（`(unsigned long)z` 同）。
    // 单向绿不算绿：同一形另两枚拒绝件在
    // `unsupported_complex_int128_cast_reports_e1008` 与
    // `complex_to_pointer_cast_reports_e1008`。
    let src = b"int main(void) {\n\
                         _Complex float z = 1;\n\
                         _Complex double d = 3.7;\n\
                         return (int)((unsigned)z + (unsigned long)d + (unsigned short)z);\n\
                     }\n";
    let (program, _) = crate::parser::parse(src, "complex-unsigned-cast.c");
    let (module, _) = lower(program).expect("complex to unsigned integer casts should lower");
    validate(&module).expect("complex to unsigned integer casts should validate");
}

#[test]
fn complex_to_pointer_cast_reports_e1008() {
    // gcc 也拒绝（“cannot convert to a pointer type”），所以这条 E1008 是**对的**
    // 拒绝，D336 扩轴时不能把它一起放行。
    let src = b"int main(void) { _Complex double z = 1; return (int)(long)(void *)z; }\n";
    let (program, _) = crate::parser::parse(src, "complex-ptr-cast.c");
    let (module, _) = lower(program).expect("lower despite complex to pointer cast");
    let err = validate(&module).expect_err("complex to pointer cast must fail validation");
    assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
}

#[test]
fn float_bitwise_or_reports_e1003() {
    let src = b"int main(void) { float a = 1, b = 2; return (int)(a | b); }\n";
    let (program, _) = crate::parser::parse(src, "e1003.c");
    let (module, _) = lower(program).expect("lower despite float or");
    let err = validate(&module).expect_err("float or must fail validation");
    assert!(err.iter().any(|d| d.code == "E1003"), "{err:?}");
}

#[test]
fn complex_bitwise_or_reports_e1008() {
    let src = b"int main(void) { _Complex float a = 1, b = 2; return (int)(a | b); }\n";
    let (program, _) = crate::parser::parse(src, "e1008.c");
    let (module, _) = lower(program).expect("lower despite complex or");
    let err = validate(&module).expect_err("complex or must fail validation");
    assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
}

#[test]
fn complex_logical_operands_validate() {
    // D337：`&&` / `||` 先把操作数按 [conv.bool] 折成 `_Bool`，而复数的真值判据
    // 只有一份（`emit_truth_flags_in` 的 `Complex` 臂），所以闸门没有理由拒它 ——
    // 拒了就是 `vi && vc` 发 E1008 而 gcc 给 1。两个方向都要被 lower 出来：
    // 复数作左操作数（短路的一侧）与作右操作数（可能被跳过的一侧）走的是不同的
    // 求值位置，只测一边会把另一边的漏判藏住。
    let src = b"int main(void) {\n\
                         _Complex double c = 1;\n\
                         int v = 1;\n\
                         return (int)((v && c) + (c && v) + (c || v) + (c && c));\n\
                     }\n";
    let (program, _) = crate::parser::parse(src, "complex-logical.c");
    let (module, _) = lower(program).expect("complex logical operands should lower");
    validate(&module).expect("complex logical operands should validate");
}

#[test]
fn complex_relational_less_reports_e1008() {
    // 反向件：允许表加 `AndAnd` / `OrOr` 不等于把复数的关系运算一起放开 ——
    // gcc 自己也报 “invalid operands to binary <”，这条 E1008 是与 gcc 同侧的。
    let src = b"int main(void) { _Complex double a = 1; return (int)(a < a); }\n";
    let (program, _) = crate::parser::parse(src, "complex-relational.c");
    let (module, _) = lower(program).expect("lower despite complex relational");
    let err = validate(&module).expect_err("complex relational must fail validation");
    assert!(err.iter().any(|d| d.code == "E1008"), "{err:?}");
}

#[test]
fn resync_rebuilds_ir_after_ast_change() {
    let src = b"int main(void) { return 2 + 3; }\n";
    let (program, _) = crate::parser::parse(src, "resync.c");
    let (mut module, _) = lower(program).expect("lower");
    validate(&module).expect("initial validate");
    assert!(matches!(
        module.functions[0].body[0].expressions[0].kind,
        ExprKind::Binary(BinOp::Add)
    ));
    if let Some(body) = module.source_mut().decls.iter_mut().find_map(|d| {
        if let Decl::Func(f) = d {
            f.body.as_mut()
        } else {
            None
        }
    }) {
        if let BlockItem::Stmt(Stmt::Return {
            val: Some(e), span, ..
        }) = &mut body.items[0]
        {
            *e = Expr::Int {
                v: 5,
                span: span.clone(),
                ty: Type::Int,
            };
        }
    }
    resync(&mut module).expect("resync");
    validate(&module).expect("validate after resync");
    assert_eq!(module.functions[0].body[0].expressions[0].literal, Some(ExprLiteral::Int(5)));
}

// 5.1: type_info() exposes structured type definitions to IR consumers.
#[test]
fn type_info_exposes_struct_layout() {
    let src = b"struct point { int x; int y; };\n\
                     int main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "type-info-struct.c");
    let (mut module, _) = lower(program).expect("lower");
    let info = module.type_info();
    assert!(!info.is_empty(), "type_info should not be empty");
    let found = info
        .iter()
        .any(|t| matches!(t, TypeDefInfo::Struct { name, .. } if name == "struct point"));
    assert!(found, "struct point should be in type_info");
}

#[test]
fn type_info_exposes_union_and_enum() {
    let src = b"union data { int i; float f; };\n\
                     enum color { RED = 0, GREEN = 1, BLUE = 2 };\n\
                     int main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "type-info-union-enum.c");
    let (mut module, _) = lower(program).expect("lower");
    let info = module.type_info();
    let has_union = info
        .iter()
        .any(|t| matches!(t, TypeDefInfo::Union { name, .. } if name == "union data"));
    let has_enum = info
        .iter()
        .any(|t| matches!(t, TypeDefInfo::Enum { name, .. } if name == "enum color"));
    assert!(has_union, "union data should be in type_info");
    assert!(has_enum, "enum color should be in type_info");
}

#[test]
fn type_info_exposes_typedef() {
    let src = b"typedef unsigned long size_t;\n\
                     int main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "type-info-typedef.c");
    let (mut module, _) = lower(program).expect("lower");
    let info = module.type_info();
    let has_td = info
        .iter()
        .any(|t| matches!(t, TypeDefInfo::Typedef { name, .. } if name == "size_t"));
    assert!(has_td, "typedef size_t should be in type_info");
}

#[test]
fn find_aggregate_returns_struct_fields() {
    let src = b"struct pair { int a; long b; };\n\
                     int main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "find-agg.c");
    let (mut module, _) = lower(program).expect("lower");
    let agg = module.find_aggregate("struct pair");
    assert!(agg.is_some(), "find_aggregate should find struct pair");
    if let Some(TypeDefInfo::Struct {
        fields,
        size,
        align,
        ..
    }) = agg
    {
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, "a");
        assert_eq!(fields[1].name, "b");
        assert!(*size > 0);
        assert!(*align > 0);
    } else {
        panic!("expected Struct variant");
    }
}

#[test]
fn resync_invalidates_type_info_cache() {
    let src = b"struct foo { int x; };\nint main(void) { return 0; }\n";
    let (program, _) = crate::parser::parse(src, "resync-cache.c");
    let (mut module, _) = lower(program).expect("lower");
    // Populate cache
    let info1 = module.type_info().len();
    assert!(info1 > 0);
    // resync should invalidate and rebuild
    resync(&mut module).expect("resync");
    let info2 = module.type_info().len();
    assert_eq!(info1, info2, "type_info count should match after resync");
}

#[test]
fn static_locals_appear_in_ir_globals_with_correct_fields() {
    let src = b"\
int fa(void) { static int x; return ++x; }
int fb(void) { static int x = 42; return x; }
int main(void) { return fa() + fb(); }
";
    let (program, diag) = crate::parser::parse(src, "static-local-ir.c");
    assert!(diag.is_empty(), "{diag:?}");
    let (module, _) = lower(program).expect("lowering should succeed");
    validate(&module).expect("validation should succeed");
    // File-level globals: none in this test
    // Static locals: 2 (fa::x and fb::x)
    let static_globals: Vec<&Global> = module
        .globals
        .iter()
        .filter(|g| g.is_static_local)
        .collect();
    assert_eq!(static_globals.len(), 2, "expected 2 static locals in IR globals");
    // Verify first static local (fa::x)
    let fa_x = static_globals
        .iter()
        .find(|g| g.owner_function.as_deref() == Some("fa"))
        .expect("fa should own a static local");
    assert!(fa_x.name.starts_with(".Lsl"), "mangled name should have .Lsl prefix");
    assert!(fa_x.name.contains("fa"), "mangled name should contain func name");
    assert!(!fa_x.is_tls);
    // Verify second static local (fb::x)
    let fb_x = static_globals
        .iter()
        .find(|g| g.owner_function.as_deref() == Some("fb"))
        .expect("fb should own a static local");
    assert!(fb_x.name.starts_with(".Lsl"));
    assert!(fb_x.name.contains("fb"));
    // fb::x has initializer (42), so it should have an IR initializer
    assert!(
        fb_x.initializer.is_some(),
        "initialized static local should have IR initializer"
    );
    // fa::x is uninitialized, so no IR initializer
    assert!(
        fa_x.initializer.is_none(),
        "uninitialized static local should have no IR initializer"
    );
}

#[test]
fn static_locals_validation_rejects_missing_owner() {
    // Construct a Global with is_static_local but no owner_function
    let bad_global = Global {
        name: ".Lsl0.bad.x".to_string(),
        ty: ValueType::Integer {
            bits: 32,
            signed: true,
        },
        initializer: None,
        span: crate::diagnostics::Span::point("", 0, 0),
        is_tls: false,
        is_static_local: true,
        owner_function: None, // should be Some for static local
        alignment: 4,
        section: None,
    };
    let module = Module {
        functions: vec![],
        globals: vec![bad_global],
        type_defs: vec![],
        type_info_cache: Vec::new(),
        source: crate::ast::Program {
            arena: crate::node_pool::NodePool::default(),
            decls: vec![],
            fenv_access: false,
            fp_contract: false,
            cx_limited_range: false,
        },
        ssa_pass_funcs: None,
    };
    let err = validate(&module).expect_err("should reject static local without owner");
    assert!(err.iter().any(|d| d.code == "E1090"), "expected E1090, got: {err:?}");
}

#[test]
fn static_locals_validation_rejects_non_mangled_name() {
    let bad_global = Global {
        name: "plain_name".to_string(), // should start with .Lsl
        ty: ValueType::Integer {
            bits: 32,
            signed: true,
        },
        initializer: None,
        span: crate::diagnostics::Span::point("", 0, 0),
        is_tls: false,
        is_static_local: true,
        owner_function: Some("func".to_string()),
        alignment: 4,
        section: None,
    };
    let module = Module {
        functions: vec![],
        globals: vec![bad_global],
        type_defs: vec![],
        type_info_cache: Vec::new(),
        source: crate::ast::Program {
            arena: crate::node_pool::NodePool::default(),
            decls: vec![],
            fenv_access: false,
            fp_contract: false,
            cx_limited_range: false,
        },
        ssa_pass_funcs: None,
    };
    let err = validate(&module).expect_err("should reject non-mangled static local");
    assert!(err.iter().any(|d| d.code == "E1091"), "expected E1091, got: {err:?}");
}

/// `D743` 行为本（收的那一半）：一枚**类型仍然是数组**的表达式出现在文件作用域初值里
/// ⇒ C 的 decay 就是取它自己的地址。gcc 全收，本站旧形交 `E1006` 把真程序判死。
#[test]
fn d743_array_decay_in_static_init_is_accepted() {
    let ok: &[&str] = &[
        "int arr[2][2]; int *p = arr[1];",
        "int arr[2][2] = {{1,2},{3,4}}; int *p = arr[1];",
        "int arr[2][2]; int *p = arr[0];",
        "int arr[2][2][2]; int *p = arr[1][0];",
        "int arr[2][2]; int *p = arr[1] + 1;",
        "int arr[2][2]; long v = (long)arr[1];",
        "static int arr[2][2]; int *p = arr[1];",
        "int arr[2][2]; int *tbl[2] = { arr[0], arr[1] };",
        "struct S { int a[2][2]; }; struct S s; int *p = s.a[1];",
        "int arr[3][4]; int *p = arr[2]; int *q = &arr[2][0];",
        "int arr[2][2]; const int *cp = arr[1];",
        "int arr[2][2] = {{1,2},{3,4}}; int *p = arr[1];",
        "char msg[4]; char *p = msg;",
        "int a[4]; int *p = a + 2;",
        "struct S { int f[4]; }; struct S s; int *p = s.f;",
    ];
    for src in ok {
        let (program, perr) = crate::parser::parse(src.as_bytes(), "d743.c");
        assert!(perr.iter().all(|d| d.sev != Severity::Error), "解析侧: {src} => {perr:?}");
        if let Err(err) = lower(program) {
            panic!(
                "decay 那一格被过拒: {src} => {:?}",
                err.iter().map(|d| (d.code, &d.msg)).collect::<Vec<_>>()
            );
        }
    }
}

/// `D743` 反面：decay **不许**把「取一枚对象的值」那一格一起打开
/// （那一格是 🔴 `D742`；界在**表达式自身的类型**上 —— `arr[3]` 是 `int` ⇒ 不 decay）。
#[test]
fn d743_decay_does_not_open_the_value_load_seat() {
    let bad: &[&str] = &[
        "int arr[4]; int v = arr[3];",
        "char msg[4]; int v = msg[0];",
        "int g; int *p = &g; int v = *p;",
        "int arr[2][2]; int v = arr[1][0];",
        "struct S { int a[2]; }; struct S s; int v = s.a[1];",
    ];
    for src in bad {
        let (program, _) = crate::parser::parse(src.as_bytes(), "d743-bad.c");
        let err = lower(program).expect_err("标量位上的取值仍不算常量表达式");
        assert!(err.iter().any(|d| d.code == "E1006"), "{src} 期望 E1006, 实际 {err:?}");
    }
}

/// `D743` 形状本：decay 的地址本体**不许另起第二座** —— 只许借已有的 `&arr[i]` 那一路；
/// 而 `int *p = *arr + 1;` 那一臂（`Deref`）**实测不能这么收**，注释钉在这里，
/// 谁先补 `Deref` 两臂谁就得先把发射侧那座一起补上（否则该形从过拒变成 `rc=139`）。
#[test]
fn d743_decay_borrows_the_existing_address_seat() {
    let ce = crate::const_eval::CONST_EVAL_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    assert_eq!(
        ce.matches("e @ Expr::Index { .. } if matches!(e.ty(), Type::Array(..))")
            .count(),
        1,
        "D743: decay 那一臂只许一座"
    );
    let n = ce
        .matches("let scale = pointee_byte_scale(&arr.ty()).ok_or(ConstEvalError::NotConstant)?;")
        .count();
    assert!(
        n >= 1 && !ce.contains("fn d743_addr_of"),
        "D743: 地址本体归已有的 `&arr[i]` 那一路，不许另算（新形: {n}）"
    );
}

/// `D744` 另一半：gcc 那句 `braced-group…` 是**语法**句，一落之后同一枚声明的
/// 「初值是不是常量」那一问不再问（实测 `.work_tmp/st_d744/b/c3.sh` X1..X9 全单句）。
/// 语法那一句归 parser（`E1139`），本座只查 ir 侧这一问有没有多嘴。
#[test]
fn d744_braced_group_eats_the_constant_question() {
    let srcs: &[&str] = &[
        "int g; int v = ({ g; });",
        "int f(void); int v = f() + ({ 1; });",
        "int v = ({ 1; }) + 1;",
        "int arr[2] = { ({ 1; }), 2 };",
        "struct S { int a; }; struct S s = { ({ 1; }) };",
        "int v = (int){ ({ 1; }) };",
        "extern int e; int v = ({ e; });",
        // 值位复合字面量本来要吃 `D734` 那一句，同枚里有一枚花括号组 ⇒ 也只交语法那一句
        "int v = (int){7} + ({ 1; });",
        "int v = ({ 1; }) + (int){7};",
    ];
    for src in srcs {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d744.c");
        if let Err(diags) = lower(program) {
            assert_eq!(
                diags.iter().filter(|d| d.code == "E1006").count(),
                0,
                "D744: 语法句已落，这一问不许再问: {src}"
            );
        }
    }
}

/// `D744` 反面：没有花括号组时，`D734`/原有的常量问一枚都不许多嘴也不许变哑。
#[test]
fn d744_gate_does_not_silence_the_constant_question_alone() {
    for (src, col) in [
        ("int f(void); int u = f();", 22u32),
        ("long v = (int){7};", 10),
        ("int a[2]; int v = a[0];", 19),
    ] {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d744-ctl.c");
        let err = lower(program).expect_err("常量问仍在: {src}");
        let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
        assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
        assert_eq!((hits[0].span.line, hits[0].span.col), (1, col), "落点: {src}");
    }
}

#[test]
fn d744_gate_has_one_seat_and_the_code_stays_in_the_parser() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d744_has_braced_group(").count(),
        1,
        "D744: 这一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("if d744_has_braced_group(init) {")
            .count(),
        1,
        "D744: 只许 E1006 那一座读它"
    );
    assert_eq!(
        code_only.matches("\"E1139\"").count(),
        0,
        "D744: 一枚码一处分配 —— E1139 归 parser，本站不许另设第二座"
    );
    assert_eq!(
        code_only.matches("Expr::StmtExpr { .. } => true").count(),
        1,
        "D744: 花括号组那一臂只许这一处认"
    );
}

/// `D748`：一枚**逗号表达式**落在文件作用域初值的值位 ⇒ gcc 响亮拒
/// `initializer element is not constant`、`rc=1` 不落产物；本站旧形 `rc=0` 落产物（坏 `.o`）。
/// 列只锁**实测对齐**的四枚（cast / 一元 / 下标 那三臂的根）；`Expr::Comma` 自身的 span 落在
/// 运算符那一枚 token 上 ⇒ 逗号根的行归 ⚪ `D741`，本站不锁。
#[test]
fn d748_file_scope_comma_initializer_is_refused_with_gccs_sentence() {
    let cases: &[(&str, Option<u32>)] = &[
        ("int v = (1, 2);", None),
        ("int g; int v = (g, 1);", None),
        ("int g; int v = (1, g);", None),
        ("const int k = 1; int v = (k, 2);", None),
        ("int v = (1, 2) + 3;", None),
        ("int v = 1, w = (2, 3);", None),
        ("int v = (1 ? 2 : 3, 4);", None),
        ("int f(void); int v = (f(), 1);", None),
        ("int v = ((1, 2), 3);", None),
        ("static int v = (1, 2);", None),
        ("int v = (1, 2) ? 3 : 4;", None),
        ("int v = 1 ? (1, 2) : 3;", None),
        ("int v = 0 ? 1 : (1, 2);", None),
        ("int v = 1 + (2, 3);", None),
        ("int v = (1 == 2, 3);", None),
        ("int v = (1, 2) + (3, 4);", None),
        ("extern int e; int v = (e, 2);", None),
        ("int v = (sizeof (1, 2), 3);", None),
        ("int v = (int)(1, 2);", Some(9)),
        ("int v = -(1, 2);", Some(9)),
        ("long v = (long)(1, 2);", Some(10)),
        ("int g[2]; int v = g[(0, 1)];", Some(19)),
    ];
    for (src, col) in cases {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d748.c");
        let err = lower(program).expect_err("文件作用域的逗号表达式必须拒: {src}");
        let hits: Vec<&Diagnostic> = err.iter().filter(|d| d.code == "E1006").collect();
        assert_eq!(hits.len(), 1, "{src} 期望一枚 E1006, 实际 {err:?}");
        assert_eq!(hits[0].msg, "initializer element is not constant", "一句一抄本: {src}");
        if let Some(c) = col {
            assert_eq!((hits[0].span.line, hits[0].span.col), (1, *c), "落点: {src}");
        }
    }
}

/// `D748` 反面（**全是实测出来的界**，一枚都不许多拒）：
/// 不求值操作数那一格、块作用域那一格、以及 gcc 只看「装得下」的元素那一格（excess 元素它连求值都不求）。
#[test]
fn d748_forms_gcc_accepts_stay_clean() {
    let ok: &[&str] = &[
        "int v = sizeof (1, 2);",
        "int v = __alignof__ ((1, 2));",
        "struct S { int a; }; struct S s = { 1, (2, 3) };",
        "int arr[1] = { 1, (2, 3) };",
        "int v = 1 + 2;",
        "int v = (1 ? 2 : 3);",
        "int v = (1 && 2);",
        "int v = 5, w = 6;",
        "int main(void){ int v = (1, 2); return v; }",
        "int main(void){ int g = 1; int v = (g, 2); return v; }",
        "int main(void){ int arr[2] = { (1, 2), 3 }; return arr[0]; }",
        "int v = 1; int main(void){ int w = (v, 2); return w; }",
    ];
    for src in ok {
        let (program, _perr) = crate::parser::parse(src.as_bytes(), "d748-ok.c");
        if let Err(diags) = lower(program) {
            assert_eq!(
                diags.iter().filter(|d| d.code == "E1006").count(),
                0,
                "D748: 这一形 gcc 收, 本站不许拒: {src}"
            );
        }
    }
}

#[test]
fn d748_one_seat_and_the_element_arm_left_alone() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        code_only.matches("fn d748_eats_comma_value(").count(),
        1,
        "D748: 这一问只许一座"
    );
    assert_eq!(
        code_only
            .matches("else if d748_eats_comma_value(init) {")
            .count(),
        1,
        "D748: 只许 E1006 那一座读它（一枚读者）"
    );
    // 列里那一格**故意没收**：判据是「这一枚元素装不装得下」，要的是列的宽度那一问（另登 ⚪）。
    // 撤掉 `is_static_initializer` 的 Comma 臂或让它整体拒 ⇒ 会把 gcc 只警告的 excess 形判死（腿 A 咬这一格）。
    assert_eq!(
        code_only
            .matches("Expr::Comma { r, .. } => is_static_initializer(r, names),")
            .count(),
        1,
        "D748: 元素位那一臂维持旧判据，本站不许顺手把它改成整体拒"
    );
    assert_eq!(
        code_only.matches("Expr::Comma { .. } => false").count(),
        0,
        "D748: 不留半枚臂 —— 元素位归下一站，这里不许出现「逗号一律拒」的第二判据"
    );
    assert_eq!(
        code_only
            .matches("if d748_eats_comma_value(expr) {")
            .count(),
        0,
        "D748: 这一问不许下钻进 `is_static_initializer` 的快路前面（那样会连 excess 元素一起拒）"
    );
}
// ── `D752`：花括号列里「装得下」的元素位上那一枚逗号 ──────────────────

fn d752_e1006(src: &str) -> Vec<(u32, u32)> {
    let (program, _perr) = crate::parser::parse(src.as_bytes(), "d752.c");
    match lower(program) {
        Err(diags) => diags
            .iter()
            .filter(|d| d.code == "E1006")
            .map(|d| (d.span.line, d.span.col))
            .collect(),
        Ok(_) => Vec::new(),
    }
}

/// 判据尺（`.work_tmp/st_d752/b/ruler_c2.log`，24 形两侧）：**装得下的元素吃到值位逗号 ⇒ 逐枚各一句**。
/// 本尺锁的是「句数 + 行 + 一枚元素一句」这一格；**列**那一面实测比 gcc 晚两枚（gcc 落在那一枚
/// 括号的起点，本站的 AST 只把逗号运算符自己的 token 记进 span）⇒ 那一格另登 ⚪，不在这里锁成假象。
#[test]
fn d752_fitting_element_with_a_value_comma_asks_one_sentence_per_element() {
    let cases: &[(&str, usize)] = &[
        ("int arr[2] = { 1, (2, 3) };", 1),
        ("int arr[3] = { 1, (2, 3) };", 1),
        ("int arr[2] = { (1, 2), 3 };", 1),
        ("int arr[4] = { 1, 2, (3, 4) };", 1),
        ("struct S { int a, b; } s = { 1, (2, 3) };", 1),
        ("int arr[2][2] = { {1,2}, {(3,4),5} };", 1),
        ("int arr[2] = { [1] = (1,2) };", 1),
        ("int arr[2] = { (1,2), (3,4) };", 2),
        ("int arr[2] = { 1, (2,3), (4,5) };", 1),
        ("int arr[] = { 1, (2, 3) };", 1),
        ("int arr[] = { (1, 2) };", 1),
        ("int arr[1] = { (1, 2), 3 };", 1),
        ("union U { int a; } u = { (1, 2) };", 1),
        ("struct S { int a, b; } s = { (1, 2), 3 };", 1),
        ("int arr[2] = { [0] = (1, 2), 3 };", 1),
        ("int arr[2] = { 1, 2 + (3, 4) };", 1),
        ("int arr[2][2] = { {1, 2}, {3, (4, 5)} };", 1),
        ("struct T { int a; struct S { int x, y; } b; } t = { 1, { (2, 3), 4 } };", 1),
        ("static int arr[2] = { 1, (2, 3) };", 1),
        ("int arr[2] = { 1, (2, 3) }; int other = 4;", 1),
        ("struct S { int a; }; struct S s = { (1, 2), 3, (4, 5) };", 1),
        ("struct S { int a; } s2 = { (1, 2), 3, (4, 5) };", 1),
        ("int arr[2] = { 1, (2, (3, 4)) };", 1),
    ];
    assert!(cases.len() >= 18, "D752: 拒本不许空转（本数 {} 枚）", cases.len());
    for (src, want) in cases {
        let got = d752_e1006(src);
        assert_eq!(got.len(), *want, "D752: 句数不对: {src} -> {got:?}");
        assert!(got.iter().all(|(line, _)| *line == 1), "D752: 行不对: {src}");
        let mut uniq: Vec<(u32, u32)> = got.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), got.len(), "D752: 逐枚各一句，不许合并: {src}");
    }
}

/// 容量那一问是本站的另一半：gcc 对**装不下**的元素根本不求值 ⇒ 那一枚不问（只带 `excess elements`
/// 的警告、`rc=0` 落产物）。撤掉这一格就会把 🟢 `D748` 二本那两形判死（腿 L1 咬这里）。
#[test]
fn d752_capacity_gate_leaves_the_excess_element_unasked() {
    let clean: &[&str] = &[
        "int arr[2] = { 1, 2, (3, 4) };",
        "struct S { int a; } s = { 1, (2, 3) };",
        "int arr[2][1] = { {1}, {2, (3, 4)} };",
        "int arr[1] = { 1, (2, 3) };",
        "int arr[2] = { 1, 2 };",
        "int arr[3] = { 1, 2, 3 };",
        "struct S { int a, b; } s = { 1, 2 };",
        "int arr[2][2] = { {1,2}, {3,4} };",
        "int arr[2] = { [1] = 2 };",
        "int arr[2] = { 1, 2 + 3 };",
        "int arr[2] = { 1, sizeof (int) };",
        "enum { E = 3 }; int arr[2] = { 1, E };",
        "int arr[2] = { 1, (2) };",
        "char m[3] = { 1, 2 };",
        "int arr[2] = { (int){1}, 2 };",
    ];
    assert!(clean.len() >= 14, "D756: 收本不许空转（本数 {} 枚）", clean.len());
    for src in clean {
        assert_eq!(
            d752_e1006(src),
            Vec::<(u32, u32)>::new(),
            "D752: gcc 收/只警告的形被本站判死: {src}"
        );
    }
}

/// 整枚初值自己就是那一枚（不是列）时，走 🟢 `D748` 那一臂：本站这一格**不许把它改成两句**，
/// 也不许因为下钻列而把它丢掉（实测 `int v = (1, 2);` 两侧同句，列差 ⚪）。
#[test]
fn d752_leaves_the_whole_initializer_arm_to_d748() {
    for src in [
        "int v = (1, 2);",
        "int v = (1, 2) + 3;",
        "int g; int v = (g, 1);",
    ] {
        assert_eq!(d752_e1006(src).len(), 1, "D752: 非列的初值仍归 D748 那一臂一句: {src}");
    }
}

#[test]
fn d752_has_three_helpers_one_sentence_copy_and_one_push_site() {
    let code = crate::ir::IR_SOURCE
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or("");
    let code_only: String = code
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for name in [
        "fn d752_offense_spans(",
        "fn d752_capacity(",
        "fn d752_elem_ty(",
    ] {
        assert_eq!(code_only.matches(name).count(), 1, "D752: {name} 只许一座");
    }
    assert_eq!(
        code_only
            .matches("\"initializer element is not constant\".to_string()")
            .count(),
        1,
        "D752: 那句只许一抄本（两枚分支汇进同一座发射）"
    );
    assert_eq!(code_only.matches("\"E1006\"").count(), 1, "D752: 一枚码一处分配");
    assert_eq!(
        code_only
            .matches("d752_offense_spans(&v.ty, init, &mut d752_at)")
            .count(),
        1,
        "D752: 这一问只许 E1006 那一座的 else 一枚读者"
    );
    assert_eq!(
        code_only.matches("fn d748_eats_comma_value(").count(),
        1,
        "D752: 值位 walk 只许那一座定义"
    );
    assert_eq!(
        code_only.matches("d748_eats_comma_value(init)").count(),
        2,
        "D752: 整枚初值那一眼只许两枚读者（E1006 那一座 + 本站的非列分支）"
    );
    assert_eq!(
        code_only.matches("d748_eats_comma_value(value)").count(),
        1,
        "D752: 元素位那一眼只许本站一处"
    );
    assert_eq!(
        code_only
            .matches("else if d748_eats_comma_value(init) {")
            .count(),
        1,
        "D752: 不许把 D748 那一臂挪位或复制"
    );
}

// ==================== `D823` 站：取址位的 TLS 对象不是地址常量 ====================

/// 两圈读者共同的采集器：把 parse 与 lower 的诊断并起来，只留 `E1006` 的落点。
fn d823_hits(src: &str) -> Vec<(u32, u32)> {
    d823_hits_mode(src, false)
}

/// `thread_local` 那一枚拼法只在 C23 档是关键字（实测 gcc `-std=gnu2x` 与 `_Thread_local` 同格）
/// ⇒ 采集器要能带档，否则本站的解析把它当普通标识符，判据根本走不到。
fn d823_hits_mode(src: &str, c23: bool) -> Vec<(u32, u32)> {
    let opts = crate::parser::ParseOptions {
        is_c23: c23,
        ..Default::default()
    };
    let (program, perr) = crate::parser::parse_with_opts(src.as_bytes(), "d823.c", opts);
    let mut hits: Vec<(u32, u32)> = perr
        .iter()
        .filter(|d| d.code == "E1006")
        .map(|d| (d.span.line, d.span.col))
        .collect();
    if let Err(diags) = lower(program) {
        hits.extend(
            diags
                .iter()
                .filter(|d| d.code == "E1006")
                .map(|d| (d.span.line, d.span.col)),
        );
    }
    hits.sort();
    hits
}

/// 判据本体：被取址的那一枚是文件作用域的 `_Thread_local` 对象 ⇒ 这一枚初值不是地址常量。
/// 每一枚期望列都是 gcc 15.3.0 的 caret（`.work_tmp/st_d823/b/ruler.py` 28 形 × 两侧同尺）。
#[test]
fn d823_address_of_a_thread_local_object_is_not_an_address_constant() {
    for (src, want) in [
        ("_Thread_local int ta; int *p = &ta;", vec![(1, 32)]),
        ("_Thread_local int ta; _Thread_local int *p = &ta;", vec![(1, 46)]),
        ("_Thread_local int ta[4]; int *p = ta;", vec![(1, 35)]),
        ("_Thread_local int ta[4]; int *p = &ta[2];", vec![(1, 35)]),
        ("_Thread_local int ta[4]; int *p = &ta[1] + 1;", vec![(1, 35)]),
        ("_Thread_local int ta; long d = (long)&ta;", vec![(1, 32)]),
        ("_Thread_local int ta; int *p = &ta + 1;", vec![(1, 32)]),
        ("_Thread_local int ta; int *p = (int*)(char*)&ta;", vec![(1, 32)]),
        ("_Thread_local int ta; void *v = &ta;", vec![(1, 33)]),
        ("__thread int tb; int *p = &tb;", vec![(1, 27)]),
        ("_Thread_local int ta; struct W{int *q;} w = { &ta };", vec![(1, 47)]),
        (
            "_Thread_local int ta; struct W{int *q; int *r;} w = { .q = &ta };",
            vec![(1, 60)],
        ),
        ("_Thread_local int ta; int *tbl[2] = { &ta, &ta };", vec![(1, 39), (1, 44)]),
        ("_Thread_local int ta; int *p[2][2] = { { &ta }, { } };", vec![(1, 42)]),
        (
            "_Thread_local int ta; struct V{struct {int *q;} in;} v = { { &ta } };",
            vec![(1, 62)],
        ),
        ("_Thread_local struct L{struct L *n;} l = { &l };", vec![(1, 44)]),
        (
            "_Thread_local int ta; _Thread_local struct L{struct L *n;} l = { &l };",
            vec![(1, 66)],
        ),
        (
            "_Thread_local struct S{int k;char *m;} v = {7,\"hi\"}; struct S *vp = &v;",
            vec![(1, 69)],
        ),
        ("_Thread_local int ta; _Thread_local int *arr[2] = { &ta, 0 };", vec![(1, 53)]),
        ("_Thread_local int ta; _Static_assert(1, \"x\"); int *p = &ta;", vec![(1, 56)]),
        ("_Thread_local int ta __attribute__((weak)); int *p = &ta;", vec![(1, 54)]),
        ("_Thread_local int ta; _Thread_local int *tp; int **pp = &tp;", vec![(1, 57)]),
    ] {
        assert_eq!(d823_hits(src), want, "落点逐位同 gcc: {src}");
    }
    // C23 那一枚拼法与 `_Thread_local` 同格（实测 A21 两侧同句同列）
    assert_eq!(
        d823_hits_mode("thread_local int tc; int *p = &tc;", true),
        vec![(1, 31)],
        "C23 档的 `thread_local` 也要走到同一判据"
    );
}

/// 第二位读者：块作用域 `static` 的初值从前整条不问这一格（实测 gcc 拒、本站落产物）。
#[test]
fn d823_asks_the_same_question_in_a_block_scope_static_initializer() {
    for (src, want) in [
        (
            "_Thread_local int ta; void f(void){ static int *tbl[2] = { &ta, 0 }; }",
            vec![(1, 60)],
        ),
        (
            "_Thread_local int ta; void f(void){ static struct W{int *q;} w = { &ta }; }",
            vec![(1, 68)],
        ),
        ("_Thread_local int ta; void f(void){ static int *p = &ta; }", vec![(1, 53)]),
    ] {
        assert_eq!(d823_hits(src), want, "块作用域那一圈同尺: {src}");
    }
}
