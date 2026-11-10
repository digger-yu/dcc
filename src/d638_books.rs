// D638 book (src/d638_books.rs): block-scope `static` reference / dynamic-init guard.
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
    let s = include_str!("cpp/lower_ir.rs");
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
        s.contains("op: BinOp::EqEq,")
            && s.contains("Operand::Int(0),"),
        "D638: guard must be compared against 0 to decide whether to initialize"
    );
    assert!(
        s.contains("kind: InstKind::Store {")
            && s.contains("src: Operand::Int(1),"),
        "D638: guard must be marked done by storing 1 after initialization"
    );
}

/// Upstream green-seat test: the guard variable is still materialized as a distinct
/// zero-initialized i64 global (`__dcc_static_guard_<n>`) and addressed via AddrOf
/// (not SymAddr, which would load its content instead of its address).
#[test]
fn d638_guard_symbol_and_addressing_untouched() {
    let s = include_str!("cpp/lower_ir.rs");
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
    let s = include_str!("cpp/lower_ir.rs");
    let sema = include_str!("cpp/sema.rs");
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
    let sema = include_str!("cpp/sema.rs");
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
