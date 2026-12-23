// 册 `codegen_x86_64`：xvalue 基址的成员访问与聚合值投递。
// 每段以 `D<编号>` 分节（测试函数名保留 `d<编号>_` 前缀）；D → 册索引见 `src/books/mod.rs`。
// 合并自原先的一 D 一文件，内容未改，只校正了 `include_str!` 的相对路径。

// D142 book (src/books/codegen_x86_64.rs): the member-access base that is an xvalue.
// Measured against real GCC 15.3.0 (`gcc -std=gnu23 -O0` for C,
// `g++ -std=c++17 -O0 -no-pie` + dcc `-c --cxx-native=on` for C++).
//
// `Inner f() { return mkw().m; }` (mkw returns an Outer by value) gave
// gcc `1 2 3` and dcc `1405610968 32766 3`: `gen_lvalue_addr`'s Member arm
// recursed into the base `mkw()`, which is NOT an lvalue, and returned
// false. The caller (the aggregate return path via
// `materialize_value_slot` -> `gen_aggregate_assign_to`) then fell into the
// generic catch-all that treats rax as the object/address, so the first
// eight bytes came back as a stack address. The d135 fixture explicitly
// listed this family as "gen_lvalue_addr 失手后通用回退把地址当数据".
//
// Fix: when the base is not an lvalue AND it is an aggregate, materialize
// the base object by value into a frame slot (`materialize_value_slot`,
// the same single source used by the return path, which already handles a
// Call's SysV rax:rdx delivery) and use that slot's address as the base.
// The field offset is still applied by the existing code below. Scalar
// bases still return false.
//
// Real GCC 15.3.0 cross-check: 12B `1 2 3`, 16B `1 2 3 4`, C++ native
// `1 2 3`, global/Deref/local bases `4 5 6` / `1 2 3` stay green, 8B `7 9`,
// second-level member `2`, assignment `1 2 3`, array member `3`, nested
// member with a tail field `1 2 3` — all SAME.
//
// Residual (honest ledger): the ORIGINAL ledger fixture
// (`Outer mkw(){ return Outer{{1,2,3}}; }`) still fails at link with
// `undefined reference to 'Outer_ctor_complete'` — that is the D141
// aggregate-temporary ctor-symbol household, not the xvalue delivery axis.
// A packed 3-byte member return (`gcc 4 5 6` / dcc `-103 114 86`) still
// belongs to the <=8B odd-size return axis. Both stay documented.

/// Shape test: the xvalue base gets one materialization seat, gated to
/// aggregate bases, before the existing field-offset arithmetic.
#[test]
fn d142_xvalue_base_is_materialized_only_for_aggregates() {
    let s = include_str!("../codegen/x86_64/mem/addr.rs");
    assert!(s.contains("**D142**"), "the seat keeps its provenance");
    assert!(
        s.contains("} else if !self.gen_lvalue_addr(expr, dst) {"),
        "the new path is the failure arm of the existing recursion"
    );
    assert!(
        s.contains(
            "if !Self::is_aggregate_shape(&base_ty) {\n                        return false;"
        ) && s.contains("let slot = self.materialize_value_slot(&base_ty, expr);")
            && s.contains("self.emit_lea_r13(dst, slot);"),
        "D142: aggregate bases only, materialize by value, then take the slot address"
    );
    assert!(
        s.matches("self.materialize_value_slot(&base_ty, expr);")
            .count()
            == 1,
        "D142: exactly one materialization seat"
    );
}

/// Shape test: green lvalue seats (arrow, Ident, Deref, Cast) and the
/// materialization single source itself are untouched.
#[test]
fn d142_existing_lvalue_seats_are_untouched() {
    let addr = include_str!("../codegen/x86_64/mem/addr.rs");
    let agg = include_str!("../codegen/x86_64/emit/expr/aggregate.rs");
    assert!(
        addr.contains("if *is_arrow {\n                    self.gen_expr(expr, dst);")
            && addr.contains(
                "Expr::Deref { e: inner, .. } => {\n                self.gen_expr(inner, dst);"
            )
            && addr.contains("Expr::Cast { e: inner, .. } => self.gen_lvalue_addr(inner, dst),"),
        "arrow / Deref / Cast arms stay as they were"
    );
    assert!(
        agg.contains("let slot = self.alloc_sret_slot(ty.size().max(16));")
            && agg.contains("self.gen_aggregate_assign_to("),
        "materialize_value_slot remains the gen_aggregate_assign_to special case"
    );
}

