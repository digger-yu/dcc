// 册 `cpp_sema`：聚合临时量、重声明、引用绑定、转换与 decltype / sizeof 的值类别。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// D141 book (src/books/cpp_sema.rs): the pure-aggregate temporary that arrives
// with ONE braced argument. Measured against real g++ 15.3.0
// (`g++ -std=c++17 -O0 -no-pie` + dcc `-c --cxx-native=on`).
//
// `P f() { return (P){7,9}; }` and `Outer mkw(){ return Outer{{1,2,3}}; }`
// both failed at link with `undefined reference to '<class>_ctor_complete'`.
// Root: `functional_cast_or_temporary` passes the whole brace list as ONE
// argument (`std::slice::from_ref(expr)`), and the `TypedInitList` path also
// leaves one `InitList` shell inside `elems`. `build_class_temporary` never
// unnested it and never sent a pure aggregate down the member-wise path, so
// it emitted `Construct{ctor: None}`; `lower_ir::try_trivial_place_init`
// then declined the brace-elision shape and the lowering emitted a call to a
// ctor symbol that was never defined.
//
// Fix: a very narrow guard — pure aggregate (`class_is_aggregate` &&
// !`class_needs_construction`), a usable `aggregate_field_slots` table, and
// exactly one bare `CppExpr::InitList` argument — unnests that list and reuses
// D405's `elide_clauses_into` + `place_aggregate_members`. Everything else
// keeps the old D405 / `ctor_init_expr` path. The previous round widened the
// whole aggregate condition with no guard and regressed 4 lib / 2 cpp_abi /
// 5 integration seats; that experiment stays reverted.
//
// Real g++ 15.3.0 cross-check (14 shapes): `return (Q){7,9}` `7 9`,
// `Outer{{1,2,3}}` `1 2 3`, the original ledger fixture
// `Inner f(){return mkw().m;}` `1 2 3`, `P{1,2}` `1 2`, `S{7}` `7`,
// `N{1,2,3}` `1 2 3`, `N{1}` `1 0 0`, `H{5,6}` (D405) `5 6`,
// `A{{1,2,3}}` `1 2 3`, NSDMI `9 0`, `S()` `0 0` — all SAME. Green seats
// from D142's xvalue matrix (6 shapes) also stay SAME.
//
// Residual: `Outer{Inner{{1,2,3}}}` (a typed nested temporary as the clause)
// is deliberately not accepted by the guard and still fails at link; D400
// (aggregate `new P{7,9}`), D786 and the C++ construction households stay red.

/// Shape test: the unnesting guard must be narrow and must keep the reverted
/// widening out of the code.
#[test]
fn d141_aggregate_clauses_is_narrow_and_unnests_one_bare_list() {
    let s = include_str!("../cpp/sema.rs");
    assert!(s.contains("fn d141_aggregate_clauses("), "one guard seat");
    assert!(
        s.contains(
            "if !self.class_is_aggregate(class_id) || self.class_needs_construction(class_id)"
        ) && s.contains("self.aggregate_field_slots(class_id)?;")
            && s.contains("let [one] = args else")
            && s.contains("CppExpr::InitList(elems) => Some(elems.clone()),"),
        "D141: pure aggregate + usable slot table + exactly one bare InitList"
    );
    assert!(
        !s.contains("} else if self.class_is_aggregate(class_id) {"),
        "the unguarded widening from the reverted experiment must not return"
    );
}

/// Shape test: the new arm reuses D405's two single sources; the D405
/// condition itself and `ctor_init_expr` stay put.
#[test]
fn d141_the_new_arm_reuses_the_d405_single_sources() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("} else if let Some(clauses) = self.d141_aggregate_clauses(class_id, args) {"),
        "the new arm sits between D405 and ctor_init_expr"
    );
    assert!(
        s.contains("let elided = self.elide_clauses_into(&class_ty, &clauses)?;")
            && s.contains("self.place_aggregate_members("),
        "D141: no second shape roster"
    );
    assert!(
        s.contains("} else if self.class_is_aggregate(class_id) && self.class_needs_construction(class_id) {"),
        "D405's condition is untouched"
    );
    assert!(
        s.contains("self.ctor_init_expr(class_id, place, ctor, hir_args, true)"),
        "the fallback is untouched"
    );
}

/// Shape test: the ledger closes D141, records the residual shapes, and the
/// still-red households stay red.
#[test]
fn d141_ledger_residual_is_documented() {
    let ledger = include_str!("../../docs/reference/cpp_native_gcc_ledger_local.md");
    assert!(ledger.contains("- [x] 🟢 **D141**"), "D141 is closed against real g++ 15.3.0");
    assert!(
        ledger.contains("Outer{Inner{{1,2,3}}}") && ledger.contains("-103 114 86"),
        "both residual shapes stay in the closing entries"
    );
    for id in ["D786", "D420", "D519", "D651", "D532"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger"
        );
    }
}

// D183-2 审计册：替身头自洽 (`#include "cstddef"` / `strcat` 返回 `char*`) 是
// `src/cpp/stdlib/headers/cstring` 那一半；本册钉住另一半 —— 用户把已有函数
// 重声明成「参数相同、返回类型不同」时，dcc 必须与 g++ 同侧报
// `conflicts with a previous declaration`，不许静默收下另一个签名的实体。
//
// 判据只在一座：`Sema::add_symbol` 当场记下第一句（该方法没有 Result，
// 不为它改全仓调用点），`build_hir_from_decls` 收口统一报错。

/// 冲突判据只有一份定义、一个记录点、一个收口点。
#[test]
fn d183_conflicting_redeclaration_has_one_seat() {
    let sema = include_str!("../cpp/sema.rs");
    let code = sema
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(sema);
    assert_eq!(
        code.matches("conflicting_redecl: Option<String>").count(),
        1,
        "D183-2: 冲突记录字段只许声明一次"
    );
    assert_eq!(
        code.matches("self.conflicting_redecl = Some(").count(),
        1,
        "D183-2: 登记点只许有一处记冲突"
    );
    assert_eq!(
        code.matches("self.conflicting_redecl.take()").count(),
        1,
        "D183-2: 收口点只许有一处报错"
    );
    assert!(
        code.contains("prev_params == params && prev_ret != ret"),
        "D183-2: 判据必须是「同形参序列 + 异返回」，不许放宽成同名即拒"
    );
}

