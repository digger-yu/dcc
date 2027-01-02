# SQLite Performance: DCC vs GCC Comparison

## Executive Summary

This document keeps two **separate, internally consistent** measurement sets:

1. **Historical verified report** (`docs/reports/dcc-sqlite-build-verify-report.md`):
   SQLite 3.54.1, GCC 13.3.0, earlier DCC baseline. Measured **before** the
   four performance-gap mitigations. DCC compiled **1.22×–2.36× faster** than
   GCC; runtime was **1.31×–1.88× slower** (1.84× at `-O2`).
2. **Current SQLite 3.55.0 benchmark** (this repository, this machine):
   SQLite 3.55.0, GCC 15.3.0, current DCC with the compatibility fixes and
   previous optimizations. DCC compiled **1.36×–3.61× faster** than GCC;
   runtime was **1.03×–1.29× slower** (1.29× at `-O2`), with all eight
   configurations producing the same `speedtest1 --verify` hash.

The two sets use different SQLite, GCC, and DCC versions and must not be
subtracted as if they were a controlled before/after experiment. In
particular, the report's 1.84× at `-O2` is a **pre-optimization report value**,
not a post-optimization expectation. The 3.55.0 table is the current
post-fix measurement.

## Data Set A — Historical Verified Report (SQLite 3.54.1, GCC 13.3.0, 8 cores)

Source: `docs/reports/dcc-sqlite-build-verify-report.md`.

### Compile Times (ms, report p.99)

| Level | gcc ms | dcc ms | dcc/gcc | Speedup (gcc/dcc) |
|---|---:|---:|---:|---:|
| -O0 | 3,477 | 2,841 | 0.82× | **1.22× faster** |
| -O1 | 10,274 | 6,457 | 0.63× | **1.59× faster** |
| -O2 | 21,472 | 11,976 | 0.56× | **1.79× faster** |
| -O3 | 28,346 | 12,020 | 0.42× | **2.36× faster** |

### Runtime (speedtest1, ms, report p.46–51)

| Level | gcc ms | dcc ms | dcc/gcc |
|---|---:|---:|---:|
| -O0 | 8,346 | 10,942 | **1.31×** (dcc slower) |
| -O1 | 4,774 | 7,926 | **1.66×** (dcc slower) |
| -O2 | 4,123 | 7,585 | **1.84×** (dcc slower) |
| -O3 | 4,051 | 7,627 | **1.88×** (dcc slower) |

### Instruction Counts (report p.157–187)

