# Phase 2-4 MIR Optimization & Benchmark Report (2026-12-24)

This report records the Phase 2-4 work in `docs/design/MIR_OPTIMIZATION_PLAN.md`:
frame/selection/conversion improvements, PGO hotness threshold propagation,
pipeline composition verification, and the benchmark / risk-mitigation pass.

## Environment & Build

- Host: x86_64 Linux, host `gcc` as reference
- `dcc`: `cargo build --release` at commit after Phase 2-4 changes
- Benchmarks use wall-clock / user time only: this host exposes no usable PMU
  (`perf stat -e cycles` reads zero), as noted by the benchmark script.

## Completed Work

### Remaining Phase 1 completion (2026-12-25)
- Task 1.2 `cross_dom_numbering()` is now a real implementation (was a
  placeholder): identical GP `Mov`/`Lea`/integer `Convert` across sibling
  blocks are hoisted to their nearest common dominator with a fresh vreg and
  candidates become `Mov`s; operands must be single-def and dominate the NCD;
  `DCC_MIR_CROSS_GVN=0` opt-out; unit tests added.
- Task 1.1 spill-cost hotness: per-vreg static hotness is aggregated to
  coalesced reps and multiplies `spill_score` (hot 1.5x protected, cold 0.6x
  spilled first); `DCC_MIR_RA_HOTNESS=0` opt-out; unit test added.
- Disasm snapshots updated after review: `bitfld-3`/`pr55750` (cross-path Lea
  hoisting + coloring) and `pr28982a` (RA hotness coloring/frame reorder).

### Task 2.1 - MIR LICM (`src/codegen/x86_64/mir/licm.rs`)
- Natural-loop detection (DFS backtracking active-stack), unique preheader
  requirement, header-dominates-body guard.
- Hoists pure, flag-free, non-trapping value computations from header/body
  blocks; defining block must dominate all uses (CHK idom + DFS intervals);
  fixed-point selection, topological preheader order.
- Address formation (`FrameAddr`/`Lea`/`AddrOf`/`StringAddr`) is excluded to
  avoid live-range inflation; `DCC_MIR_LICM=0` opt-out.

### Task 2.2 - Frame layout / shrink-wrapping (`src/codegen/x86_64/mir/frame.rs`)
- `tail_call`-marked `Call` no longer forces a block into the frame-needing
  set, so paths that only tail-call do not pin the prologue point.

### Task 2.3 - Instruction selection (`isel.rs`, `lower.rs`, `ir.rs`)
- GP integer `Select` (4/8-byte width, GP cond, GP/imm arms) lowers directly
  to branchless `Cmov` instead of a 3-block diamond CFG.
- Policy-preserving `MirInst::keep_diamond` marker keeps non-whitelisted
  conditional expressions on the branch shape.
- Disasm snapshot `va_arg_simple` updated: va_arg slot advancement becomes
  branchless (`cmovne`/`cmove`).

### Task 2.4 - Redundant conversion removal (`frame.rs`)
- Post-RA `eliminate_redundant_extensions` also removes identity in-place
  truncation/re-normalisation `Convert` instructions and cross-register
  truncations whose destination already holds the exact normalised fact.
- Fixed fact recording for truncating/equal-width converts to use
  `to.signed` (`movsx/movzx/movslq` vs `mov32`) instead of always zero-extension.

### Task 3.1 - PGO hotness threshold propagation
- `src/optimize/opt/forward.rs`: `pgo_hot_inline()` aligns inline relaxation
  with `PgoIntegrationContext::should_inline`: hot callee is relaxed; a hot
  caller relaxes non-cold callees only (cold callee is not inlined via the
  hot relaxation). Hot expression-position limit no longer drops below the
  normal expression limit; hot statement-position `BodySplice` limit is 2x
  (`INLINE_COST_LIMIT_HOT_STMT=400`).
- `src/optimize/loop_opt/licm.rs`: hot functions unroll constant-trip loops at
  `-O2` (max trip 16); cold functions cap at 2 at `-O3`.
- `src/session/driver/pipeline.rs`: profile weights are applied before
  IPA-SRA so `is_hot`/`is_cold` are visible to all subsequent passes.
- `DCC_PGO=0` disables all profile-driven inline/loop threshold boosts.

### Task 3.2 - Loop pipeline composition
- Added integration fixture `loop_pipeline_composition_matches_gcc` checking
  LICM + GVN + inline + RA composition at `-O0..-O3` against gcc.
- Added unit tests for hot O2 unrolling and hot/cold callee inline decisions.

