use super::*;
use crate::ast::Param;

fn empty_func(name: &str) -> Box<FuncDecl> {
    Box::new(FuncDecl {
        ret_ty: Type::Int,
        name: Ident {
            name: name.into(),
            span: Span::point("t.c", 1, 1),
        },
        params: vec![],
        body: Some(Block {
            items: vec![BlockItem::Stmt(Stmt::Return {
                val: None,
                span: Span::point("t.c", 2, 1),
            })],
            span: Span::point("t.c", 1, 1),
        }),
        span: Span::point("t.c", 1, 1),
        is_extern: false,
        is_static: false,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        is_cold: false,
        is_hot: false,
        is_noinline: false,
        is_always_inline: false,
        is_inline: false,
        is_variadic: false,
        is_constructor: false,
        is_destructor: false,
        alias_name: None,
        is_nested: false,
        upvars: vec![],
        is_old_style: false,
        format_kind: None,
        format_string_idx: None,
        format_first_arg: None,
        no_sanitize: vec![],
        target_clones: vec![],
        returns_nonnull: false,
        nonnull_params: Vec::new(),
        ctor_priority: None,
        dtor_priority: None,
        is_retain: false,
        is_used_attr: false,
        is_flatten: false,
        error_msg: None,
        warning_msg: None,
        deprecated_msg: None,
        ifunc_resolver: None,
        asm_output_template: None,
        is_global: false,
        is_device: false,
        is_host: false,
        is_naked: false,
        is_noreturn: false,
        is_pure: false,
        is_const_attr: false,
        returns_twice: false,
        no_instrument: false,
        is_malloc: false,
        malloc_dealloc: None,
        malloc_dealloc_argno: None,
        alloc_size: None,
        assume_aligned: None,
        warn_unused_result: false,
        is_sentinel: false,
        format_arg_idx: None,
        is_nodiscard: false,
        asm_label: None,
    })
}

fn call_names_in_block(body: &Block) -> Vec<String> {
    let mut out = Vec::new();
    for item in &body.items {
        collect_call_names(item, &mut out);
    }
    out
}

fn collect_call_names(item: &BlockItem, out: &mut Vec<String>) {
    match item {
        BlockItem::Stmt(Stmt::Expr { e, .. }) => collect_call_names_expr(e, out),
        BlockItem::Stmt(Stmt::Return { val: Some(e), .. }) => {
            collect_call_names_expr(e, out);
        },
        BlockItem::Stmt(Stmt::If {
            cond, then_, else_, ..
        }) => {
            collect_call_names_expr(cond, out);
            collect_call_names_stmt(then_, out);
            if let Some(e) = else_ {
                collect_call_names_stmt(e, out);
            }
        },
        BlockItem::Stmt(Stmt::While { cond, body, .. })
        | BlockItem::Stmt(Stmt::Do { body, cond, .. }) => {
            collect_call_names_expr(cond, out);
            collect_call_names_stmt(body, out);
        },
        BlockItem::Stmt(Stmt::For {
            cond, step, body, ..
        }) => {
            if let Some(c) = cond {
                collect_call_names_expr(c, out);
            }
            if let Some(s) = step {
                collect_call_names_expr(s, out);
            }
            collect_call_names_stmt(body, out);
        },
        BlockItem::Stmt(Stmt::Block { b, .. }) => {
            for it in &b.items {
                collect_call_names(it, out);
            }
        },
        BlockItem::Decl(Decl::Var(_)) => {},
        BlockItem::Decl(Decl::Func(f)) => {
            if let Some(b) = &f.body {
                for it in &b.items {
                    collect_call_names(it, out);
                }
            }
        },
        _ => {},
    }
}