- Dynamic instructions (`callgrind`, `-O2`):
  - gcc: 16,712,131,052
  - dcc: 40,412,365,309 (−7.64% vs. that report's dcc baseline)
- Static instructions (`sqlite3.o`, `-O2`):
  - gcc: 218,879
  - dcc: 384,955 (−17,880 / −4.44% vs. that report's dcc baseline)

### Root-Cause Status from the Report Analysis

| Root cause | Gap identified in report | Mitigation in codegen | Status |
|---|---:|---|---|
| Frame-slot mem→reg redundancy | 78,523 extra insns (44.5%) | Frame-slot CSE (`frame_slot_cache` in `emit_load_mem_typed_at_disp()`) | **Mitigated** (within-function register reuse) |
| 64-bit int sign-extension | 24,412 extra (13.8%) | Default `DCC_INT32` model | **Mitigated** (only narrow-consumption points insert `movsxd`) |
| `add` int arithmetic not hoisted | 26,222 extra (14.9%) | `Alu`/`AluMem`/`MemAlu` no longer mark `writes_eflags`, enabling LICM | **Mitigated** |
| Push/pop staging overhead | 4,974 extra (2.8%) | `DCC_ADDR_IDX_NOSPILL` default | **Mitigated** |
| Remaining codegen gap | 1.84× at `-O2` (report baseline) | Structural dispatch-style vs. pipeline-style backend difference | **Not a local parametric gap** |

The report's 1.84× runtime figure predates these mitigations. The four
targeted items are concrete code-generation improvements; the remaining
runtime gap is treated as structural rather than a single fixable pass.

## Data Set B — SQLite 3.55.0 Benchmark (Current DCC, GCC 15.3.0, 8 cores)

### Environment and Method

- Date: 2026-12-30 (UTC)
- SQLite source: `/root/sqlite-src-3550000` — SQLite **3.55.0**
  (`sqlite3.c` 276,609 lines; `shell.c` 42,090 lines)
- Host compiler: `gcc (GCC) 15.3.0`; host `nproc = 8`
- DCC: `0.1.0`, source base `6aa91298` plus the two SQLite 3.55.0
  compatibility fixes described below; release binary
  `sha256=a6da38bd3b9c7880f73e978ffdd693284a2be0de9f0759308ecd3876c8f907be`
- Compile phase: `gcc|dcc -O0..-O3 -o <bin> sqlite3.c shell.c -lpthread -ldl -lm`
  (3 interleaved rounds per configuration; no `-Wno-*` compatibility flags)
- Runtime phase: upstream `test/speedtest1.c` built with
  `-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1`,
  run as `--verify --testset main,cte,orm,fp --memdb :memory:`
  (5 interleaved rounds per configuration; median reported)
- CPU pinning: none (`PIN_CPU=none`); host load variation is included in
  min/max columns

### Compile Times (median ms; 3 rounds)

| Level | gcc median | dcc median | dcc/gcc | Speedup (gcc/dcc) | dcc peak RSS |
|---|---:|---:|---:|---:|---:|
| -O0 | 5,238 | 3,849 | 0.73× | **1.36× faster** | 333 MB |
| -O1 | 16,026 | 9,771 | 0.61× | **1.64× faster** | 504 MB |
| -O2 | 35,755 | 13,136 | 0.37× | **2.72× faster** | 541 MB |
| -O3 | 48,247 | 13,351 | 0.28× | **3.61× faster** | 548 MB |

DCC's compile-time advantage widens with optimization level, matching the
trend in the historical report. DCC's peak compilation RSS is higher than
GCC's (roughly 333–548 MB vs. 298–365 MB).

### Runtime `speedtest1` (median ms; 5 rounds)

| Level | gcc median | dcc median | dcc/gcc | dcc slowdown |
|---|---:|---:|---:|---:|
| -O0 | 19,914 | 20,584 | **1.03×** | +3.4% |
| -O1 | 6,570 | 7,772 | **1.18×** | +18.3% |
| -O2 | 5,594 | 7,218 | **1.29×** | +29.0% |
| -O3 | 5,625 | 7,278 | **1.29×** | +29.4% |

Raw min/max ranges (ms):

| Level | gcc min–max | dcc min–max |
|---|---|---|
| -O0 | 19,171–20,682 | 19,641–21,655 |
| -O1 | 6,319–6,660 | 7,608–8,313 |
| -O2 | 5,380–6,263 | 7,095–7,642 |
| -O3 | 5,445–5,892 | 6,950–7,613 |

### Correctness

All eight configurations (`gcc`/`dcc` × `-O0..-O3`) report the identical
Verification Hash:

```
65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39
```

Result: **PASS**.

## SQLite 3.55.0 Compatibility Fixes

Compiling SQLite 3.55.0 initially failed in the DCC pipeline for two
compiler bugs (not missing SQLite APIs):

1. **C23 `va_start` builtin alias (`__builtin_c23_va_start`)**
   - Under the default `gnu23` standard, GCC 15's `<stdarg.h>` defines
     `va_start(...)` as `__builtin_c23_va_start(__VA_ARGS__)`.
   - The legacy x86_64 emitter already supported this spelling, but the MIR
     verifier's `mir_builtin_supported()` only accepted `__builtin_va_start`,
     so every variadic function in `sqlite3.c`/`shell.c` was rejected with
     `E0323 ... reason: underscore-call`.
   - Fix: treat `__builtin_c23_va_start` as an alias of
     `__builtin_va_start` in MIR lowering, the MIR builtin allowlist, the
     inline-splice blocking list, the legacy x86_64 frame setup, and the
     arm/aarch64/riscv64/x86_16 emitters. On the SysV x86_64 ABI the optional
     second argument is unused, so the single-argument C23 form lowers to the
     same `va_list` initialization.

2. **Implicit scalar→`_Bool` argument conversion (`E1205`)**
   - C23 glibc `<assert.h>` validates single-expression `assert(...)` via
     `sizeof(__assert_single_arg(__VA_ARGS__))`, where
     `extern _Bool __assert_single_arg(_Bool);`.
   - Passing a pointer, e.g. `assert(g.pStmt)` in `speedtest1.c`, triggered
     `E1205 ... makes integer from pointer without a cast` because the call
     argument checker did not apply the C scalar-to-`_Bool` conversion rule.
   - Fix: in `d1024_ask_arg_types()` (`src/frontend/parser/expr_diags.rs`), accept
     any scalar actual argument (including pointers) when the parameter type
     is `_Bool`, matching C11 6.3.1.2p2 and GCC.

With both fixes, `make bench-sqlite SQLITE_DIR=/root/sqlite-src-3550000`
builds all 8 configurations and all `speedtest1` binaries, and the full
benchmark completes with matching verification hashes.

## Conclusion

- **Compile time**: DCC is consistently faster than GCC across every
  optimization level in both measurement sets. Current SQLite 3.55.0 result:
  1.36× (`-O0`) to 3.61× (`-O3`) faster; `-O2` is 2.72× faster.
- **Runtime**: DCC remains slower than GCC at `-O1..-O3` on this benchmark;
  on SQLite 3.55.0 / GCC 15.3.0 the gap narrows to 1.18×–1.29× (1.29× at
  `-O2`), and `-O0` is nearly at parity (1.03×). The historical report's
  1.84× `-O2` gap was measured on older versions and before the four codegen
  mitigations; the two sets are reported separately rather than conflated.
- **Correctness**: SQLite 3.55.0 `speedtest1 --verify` hashes match across all
  compilers and optimization levels, confirming the newly supported C23
  variadic and `_Bool` conversions generate correct code.