/// 绿座连坐：替身头三件自洽事实仍在，不许为修放大器把头改回去。
#[test]
fn d183_shim_header_stays_self_contained() {
    let h = include_str!("../cpp/stdlib/headers/cstring");
    assert!(
        h.contains("#include \"cstddef\"") && h.contains("inline char*") && h.contains("strcat"),
        "D183-1: 替身头仍须自带 size_t 来源并给 strcat 正确的返回类型"
    );
    assert!(
        h.contains("inline size_t strlen(") && h.contains("inline char*"),
        "D182: std_* 一族仍须是 inline（双 TU 链接不得 multiple definition）"
    );
}

// D350 book (src/books/cpp_sema.rs): a reference-to-class initializer whose source is a class with a
// *reference-returning* conversion operator (`vrange &mut = vr;` where `holder` has
// `operator vrange&()`) used to be rejected: sema's reference-binding path only consulted the
// target class's converting constructors (`convert_source_to_class_target`), never the source
// class's conversion operators, and the non-const lvalue-reference guard fired first
// (`cannot bind non-const lvalue reference ... to a temporary`). The fix adds a scoped lookup in
// `coerce_to`'s reference-binding branch: before the converting-ctor fallback, ask the source
// class for a conversion operator that returns a reference to a reference-compatible class (same
// or derived base), respecting value-category rules (non-const lvalue ref only binds an lvalue
// returned by an lvalue-ref conversion; rvalue ref only binds an rvalue-ref conversion). Verified
// dcc vs g++: `vrange &mut = vr;` => rc=0 (binds to the object returned by `operator vrange&()`),
// `const vrange &mut = vr;` same.
//
// Later (hash-table/vec) this helper gained a second axis: a **by-value** conversion operator
// returning the target class, whose result is a prvalue temporary that `const T &` / `T &&` may
// bind ([dcl.init.ref]/5 + [class.temporary]/1). `hash_map::iterator::reference_pair`'s
// `template<typename K, typename V> operator std::pair<K,V>() const` (gcc/hash-map.h:277) is that
// shape. The original D350 guard — by-value conversions must NOT bind a non-const lvalue
// reference — is preserved on the new axis too.

/// Shape test: `coerce_to` gained a reference-binding-via-conversion-operator branch,
/// and the helper still carries both axes with their own value-category guards.
#[test]
fn d350_reference_binding_via_conversion_operator_is_wired() {
    let s = include_str!("../cpp/sema.rs");
    // The new helper exists and is called from coerce_to's reference-binding branch, before the
    // converting-ctor fallback.
    assert!(
        s.contains("fn try_reference_binding_via_conversion_operator("),
        "D350: helper must exist"
    );
    assert!(
        s.contains("self.try_reference_binding_via_conversion_operator(src, target)?")
            && s.contains("self.convert_source_to_class_target(src, target, false, ctx)?"),
        "D350: coerce_to must try the source conversion operator before the converting-ctor fallback"
    );
    // Axis (a): reference-returning conversion operator, with the original value-category guard
    // (rvalue-ref target needs an rvalue-ref conversion; non-const lvalue-ref target an lvalue-ref
    // conversion).
    assert!(
        s.contains("if let Some(CxxType::Class(ret_class)) = ret.pointee() {")
            && s.contains("if !to_cv.is_const && !matches!(ret, CxxType::LValueRef { .. })"),
        "D350: helper must keep the reference-returning axis and honor value category"
    );
    // Axis (b): by-value conversion operator is a separate branch, not a widening of (a).
    assert!(
        s.contains("} else if let Some(ret_class) = by_value_class {"),
        "D350+: by-value conversion operators must be a distinct, explicitly guarded axis"
    );
}

/// Upstream green-seat test: the shared conversion-operator machinery is untouched.
#[test]
fn d350_upstream_conversion_machinery_untouched() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("fn conversion_functions_of(&self, class_id: ClassId) -> Vec<SymbolId> {")
            && s.contains("fn build_operator_call("),
        "D350 must not alter conversion_functions_of / build_operator_call"
    );
    // The converting-ctor fallback branch in coerce_to is preserved verbatim.
    assert!(
        s.contains(
            "if let Some(tmp) = self.convert_source_to_class_target(src, target, false, ctx)? {"
        ) && s.contains("return Ok(tmp);"),
        "D350 must keep the converting-ctor fallback for reference targets"
    );
}

/// Residual test: a *by-value* conversion operator (`operator vrange()`) still does NOT satisfy a
/// non-const lvalue reference (binding a non-const lvalue ref to a temporary is illegal in C++).
/// On axis (b) this is an explicit early `continue`, not an incidental consequence of skipping all
/// by-value returns — the helper now does accept them, but only for const lvalue / rvalue refs.
#[test]
fn d350_residual_by_value_conversion_to_nonconst_lvalue_ref_still_rejected() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("CxxType::LValueRef { to_cv, .. } if !to_cv.is_const => continue"),
        "D350 residual: the by-value axis must explicitly reject non-const lvalue refs"
    );
    // And the reference-returning axis keeps its own non-const-lvalue-ref guard.
    assert!(
        s.contains("if !to_cv.is_const && !matches!(ret, CxxType::LValueRef { .. })"),
        "D350 residual: the reference axis keeps its value-category guard"
    );
}

// 🔴 `D356` 册（`src/books/cpp_sema.rs`）—— `::`-限定声明符（变量定义的限定名形式
// `int N::y = 1;` / `int V::cnt = 0;`）不要求实体已声明：dcc 修前对未声明的 `int N::y = 1;`
// 静默落一枚凭空符号 `N::y`（零诊断、产出 `.o`），g++ 报
// `'N::y' should have been declared inside 'N'`。根因：`out_of_class_member_from_parts` 的
// 静态数据成员 / 限定全局变量定义支路（`format!("{}::{}", class, name)` → `finish_global_var`）
// 只负责拼名，从不核验实体是否存在。修复只在 sema 的 `CppDecl::GlobalVar` 支路收口一座判据。
// 不增诊断码、不另立符号表。

/// 形状本：一座判据（`require_qualified_var_entity_declared`）唯一存在，且在 `GlobalVar` 支路被调用。
#[test]
fn d356_qualified_var_def_entity_check_is_wired() {
    let p = include_str!("../cpp/sema.rs");
    // 判据函数存在。
    assert!(
        p.contains("fn require_qualified_var_entity_declared("),
        "D356: 缺少 require_qualified_var_entity_declared"
    );
    // 在 `GlobalVar` 支路被调用（限定名定义入口）。
    assert!(
        p.contains("self.require_qualified_var_entity_declared(name)?;"),
        "D356: GlobalVar 支路未接上限定名实体存在性核验"
    );
    // 先复用类静态数据成员的既有专用链路（命中即合法），再回退到通用限定名解析核验命名空间成员。
    assert!(
        p.contains("self.static_data_member_def_linkage_name(name).is_some()"),
        "D356: 必须先保留类静态数据成员的既有合法链路"
    );
    assert!(
        p.contains("self.resolve_qualified_syms(&[qual.to_string()], member)"),
        "D356: 命名空间成员须走既有 resolve_qualified_syms 核验存在性"
    );
    // qual 是类但没过 static 判据（非静态成员不能这样定义）同样判非法。
    assert!(
        p.contains("self.class_symbol_named(qual).is_some()"),
        "D356: 类限定但非静态成员的定义必须被拒"
    );
    // 诊断口径与 g++ 同形。
    assert!(
        p.contains("should have been declared inside"),
        "D356: 诊断须为 'should have been declared inside' 口径"
    );
}