fn collect_call_names_stmt(stmt: &Stmt, out: &mut Vec<String>) {
    match stmt {
        Stmt::Expr { e, .. } => collect_call_names_expr(e, out),
        Stmt::Block { b, .. } => {
            for it in &b.items {
                collect_call_names(it, out);
            }
        },
        Stmt::Return { val: Some(e), .. } => collect_call_names_expr(e, out),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_call_names_expr(cond, out);
            collect_call_names_stmt(then_, out);
            if let Some(e) = else_ {
                collect_call_names_stmt(e, out);
            }
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_call_names_expr(expr, out);
            // 同族的「漏扫一棵子树」：prelude 里的调用也是本函数的调用面。
            for it in prelude {
                collect_call_names(it, out);
            }
            for case in cases {
                for it in &case.body.items {
                    collect_call_names(it, out);
                }
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            collect_call_names_expr(cond, out);
            collect_call_names_stmt(body, out);
        },
        Stmt::For {
            cond, step, body, ..
        } => {
            if let Some(c) = cond {
                collect_call_names_expr(c, out);
            }
            if let Some(s) = step {
                collect_call_names_expr(s, out);
            }
            collect_call_names_stmt(body, out);
        },
        Stmt::Label { stmt, .. } => collect_call_names_stmt(stmt, out),
        _ => {},
    }
}

fn collect_call_names_expr(e: &Expr, out: &mut Vec<String>) {
    match e {
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                out.push(name.name.to_string());
            }
            // Recurse into callee for CFI-wrapped Comma(cfi_check, original)
            collect_call_names_expr(callee, out);
            for a in args {
                collect_call_names_expr(a, out);
            }
        },
        Expr::Comma { l, r, .. } => {
            collect_call_names_expr(l, out);
            collect_call_names_expr(r, out);
        },
        Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } => {
            collect_call_names_expr(l, out);
            collect_call_names_expr(r, out);
        },
        Expr::Unary { e, .. } | Expr::Deref { e, .. } | Expr::AddrOf { e, .. } => {
            collect_call_names_expr(e, out);
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            collect_call_names_expr(cond, out);
            collect_call_names_expr(then_, out);
            collect_call_names_expr(else_, out);
        },
        Expr::Index { arr, idx, .. } => {
            collect_call_names_expr(arr, out);
            collect_call_names_expr(idx, out);
        },
        Expr::Member { expr, .. } => collect_call_names_expr(expr, out),
        Expr::Cast { e, .. } => collect_call_names_expr(e, out),
        Expr::SizeofExpr { e, .. }
        | Expr::AlignofExpr { e, .. }
        | Expr::PreInc { e, .. }
        | Expr::PreDec { e, .. }
        | Expr::PostInc { e, .. }
        | Expr::PostDec { e, .. } => collect_call_names_expr(e, out),
        // KASAN 内联阴影检查现在是语句表达式（临时量 + 检查），
        // 测试侧的调用收集必须走进去，否则报告调用不可见。
        Expr::StmtExpr { block, .. } => {
            for it in &block.items {
                collect_call_names(it, out);
            }
        },
        _ => {},
    }
}

#[test]
fn from_args_rejects_unknown_sanitizer() {
    let err = SanitizerFlags::from_args(&["-fsanitize=not-a-sanitizer".to_string()])
        .expect_err("unknown sanitizer must be rejected");
    assert!(err.msg.contains("unsupported sanitizer: not-a-sanitizer"));
}

#[test]
fn from_args_parses_combined_sanitize() {
    let f = SanitizerFlags::from_args(&[
        "-fsanitize=address,undefined".to_string(),
        "-fsanitize-coverage".to_string(),
    ])
    .expect("known sanitizers should parse");
    assert!(f.kasan && f.ubsan && f.kcov);
}

#[test]
fn from_args_parses_coverage_suboptions() {
    let f = SanitizerFlags::from_args(&[
        "-fsanitize-coverage=trace-cmp,trace-switch,8bit-counters,pc-table".to_string(),
    ])
    .expect("known coverage sanitizers should parse");
    assert!(f.kcov);
    assert!(f.cov_trace_cmp);
    assert!(f.cov_trace_switch);
    assert!(f.cov_8bit_counters);
    assert!(f.cov_pc_table);
    assert!(f.needs_compare_trace());
    assert!(f.needs_switch_trace());
    assert!(f.needs_edge_coverage());
}