/// Shape test: the ledger records both the closure and the two residual
/// shapes honestly — no silent green.
#[test]
fn d142_ledger_residual_is_documented() {
    let ledger = include_str!("../../docs/reference/cpp_native_gcc_ledger_local.md");
    assert!(ledger.contains("- [x] 🟢 **D142**"), "D142 is closed against real GCC 15.3.0");
    assert!(
        ledger.contains("Outer_ctor_complete") && ledger.contains("-103 114 86"),
        "both residual shapes stay in the round's closing entry"
    );
    // D141 was closed by the next round (src/d141_books.rs).
    for id in ["D786", "D420", "D519", "D651"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger"
        );
    }
    let addr = include_str!("../codegen/x86_64/mem/addr.rs");
    assert!(!addr.contains("DBG_D142"), "no debug instrumentation may survive");
}

// Aggregate delivery book (src/books/codegen_x86_64.rs): three households closed in the
// same round as D789/D790, all measured against real GCC 15.3.0
// (`gcc -std=gnu23 -O0` vs dcc ET_EXEC).
//
// D148  `x = (0, g);` with `struct S12 { int a,b,c; }`: gcc `1 2 3`,
//       dcc `1 2 562555912`. The whole `Comma` fell through `got_src`'s
//       `_ => false` arm into the generic rax:rdx materializer, which only
//       carries the first 8 bytes; rdx was never loaded. Fix: peel the comma
//       shell at the head of `gen_aggregate_assign_to` — evaluate the lhs once
//       for its side effects, then deliver from the real rhs shape. The Cond
//       spelling was already green (`gen_expr_cond` materializes a temp and
//       `rvalue_is_buffer_addr` reports its address).
// D150  Top-level declaration initialization kept a second copy of the
//       "whole copy?" verdict (`size() > 8` plus a bare `CompoundLit` test)
//       that did NOT strip no-op casts. `struct Q4 v = (struct Q4)(struct Q4){7,9};`
//       now asks the same `agg_assign_is_whole_copy` as the nested-block path
//       in `stmt.rs`.
// D157  `struct P3 x = h.p;` (packed 3-byte member lvalue): the old `> 8`
//       threshold sent it to the fixed-width scalar store ladder (8-byte movq),
//       reading `41 51 64` instead of gcc's `4 5 6`. The storage-width axis of
//       `agg_store_is_whole_copy` already covers {3,5,6,7}.
//
// Green seats re-checked against real GCC: `1 2 3 / 1 2 3` (comma + cond),
// comma lhs evaluated exactly once (`bumps=2`), 8-byte comma source `7 9`,
// `4 5 6` and `12345 1234567` (P3/P5/P7), cast-wrapped compound literals on
// both the assignment (`7 9`) and top-level declaration (`7 9`) side, and the
// `12 345 6 9` control shape (S8/S12/S4/scalar).
//
// Residual (honest ledger): D141 (the `Outer_ctor_complete` link-time gap),
// D400 (aggregate `new S{...}` rejected), D786 (local stack-frame alignment),
// D420/D519/D651 and D532 are still red. D418 and D142 were closed by the
// following rounds (d418_books.rs / d142_books.rs); D473/D505 were closed by
// the fourteenth batch (their shapes never sat on this house's axis).

/// Shape test: the whole-copy arm must peel comma sources before classifying
/// delivery, and must not evaluate the discarded lhs twice.
#[test]
fn d148_whole_copy_arm_peels_comma_sources() {
    let s = include_str!("../codegen/x86_64/emit/expr/aggregate.rs");
    let code = s.split("\n#[cfg(test)]\nmod tests").next().unwrap_or("");
    assert!(
        code.contains("if let Expr::Comma { l, r: tail, .. } = Self::skip_noop_casts(r)"),
        "D148: peel the comma shell (after no-op casts) at the delivery seat"
    );
    assert!(
        code.contains("self.gen_expr(l, Self::EVAL_BASE);")
            && code.contains("return self.gen_aggregate_assign_to(dst, dst_ty, tail);"),
        "D148: evaluate the lhs once, then deliver from the real rhs"
    );
    assert!(
        code.matches("return self.gen_aggregate_assign_to(dst, dst_ty, tail);")
            .count()
            == 1,
        "D148: exactly one comma-peeling seat"
    );
}