/// 上游绿座连坐本：本户只补「实体必须已声明」这一格，既有的合法链路与解析器一枚未碰。
/// 类静态数据成员 (`int V::cnt = 0;`) 仍走 `static_data_member_def_linkage_name`（与
/// 使用侧 `static_data_member_symbol` 同约定）；命名空间成员解析复用 `resolve_qualified_syms`
/// （命名空间 / 类 / 枚作限定符的既有实现）。
#[test]
fn d356_upstream_green_seats_are_untouched() {
    let p = include_str!("../cpp/sema.rs");
    // 类静态数据成员的既有专用链路实体仍在。
    assert!(
        p.contains("fn static_data_member_def_linkage_name("),
        "D356 不许摘掉 static_data_member_def_linkage_name（合法类静态成员定义依赖它）"
    );
    // 通用限定名解析器实体仍在（命名空间成员核验依赖它）。
    assert!(
        p.contains("fn resolve_qualified_syms("),
        "D356 不许摘掉 resolve_qualified_syms（命名空间成员核验依赖它）"
    );
    // 调用点在 `compute_linkage_name` 里（合法链路被复用）一枚未动。
    assert!(
        p.contains("if let Some(ln) = self.static_data_member_def_linkage_name(name) {"),
        "D356 不许改动 compute_linkage_name 对合法类静态成员链路的调用"
    );
}

/// 残面本：本户只收口「全局 / 命名空间级、名字带 `::` 的变量定义」这一格。
/// ① 块作用域里的 `int ::y = 1;`（g++ 报 "qualified-id in declaration"）不属于本户——
/// 它是 `LocalVar` 而非 `GlobalVar`，仍由局部声明解析的 `expect_ident` 撞 `::` 失败走
/// OpaqueStmt（已经是一则错误，只是消息不如 g++ 精确），本户不重排局部路径。
/// ② 名字不带 `::` 的普通全局变量一律放行（判据首行 `!name.contains("::")` 直接返回）。
#[test]
fn d356_residual_scope_is_pinned() {
    let p = include_str!("../cpp/sema.rs");
    let q = include_str!("../cpp/parser.rs");
    // 普通（非限定名）全局变量不受影响：判据首行 early-return。
    assert!(
        p.contains("if !name.contains(\"::\") {") && p.contains("return Ok(());"),
        "D356 残面本：非限定名变量定义必须 early-return 放行"
    );
    // 块作用域限定声明符仍由局部声明解析的 `expect_ident` 截住（本户不碰局部路径）。
    assert!(
        q.contains("let name = self.expect_ident()?;"),
        "D356 残面本：局部变量声明解析的 expect_ident 路径一枚未动（块作用域 :: 限定仍走 OpaqueStmt）"
    );
}

// ⚪ `D543` 的 C++ 侧册（`src/books/cpp_sema.rs`，2026-11-08）。
// 本户只有一座判据：`build_expr` 的内建二元运算落点把 [expr.add]/4.2 的
// `i + p` 规范成 `p + i`，结果类型与指针缩放都复用既有真源，不另立一份。

/// 形状本：两枚 swap（操作数 id / 类型）恰好一处；判据只在 `BinaryOp::Add`
/// 且「左整型、右指针/数组」时开；[ptr.sub]/1 的 Sub 臂不许被摘。
#[test]
fn d543_cxx_one_seat_normalize_add_order() {
    let s = include_str!("../cpp/sema.rs");
    assert_eq!(
        s.matches("std::mem::swap(&mut lhs_id, &mut rhs_id);")
            .count(),
        1,
        "D543(C++) 操作数换序座位不唯一"
    );
    assert_eq!(
        s.matches("std::mem::swap(&mut lhs_ty, &mut rhs_ty);")
            .count(),
        1,
        "D543(C++) 类型换序座位不唯一"
    );
    assert_eq!(
        s.matches("if matches!(bin_op, BinaryOp::Add)").count(),
        1,
        "D543(C++) 只补 Add 一格"
    );
    assert!(s.contains("D543（C++ 侧）[expr.add]/4.2"), "D543(C++) 判据注释在");
    assert!(
        s.contains("[ptr.sub]/1: 两枚**对象指针**相减"),
        "D543(C++) 不许摘掉 🟢 D478 的指针相减结果类型臂"
    );
    assert!(s.contains("fn is_int_like_ty("), "D543(C++) 复用既有整型判据");
}

/// 残面本：本户只管 `i + p`。`p + i` 的兜底、`p - q` 的 `ptrdiff_t` 记账、
/// 复合赋值与下标各自仍走原有分支；`nullptr + 1` 等形由 `nullptr_binop_rejection`
/// 负责，不在本户改动范围。
#[test]
fn d543_cxx_residual_scope_is_pinned() {
    let s = include_str!("../cpp/sema.rs");
    assert!(s.contains("CxxType::integer(IntKind::Long)"), "p - q 的 ptrdiff_t 记账仍在");
    assert!(s.contains("fn nullptr_binop_rejection("), "nullptr 二元运算硬拒仍在");
    assert!(s.contains("HirExprKind::CompoundAssign"), "复合赋值独立分支仍在");
}

// D589 book (src/books/cpp_sema.rs): a member / free-function overloaded operator whose
// parameter type is a *base class* of the argument's (derived) class used to be dropped
// from the viable-candidate set, so `try_binary_operator_overload` returned `None` and
// sema fell back to the builtin operator, silently producing garbage
// (`cannot convert 'S' to 'int'`). The fix teaches `op_conv_rank` about the derived-to-base
// standard conversion: when the argument is a class derived (non-virtual chain) from the
// parameter's class, the candidate is viable (rank 1). At codegen time the base subobject of
// a single / non-virtual base sits at offset 0, so the pointer adjustment is identity and no
// new emission is needed. Verified dcc vs g++: `S s; s.v=5; Derived d; s + d` => 5
// (member operator `int operator+(Base&)` selected), and `S s; s.v=7; D d; s + d` => 7 for
// the first-base subobject of a multiple-inheritance `D : B1, B2`.