### Task 4.1 / 4.2 - Benchmark & risk mitigation
- Full test gates: `cargo test --lib` 4252 passed, integration 1972 passed,
  disasm snapshots pass, G10 hashes unchanged, clippy clean.
- Risk toggles documented and verified: `DCC_PGO=0`, `DCC_MIR_LICM=0`,
  `DCC_MIR_CROSS_GVN=0`, `DCC_MIR_RA_HOTNESS=0`, `DCC_MIR_REDUNDANT_EXT=0`,
  `DCC_IFCONV=0` (legacy path), `DCC_OPT_SKIP=...`.

## Benchmark Results

### 1. Turing-machine benchmark (`scripts/perf/bench_vs_gcc.sh`)

Command:

```bash
RESULTS_DIR=/tmp/phase4-bench-run \
TM_DIR=/root/benchmark-claude-code-compiler/tm \
ROUNDS=3 REPEAT=2 COMPILE_ROUNDS=3 COMPILE_REPEAT=2 \
DCC=/root/dcc/target/release/dcc \
bash scripts/perf/bench_vs_gcc.sh
```

Runtime median (ms, lower is better; 2026-12-25 rerun):

| Config | Runtime median | text size (B) |
|---|---:|---:|
| dcc -O0 | 421.0 | 8700 |
| dcc -O1 | 401.0 | 8975 |
| dcc -O2 | 280.0 | 7886 |
| dcc -O3 | 449.0 | 9014 |
| gcc -O0 | 473.0 | 8539 |
| gcc -O1 | 198.0 | 7218 |
| gcc -O2 | 175.0 | 7306 |
| gcc -O3 | 188.0 | 7482 |

Compile median (ms, lower is better; 2026-12-25 rerun):

| Config | Compile median |
|---|---:|
| dcc -O0 | 35.0 |
| dcc -O1 | 53.0 |
| dcc -O2 | 119.0 |
| dcc -O3 | 131.0 |
| gcc -O0 | 52.0 |
| gcc -O1 | 100.0 |
| gcc -O2 | 141.0 |
| gcc -O3 | 155.0 |

Note: host clock/load varies strongly between sessions (the earlier run had
515/361 ms for dcc/gcc -O2 at a lower host frequency); compare ratios within
one run, not absolute milliseconds across runs.

Correctness: all 4 cases PASS with identical output to gcc (`bb3`, `bb4`,
`unary_add`, `bb5`).

Note: this 137-line turing-machine kernel shows dcc has room in runtime
(-O2 is 1.60x slower than gcc -O2 in this run) while compile time is 1.18x
faster at -O2; -O3 is static-code-size larger / slower on this small workload and is
kept as documented trade-off (not a regression from Phase 2-4, measured
before tuning).

### 2. PGO hot O2 unroll microbenchmark

C fixture (`/tmp/bench_pgo_hot.c`): two `noinline` functions with an
identical 8-trip loop, one marked `__attribute__((hot))`; 50M iterations.
Compiled with `/root/dcc/target/release/dcc -O2 -std=gnu11`, with and
without `DCC_PGO=0`:

| Mode | Median runtime | hot_loop insns | hot_loop branches |
|---|---:|---:|---:|
| hot unroll on (default) | 0.2164 s | 25 | 0 |
| `DCC_PGO=0` | 0.4033 s | 15 | 2 |

The hot function's constant-trip loop is fully unrolled (branchless body),
retaining ~identical results; the 0.22 s vs 0.40 s difference is a real
measured win of the PGO threshold propagation on this microbenchmark
(the earlier session showed 0.4416 s vs 0.6977 s; host frequency differs,
the ratio is ~1.8-1.9x both times).

### 3. PGO hot callee inline

Source `/tmp/pgo_hot_inline.c` compiled with `-O2 -S`:

- default (`DCC_PGO` unset): `use_hot` becomes `lea 3(%rdi), %eax; ret`
  (hot callee inlined), while `use_cold` keeps `mov $3, %rsi; jmp cold_callee`.
- `DCC_PGO=0`: `use_hot` reverts to `mov $3, %rsi; jmp hot_callee`, proving
  the mitigation switch isolates the PGO-boosted decision.

### 4. Branchless va_arg (Select -> Cmov) shape evidence

Snapshot diff `tests/disasm_snapshots_x86_64/va_arg_simple/expected.s`:
the loop's conditional `jne`/`je` slot-advance branches became
`cmovne`/`cmove`; full integration suite passes unchanged.

## Summary

Phase 2-4 completes all MIR optimization tasks and the PGO threshold
propagation/composition gates. All correctness gates pass; the benchmark
record gives a measured PGO hot-unroll win and a frozen gcc/dcc baseline on
the turing-machine workload for future tuning.