#[test]
fn from_args_recognizes_hwasan_and_fuzzer() {
    let f = SanitizerFlags::from_args(&["-fsanitize=hwaddress,fuzzer".to_string()])
        .expect("known sanitizers should parse");
    assert!(f.hwasan && f.fuzzer);
}

#[test]
fn tu_init_only_in_first_function() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![
            Decl::Func(empty_func("first")),
            Decl::Func(empty_func("second")),
        ],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let flags = SanitizerFlags {
        kasan: true,
        kcov: true,
        ..Default::default()
    };
    instrument_program(&mut prog, flags, Arch::X86_64, &[]);
    let Decl::Func(f0) = &prog.decls[0] else {
        panic!()
    };
    let Decl::Func(f1) = &prog.decls[1] else {
        panic!()
    };
    let n0 = call_names_in_block(f0.body.as_ref().unwrap());
    let n1 = call_names_in_block(f1.body.as_ref().unwrap());
    assert!(n0.iter().any(|n| n == "__asan_init"));
    assert_eq!(n0.iter().filter(|n| *n == "__asan_init").count(), 1);
    assert!(!n1.iter().any(|n| n == "__asan_init"));
    assert!(n0.iter().any(|n| n == "__sanitizer_cov_trace_pc"));
    assert!(n1.iter().any(|n| n == "__sanitizer_cov_trace_pc"));
}

#[test]
fn every_function_gets_kcsan_entry() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("a")), Decl::Func(empty_func("b"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kcsan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    for decl in &prog.decls {
        let Decl::Func(f) = decl else { continue };
        let names = call_names_in_block(f.body.as_ref().unwrap());
        assert!(
            names.iter().any(|n| n == "__kcsan_init")
                || names.iter().any(|n| n == "__kcsan_func_entry")
        );
    }
    let Decl::Func(f1) = &prog.decls[1] else {
        panic!()
    };
    let names = call_names_in_block(f1.body.as_ref().unwrap());
    assert!(!names.iter().any(|n| n == "__kcsan_init"));
    assert!(names.iter().any(|n| n == "__kcsan_func_entry"));
}

#[test]
fn extern_func_skips_prologue() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(Box::new(FuncDecl {
            ret_ty: Type::Int,
            name: Ident {
                name: "ext".into(),
                span: Span::point("t.c", 1, 1),
            },
            params: vec![Param {
                quals: crate::ast::QualifierFlags::NONE,
                ty: Type::Int,
                name: None,
                span: Span::point("t.c", 1, 1),
                vla_dim: None,
                home: None,
                unproto_params: false,
            }],
            body: None,
            span: Span::point("t.c", 1, 1),
            is_extern: true,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            is_cold: false,
            is_hot: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_variadic: false,
            is_constructor: false,
            is_destructor: false,
            alias_name: None,
            is_nested: false,
            upvars: vec![],
            is_old_style: false,
            format_kind: None,
            format_string_idx: None,
            format_first_arg: None,
            no_sanitize: vec![],
            target_clones: vec![],
            returns_nonnull: false,
            nonnull_params: Vec::new(),
            ctor_priority: None,
            dtor_priority: None,
            is_retain: false,
            is_used_attr: false,
            is_flatten: false,
            error_msg: None,
            warning_msg: None,
            deprecated_msg: None,
            ifunc_resolver: None,
            asm_output_template: None,
            is_global: false,
            is_device: false,
            is_host: false,
            is_naked: false,
            is_noreturn: false,
            is_pure: false,
            is_const_attr: false,
            returns_twice: false,
            no_instrument: false,
            is_malloc: false,
            malloc_dealloc: None,
            malloc_dealloc_argno: None,
            alloc_size: None,
            assume_aligned: None,
            warn_unused_result: false,
            is_sentinel: false,
            format_arg_idx: None,
            is_nodiscard: false,
            asm_label: None,
        }))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kasan: true,
            kcov: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    assert!(f.body.is_none());
}