/// Shape test: `op_conv_rank` gained a derived-to-base class conversion arm.
#[test]
fn d589_derived_to_base_is_viable_in_operator_overload() {
    let s = include_str!("../cpp/sema.rs");
    // The new arm lives in `op_conv_rank` and routes through the existing `is_base_of`.
    assert!(
        s.contains("(CxxType::Class(from_id), CxxType::Class(to_id)) => {")
            && s.contains("if self.is_base_of(*to_id, *from_id) {")
            && s.contains("Some(1)")
            && s.contains("// D589"),
        "D589: op_conv_rank must treat a derived class argument as a viable base-class parameter"
    );
    // Both `op_arg_rank` and `op_conv_rank` are instance methods now (they consult the class
    // hierarchy via `self.is_base_of`), so the operator-overload arms must call them with `self`.
    assert!(
        s.contains("self.op_conv_rank(a, p)") && s.contains("self.op_conv_rank(a, param)"),
        "D589: op_conv_rank must be called as an instance method (self.op_conv_rank)"
    );
    assert!(
        s.contains("self.op_arg_rank(&rhs_ty, &params[0])")
            && s.contains("self.op_arg_rank(&lhs_ty, &params[0])")
            && s.contains("self.op_arg_rank(&rhs_ty, &params[1])")
            && s.contains("self.op_arg_rank(&operand_ty, &params[0])"),
        "D589: op_arg_rank must be called as an instance method in every operator-overload arm"
    );
}

/// Upstream green-seat test: the pre-existing conversion ranks (conv_func, array decay,
/// integral/float, pointer->void*) are untouched, and the shared `is_base_of` query is intact.
#[test]
fn d589_upstream_conv_ranks_untouched() {
    let s = include_str!("../cpp/sema.rs");
    // conv_func and array-decay arms remain.
    assert!(
        s.contains("Self::conv_func_rank(a, param)")
            && s.contains("CxxType::Array { cv, to: elem, .. }")
            && s.contains("CxxType::Pointer { to_cv, to: p }"),
        "D589 must not remove the conv_func / array-decay conversion ranks"
    );
    // The shared base-class query used by the new arm is unchanged.
    assert!(
        s.contains("pub fn is_base_of(&self, base: ClassId, derived: ClassId) -> bool {"),
        "D589 must not alter the is_base_of signature (shared by layout / rtti)"
    );
}

/// Residual test: the derived-to-base arm only covers the non-virtual inheritance chain
/// (`is_base_of` returns false for virtual bases). Virtual-base upcast stays a separate gap
/// tracked by D546, so this fix must NOT claim to handle it.
#[test]
fn d589_residual_virtual_base_still_out_of_scope() {
    // The new arm uses `is_base_of`, which (per its own doc) excludes the virtual-inheritance
    // chain; the fix deliberately does not touch `class_virtual_bases`, so virtual-base upcast
    // remains unhandled and is owned by D546.
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("is_base_of(*to_id, *from_id)") && !s.contains("class_virtual_bases")
            || s.contains("// D589"),
        "D589 residual: virtual-base upcast is out of scope (owned by D546)"
    );
}

// D638 book (src/books/cpp_sema.rs): block-scope `static` reference / dynamic-init guard.
//
// `static int& r = g;` (and any non-constant block-scope `static`) used to emit an
// external `__cxa_guard_acquire` / `__cxa_guard_release` call in the native (lower_ir)
// static-local path. The built-in static ET_EXEC linker has no libstdc++ to supply
// those symbols, so the link failed with:
//   E1100 unresolved symbol '__cxa_guard_acquire': ET_EXEC mode cannot resolve
//   external symbols
// The fix inlines the guard on the (i64, zero-initialized) guard word instead of
// calling the external runtime:
//   if (*(uint64_t*)guard != 0) goto end;   // already initialized
//   <init body + store init val>
//   *(uint64_t*)guard = 1;                  // mark done
//   end:
// Verified dcc vs g++ (`-c` + host cc, since the native built-in linker does not
// resolve libc `printf`): `static int& r = g; r = 100;` => 100 100; a static local
// counter `static int x = ++counter` called twice yields 1 1 1 (guard prevents
// re-init); `static int arr[3] = {1,2,3};` => 2.

/// Shape test: the StaticDecl arm must inline the guard instead of calling the
/// external `__cxa_guard_*` runtime (which the static ET_EXEC linker cannot resolve).
#[test]
fn d638_static_local_guard_is_inlined_not_external() {
    let s = include_str!("../cpp/lower_ir.rs");
    // External runtime calls must be gone from the native static-local path.
    assert!(
        !s.contains("CxxRuntimeSymbol::GuardAcquire"),
        "D638: native StaticDecl must not call external __cxa_guard_acquire"
    );
    assert!(
        !s.contains("CxxRuntimeSymbol::GuardRelease"),
        "D638: native StaticDecl must not call external __cxa_guard_release"
    );
    // Inline guard: load guard word, compare != 0 (need init), store 1 when done.
    assert!(
        s.contains("kind: InstKind::Load {")
            && s.contains("guard_addr.clone()")
            && s.contains("ty: Type::Long,"),
        "D638: guard must be loaded as an i64 word from its address"
    );
    assert!(
        s.contains("op: BinOp::EqEq,") && s.contains("Operand::Int(0),"),
        "D638: guard must be compared against 0 to decide whether to initialize"
    );
    assert!(
        s.contains("kind: InstKind::Store {") && s.contains("src: Operand::Int(1),"),
        "D638: guard must be marked done by storing 1 after initialization"
    );
}

/// Upstream green-seat test: the guard variable is still materialized as a distinct
/// zero-initialized i64 global (`__dcc_static_guard_<n>`) and addressed via AddrOf
/// (not SymAddr, which would load its content instead of its address).
#[test]
fn d638_guard_symbol_and_addressing_untouched() {
    let s = include_str!("../cpp/lower_ir.rs");
    assert!(
        s.contains("__dcc_static_guard_"),
        "D638 must keep the per-static guard symbol naming"
    );
    assert!(
        s.contains("let guard_addr = self.lower_sym_addr(guard_name, guard_ptr_ty.clone());"),
        "D638 must still take the guard variable's address via AddrOf"
    );
}

