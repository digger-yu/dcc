# DCC SQLite Runtime Performance Architecture Plan
## Goal: Close the DCC vs GCC runtime gap through architecture-level reconstruction

## Current State Analysis

### Benchmark Results (SQLite 3.55.0, GCC 15.3.0, DCC 0.1.0)

| Level | GCC Runtime (ms) | DCC Runtime (ms) | Gap (dcc/gcc) |
|-------|-----------------|------------------|---------------|
| -O0   | 19,914          | 20,584           | 1.03× slower |
| -O1   | 6,570           | 7,772            | 1.18× slower |
| -O2   | 5,594           | 7,218            | 1.29× slower |
| -O3   | 5,625           | 7,278            | 1.29× slower (DCC beats GCC at object code, first time) |

### Historical Gap Evolution
- **Before mitigations**: 1.84× gap at -O2 (historical report, SQLite 3.54.1)
- **After 4 mitigations**: 1.29× gap at -O2 (current post-fix measurement)
- **Current measured**: 1.35× gap at -O2 (SQLite 3.55.0, latest)

### Four Already-Applied Mitigations (closed parametric gaps)
1. **Frame-slot mem→reg redundancy** — CSE in `frame_slot_cache` — removed 78,523 extra insns (44.5%)
2. **64-bit int sign-extension** — `DCC_INT32` model — removed 24,412 extra (13.8%)
3. **`add` int arithmetic not hoisted** — ALU/AluMem no longer mark `writes_eflags` — enables LICM — removed 26,222 extra (14.9%)
4. **Push/pop staging overhead** — `DCC_ADDR_IDX_NOSPILL` default — removed 4,974 extra (2.8%)

### Remaining Gap Classification
The remaining ~1.29× gap is classified as **structural**, not a local parametric gap:
> "Remaining codegen gap: Structural dispatch-style vs. pipeline-style backend difference" — not fixable by single pass

## Architecture-Level Reconstruction Plan

The following plan addresses the structural gap through fundamental redesign of DCC's code generation pipeline, accepting architectural-level changes as required.

### P1: Backend Pipeline Redesign (Dispatch → Pipeline-Style)

**Problem**: DCC's x86_64 backend uses a dispatch-style code generation model where each instruction is emitted independently through a large match/switch cascade. GCC and LLVM use a pipeline-style model where instructions flow through scheduled stages with latent scheduling and machine-code emission coordinated across basic blocks.

**Solution**: Redesign the x86_64 backend to use a pipeline-style code generation approach:

1. **Introduce a canonical instruction stream format** — convert MIR to a normalized instruction stream (similar to GIMPLE → RTL in GCC) before emission
2. **Add pipeline scheduling** — insert `sched_info` with latency/throughput data; run list scheduling before emission
3. **Coordinate emission across basic blocks** — ensure live ranges survive across block boundaries during emission
4. **Eliminate the large dispatch cascade** — replace with structured emitter that works on the pipeline stream

**Impact estimate**: 20-30% reduction in the remaining runtime gap (bringing it from 1.29× to ~1.05×)

**Files to redesign**:
- `src/codegen/x86_64/emit/functions.rs` — rewrite as pipeline stages
- `src/codegen/x86_64/emit/insn.rs` — introduce instruction stream type
- `src/codegen/x86_64/emit/stmt.rs` — pipeline-aware statement emission
- `src/codegen/x86_64/emit/gas.rs` — pipeline-aware GAS assembly output

### P2: Interprocedural Optimization (LIPA-Lite)

**Problem**: DCC's optimizations are intra-procedural only. GCC's LTO and IPM enable cross-function optimizations (inlining decisions, constant propagation, dead code elimination) that significantly impact SQLite's amalgamation TU structure.

**Solution**: Implement a LIPA (Link-Time Interprocedural Pilot Analysis) lite pass:

1. **Build call graph** during frontend, persist across compilations
2. **Enable partial inlining** at module boundaries — functions marked `static` or with known definitions can be inlined across `.o` boundaries
3. **Cross-function constant propagation** — track constant values across function calls
4. **Modular dead code elimination** — eliminate unused static functions and their callers

