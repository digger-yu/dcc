// Aggregate delivery book (src/d148_books.rs): three households closed in the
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
    let s = include_str!("codegen/x86_64/emit/expr/aggregate.rs");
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
    let top = include_str!("codegen/x86_64/emit/functions.rs");
    let nested = include_str!("codegen/x86_64/emit/stmt.rs");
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
    let s = include_str!("codegen/x86_64/emit/expr/aggregate.rs");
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
    let call = include_str!("codegen/x86_64/abi/call.rs");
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
    let agg = include_str!("codegen/x86_64/emit/expr/aggregate.rs");
    let top = include_str!("codegen/x86_64/emit/functions.rs");
    let ledger = include_str!("../docs/cpp_native_gcc_ledger_local.md");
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