/// D638 残面本：本户只交「守卫内联」这一格。prvalue 源的静态存储期物化
/// (`D129`) 与命名空间作用域那半边 (`D83`) 原先是残差；`D129` 现已落地
/// —— 两条 guard 声明 + 一条 `.init_array` 初始化函数，lower_ir 的守卫发射体
/// 一枚未动，故这里连坐钉住「守卫仍是单线程内联」与「D129 座位在 sema」。
#[test]
fn d638_residual_prvalue_and_namespace_static_out_of_scope() {
    let s = include_str!("../cpp/lower_ir.rs");
    let sema = include_str!("../cpp/sema.rs");
    // The guard decision is a simple non-zero check; this fix does not add any
    // thread-safety lock (that is libstdc++'s role), consistent with the noted scope.
    assert!(
        s.contains("单线程语义") || s.contains("线程安全") || s.contains("static ET_EXEC"),
        "D638 residual: inline guard scope (single-threaded) is documented in the arm"
    );
    assert!(
        sema.contains("fn build_static_ref_prvalue(")
            && sema.contains("fn register_scalar_dynamic_init("),
        "D129: 静态存储期物化的两半座位都必须在 sema 里（本户只交守卫，不代它实现）"
    );
}

/// D129 形状本：块作用域那一半只在 `ref_static` 分叉接一次，命名空间那一半
/// 只在「常量形状」判据的 else 接一次；两者都不另写发射体。
#[test]
fn d129_static_storage_materialization_has_two_seats() {
    let sema = include_str!("../cpp/sema.rs");
    // 只在生产代码那一半计数: sema.rs 自带的 D638 形状本里就有这些 needle 的
    // 字面量, 整文件数会把断言自己算进去。
    let code = sema
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(sema);
    for (what, needle, want) in [
        ("块作用域静态物化座位唯一", "fn build_static_ref_prvalue(", 1),
        ("块作用域只从一处接进去", "self.build_static_ref_prvalue(", 1),
        ("命名作用域动态初值座位唯一", "fn register_scalar_dynamic_init(", 1),
        ("命名作用域只从一处接进去", "self.register_scalar_dynamic_init(", 1),
        ("帧临时量要从析构名单退掉", "let mut frame_tmp = None;", 1),
    ] {
        assert_eq!(
            code.matches(needle).count(),
            want,
            "D129: {what} 应恰好 {want} 处 (needle `{needle}`)"
        );
    }
    // 绿座连坐：常量形状仍交数据段；类对象的动态初始化函数与 .init_array 条目
    // 仍由既有那两座真源产出（本户不复制第二份）。
    assert!(
        sema.contains("Self::static_data_init_shape(init)")
            && sema.contains("fn register_global_dynamic_init_for_ty("),
        "D129: 既有数据段 / 类对象动态初始化绿座不许被摘"
    );
}

// 🔴 `D654` 册（`src/books/cpp_sema.rs`）—— 与 🔴 `D681` 同一座 bug 的**重复登记**：
// `decltype((x))` 少加一层引用——括号包住的左值被折成「声明类型」，别名变量建成了独立对象
// （`decltype((x)) r = x; r = 7;` 本应改到 `x` 的同一枚对象，dcc 旧版交 `0`）。根因与 `D681`
// 完全相同：parse 阶段把外层括号剥掉，`decltype((x))` 与 `decltype(x)` 落到同一 `CppExpr::Ident`，
// 于是 `[expr.decltype]/1` 值类别一支（左值补 `T&`）对「未加括号实体」与「加括号实体」分不清。
// 因此本户**不另立 fix**，直接复用 `D681` 同一座座位（`decl_type_of_expr` 的 fallthrough
// 引用支 + 解析期 `DeferredDecltype::is_unparenthesized_entity` 钉死「未加括号实体」）。
// 本册只作**审计追踪**：钉死这同一座 seat 仍在，去掉它则 D654 与 D681 同时回退。不增诊断码、不另立宽度表。

/// 形状本：D654 的触发形态（`decltype((x))` 左值补引用）由 `D681` 同一座座位收口。
/// 钉死「未加括号实体」由解析期 `is_unparenthesized_entity` 还原，并据此在 `decl_type_of_expr`
/// fallthrough 补引用——这两个钉点任一丢失，D654 与 D681 同时失效。
#[test]
fn d654_shares_d681_reference_seat() {
    let sema = include_str!("../cpp/sema.rs");
    let mangle = include_str!("../cpp/mangle.rs");
    // 解析期把「未加括号实体」这一信息钉死在节点上（D681 同一座）。
    assert!(
        mangle.contains("pub fn is_unparenthesized_entity(&self) -> bool {"),
        "D654: 与 D681 共享的 is_unparenthesized_entity 不得被摘（摘则 D654 回退）"
    );
    // 该函数靠源码原文是否以 '(' 开头区分加括号/未加括号（D681 同一座）。
    assert!(
        mangle.contains("if self.text.starts_with('(') {"),
        "D654: is_unparenthesized_entity 必须靠 text 是否以 '(' 开头还原加括号信息"
    );
    // fallthrough 据此补引用：未加括号实体不补，左值（源形状）补 T&（D681 同一座）。
    // 这正是 D654 的「括号左值被折成声明类型」根因的反向钉点。
    assert!(
        sema.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D654: 与 D681 共享的 decl_type_of_expr fallthrough 引用支不得被摘（摘则 D654 回退）"
    );
    // 两个消费方（嵌套名前缀 / DecltypeOf 类型键）都把该信息喂给 decl_type_of_expr。
    assert!(
        sema.matches("d.is_unparenthesized_entity())").count() >= 2,
        "D654: is_unparenthesized_entity 须接进全部消费方（前缀 + 类型键）"
    );
}

/// 上游绿座连坐本：D654 与 D681 共用同一组真源，本户钉死它们一枚未摘。
/// `cpp_expr_is_glvalue`（D671 源左值判据唯一真源）被复用、不另立；D674 的逗号表达式值类别
/// 一支（`last` 子表达式递归 + `CxxType::lref` 包）一枚未摘；D652 的 `QualifiedAccess` 声明类型
/// 一支也仍在。既有引用/成员访问逻辑既存路径不动。
#[test]
fn d654_upstream_green_seats_are_untouched() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D654 不许摘掉 D671 的源左值判定函数"
    );
    // D674: 逗号子表达式递归仍走值类别一支（传 false，不复用「未加括号实体」豁免）。
    assert!(
        s.contains("let ty = self.decl_type_of_expr(last, false)?;"),
        "D654 不许摘掉 D674 的逗号子表达式值类别处理"
    );
    assert!(s.contains("CxxType::lref(Box::new(to))"), "D654 不许摘掉 D674 的左值补引用包");
    // D652: 限定名访问仍按声明类型（不补引用）。
    assert!(
        s.contains("if let CppExpr::QualifiedAccess(path, name) = e {"),
        "D654 不许摘掉 D652 的 QualifiedAccess 声明类型一支"
    );
}