#[test]
fn metadata_includes_version_byte() {
    let meta = sanitizer_metadata(SanitizerFlags {
        kasan: true,
        ..Default::default()
    });
    assert_eq!(&meta[..8], b"DCC_SAN\0");
    assert_eq!(meta[8], 3);
    assert_eq!(meta[9], 1);
}

#[test]
fn no_sanitize_excludes_all_kinds() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(Box::new(FuncDecl {
            ret_ty: Type::Int,
            name: Ident {
                name: "skipped".into(),
                span: Span::point("t.c", 1, 1),
            },
            params: vec![],
            body: Some(Block {
                items: vec![BlockItem::Stmt(Stmt::Return {
                    val: None,
                    span: Span::point("t.c", 1, 1),
                })],
                span: Span::point("t.c", 1, 1),
            }),
            span: Span::point("t.c", 1, 1),
            is_extern: false,
            is_static: false,
            section: None,
            alignment: None,
            is_weak: false,
            visibility: None,
            is_unused: false,
            is_cold: false,
            is_hot: false,
            is_noinline: false,
            is_always_inline: false,
            is_inline: false,
            is_variadic: false,
            is_constructor: false,
            is_destructor: false,
            alias_name: None,
            is_nested: false,
            upvars: vec![],
            is_old_style: false,
            format_kind: None,
            format_string_idx: None,
            format_first_arg: None,
            no_sanitize: vec![
                "address".to_string(),
                "undefined".to_string(),
                "thread".to_string(),
            ],
            target_clones: vec![],
            returns_nonnull: false,
            nonnull_params: Vec::new(),
            ctor_priority: None,
            dtor_priority: None,
            is_retain: false,
            is_used_attr: false,
            is_flatten: false,
            error_msg: None,
            warning_msg: None,
            deprecated_msg: None,
            ifunc_resolver: None,
            asm_output_template: None,
            is_global: false,
            is_device: false,
            is_host: false,
            is_naked: false,
            is_noreturn: false,
            is_pure: false,
            is_const_attr: false,
            returns_twice: false,
            no_instrument: false,
            is_malloc: false,
            malloc_dealloc: None,
            malloc_dealloc_argno: None,
            alloc_size: None,
            assume_aligned: None,
            warn_unused_result: false,
            is_sentinel: false,
            format_arg_idx: None,
            is_nodiscard: false,
            asm_label: None,
        }))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let flags = SanitizerFlags {
        kasan: true,
        ubsan: true,
        kcsan: true,
        kcov: true,
        ..Default::default()
    };
    instrument_program(&mut prog, flags, Arch::X86_64, &[]);
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    // 函数入口 coverage 仍保留 (KCOV 不受 no_sanitize 控制)
    assert!(names.iter().any(|n| n == "__sanitizer_cov_trace_pc"));
    assert!(!names.iter().any(|n| n == "__asan_init"));
    assert!(!names.iter().any(|n| n == "__ubsan_handle_type_mismatch_v1"));
    assert!(!names.iter().any(|n| n == "__kcsan_init"));
}

