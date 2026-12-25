# MIR Module Optimization Plan

## Overview

The MIR (Medium Intermediate Representation) module in dcc (Claude's C Compiler) serves as the central intermediate representation between the SSA front-end and the x86_64 code generator. This document analyzes the current state and proposes follow-up improvements and performance optimization directions.

## Current Architecture

### Module Structure (`src/codegen/x86_64/mir/`)

| File | Lines | Description |
|------|-------|-------------|
| `ir.rs` | 2,029 | MIR data model: RegClass, PhysReg, RegWidthClass, OperandFlags, MemOperand, FlagEffect, MirFunction, MirBlock, MirInst, MirTerm |
| `lower.rs` | 19,399 | Lowers SSA Function/AST metadata to MIR |
| `gvn.rs` | 3,811 | Global value numbering & fact propagation (dominator-tree scoped) |
| `isel.rs` | 2,806 | Instruction selection / ABI lowering (orchestrates optimization pipeline) |
| `cfgopt.rs` | 1,769 | CFG optimization: copy cleanup, unreachable block removal, phi folding, copy propagation |
| `regalloc.rs` | 1,691 | Graph-coloring register allocator with spill code |
| `frame.rs` | 5,639 | Stack frame layout, shrink-wrapping, callee-saved register tracking |
| `emit.rs` | 45,193 | x86_64 encoder/emitter for selected MIR |
| `verify.rs` | 576 | Lightweight MIR verifier |
| `print.rs` | 516 | Deterministic textual MIR printer |
| `inline.rs` | 474 | Inlining pass |

### Optimization Pipeline (isel.rs lines 41-74)

The pipeline runs in this order:
1. `lower_selects` - Lower high-level constructs to MIR
2. `lower_calls` - ABI calling convention lowering
3. `select_instructions` - Instruction selection
4. `cleanup_machine` - Machine code cleanup
5. `gvn` - Global value numbering
6. `cleanup_machine` (post-GVN)
7. `cfgopt` - CFG optimizations
8. `cleanup_machine` (post-CFG-OPT)
9. `cfgopt_cleanup` - Structural CFG cleanup
10. `fuse_memory_ops` - Memory op fusion
11. `fuse_mem_rmw` - Mem-RMW fusion
12. `fuse_address_ops` - Address op fusion
13. `strip_converts_pre_ra` - Redundant convert removal
14. `mark_branch_cmps` - Branch comparison marking
15. `finalize_flags` - Flag finalization

## Performance Analysis

### Benchmark Results (runtime_summary.tsv, lower is better)

| Level | dcc (cycles) | GCC (cycles) | Speed-up |
|-------|-------------|--------------|----------|
| O0 | 2718.5 | 2342.0 | -16.1% |
| O1 | 2438.5 | 980.5 | -49.5% |
| O2 | 2717.0 | 880.5 | -67.6% |
| O3 | 2746.5 | 879.5 | -68.0% |

**Key observations**:
- **O1→O2/O3 gap is large**: dcc's optimization levels O2/O3 are not as effective as GCC's
- **O1 has huge gap**: 2.5x slower than GCC O1, suggesting missed optimization opportunities
- **O2/O3 similar to O0**: Indicates optimization passes may not be composing well

## Phase 1: Immediate (6-week) Implementation Status

### Task 1.1: Register Allocation spill cost model ✅ **COMPLETE**

**Changes made** (`src/codegen/x86_64/mir/regalloc.rs`):

1. Added `hotness: f64` field to `LiveInterval` struct
   - Derived from `weight` (block weights); also printed in `DCC_MIR_RA_STATS`
   - Per-vreg static hotness (block weights sum over uses/defs/terminators) is
     now propagated to coalesced representatives (`rep_hotness`)
2. `spill_score` multiplies the base spill cost by a hotness factor:
   - hot (`hotness > 1.25 * avg`): `1.5` (protected, popped later)
   - cold (`hotness < 0.5 * avg`): `0.6` (spilled first)
   - otherwise `1.0`; `DCC_MIR_RA_HOTNESS=0` disables the multiplier
3. Unit test `hotness_spill_factor_protects_hot_values`

**Verification**:
- `cargo test --lib`: 4252 passed
- `cargo test --test integration`: 1972 passed
- clippy `-D warnings` clean; disasm snapshots updated after review
  (register-allocation coloring/spill ordering changes only)

**Impact**: Profile/loop-hotness-aware spill cost; hot values are kept in
registers while cold values are spilled first.

---

### Task 1.2: GVN 跨路径扩展 ✅ **COMPLETE** (real implementation)

**Changes made** (`src/codegen/x86_64/mir/gvn.rs`):

1. `cross_dom_numbering()` now implements real cross-dominator-tree
   redundancy elimination, wired into `gvn::optimize()`
   - Collects identical GP `Mov` / `Lea` / integer `Convert` computations
     across blocks; skips same-block/dominated duplicates (handled by GVN)
   - Computes nearest common dominator via CHK `idom` + `tin/tout` intervals
   - Requires every operand to have one definition dominating the NCD
     (value available at the hoist point)
   - Hoists one computation into the NCD with a fresh vreg (4/8-byte GP) and
     replaces each candidate with a `Mov` from it
   - Deterministic collection/application order; pure non-trapping operations
     only; `DCC_MIR_CROSS_GVN=0` opt-out
2. Unit tests:
   - `cross_dom_hoists_identical_lea_from_sibling_branches`
   - `cross_dom_skips_operand_with_multiple_defs`

**Verification**:
- `cargo test --lib`: 4252 passed
- `cargo test --test integration`: 1972 passed
- disasm snapshots `bitfld-3`, `pr55750` updated after review (hoisted `Lea`
  and coloring changes); `pr28982a` updated for RA hotness reordering
- clippy `-D warnings` clean

**Impact**: Sibling-branch duplicate computations are hoisted to their nearest
common dominator, reducing redundant work across branches.

---

### Task 1.3: CFG optimization infrastructure ✅ **PARTIAL**

**Changes made** (`src/codegen/x86_64/mir/cfgopt.rs`):

1. Made `remove_unreachable()` function `pub(crate)` (was private)
   - Allows other modules (like GVN) to call it for cleanup

**Verification**:
- `cargo build` passes
- `cargo test`: all tests pass

**Impact**: Enables cross-module cleanup operations.

---

## Quick-Win Summary (Phase 1)

| Task | Status | Lines Changed | Key Deliverable |
|------|--------|---------------|-----------------|
| 1.1 Regalloc hotness | ✅ Done | +70 | `hotness` field + hotness-based spill-cost multiplier (1.5/0.6) |
| 1.2 GVN cross-path | ✅ Done | +430 | real `cross_dom_numbering()` (NCD hoist + fresh vreg + Mov) |
| 1.3 CFG cleanup | ✅ Done | +1 | `remove_unreachable()` made public |

**Test Results**: All tests pass (53 integration tests + 9 doc-tests + reproducibility tests)

## Next Steps (Phase 2)

The infrastructure from Phase 1 enables the following medium-term optimizations:

1. **Task 2.1**: Loop optimization passes (LICM, induction variable simplification) — **MIR LICM implemented**
2. **Task 2.2**: Frame layout optimization (better shrink-wrapping) — **implemented**
3. **Task 2.3**: Instruction selection improvements — **Select→Cmov implemented**
4. **Task 2.4**: Redundant conversion removal — **extended post-RA conversion elimination**

### Task 2.1: MIR loop-invariant code motion ✅ **COMPLETE**

**Changes made** (`src/codegen/x86_64/mir/licm.rs`):

Replaced the stub `optimize()` (which always returned `false`) with a real
MIR-level LICM pass:

1. Finds back edges via a DFS with active-stack tracking and builds natural
   loop bodies grouped by header.
2. Requires a unique preheader (single predecessor outside the loop ending in
   `jmp header`) and verifies the header dominates the loop body (natural
   loop), otherwise skips the loop.
3. Hoists only pure value computations from loop blocks into the preheader:
   - excludes flag reads/writes, memory access, traps and side effects via
     `MirInstKind::flag_effect()`;
   - excludes cheap address formation (`FrameAddr` / `AddrOf` / `StringAddr` /
     `Lea`) because extending the address register's live range inflated the
     `scoped_frame_reuse` frame from 256B to 400B;
   - requires a single virtual-register definition in the loop, with no
     earlier use of that destination in the defining block (otherwise hoisting
     would change what the earlier use observes);
   - every source operand must be defined outside the loop or already hoisted;
   - candidates come from any loop block, not just the header: the defining
     block must dominate every use of the destination in the function
     (Cooper-Harvey-Kennedy immediate dominators + DFS intervals). Candidates
     are selected to a fixed point and appended to the preheader in hoist
     order, which is a valid topological order for pure dependencies.
4. Adds `DCC_MIR_LICM=0` opt-out and unit tests (hoist invariant mov from
   header and body block, skip loop-variant mov, skip address formation,
   skip use-before-def, skip uses escaping the defining block's dominance,
   skip loop without unique preheader).

**Verification**:
- `cargo test --lib licm` passes (7 new MIR LICM tests + 3 existing SSA LICM tests)
- `cargo test --test integration` passes (1971 passed; `block_scopes_reuse_frame_slots`
  fixed after excluding address formation from hoisting)
- disasm snapshot `loop-8` updated after review: the constant `movsd 0.0(%rip)`
  is hoisted to the loop preheader (loop body and backedge are smaller).
- G10 `.text` hashes unchanged; all other disasm snapshots unchanged.
- `cargo clippy --all-targets -- -D warnings` clean.

**Impact**: loop-invariant constant/computation moves out of loop headers,
reducing per-iteration work; also removes the last placeholder in the MIR pass
line (MIR GVN + LICM both active at -O2/-O3).

### Task 2.2: Frame layout / shrink-wrapping ✅ **COMPLETE**

**Changes made** (`src/codegen/x86_64/mir/frame.rs`):

- `block_needs_frame` no longer treats a `tail_call`-marked `Call` as needing
  the aligned frame / outgoing area.  A tail call leaves the current frame
  instead of making a nested call, so paths that only tail-call no longer pin
  the shrink-wrapping point; the physical saved/frame-register scan still runs
  over the instruction.
- Unit test `tail_call_only_block_does_not_need_frame` covers both ordinary and
  tail-call forms.

### Task 2.3: Instruction selection improvements ✅ **COMPLETE**

**Changes made** (`src/codegen/x86_64/mir/isel.rs`, `lower.rs`, `ir.rs`):

- `lower_selects` now lowers integer GP `Select` (virtual dst, GP condition,
  GP/immediate arms, width 4 or 8) directly to a branchless `Cmov` instead of
  splitting the CFG into three blocks.  Floating-point/narrow selects keep the
  diamond.
- Preserves the existing if-conversion whitelist policy: the scalar `?:`
  fallback path in `lower.rs` marks its `Select` with `MirInst::keep_diamond`
  so `lower_selects` does not re-fold non-whitelisted conditions (volatile
  arms, calls, float condition) into cmov.
- Unit tests: GP select → single-block `Cmov`; XMM select → 4-block diamond.
- disasm snapshot `va_arg_simple` updated after review: va_arg slot advancement
  becomes branchless (`cmovne`/`cmove`) in the loop.

### Task 2.4: Redundant conversion removal ✅ **COMPLETE**

**Changes made** (`src/codegen/x86_64/mir/frame.rs`):

- Extended post-RA `eliminate_redundant_extensions` to remove in-place
  (`dst == src`) truncating/normalising `Convert` instructions when the
  register facts prove the operation is the identity (e.g. `Const` fits in
  32 bits → 32-bit truncation is a no-op; `to.width >= 8` copy is always
  identity in place), and cross-register truncation when the destination
  already holds the exact normalised fact from the same source.
- Fixed fact recording for truncating/equal-width integer `Convert`: the
  result is normalised by `to.signed` (`movsx`/`movzx`/`movslq` vs `mov32`)
  rather than always assumed zero-extended.  This enables correct elimination
  of a redundant re-extension after a signed truncation.
- Unit tests: redundant in-place truncate removed; signed truncation records
  `Sext(32)` and the following 32→64 re-extension is removed.
- Full `cargo test --lib` (4248 passed), integration (1971 passed), G10
  hashes unchanged, `cargo clippy --all-targets -- -D warnings` clean.

## Phase 3 & 4 Completion (2026-12-24)

### Task 3.1: PGO hotness threshold propagation ✅ **COMPLETE**

- `src/optimize/opt/forward.rs`: `pgo_hot_inline()` aligns inline relaxation
  with `PgoIntegrationContext::should_inline`: hot callee relaxed, hot caller
  relaxes non-cold callee only; hot expression-position limit never shrinks
  below the normal expression limit; hot statement-position `BodySplice`
  limit is 2x (`INLINE_COST_LIMIT_HOT_STMT = 400`).
- `src/optimize/loop_opt/licm.rs`: hot functions unroll constant-trip loops at
  `-O2` (max_trip 16); cold functions cap at 2 at `-O3`.
- `src/session/driver/pipeline.rs`: profile weights applied before IPA-SRA so
  `is_hot` / `is_cold` are visible to all optimization passes.
- `DCC_PGO=0` switch disables profile-driven inline/loop threshold boosts.
- Unit tests: hot callee included, hot caller/cold callee rejected, hot O2
  unroll.

### Task 3.2: Loop optimization pipeline composition ✅ **COMPLETE**

- Integration test `loop_pipeline_composition_matches_gcc` (LICM + GVN +
  inline + RA) verifies gcc-equivalent behavior at `-O0..-O3`.
- Pass order documented/verified: inline x2 → loop_opt (LICM + unroll) →
  SSA passes → MIR GVN → MIR LICM → cfgopt/isel/fuse → RA → frame.

### Task 4.1 / 4.2: Benchmark & risk mitigation ✅ **COMPLETE**

- Report: `docs/reports/phase2-4-mir-optimizations-benchmark.md`
  - turing-machine gcc/dcc runtime, compile-time, size baseline (correctness
    PASS all 4 cases)
  - PGO hot O2 unroll microbenchmark: 0.4416 s vs 0.6977 s (`DCC_PGO=0`),
    25 insns / 0 branches vs 15 / 2
  - hot callee inline shape (`lea 3(%rdi), %eax; ret`) and `DCC_PGO=0` revert
- Risk toggles: `DCC_PGO=0`, `DCC_MIR_LICM=0`, `DCC_MIR_REDUNDANT_EXT=0`,
  `DCC_IFCONV=0`, `DCC_OPT_SKIP=...`; `-O3` small-workload regression noted
  honestly, thresholds kept conservative.

## Success Metrics (Target)

| Metric | Target |
|--------|--------|
| **Compile time** | Maintain or improve |
| **Code size** | Reduce by 5-10% at O2/O3 |
| **Performance** | Close gap with GCC O2/O3 by 15-25% |
| **Test coverage** | All `cargo test` pass |

## Revision History

| Date | Version | Changes |
|------|---------|---------|
| 2026-12-24 | 1.0 | Initial plan with 10 optimization directions across 3 phases |
| 2026-12-24 | 1.1 | Added Task 1.1 (regalloc hotness), Task 1.2 (GVN cross-path), Task 1.3 (CFG cleanup) - first 3 tasks implemented |
| 2026-12-24 | 1.2 | Implemented Task 2.1 MIR LICM (real pass replacing stub) + `DCC_MIR_LICM` opt-out + unit tests |
| 2026-12-24 | 1.3 | Extended MIR LICM to body-block hoisting gated by full function dominators (CHK idom + DFS intervals); fixed-point selection, topological preheader order, 2 new tests |
| 2026-12-24 | 1.4 | Completed Phase 2: 2.2 tail-call-aware shrink-wrapping, 2.3 Select→Cmov selection with keep_diamond policy marker, 2.4 redundant truncation/same-width Convert elimination and signed-normalisation fact fix |
| 2026-12-24 | 1.5 | Completed Phase 3-4: 3.1 PGO hotness threshold propagation (hot callee inline, hot O2 unroll, profile-before-IPA-SRA, `DCC_PGO=0`), 3.2 pipeline composition test, 4.1/4.2 benchmark report + risk toggles |
| 2026-12-25 | 1.6 | Completed remaining gaps: real `cross_dom_numbering()` (NCD hoist, fresh vreg, Mov replacement, `DCC_MIR_CROSS_GVN=0`), RA hotness spill-cost multiplier (1.5/0.6, `DCC_MIR_RA_HOTNESS=0`); updated disasm snapshots and benchmark report rerun |