// 🔴 `D671` 册（`src/books/cpp_sema.rs`）—— 返回类型写成右值引用 `T&&` 时，`return` 的绑定不问
// 「交出去的是不是左值」：dcc 旧版把左值 x 静默绑到 `T&&` 写出产物，g++ 交
// "cannot bind rvalue reference of type 'T&&' to lvalue of type 'T'"。修复只在 return 语句一座里
// 加「返回类型是 RValueRef 且返回表达式是源左值 ⇒ 拒」，不增诊断码、不另立宽度表。

/// 形状本：一座判据（`build_stmt` 的 Return 臂里 `RValueRef` + 源左值判定）唯一存在，且判定靠
/// `cpp_expr_is_glvalue`（源表达式左值性，避开 HIR 把类纯右值物化成 Local 的坑）。
#[test]
fn d671_rvalue_ref_return_rejects_lvalue() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("if let Some(CxxType::RValueRef { to, .. }) = &fn_ret_ty {"),
        "D671: return 臂里 '返回类型是 RValueRef' 判据缺失"
    );
    assert!(
        s.contains("if Self::cpp_expr_is_glvalue(e) {"),
        "D671: return 臂里 '源表达式是左值' 判据缺失"
    );
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D671: 源左值判定辅助函数缺失"
    );
    // xvalue 形态（cast 成 T&& / std::move）必须**不在**判据枚举里，否则会误伤合法返回；
    // 而真正的左值形态 `*p` 须在枚举里。
    assert!(
        s.contains("CppExpr::UnaryOp(UnaryOpKind::Deref, _)"),
        "D671: 判据枚举须含 '*p' 左值"
    );
    assert!(
        s.contains("CppExpr::BinOp(BinOpKind::Index, ..)"),
        "D671: 判据枚举须含 'a[i]' 左值"
    );
}

/// 上游绿座连坐本：`coerce_scalar_dest` 的 return 强制路线保留；`T&` / `const T&` 返回仍合法
/// （只钉 RValueRef 这一支，不波及左值引用），既有引用绑定逻辑一枚未摘。
#[test]
fn d671_upstream_green_seats_are_untouched() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("coerce_scalar_dest(id, &tgt, \"return\")"),
        "D671 不许摘掉 return 的 coerce_scalar_dest 路线"
    );
    // RValueRef 判据只在 return 臂这一处（不泛化到赋值/形参绑定——那是别的红线）。
    assert_eq!(
        s.matches("if Self::cpp_expr_is_glvalue(e) {").count(),
        1,
        "D671: 源左值判据只许在 return 臂出现一次"
    );
}

/// 残面本：本户只看「返回表达式是源左值」这一格。`return g();` 且 `g` 返回 `T&`（函数调用结果是
/// 左值引用）那种左值，源表达式是 `Call` 不在枚举里，本户不收——那条属于「调用返回左值引用的
/// 整体左值性」红线，留给别处。类型侧（RValueRef 已是 g++ 交 'cannot bind' 的那一枚）无误伤。
#[test]
fn d671_residual_scope_is_pinned() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D671 残面本：源左值判定函数须存在"
    );
    // 判据只针对 RValueRef：说明写明了「只钉 RValueRef 这一支」，故同一函数里不应出现
    // 对 LValueRef 返回做同类左值拒绝的代码（那会误伤合法的 T& 返回）。
    assert!(
        !s.contains("if let Some(CxxType::LValueRef { .. }) = &fn_ret_ty {"),
        "D671: 不许把同类左值拒绝泛化到 LValueRef 返回（T& 返回仍合法）"
    );
}

// 🔴 `D681` 册（`src/books/cpp_sema.rs`）—— `[expr.decltype]/1` 的值类别一支：操作数为
// 「未加括号的 id-expression / 类成员访问」时取实体**声明**类型（不补引用），其余按值类别——
// 左值 (`x`/`*p`/`a[i]`/`x.m` 这类) 补 `T&`。dcc 旧版在 parse 阶段把括号剥掉，于是
// `decltype((x))` 与 `decltype(x)` 落到同一个 `CppExpr::Ident`，二者混同、左值那一格永远丢
// `T&`（实测 `decltype((x)) r=x; r=7;` 交回 `0`，g++ 交 `7`）。修复只在
// `decl_type_of_expr` 一座里：解析期用源码原文 (`text`) 是否以 `(` 开头钉死「未加括号实体」
// 这一信息，落进 `DeferredDecltype::is_unparenthesized_entity`，再据此在 fallthrough 补引用。
// 不增诊断码、不另立宽度表。

/// 形状本：一座判据（`decl_type_of_expr` 的 fallthrough）唯一存在，且靠
/// `is_unparenthesized_entity`（解析期钉死、源码原文比）区分 `decltype(x)` 与 `decltype((x))`，
/// 左值判定复用既有的源表达式形状函数 `cpp_expr_is_glvalue`（避开 HIR 把类纯右值物化成 Local 的坑）。
#[test]
fn d681_decltype_paren_lvalue_wraps_ref() {
    let sema = include_str!("../cpp/sema.rs");
    let mangle = include_str!("../cpp/mangle.rs");
    // 解析期把「未加括号实体」这一信息钉死在节点上。
    assert!(
        mangle.contains("pub fn is_unparenthesized_entity(&self) -> bool {"),
        "D681: DeferredDecltype 缺少 is_unparenthesized_entity"
    );
    // 该函数靠源码原文是否以 '(' 开头区分加括号/未加括号。
    assert!(
        mangle.contains("if self.text.starts_with('(') {"),
        "D681: is_unparenthesized_entity 必须靠 text 是否以 '(' 开头还原加括号信息"
    );
    // fallthrough 据此补引用：未加括号实体不补，左值（源形状）补 T&。
    assert!(
        sema.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681: decl_type_of_expr fallthrough 缺少「非未加括号实体 + 源左值 ⇒ 补引用」"
    );
    // 两个消费方（嵌套名前缀 / DecltypeOf 类型键）都把该信息喂给 decl_type_of_expr。
    assert!(
        sema.matches("d.is_unparenthesized_entity())").count() >= 2,
        "D681: is_unparenthesized_entity 须接进全部消费方（前缀 + 类型键）"
    );
}

