# GCC 15.3.0 verification

Date: 2026-11-29. Scope: dcc-built `xgcc` driver and all 35 C-frontend objects.
This is not a complete dcc-built GCC executable.

## Status

| Item | Result |
|---|---|
| Tree | `phase-c-11-16`, HEAD `c767ef56` plus uncommitted changes; no commit created |
| Final dcc | release, SHA-256 `6271ae09c00e3200b5bac2593aedd5ae8a75110471b6193a114879f6a27f74e5` |
| Driver | 55/55 TUs compiled by dcc; linked by `ld`; 0 unresolved symbols |
| Driver run | `xgcc --version` exits 0 and prints `xgcc (GCC) 15.3.0` |
| C frontend | 35/35 TUs compiled by dcc |
| Full gate | 5,881 passed / 0 failed / 8 ignored across 14 targets |
| Fixtures | 1,308 candidates checked; gate selftest 5/5 |

The driver executable exists. The C frontend objects exist, but `cc1` and
`cc1plus` have not been linked or run.

## Reproduce

```sh
cd /root/dcc
export PATH=/root/.cargo/bin:$PATH
export LC_ALL=C

cargo build --release -j2
make test

JOBS=6 OUT=/root/gcc-15.3.0/build-dcc-only \
  bash scripts/build_gcc_with_dcc.sh

.work_tmp/cc1_frontend/run_guarded.sh c-family/c-common.cc 5400
.work_tmp/cc1_frontend/run_guarded.sh c/gimple-parser.cc 5400
```

The frontend runner uses a transient cgroup v2 scope: `MemoryHigh=10G`,
`MemoryMax=12G`, `MemorySwapMax=2G`, `TasksMax=64`, and a 5,400 s timeout.

## Driver

Build directory: `/root/gcc-15.3.0/build-dcc-only`.

| Check | Result |
|---|---|
| Per-TU status | 55/55 `rc=0`; no `error` or `panic` lines |
| Producer check | no GCC `.comment` producer string |
| Link | `ld -z muldefs --warn-unresolved-symbols`; 0 unresolved symbols |
| Binary | ELF64 x86-64 executable, 7,351,376 B |
| Sections | `.text` 5,507,489 B; `.data` 676,360 B; `.bss` 20,688 B |

Runtime checks used the host frontend through `-B`; only the driver was built
by dcc:

```text
$ ./xgcc --version
xgcc (GCC) 15.3.0
rc=0

$ ./xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello && ./hello
hello from dcc-built gcc: 42
rc=0

$ ./xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc && ./calc
fib(10)=55 min=-8 max=99
rc=0
```

The `calc` output matches host GCC.

## C frontend

Build directory: `/root/gcc-15.3.0/build-dcc-cc1`.

| TU | Run dcc SHA-256 | Time | Object | Object SHA-256 |
|---|---|---:|---:|---|
| `c-family/c-common.cc` | `b5e528992eeff57a1c93b61d52cd8925c78b0cf9ee38e7bf625573e02e8cfb7a` | 2,978 s | 3,389,888 B | `ddd193d5dbe79d1d59103fcfc52c3016efa3d4168e571fbbf3407ee7a9b0c0ed` |
| `c/gimple-parser.cc` | `f44a3240b7a3da1a8251b98686a8b8d95ee6d456100f351269c4b6fd37375be6` | 1,392 s | 300,752 B | `3d6399eedaf85c9d0123a2aa6ce84e1b5f2fba6afd99f83b8fde8c86d74ae873` |

Both objects are ELF64 x86-64 relocatable files. Both logs contain no error or
panic output. Text-symbol counts (`T` / `t` / `W`) are 126 / 216 / 722 for
`c-common` and 12 / 188 / 189 for `gimple-parser`.

| TU | cgroup peak | RSS peak | Swap | high/max/oom/oom_kill |
|---|---:|---:|---:|---:|
| `c-common` | 1,553,825,792 B | 1,503,964 kB | 0 | 0/0/0/0 |
| `gimple-parser` | 1,312,866,304 B | 1,269,680 kB | 0 | 0/0/0/0 |

The host boot ID was unchanged in both runs.

Records:

- `/root/gcc-15.3.0/build-dcc-cc1/tu_results.tsv`
- `/root/gcc-15.3.0/build-dcc-cc1/log/c-family_c-common.20261128T025458Z.status`
- `/root/gcc-15.3.0/build-dcc-cc1/log/c_gimple-parser.20261129T062804Z.status`

## Main fixes

| Area | Result |
|---|---|
| Templates | indexed lookup, dependent argument guards, full specializations, canonical class-template constant evaluation |
| C++ semantics | overload viability and ranking, access control, contextual bool, `is_standard_layout` |
| Lowering | wide-int operators and conversions, qualified member assignment, link-time static initializers |
| Resources | incremental Program assembly, 256-node inline cap, flat CFG rebuild above 2,048 blocks |
| Diagnostics | temporary per-instance and per-function tracing removed; phase and memory timing retained |

Focused regressions cover wide-int operators, complex-expression addresses,
full function-template specializations, `is_standard_layout`, aliases, static
initializers, and SSA reconstruction.

## Test gate

```sh
PATH=/root/.cargo/bin:$PATH LC_ALL=C make test
```

| Target | Passed | Failed | Ignored |
|---|---:|---:|---:|
| Library | 3,936 | 0 | 2 |
| Integration | 1,822 | 0 | 6 |
| ABI | 9 | 0 | 0 |
| Other 11 targets | 114 | 0 | 0 |
| **Total** | **5,881** | **0** | **8** |

Fixture integrity: `scanned=151`, `fixtures=1308`, all checks passed.
Fixture-gate selftest: 5/5.

## Limits

- Driver C-program checks use host `cc1`, `as`, and `collect2` via `-B`.
- C frontend objects are compiled, but no dcc-built `cc1` executable is linked.
- `cc1plus` is not built.
- The C++ runtime is a surrogate; it is not the libstdc++ ABI.
- `-z muldefs` is permissive and does not diagnose ODR violations.
- Driver TUs use dcc's default optimization level.
- Only x86-64 Linux is covered.