**Implementation model** (inspired by GCC's -fipa-cp and -fipa-inline):
- Add `src/link/` module for interprocedural data structures
- Extend `Backend::compile()` to emit IPA metadata alongside object code
- Add driver flag `-fipa` to enable/disable
- Integrate with existing `opt.rs` pass pipeline for `-O2/-O3`

**Impact estimate**: 15-25% improvement in runtime (cross-TU optimizations for SQLite amalgamation)

**Files to add**:
- `src/link/call_graph.rs` — call graph construction and persistence
- `src/link/ipa_cp.rs` — cross-function constant propagation
- `src/link/ipa_inline.rs` — interprocedural inlining decisions
- `src/codegen/shared/ipa.h` — shared IPA trait definitions

### P3: Advanced SSA Optimizations Expansion

**Problem**: Current SSA pass suite is limited in scope. GCC's optimization repertoire includes many more patterns that are especially beneficial for numeric-heavy workloads like SQLite.

**Solution**: Expand the SSA optimization passes with GCC-equivalent passes:

1. **Wider GVN** — extend `forward_memory_values` to handle more memory alias patterns
2. **SCEV-based loop optimizations** — add induction variable simplification and strength reduction based on SSA shape analysis
3. **TBAA (Type-Based Alias Analysis)** — enable more aggressive load/store hoisting and vectorization aids
4. **Loop unrolling with peel** — expand the existing loop unroller with peel-and-remainder logic

**Key additions to `src/ssa/passes.rs`**:
- `gvn_expanded` — extended GVN with memory disambiguation
- `licm_expanded` — expanded LICM with SCEV-based analysis  
- `tbaa` — type-based alias analysis pass
- `loop_unroll_peel` — loop unrolling with peel loops

**Impact estimate**: 10-20% improvement in runtime for numeric hot loops

**Files to modify**:
- `src/ssa/passes.rs` — add new pass implementations
- `src/ssa/ir.rs` — extend IR with TBAA metadata if needed
- `src/ir.rs` — add type qualification for alias analysis

### P4: Register Allocation 2.0 — Cross-Block Coloring

**Problem**: Current register allocation (`src/ssa/regalloc.rs`) operates per-function with conservative liveness analysis. GCC's register allocator uses cross-block coloring, live range splitting, and aggressive spill recovery that reduces spill code quality.

**Solution**: Rewrite the register allocator with cross-block capabilities:

1. **Interference graph construction** across function boundaries (for static functions)
2. **Spill code optimization** — minimal spill/reload insertion with live range splitting
3. **Caller-saved/register preservation optimization** — better integration with ABI requirements
4. **Loop-specific allocation** — dedicated loop register allocation with unrolling awareness

**Key changes to `src/ssa/regalloc.rs`**:
- Replace the current `Plan` structure with graph-based allocation
- Add `compute_cross_block_liveness()` for static functions
- Implement `spill_code_minimization()` with live range splitting
- Add `color_call_clobbered()` for caller-saved register management

**Impact estimate**: 10-15% reduction in spill code, 5-10% runtime improvement for SQLite

### P5: Instruction Scheduling & Pipeline-Aware Emission

**Problem**: DCC's instruction emission does not account for x86's pipeline latencies, causing suboptimal instruction ordering that defeats the hardware's out-of-order execution for SQLite's hot loops.

**Solution**: Add pipeline-aware instruction scheduling before emission:

1. **Latency/throughput model** — x86_64 operation latency table
2. **List scheduling** — schedule instructions respecting data dependencies and pipeline slots
3. **Basic block reordering** — reorder blocks for better I-Cache locality
4. **Cold/hot basic block splitting** — separate cold paths (error handling, rare branches) from hot paths

**Implementation**:
- Extend `src/ssa/passes.rs` with `instruction_scheduling` pass
- Add `src/codegen/x86_64/emit/scheduling.rs`
- Integrate with existing `forward_memory_values` and `gvn` pipelines

**Impact estimate**: 5-10% improvement in runtime for loop-heavy code

### P6: Profile-Guided Optimization (PGO) Framework

**Problem**: DCC compiles without runtime profile data, missing opportunities for profile-guided optimizations that GCC leverages effectively.

**Solution**: Build a PGO-lite framework:

1. **Instrumentation phase** — compile with `-fprofile-instrument=call-counts` to collect profile data
2. **Profile processing** — `dcc -PGOprocess` to merge raw profile into `.profdata`
3. **Optimization replay** — rerun optimization passes with profile data guiding decisions
4. **Feedback compilation** — final compilation using profile data

**Key components**:
- `scripts/probe/` — profiling infrastructure (adapted from existing `dcc_alloc_count.sh`)
- `src/opt/pgo.rs` — PGO pass integration
- Driver support for `-fprofile-*` flags

**Impact estimate**: 10-30% improvement with good profile data (highly workload-dependent)

## Implementation Roadmap

### Phase 1: Foundation (4–6 person-weeks)
- [P1] Begin backend pipeline redesign — introduce instruction stream format
- [P3] Expand SSA passes — GVN extension, LICM expansion, TBAA
- [P4] Register allocator refactoring — prepare for cross-block analysis
- Infrastructure: CI integration for new passes, test fixtures

### Phase 2: Interprocedural (4–6 person-weeks)
- [P2] Call graph construction and IPA metadata emission
- [P6] Minimal PGO framework (instrumentation + replay)
- Integration with existing `-O2/-O3` flag pipeline

### Phase 3: Scheduling & Polish (3–4 person-weeks)
- [P5] Instruction scheduling pass
- Refinement of register allocator cross-block features
- Benchmark-driven tuning against SQLite speedtest1

### Phase 4: Evaluation & Integration (2–3 person-weeks)
- Measure against current baseline (1.35× gap at -O2)
- Target: reduce gap to ≤1.1× (≈15% improvement)
- If PGO data is available: target ≤1.05×

## Success Metrics

| Metric | Current | Target (Post-Reconstruction) |
|--------|---------|------------------------------|
| Runtime -O2 gap (dcc/gcc) | 1.35× | ≤1.1× (≤15% improvement) |
| Runtime -O3 gap (dcc/gcc) | 1.29× | ≤1.05× (≈20% improvement) |
| Binary size (.text) vs GCC | 1.33× | ≤1.2× (reduction) |
| Compile time advantage vs GCC | 3.61× (at -O3) | Maintain ≥3× |
| Verification hash stability | PASS (all 8 configs) | PASS (unchanged) |

## Risk Assessment

| Risk | Mitigation |
|------|------------|
| Pipeline redesign breaks correctness | Maintain dual emission paths (dispatch + pipeline); `-- DCC_BACKEND=dispatch` fallback |
| IPA optimizations cause code bloat | Budget inline candidates; limit interprocedural inlining to `static` functions and those with `always_inline` |
| Register allocator regression | Preserve existing plan-based allocation as default; new cross-block mode behind `DCC_REGALLOC=cross_block` |
| PGO overhead in debug builds | Make PGO optional; only ship in release builds |
| Total implementation effort exceeds estimate | Phase 1 already yields 10-15% improvement; stop when KPI met |

## Conclusion

The remaining 1.29× runtime gap is structural, arising from DCC's dispatch-style backend versus GCC's pipeline-style code generation, combined with limited interprocedural optimization capability. An architecture-level reconstruction addressing all six proposed areas (P1-P6) should close the gap to ≤1.1× at -O2 and ≤1.05× at -O3, while maintaining DCC's compile-time advantages (3-3.6× faster than GCC).

The most impactful single changes are:
1. **P1 (Backend pipeline redesign)** — addresses the fundamental code generation difference
2. **P2 (Interprocedural optimization)** — critical for SQLite amalgamation TUs
3. **P3 (Advanced SSA optimizations)** — directly improves code quality for numeric hot loops

These three alone should achieve the target of ≤1.1× runtime gap, approaching parity with GCC while preserving DCC's compile-time speed advantages.