#[test]
fn ubsan_wraps_division_by_zero() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    // 替换 body 为 `return x / y;`
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Binop {
                op: BinOp::Div,
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: "x".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Ident {
                    name: Ident {
                        name: "y".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(names.iter().any(|n| n == "__ubsan_handle_divrem_overflow"));
}

#[test]
fn ubsan_wraps_shift() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Binop {
                op: BinOp::Shl,
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: "x".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Ident {
                    name: Ident {
                        name: "y".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(names
        .iter()
        .any(|n| n == "__ubsan_handle_shift_out_of_bounds"));
}

#[test]
fn kasan_wraps_deref() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kasan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(names.iter().any(|n| n == "__asan_load4"));
}

#[test]
fn fuzzer_injects_compare_trace() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Binop {
                op: BinOp::EqEq,
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: "x".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Int {
                    v: 0,
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            fuzzer: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(names.iter().any(|n| n == "__sanitizer_cov_trace_cmp4"));
}

#[test]
fn any_returns_true_when_any_flag_set() {
    assert!(SanitizerFlags {
        kasan: true,
        ..Default::default()
    }
    .any());
    assert!(SanitizerFlags {
        kcov: true,
        ..Default::default()
    }
    .any());
    assert!(!SanitizerFlags::default().any());
}

#[test]
fn ubsan_vla_bound_check_inserted() {
    // VLA 声明 int arr[n]; 应在声明前插入
    // __ubsan_handle_vla_bound_not_positive(n) 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    let vla_decl = VarDecl {
        ty: Type::Array(
            TyBox::new(Type::Int.into()),
            ArraySize::Var(Box::new(Expr::Ident {
                name: Ident {
                    name: "n".into(),
                    span: Span::point("t.c", 1, 1),
                },
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            })),
        ),
        name: Ident {
            name: "arr".into(),
            span: Span::point("t.c", 1, 1),
        },
        init: None,
        span: Span::point("t.c", 1, 1),
        is_extern: false,
        is_static: false,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: vec![],
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: crate::ast::QualifierFlags::NONE,
        addr_space: crate::ast::AddrSpace::None,
        tls_model: None,
        asm_label: None,
    };
    f.body = Some(Block {
        items: vec![
            BlockItem::Decl(Decl::Var(Box::new(vla_decl))),
            BlockItem::Stmt(Stmt::Return {
                val: None,
                span: Span::point("t.c", 1, 1),
            }),
        ],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names
            .iter()
            .any(|n| n == "__ubsan_handle_vla_bound_not_positive"),
        "VLA bound check not inserted: calls = {:?}",
        names
    );
}

#[test]
fn ubsan_null_deref_check_inserted() {
    // *p 应同时插入 KASAN (若启用) 与 null 检查。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__ubsan_handle_type_mismatch_v1"),
        "null check missing: calls = {:?}",
        names
    );
}

#[test]
fn ubsan_alignment_check_inserted_for_int_deref() {
    // *int_ptr 应插入对齐检查 (int align=4 > 1)。
    // 预期生成两次 __ubsan_handle_type_mismatch_v1 调用:
    // 一次用于 null check, 一次用于 alignment check。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    let mismatch_count = names
        .iter()
        .filter(|n| *n == "__ubsan_handle_type_mismatch_v1")
        .count();
    assert!(
        mismatch_count >= 2,
        "expected null check + alignment check (2 calls to type_mismatch_v1), got {}: {:?}",
        mismatch_count,
        names
    );
}

#[test]
fn ubsan_no_alignment_check_for_char_deref() {
    // *char_ptr 不应插入对齐检查 (char align=1)。
    // 仅应有一次 __ubsan_handle_type_mismatch_v1 调用 (null check)。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Char.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Char,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    let mismatch_count = names
        .iter()
        .filter(|n| *n == "__ubsan_handle_type_mismatch_v1")
        .count();
    assert_eq!(
        mismatch_count, 1,
        "char deref should only have null check (1 call), got {}: {:?}",
        mismatch_count, names
    );
}

#[test]
fn ubsan_float_cast_check_inserted() {
    // (int)f 应插入 __ubsan_handle_float_cast_overflow 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Cast {
                ty: Type::Int,
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "d".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Double,
                }),
                span: Span::point("t.c", 1, 1),
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            ubsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names
            .iter()
            .any(|n| n == "__ubsan_handle_float_cast_overflow"),
        "float cast check missing: calls = {:?}",
        names
    );
}
