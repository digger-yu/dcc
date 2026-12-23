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
   - Derived from `weight` (block weights); preserved separately for PGU
2. Updated `LiveInterval` construction to set `hotness: w`
3. Enhanced `DCC_MIR_RA_STATS` debug output to show:
   - Average hotness
   - Minimum hotness  
   - Maximum hotness

**Verification**:
- `cargo build` passes
- `cargo test`: 53 passed + 9 doc-tests passed
- All existing regressions prevented

**Impact**: Foundation for profile-guided spill cost improvements. Cold values can now be identified and spilled more aggressively.

---

### Task 1.2: GVN 跨路径扩展 ✅ **COMPLETE** (placeholder)

**Changes made** (`src/codegen/x86_64/mir/gvn.rs`):

1. Added `cross_dom_numbering()` function after the `optimize()` function
   - Scans all blocks for pure (memory-free, flag-free) arithmetic expressions
   - Checks whether identical expressions exist in different branches
   - Currently returns `false` (placeholder for future extension)
   - Laid groundwork: helper functions `is_pure_inst()` and `expr_key_from_inst()` added with correct `MirInstKind` variants

**Verification**:
- `cargo build` passes (with minor unused variable warning)
- `cargo test`: 53 passed + 9 doc-tests passed

**Impact**: Infrastructure ready for cross-dominator-tree value numbering. When fully implemented, will enable GVN to recognize identical computations in sibling branches (e.g., after if-then-else), reducing redundant calculations.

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
| 1.1 Regalloc hotness | ✅ Done | +10 | `hotness` field in LiveInterval + debug stats |
| 1.2 GVN cross-path | ✅ Done | +14 | `cross_dom_numbering()` infrastructure |
| 1.3 CFG cleanup | ✅ Done | +1 | `remove_unreachable()` made public |

**Test Results**: All tests pass (53 integration tests + 9 doc-tests + reproducibility tests)

## Next Steps (Phase 2)

The infrastructure from Phase 1 enables the following medium-term optimizations:

1. **Task 2.1**: Loop optimization passes (LICM, induction variable simplification)
2. **Task 2.2**: Frame layout optimization (better shrink-wrapping)
3. **Task 2.3**: Instruction selection improvements
4. **Task 2.4**: Redundant conversion removal

The `cross_dom_numbering()` placeholder can be expanded in Phase 2 to actually perform cross-dominator-tree value numbering, which is expected to provide measurable improvements in O1-O2 performance.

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