/// Shape test: both declaration-initialization ends must ask the D136 single
/// source of truth; the top-level `size() > 8` copy is gone.
#[test]
fn d150_d157_both_decl_init_ends_use_the_one_whole_copy_verdict() {
    let top = include_str!("../codegen/x86_64/emit/functions.rs");
    let nested = include_str!("../codegen/x86_64/emit/stmt.rs");
    assert!(
        top.contains("if is_vec_init || Self::agg_assign_is_whole_copy(&v.ty, init) {"),
        "D150/D157: top-level decl init must ask agg_assign_is_whole_copy"
    );
    assert!(
        top.matches("Self::agg_assign_is_whole_copy(&v.ty, init)")
            .count()
            == 1,
        "D150/D157: exactly one verdict seat at the top level"
    );
    assert!(
        !top.contains("let is_agg = matches!(") && !top.contains("let needs_compound_copy"),
        "D150: the second `size() > 8` / bare-CompoundLit verdict must not return"
    );
    assert!(
        nested.contains("|| Self::agg_assign_is_whole_copy(&v.ty, init)"),
        "D136: the nested-block end stays on the same single source"
    );
}

/// Shape test: the already-green delivery arms stay in place; this round only
/// adds a comma peeling seat and removes the duplicated decl-init verdict.
#[test]
fn d148_green_delivery_arms_are_untouched() {
    let s = include_str!("../codegen/x86_64/emit/expr/aggregate.rs");
    let code = s.split("\n#[cfg(test)]\nmod tests").next().unwrap_or("");
    // 合并后这一臂多了「目标不是向量」的前置条件；判据仍看两枚关键键。
    assert!(
        code.contains("Expr::Cond { .. }") && code.contains("Self::rvalue_is_buffer_addr(r)"),
        "the aggregate-ternary temp-slot address arm must stay"
    );
    assert!(
        code.contains("Expr::Index { .. } | Expr::Member { .. } => self.gen_lvalue_addr(r, 6)"),
        "member/index lvalue sources must keep taking their real address"
    );
    assert!(
        code.contains(
            "Self::agg_store_is_whole_copy(ty)\n            || Self::value_is_whole_copy(ty)"
        ),
        "D136's three axes remain the only whole-copy dispatch"
    );
}

/// D155 形状本：实参交付轴的两处「按缓冲地址交付」判形都必须接回 D152 的
/// 剥壳真源。修前两处各写一份裸 `CompoundLit` 判据，`(struct S)(struct S){…}`
/// 这类 Cast 包住的小尺寸复合字面量因此被按标量存槽，wrapped 形读出指针字节。
#[test]
fn d155_argument_delivery_uses_the_cast_peeling_source() {
    let call = include_str!("../codegen/x86_64/abi/call.rs");
    let code = call
        .split("\n#[cfg(test)]\nmod tests")
        .next()
        .unwrap_or(call);
    assert_eq!(
        code.matches("Self::agg_retval_src_is_init_form(arg)")
            .count(),
        2,
        "D155: >8 轴与 ≤8 分块轴两处判形都要接回同一真源"
    );
    assert!(
        !code.contains("matches!(arg, Expr::CompoundLit { .. })"),
        "D155: 实参轴不许再留裸 CompoundLit 判形"
    );
}

/// Residual (honest ledger): the fixes are documented at both seats, and the
/// still-red households are named rather than silently closed.
#[test]
fn d148_residual_households_are_documented() {
    let agg = include_str!("../codegen/x86_64/emit/expr/aggregate.rs");
    let top = include_str!("../codegen/x86_64/emit/functions.rs");
    let ledger = include_str!("../../docs/reference/cpp_native_gcc_ledger_local.md");
    assert!(
        agg.contains("**D148**") && top.contains("**D150 / D157**"),
        "the fixes keep their provenance at the two seats"
    );
    assert!(
        !agg.contains("DBG_D148") && !top.contains("DBG_D157"),
        "no debug instrumentation may survive"
    );
    // D418 and D142 were closed by the following rounds (d418_books.rs /
    // d142_books.rs); keep this roster in step with the ledger instead of
    // freezing a stale red list.
    for id in ["D786", "D420", "D519", "D651"] {
        assert!(
            ledger.contains(&format!("- [ ] 🔴 **{id}**")),
            "{id} is still red in the ledger and must not be silently closed"
        );
    }
}