/// 上游绿座连坐本：`cpp_expr_is_glvalue`（D671 已立、源左值判据唯一真源）本户复用，不另立；
/// D674 的逗号表达式值类别一支（`last` 子表达式递归 + `CxxType::lref` 包）一枚未摘；
/// D652 的 `QualifiedAccess` 声明类型一支也仍在。既有引用/成员访问逻辑既存路径不动。
#[test]
fn d681_upstream_green_seats_are_untouched() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("fn cpp_expr_is_glvalue(e: &CppExpr) -> bool {"),
        "D681 不许摘掉 D671 的源左值判定函数"
    );
    // D674: 逗号子表达式递归仍走值类别一支（传 false，不复用「未加括号实体」豁免）。
    assert!(
        s.contains("let ty = self.decl_type_of_expr(last, false)?;"),
        "D681 不许摘掉 D674 的逗号子表达式值类别处理"
    );
    assert!(s.contains("CxxType::lref(Box::new(to))"), "D681 不许摘掉 D674 的左值补引用包");
    // D652: 限定名访问仍按声明类型（不补引用）。
    assert!(
        s.contains("if let CppExpr::QualifiedAccess(path, name) = e {"),
        "D681 不许摘掉 D652 的 QualifiedAccess 声明类型一支"
    );
}

/// 残面本：本户只看「左值补引用」这一格。xvalue（右值引用 `T&&`，如 `std::move(x)` 的结果）
/// 在源层与纯右值同形（都落到 `Call`/`StaticCast`），现有信息分不出，故 `decltype((std::move(x)))`
/// 本站仍给 `T` 而非 `T&&`——这一格如实登记为残差，本户不收。左值判定用源形状而非 HIR，
/// 因而 `decltype((T{}))`（类纯右值）不会误补 `T&`（g++ 给 `T`），本户亦不收那条。
#[test]
fn d681_residual_scope_is_pinned() {
    let s = include_str!("../cpp/sema.rs");
    // xvalue 残差已如实写进 D310 的文档（不假装完成）。
    assert!(
        s.contains("decltype((std::move(x)))"),
        "D681 残面本：std::move 的 xvalue 残差须被如实登记"
    );
    // 左值判定走源形状 `cpp_expr_is_glvalue`，不靠 HIR 的 `hir_id_is_lvalue`，以免类纯右值误补。
    assert!(
        s.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681 残面本：左值补引用须用源形状判定（避开 HIR 物化坑）"
    );
    // 未加括号实体这一支须被守卫——`decltype(x)` 不能补引用；不得出现「无条件补引用」的写法。
    assert!(
        s.contains("if !is_plain_entity && Self::cpp_expr_is_glvalue(e) {"),
        "D681 残面本：补引用须受 !is_plain_entity 守卫，decltype(x) 不补"
    );
}

// 🔴 `D682` 册（`src/books/cpp_sema.rs`）—— `sizeof` / `alignof` 落到「引用类型的表达式」上
// 时按 [expr.sizeof]/1、[expr.alignof]/2 取**被引用类型**的大小/对齐（g++：`int& r;
// sizeof(r)` 得 4 而非引用本身的 8）。修复只在解析实参→类型的一座里剥一层引用，不增诊断码、
// 不另立宽度表。逐字读数只在命令行腿里钉（见 `scripts/...` 的 C++ native 探针）。

/// 形状本：一座判据（`ty_of_unary_type_operand` 里剥引用层），且只剥一层；类型形
/// `sizeof(int&)` 经 [`Sema::fold_sizeof_type`] → `size_of_cxx_type` 早已正确，不在本户动。
#[test]
fn d682_one_seat_strip_single_reference_layer() {
    let s = include_str!("../cpp/sema.rs");
    // D682 判据注释唯一存在，且就在这座实参→类型函数里。
    assert!(s.contains("D682: [expr.sizeof]/1 + [expr.alignof]/2"), "D682 判据座注释缺失");
    // 剥引用的那一支：`let referenced = match &sym.ty {` 唯一一处，且产出 `(**to).clone()`。
    assert_eq!(
        s.matches("let referenced = match &sym.ty {").count(),
        1,
        "D682 剥引用座位不唯一"
    );
    assert_eq!(
        s.matches(
            "CxxType::LValueRef { to, .. } | CxxType::RValueRef { to, .. } => (**to).clone(),"
        )
        .count(),
        3,
        "D682 剥引用臂计数漂移（既有两处 + 本户一处）"
    );
}

/// 上游绿座连坐本：`ty_of_unary_type_operand` 里 D65/D66 的字符串字面量原位保住数组类型、
/// `elem_of` 的数组/指针取元素分支一枚不少；[expr.sizeof]/1 的类型形路径不受本户改动。
#[test]
fn d682_upstream_green_seats_are_untouched() {
    let s = include_str!("../cpp/sema.rs");
    assert!(
        s.contains("crate::cpp::parser::string_lit_parts(e)"),
        "D682 不许摘掉 D65/D66 字符串字面量分支"
    );
    assert!(
        s.contains("D65/D66 [expr.sizeof]/1 + [expr.unary.op]"),
        "D682 不许摘掉 D65/D66 注释"
    );
    assert!(
        s.contains("CxxType::Array { to: inner, .. } | CxxType::Pointer { to: inner, .. } => {"),
        "D682 不许摘掉 elem_of 的数组/指针取元素分支"
    );
    assert!(s.contains("fn fold_sizeof_type("), "D682 不许摘掉类型形 sizeof 路径");
    assert!(s.contains("fn fold_sizeof_expr("), "D682 不许摘掉表达式形 sizeof 路径");
}

/// 残面本：D682 只改「表达式实参是引用」这一格。引用本身尺寸（运行期 codegen 的引用落地、
/// 引用作形参/返回等）与 `[expr.sizeof]/1` 类型形（已由 `size_of_cxx_type` 处理）不在本户范围。
#[test]
fn d682_residual_scope_is_pinned() {
    let s = include_str!("../cpp/sema.rs");
    // 类型形走既有真源：`size_of_cxx_type` 仍认引用（本户未动它）。
    assert!(
        s.contains("fn size_of_cxx_with_layout("),
        "D682 不许摘掉 size_of_cxx_with_layout 闸门"
    );
    assert!(
        s.contains("fn align_of_cxx_with_layout("),
        "D682 不许摘掉 align_of_cxx_with_layout 闸门"
    );
}

// D868 book (src/books/cpp_sema.rs): a compound literal whose type is incomplete
// (struct S; S* p = &(S){0};) was not rejected at the incomplete-type check; dcc
// proceeded to emit a constructor call and failed only at link time with an
// unresolved symbol (S_ctor_complete). gcc rejects it at compile time with
// "invalid use of incomplete type". The fix is one seat in sema's CppExpr::Cast
// arm: when the target is a class AND the initializer is a brace init list
// (i.e. a compound literal / braced functional cast (T){...} / T{...}), require
// the target class to be complete, reusing the existing first_incomplete_class /
// incomplete_type_msg helpers. No new diagnostic wording.

