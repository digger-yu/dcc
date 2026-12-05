# dcc: SQLite verification

**PASS.** Host: Linux x86-64, 4 cores, gcc 13.3.0.
Latest gate: dcc `-O2`, `sha256 9d4092a254e1d6ffe74e4dc0b9262d8c07a67b5558be89306c6fee5f5c94d513`.

## Latest: SQLite 3.54.1, per-file

Source: `/root/sqlite-src-3540100`.
Each test file runs in its own process with a fresh `testdir/`; criterion is
the gcc `-O2` baseline.

| build | result |
|---|---|
| gcc `-O2` | `0 errors out of 600735 tests`, 1432 files, 7 skipped |
| dcc `-O2` | `0 errors out of 600735 tests`, 1432 files, 7 skipped |

`RESULT: PASS`. 3.54.1 was run at `-O2` only.

## Earlier: SQLite 3.54.0

- Whole `test/quick.test`: dcc `-O0`..`-O3` each report
  `5 errors out of 618691 tests`, the same five names as the gcc baseline.
  New failures: 0.
- Per-file: 600408 tests, 1428 files, 7 skipped. dcc and gcc: 0 errors.
- 19 complete files (2302 tests) byte-identical at `-O0`..`-O3`.
- `speedtest1 --verify` content hash equals gcc at all four levels.
- Tree sweep: 1121/1183 files match gcc at `-O2`, reproduced at `-O3`.

The five whole-suite errors are test-isolation artifacts (`symlink` leaves
`x/y/z` for `zipfile`; `recoverfault` OOM iteration numbers shift with earlier
allocations). All affected files pass alone, under gcc too.

## Performance

SQLite 3.54.1 amalgamation + `test/speedtest1.c` from the same tree,
`speedtest1 --verify --testset main,cte,orm,fp --memdb :memory:`,
best-of-5, clean builds, gcc 13.3.0. Measured 2026-12-05 with dcc
`9d4092a254e1d6ffe74e4dc0b9262d8c07a67b5558be89306c6fee5f5c94d513`.

| level | gcc | dcc | dcc / gcc |
|---|---:|---:|---:|
| `-O0` | 8155 ms | 11710 ms | 1.44× |
| `-O1` | 4595 ms | 11816 ms | 2.57× |
| `-O2` | 3951 ms | 9155 ms | 2.32× |
| `-O3` | 3959 ms | 9215 ms | 2.33× |

All eight runs produce the same verification hash
`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`.
dcc `-O1` is slightly slower than `-O0`; `-O3` gives no gain over `-O2`.
Performance is not part of the correctness verdict.

## Build

Amalgamation:

```bash
DCC=target/release/dcc
$DCC -O2 -o sqlite3 shell.c sqlite3.c -lpthread -ldl -lm
```

`testfixture` is built one translation unit per process; its 88-unit single
`make` command OOMs dcc (SIGKILL 137).

## Fixed defects

Latest per-file run found six more; all fixed and covered by regression tests.

| area | failure | fix |
|---|---|---|
| `bit_ccp` | `altercons2` hang: address escaped through declaration initializer | invalidate after folding initializer |
| x86-64 call | `sysfault` SIGSEGV: argument `objv` clobbered by callee slot | evaluate target first; save with `push`/`pop` |
| SSA MSF | `e_walckpt`/`wal*` failures: chained renames kept deleted names | resolve renames to chain tail |
| SSA rebuild | `vtabA-3.1`: statements nested into `then_`, `OP_VUpdate` skipped | `nearest_common_block` join fallback |
| `equal_prop` | `view-1.1.100`: stale equality after right-hand member store | kill facts referencing modified key |
| `bit_ccp` | `multiplex` SIGSEGV: taken branch writes lost | write branch env back to outer env |

Earlier runs fixed ten more: `extern` redeclaration, nested-call `rsp`
alignment, array-literal initializer, pointer-field subscript, ModRM/SIB
displacement, duplicated jump-table base, ASan store address, NULL member read,
LICM member subscript, frame `temp_slots`.

## Reproduce

```bash
DCC=target/release/dcc
$DCC -O2 -o sqlite3 shell.c sqlite3.c -lpthread -ldl -lm

OUT=/tmp/sq-3540100 \
SQLITE_SRC=/root/sqlite-src-3540100 \
SUITE_USER=dd SUITE_MODE=files LEVELS=2 \
    bash scripts/check_sqlite_suite.sh

cargo test --release
```

## Limits

- x86-64 Linux only.
- 3.54.1 final gate: `-O2` only.
- Tree-scale sweep: `-O2`/`-O3` only.
- 62/1183 files have no assertions (53 `ifcapable`-off, 9 no summary under gcc).
- Performance is measured separately; this report is correctness only.