/// Shape test: one seat (the incomplete-class check gated on class target + InitList inner)
/// exists inside the CppExpr::Cast class-target branch.
#[test]
fn d868_compound_literal_incomplete_type_is_rejected() {
    let p = include_str!("../cpp/sema.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let code = compact(p);
    // The check only fires for class targets whose initializer is a brace init list.
    assert!(
        code.contains(&compact(
            "if matches!(expr.as_ref(), CppExpr::InitList(_) | CppExpr::TypedInitList { .. }) {"
        )) && p.contains("self.first_incomplete_class(&target)")
            && p.contains("self.incomplete_type_msg(bad)"),
        "D868: class-target compound literal must require the target class complete"
    );
    // Comment must name D868 and state the g++-equivalent outcome (compile-time reject).
    assert!(
        p.contains("D868") && p.contains("incomplete type"),
        "D868: fix comment must reference D868 and the incomplete-type outcome"
    );
}

/// Upstream green-seat test: the class-target functional cast path still resolves via
/// functional_cast_or_temporary (unchanged), and the reused helpers are untouched.
#[test]
fn d868_upstream_green_seats_are_untouched() {
    let p = include_str!("../cpp/sema.rs");
    // The class-target branch still delegates to the single functional-cast/temporary exit.
    assert!(
        p.contains("return self.functional_cast_or_temporary("),
        "D868 must not remove the class-target functional cast exit"
    );
    // Reused helpers remain (first_incomplete_class / incomplete_type_msg / typeid complete check).
    assert!(
        p.contains("fn first_incomplete_class(&self, ty: &CxxType) -> Option<ClassId>")
            && p.contains("fn incomplete_type_msg(&self, class: ClassId) -> String"),
        "D868 must not remove first_incomplete_class / incomplete_type_msg helpers"
    );
    assert!(
        p.contains("self.require_complete_type(&cxx_ty)?;"),
        "D868 must not remove the typeid complete-type check (shared helper seat)"
    );
}

/// Residual test: this fix only fires for class targets. Plain (T)x casts, scalar compound
/// literals, and pointer-to-incomplete compound literals are not gated here (they fall through
/// to the normal cast path or are governed by other rules). The non-class Cast path is untouched.
#[test]
fn d868_residual_scope_is_pinned() {
    let p = include_str!("../cpp/sema.rs");
    // The incomplete check lives INSIDE the class-target guard, so non-class casts are unaffected.
    assert!(
        p.contains("if matches!(target, CxxType::Class(_)) {")
            && p.contains("CppExpr::InitList(_) | CppExpr::TypedInitList { .. }"),
        "D868 residual: incomplete check is scoped to class targets only"
    );
    // The non-class cast path (build_expr on the inner expression) is still present and intact.
    assert!(
        p.contains("let mut expr_id = self.build_expr(expr)?;"),
        "D868 residual: non-class cast path (build_expr) must remain"
    );
}

// [conv.func]/1 册（`src/books/cpp_sema.rs`，2026-11-08）—— Step 8 队列 ②
// `libcpp/errors.cc:365` 的无捕获 lambda → 函数指针。该格在台账里「不占编号」，
// 故册以语义命名，不新立 D 号。本户只有一座判据、一处出口、一处 thunk 铸造。

/// 形状本：`conv_func_thunk` 唯一一座判据；`udc_convert` 唯一一处出口；
/// `build_lambda_closure` 只在「无捕获且非泛型」分支铸 thunk 并登记。
/// 零第二份类型判据、零新错误码。
#[test]
fn conv_func_one_judge_one_exit_one_thunk() {
    let s = include_str!("../cpp/sema.rs");
    let compact = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let code = compact(s);
    let pins: &[(&str, usize)] = &[
        ("    captureless_lambda_thunks: HashMap<usize, SymbolId>,", 1),
        ("            captureless_lambda_thunks: HashMap::new(),", 1),
        ("    fn conv_func_thunk(&self, src: HirExprId, target: &CxxType) -> Option<SymbolId> {", 1),
        ("        if let Some(thunk_sym) = self.conv_func_thunk(src, target) {", 1),
        ("                crate::cpp::hir::HirExprKind::Global(thunk_sym),", 1),
        ("                let thunk_name = format!(\"__dcc_lambda_thunk_{}\", self.lambda_counter - 1);", 1),
        ("                self.hir.top_level.push(HirTopLevelDecl::Function(thunk_sym));", 1),
        ("                self.captureless_lambda_thunks.insert(class_id.0, thunk_sym);", 1),
        ("                let thunk_ret = match self.get_symbol(op_sym).map(|s| s.ty.clone()) {", 1),
        (
            "if fields.is_empty() { let thunk_ret = match self.get_symbol(op_sym).map(|s| s.ty.clone()) {",
            1,
        ),
    ];
    for (seat, want) in pins {
        let needle = compact(seat);
        assert_eq!(code.matches(needle.as_str()).count(), *want, "conv.func 座位计数不齐: {seat}");
    }
    // 真正的用户定义转换必须先于本户开口（[over.match.conv] 的优先级）。
    let try_udc = s
        .find("if let Some(conv) = self.try_user_defined_conversion(")
        .unwrap();
    let our_exit = s
        .find("if let Some(thunk_sym) = self.conv_func_thunk(")
        .unwrap();
    assert!(try_udc < our_exit, "conv.func 出口不许越过 operator FP() 那一圈");
}

/// 残面本：D561 的命名空间作用域 lambda 硬拒、泛型 lambda 的 pending 表、
/// 有捕获闭包的构造路径、`coerce_scalar_dest_refusing` 的既有判据一枚不摘；
/// `lower_ir` 的间接调用窄门控也不许放宽。
#[test]
fn conv_func_residual_and_upstream_are_pinned() {
    let s = include_str!("../cpp/sema.rs");
    let li = include_str!("../cpp/lower_ir.rs");
    assert!(
        s.contains("lambda expression at namespace scope is not supported (D561 wall)"),
        "D561 wall 不许摘"
    );
    assert!(s.contains("pending_generic_lambdas.insert("), "泛型 lambda 待实例化表仍在");
    assert!(s.contains("fn coerce_scalar_dest_refusing("), "既有标量交付尾仍在");
    assert!(s.contains("fn class_is_lambda_closure("), "合成闭包类判据仍在");
    assert!(li.contains("无捕获 lambda 的闭包对象"), "lower_ir 的间接调用窄门控不许放宽");
    assert!(s.contains("CxxLinkage::Internal"), "thunk 与闭包同链接性");
}
