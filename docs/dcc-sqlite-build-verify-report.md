# DCC — SQLite 3.53.4/3.54.0: build & verification results

**Verdict (re-checked 2026-11-12, dcc `90b0370c` + the working-tree
`-shared`/`--whole-archive`/frame-depth changes, `sha256 = c8b7bc82…`; gcc 13.3.0).**
dcc builds the SQLite 3.53.4 amalgamation (`shell.c` + `sqlite3.c`) and the
3.54.0 88-unit `testfixture` source tree at `-O0`…`-O3`, and both run. The
**official TCL suite (`test/quick.test`, 618 691 tests) completes at all four
levels** with `5 errors out of 618 691 tests` — the same five names that fail
under the gcc baseline (Section 4.1) — `RESULT: PASS`, no new failure at any level.
**Nineteen complete upstream test files (2 302 tests)** also pass end to end
with byte-identical result lines at all four levels: `select1..5` (470), twelve
`mmap`/`wal`/`where`/`join`/`index` files (1 606) and `session1`/`session3`
(226, from a fixture rebuilt with `SQLITE_ENABLE_SESSION` — the stock
`testfixture` skips the whole family, Section 4.2); the upstream workload
(`speedtest1 --verify`) produces **the same query-result content hash as gcc at
all four levels**, and `rtree`/`json`/`star` — which `--verify` cannot score —
get an equivalent non-`--verify` criterion (identical step sequence, identical
`.dump` content hash, `integrity_check = ok`; Section 4.2). The tree-scale sweep
covers 1 121 of 1 183 `test/*.test` files at `-O2`, reproduced at `-O3` (Section 4.3).
The defects these suites exposed — ten in total, nine miscompiles (two of them
only became reachable once the earlier ones were fixed) plus one ASan-only
codegen defect — are all fixed and each now has a regression case; what remains
unverified is listed in Section 6 and is a boundary of *coverage*, not a known
break. Runtime performance is measured separately in Section 5 and is **not** part
of this correctness verdict. Lua results are recorded separately in
`docs/dcc-lua-build-verify-report.md`.

---

## 1. Sources and environment

| Item | Value |
|---|---|
| dcc | this repository `90b0370c` plus the working-tree changes (`-shared` / `--whole-archive` in `src/cli.rs`, `src/driver.rs`, `src/link/host_ld.rs`; frame-depth scan in `src/codegen/x86_64/emit/func_setup.rs`), `cargo build --release` → `target/release/dcc`, `sha256 = c8b7bc82…` |

| SQLite | 3.53.4 amalgamation (`~/sqlite`, `sqlite3.c` + `shell.c`) for Sections 3 and 5; 3.54.0 **source tree** (`~/sqlite-src-3540000`, from `scripts/setup_sqlite_suite.sh`) for the upstream suite |
| SQLite tests | `test/quick.test` in that tree (1196 `.test` files, 618 691 test cases); needs `tcl8.6-dev` |

| Host | Linux x86-64, 4 cores; reference compiler `gcc 13.3.0` |

## 2. Are the four `-O` levels real?

The SQLite recipes pass exactly one `-O` flag per invocation (amalgamation and
`testfixture` alike), so the "last `-O` wins" problem described in
`docs/dcc-lua-build-verify-report.md` does not apply. dcc's `src/cli.rs` assigns
`opt` on each `-O0|-O|-O1|-O2|-O3|-Ofast|-Os`, so a single flag selects the
level; the integration test `repeated_opt_flag_last_wins`
(`tests/integration/glue_misc.rs`) also asserts `-O0` and `-O2` are
byte-different. All four levels compiled and linked successfully in the runs
below (Section 4), so they are four distinct compiler settings.

## 3. Build commands

### 3.1 Amalgamation and testfixture

Single invocation, both translation units plus the link:

```bash
cd ~/sqlite
$DCC -O2 -o sqlite3_dcc shell.c sqlite3.c -lpthread -ldl -lm
```

dcc delegates linking to the host linker, accepts several `.c` files per
invocation, and splits `$CC`/`$LD` into shell words, so it works as a drop-in
`CC`.

The upstream `testfixture` is *not* built that way: `main.mk` compiles and links all
88 translation units in **one** command, and dcc's multi-file entry keeps every unit
in one process, so the build is OOM-killed (`make … error 137`, i.e. SIGKILL) before
`sqlite3.c`
(9.5 MB source, 2.7 GB peak RSS alone) finishes. `scripts/check_sqlite_suite.sh`
therefore captures the recipe's real argument list from `make` and compiles the units
**one process per translation unit**, then links once; its header records the method
and the caveat above.

## 4. Verification results

Re-run 2026-11-12 (compiler `90b0370c` + the working-tree changes, `sha256 = c8b7bc82…`). Each row is detailed in the subsections below; a smoke query alone is not a correctness claim.

| Check | `-O0` | `-O1` | `-O2` | `-O3` |
|---|---|---|---|---|
| SQLite 3.54.0 `testfixture` compile+link | OK | OK | OK | OK |
| SQLite `test/quick.test` (Section 4.1) | completes, 0 new vs baseline | completes, 0 new vs baseline | completes, 0 new vs baseline | completes, 0 new vs baseline |
| SQLite 3.53.4 amalgamation compile+link + smoke query | OK | OK | OK | OK |
| SQLite `select1..5.test` — 470 tests (Section 4.2) | 470/470, result lines identical | 470/470, identical | 470/470, identical | 470/470, identical |
| SQLite family samples — 1 606 tests (Section 4.2) | 1 606/1 606, result lines identical | 1 606/1 606, identical | 1 606/1 606, identical | 1 606/1 606, identical |
| SQLite `session1`+`session3` — 226 tests (Section 4.2) | 226/226, identical | 226/226, identical | 226/226, identical | 226/226, identical |
| SQLite `speedtest1` `rtree`/`json`/`star` — steps + `.dump` hash (Section 4.2) | = gcc | = gcc | = gcc | = gcc |
| SQLite `speedtest1 --verify` content hash (Section 4.2) | = gcc | = gcc | = gcc | = gcc |

### 4.1 SQLite official TCL suite (`test/quick.test`)

Re-run 2026-11-12 with `scripts/check_sqlite_suite.sh` (source tree 3.54.0, gcc `-O2`
baseline), all four levels on **one and the same compiler binary**
(`sha256 = c8b7bc82…`, recorded at the start and re-checked at the end), in one
invocation `LEVELS="0 1 2 3"`; each level's own `run-dcc-O{L}.log` is the evidence for
its row. The criterion is the **set of failing test names** relative to the baseline, so
host-dependent upstream failures are not charged to dcc. This supersedes the 2026-10-27
reading (compiler `918b9ae7`); the re-run exists because the frame-depth fix in
`src/codegen/x86_64/emit/func_setup.rs` changes code generation, which the earlier
`-shared`-only argument did not cover.

| Build | suite outcome | failing names | new vs baseline |
|---|---|---|---|
| `gcc -O2` (baseline) | completes: **5 errors out of 618 691 tests**, 1428 test files, ≈ 9 min | `recoverfault-{1,2}-oom-{persistent,transient}.430/.431`, `zipfile-25.0` | — |
| dcc `-O0` (`c8b7bc82`) | **completes**: `5 errors out of 618 691 tests` | the same five names | **0** |
| dcc `-O1` (`c8b7bc82`) | **completes**: `5 errors out of 618 691 tests` | the same five names | **0** |
| dcc `-O2` (`c8b7bc82`) | **completes**: `5 errors out of 618 691 tests` | the same five names | **0** |
| dcc `-O3` (`c8b7bc82`) | **completes**: `5 errors out of 618 691 tests` | the same five names | **0** |

Readings:

* Build and link succeed at all four levels (88 translation units each, one process
  per unit); `testfixture` is 13–16 MB and starts.
* **All four levels now run the whole suite with zero failures that the gcc baseline
  passes** (`RESULT: PASS`, identical failing-name sets). Getting there took the separate
  backend defects listed below, all of them silent miscompiles that only the upstream
  suite exposes:

  | defect | what the suite showed | state |
  |---|---|---|
  | `extern` re-declaration dropping storage; `(*fnptr[])(…)` array dimension; block-scope `extern` address | suite could not run at all (io-error injection, built-in vtabs absent) | fixed |
  | nested-call `call` site mis-aligned `rsp`; same-named `static` in sibling blocks | `rc=139` mid-suite; `trace3-1.2` wrong trace type | fixed |
  | `char buf[N] = "literal"` inside a nested block copied the *pointer* bytes | 20 `zipfile-*` failures (`zipfileGetMode` read `@` for `-rw-r--r--`) | fixed |
  | second-level subscript over a pointer field skipped a dereference | 9 `walfault-10-*`: `wrong # of entries in index` | fixed |
  | ModRM/SIB base field 101 at `mod=00` emitted *no displacement bytes* | `-O2`/`-O3` died at start-up with a wild table base | fixed |
  | two inlined copies of one jump table shared the hoisted `%rbp` base (a position-keyed static binding picked the wrong declaration) | `-O2`/`-O3` aborted after 105 report lines of `walfault.test` | fixed |
  | ASan store check received the address left in `%rax` instead of `&lhs` | `-fsanitize=address` miscompiles (was the `#[ignore]`d case) | fixed |
  | read of `[NULL+0x50]` inside `sqlite3VdbeExec` | `-O2`/`-O3` abort at `join3-1.34`, i.e. after ~250k report lines | fixed |
  | LICM hoisted a member read whose subscript is recomputed every iteration (`aQ[iMid].iFirst`) | `-O2`/`-O3` abort at `qrf01-1.10` after **396 363** report lines, wild address read inside `sqlite3_qrf_wcwidth()` | fixed |
  | frame `temp_slots` scanned no `switch` body, so `max_expr_depth` stayed at its floor and a spilled temporary overwrote a parameter slot | the Section 4.2 workload: `speedtest1 --testset orm` `rc=139` at step 110 at every level (`sqlite3VdbeSerialGet` read address `0x100`) | fixed |

  H was *not* a read-side defect: `-O2` mis-booked `MASKBIT(i)` = `((Bitmask)1) << i` as a
  32-bit shift, so `WhereLoop.maskSelf` came back `0xffffffff80000000` for cursor 31 and `0`
  from 32 up. The planner then opened one cursor twice and never opened the last one, so the
  generated byte code executed `OP_Column` on a `NULL` cursor. A 3-second reproducer now
  replaces the old 2-minute window: `EXPLAIN SELECT * FROM t1,…,t34` (33 tables are fine, 34
  is where it breaks). Locating it took a gcc-built SIGSEGV forensics object attached to
  the *unmodified* `-O2` fixture, `offsetof` probes as the offset source of truth, and
  three levels of `fprintf` injection. Note `DCC_BLOCKOPT=0` is *not*
  usable as a control: with the machine-level block optimizer off, `-O2` already misruns
  `index6-1.11`, so the off-arm is not a valid baseline (and the same verdict on
  `run_ssa_passes` on the big window is what hid H for a day).

* All four levels now reach the suite's own summary line (Section 4.1). What used to be the
  finding — “everything past the `-O2`/`-O3` abort point is unverified” — is closed by
  defect H (a 64-bit shift mis-booked as 32-bit, which made the query planner emit
  a byte code that never opened the last cursor) and defect I (LICM hoisting a
  member read whose subscript is recomputed every iteration, which made
  `sqlite3_qrf_wcwidth()` index a table with an uninitialized slot). Single-file
  reproductions of the families that used to abort:

  ```bash
  cd /tmp/sqlite_suite/run/src && su -s /bin/bash sqltest -c \
    'cd /tmp/sqlite_suite/run/src && ./testfixture test/walfault.test'   # or oserror/join3/qrf01
  ```

* Before those fixes, io-error/`Tcl_LinkVar` machinery and the built-in virtual tables were
  silently absent from dcc builds, so an *incomplete* suite run used to be the finding, not
  a regression: io-error fault injection only really executes after those were fixed.

### 4.2 SQLite: whole test files and a workload content hash

Section 4.1 cannot answer two questions, because its criterion is the *set of failing test
names*: does an individual upstream `.test` file pass **end to end**, and does a whole
workload produce the **same query results** as gcc? `scripts/check_sqlite_verify.sh`
answers both at all four levels: the per-file result lines are compared byte for byte
against the gcc tree's run, the workload is reduced to one content hash, and the three
testsets `--verify` cannot score get an equivalent content-hash criterion.

Three naming points first, because three terms that prompted this section do not map onto
the 3.54.0 release tree:

* `sqllogictest` is a **separate project**, not part of the SQLite release, and the
  release's `select*.test` files are **TCL** scripts — only `testfixture` runs them. The
  upstream path used here is `./testfixture test/selectN.test`.
* 3.54.0 has **no `test/evidence/`** and no `evid*.test` (`find . -iname '*evid*'` is
  empty), so that item has nothing to execute: it is absent, not skipped.
* `-verify` is `speedtest1 --verify` ("run additional verification steps"): it prints
  `Verification Hash: <steps> <sha>`, a content hash over every query result of the run.
  `main.mk`'s `src-verify` / `tclextension-verify` / `verify-source` targets are
  **source-integrity** checks and say nothing about query results.

Criteria and readings:

* `select1..5.test` = 199 + 21 + 91 + 124 + 35 = **470 tests**. Per file the script
  compares with `cmp` the `... Ok` / `... FAILED` / `... ERROR` result lines against the
  gcc tree's run, and in addition requires `rc=0` and the suite's own
  `0 errors out of N tests` with `N > 0`. The summary line alone would accept a
  wrong-but-not-crashing query; the result-line comparison does not. All 20
  file×level combinations produce **identical result lines** (198/20/90/123/34 of them),
  and every run ends with its own `0 errors out of 199/21/91/124/35 tests`.
* Twelve more complete upstream files with the same criterion, **1 606 tests**:
  `mmap1` 85, `mmap2` 153, `mmap3` 9, `wal2` 266, `wal3` 490, `wal9` 9, `where2` 107,
  `where3` 106, `join` 199, `join5` 53, `index` 121, `index2` 8. The first six are the
  `mmap`/`wal` families (`quick.test` does include them, Section 7); the last six are the grouped
  `where`/`join`/`index` samples. All 48 file×level combinations are identical, `0 errors`
  each.
* `ext/session` gets its own fixture, because the official one cannot run it: the
  `testfixture` recipe compiles without `-DSQLITE_ENABLE_SESSION` /
  `-DSQLITE_ENABLE_PREUPDATE_HOOK` (`main.mk` passes those only to the shell's
  `SHELL_OPT`), so `session1..9` stop at `ifcapable !session` without executing a case —
  under gcc as well. The script recompiles four TUs (`sqlite3.c`, `src/test_config.c`,
  `src/test_tclsh.c`, `ext/session/test_session.c`) with those two defines per level and
  runs `session1` (**211 tests**) and `session3` (**15**): identical result lines at all
  four levels, `0 errors out of 211/15`.
* `speedtest1` (upstream `test/speedtest1.c`, testset `main,cte,orm,fp`) must produce the
  **same hash as gcc at every level**, not merely at the same level: `-O3` may change
  speed, not results. Reference: `65386787` steps /
  `199446be4f62d73f91240c50190f13d92702ca1a3a208e39`, 47 step lines, reproduced by every
  dcc level. `json`/`star` emit only the empty hash `0 0e12171d…` under `--verify`, and
  `rtree` **even under gcc** does not finish step 111 (both binaries still running after
  150 s, `rc=124`), so those three get a criterion without `--verify`: run the testset,
  `cmp` the step sequence with the gcc run (timing stripped: **12** steps for `rtree`,
  **8** for `json`, **5** for `star`), then compare the SHA-256 of `sqlite3 .dump` of the
  final database (**`b36c386a…`**, **`5a70fefb…`**, **`248453ac…`**) and require
  `PRAGMA integrity_check = ok`. All four levels match gcc on all three, and the dump is
  produced by a gcc-built shell, not by the dcc binary under test.
* The whole run is tied to one compiler binary: `sha256(dcc) =
  c8b7bc825e85d8508654715186bf2eff8e54cf7023540398db8dc6e2f21ee00a`, recorded at the start
  and re-checked at the end, so a rebuild in the middle of a run fails the verdict instead
  of silently mixing two compilers.
* **All four levels are always covered.** If a level's `testfixture` object set is
  missing, the script builds it on the spot (`BUILD_ONLY=1`, into its own output
  directory) and then runs it; there is no "skipped level" path left in the script. The
  four columns above come from one run in which all four object sets were built on
  demand, and the session fixture recompiled its four TUs per level.
* Wall-clock in that log is not a benchmark; Section 5 is.

### 4.3 All 1 183 executable test files

Section 4.2 compares nineteen files. The remaining 1 177 were covered only by `quick.test`'s
failing-name set (Section 4.1). `scripts/check_sqlite_allfiles.sh` closes that gap: every
`test/*.test` except the 13 runner files (`all`, `quick`, `veryquick`, `full`,
`extraquick`, `permutations`, `memleak`, `soak`, `fts3`, `mallocAll`, `rtree`, `session`,
`rbu` — the same exclusion table `alltests` uses) runs as **its own process** against the
gcc `-O2` fixture and the matching dcc fixture, with Section 4.2's criterion applied per file:
`rc=0`, `0 errors out of N tests` on both sides with the same `N`, and identical result
lines.

Nothing is compared raw. Four rules were each forced by a measured case:

* a passing case prints `name... Ok`, a failing one prints `name...` and puts the detail
  on a following `!` line, and a few timed cases print `name... (9 ms - want less than
  1000.0)  Ok` ⇒ lines are reduced to `name Ok|FAIL|FAILED|ERROR`;
* `walsetlk*` put the process id into the case name (`...-1.3.(504266) Ok`), which no two
  processes can share ⇒ `.(<digits>)` is stripped;
* `thread002` finishes its cases in a different order on every run, gcc included, and its
  three threads write to one stdout, so a name prefix is occasionally lost ⇒ lines are
  sorted, and a lost prefix still shows up as a missing name;
* a file that stops at `ifcapable` still prints `0 errors out of 1 tests`, because
  `finish_test` counts itself ⇒ those files are **NO-CAP**, not passes. The first version
  of the script would have reported 174 files green without executing one assertion.

Readings (`sha256(dcc) = c8b7bc…ee00a`, the binary used in Section 4.2; the `-O2` sweep takes 2 893 s):

| sweep | files | ran real cases | summed `N` | identical | unstable (both sides) | not judgeable | no case |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `-O2`, official recipe | 1 183 | 1 000 | 977 757 | 998 | 2 | 9 | 174 |
| `-O3`, official recipe | 1 183 | 1 000 | 977 769 | 998 | 2 | 9 | 174 |
| `-O2`, wide-feature build | 163 | 121 | 349 988 | 121 | 0 | 0 | 42 |

* The two unstable files are `crash.test` (the suite picks random sync points: four
  consecutive gcc runs of the same binary reported 885, 897, 900 and 927 cases) and
  `thread002` (above). Both end `0 errors out of N tests` on both sides and the
  instability reproduces with gcc against itself, so the script records `UNSTABLE`, not
  `DCC-DIFF`.
* Two more files first looked different and are not: `walsetlk_recover`/`walsetlk_snapshot`
  differ only in the `.(<pid>)` inside the name, and `avtrans` names its cases
  `avtrans-9.$i.1-$cnt`, where `$cnt` is the database signature and therefore
  data-dependent by construction. After stripping that suffix the 314 lines of the `-O3`
  pair match exactly. `walsetlk_snapshot` is also the one `UNSTABLE` row still recorded in
  the wide sweep's `results.tsv`: it ran before the pid rule existed, and a re-run with the
  rule in place compares six lines and passes — that re-run is the 121st file in the table.
* The 9 not-judgeable files are not judgeable under gcc either. Eight never reach a
  summary line at the per-file timeout: `alias`, `qrf04`, the five `win32*` (Win32-only)
  and `writecrash` — the last is slow, not broken: with `FILE_TIMEOUT=900` gcc needs
  365.16 s and dcc 364.70 s, both close with `0 errors out of 989 tests` and identical
  lines. The ninth, `zipfile`, fails 1 of 146 cases under gcc as well (the zlib case in
  Section 7).
* The 174 no-case files are the real hole: 95 `fts*` (the official recipe defines no
  `SQLITE_ENABLE_FTS3`), 11 `shell*` (no `sqlite3` shell is built in that tree; the wide
  sweep skips these), and 68 that need `stat4`, `snapshot`, `unlock_notify`, `scanstatus`,
  `rtree`, `memorymanage`, `atomicwrite`, `sqllog`, `icu` or `update_delete_limit`. The
  `win32*` files are not in this set: they never reach a summary line on any platform, so
  they are counted among the 9 not judgeable.
  `scripts/build_sqlite_wide_fixture.sh` recovers most of them without a second full
  build: a capability macro only reaches the TUs whose text mentions it — 10 of the 88
  (`sqlite3.c`, `test1.c`, `test_config.c`, `test_tclsh.c`, `test_thread.c`,
  `ext/fts3/fts3_term.c`, `ext/fts3/fts3_test.c`, `ext/rtree/test_rtreedoc.c`,
  `src/test_rtree.c`, `tclsqlite-ex.c`) — so those are recompiled with
  `-DSQLITE_ENABLE_FTS3 -DSQLITE_ENABLE_FTS3_PARENTHESIS -DSQLITE_ENABLE_FTS4
  -DSQLITE_ENABLE_STAT4 -DSQLITE_ENABLE_SNAPSHOT -DSQLITE_ENABLE_RTREE
  -DSQLITE_ENABLE_UNLOCK_NOTIFY` on top of the captured recipe and linked against the
  untouched objects. The script asks the resulting binary (`PRAGMA compile_options`), not
  its own command line, before using it. Recompiling `sqlite3.c` alone is not enough:
  `ext/fts3/fts3_term.c` compiles to an empty object without FTS3 and the link dies on
  `undefined reference to sqlite3Fts3InitTerm`.
* 121 of the 163 candidates then execute real cases — the whole `fts3aa..am` / `fts4*`
  corpus plus `analyze*`, `snapshot*` and friends — with identical lines, `0 errors` and
  the same `N` per file (349 988 counted tests). Nothing dcc-specific.
* The 42 that still execute nothing are properties of the tests: they run only when a
  feature is **absent** (`ifcapable !wal`, `!vtab`, `!crashtest`, `!update_delete_limit`,
  `!scanstatus`, `!8_3_names`, `!memorymanage`, …), or need ICU (headers not installed
  here) or `SQLITE_ENABLE_STMT_SCANSTATUS` (`scanstatus1/2`).
* Totals at `-O2` for `test/*.test`: **1 121 of 1 183 files** (94.7 %) execute at least one
  real assertion under a dcc-built fixture and produce gcc's result lines — **1 327 745**
  counted tests. The 62 without assertions are the 53 feature-off files plus the 9 not
  judgeable. `ext/session` adds its own 44-file family with the session fixture: 42
  execute real cases (17 973 tests), all identical; `changesetfuzz1` and `sessiondiff`
  stop at `ifcapable`.
* Cost, for the record: with FTS5 in the set, dcc's `-O2` compile of `sqlite3.c` reached
  6.8 GB RSS and the OOM killer took it (`anon-rss 6822920kB`), so FTS5 is not in the wide
  set — none of the 95 `fts*` files needs it. With FTS3/FTS4 the same TU peaks at 3.05 GB
  (gcc: 0.37 GB).
* `-O3` reproduces `-O2` file for file. `-O0`/`-O1` are not covered at tree scale: an
  `-O0` pass was stopped after 186 files (166 identical, 19 feature-off, 1 no-tests) to
  free the machine for the wide-feature build.

## 5. Performance (current build)

Clean rebuild per level on an otherwise idle 4-core host, `bash`'s `EPOCHREALTIME`.
The SQLite workload is the upstream **`speedtest1`** (testset `main,cte,orm,fp`, same
`--verify` run as Section 4.2): it is both the load and its own correctness criterion.

| Workload | gcc -O2 | gcc -O3 | dcc -O0 | dcc -O1 | dcc -O2 | dcc -O3 |
|---|---|---|---|---|---|---|
| SQLite `speedtest1 --verify`, best-of-5 (`bench_lua_sqlite.sh`, bare flags) | 6 013 ms | 6 068 ms | — | — | 15 919 ms (2.6×) | 15 685 ms (2.6×) |

`—` = not measured: the SQLite arm of `bench_lua_sqlite.sh` times only `-O2`
and `-O3`; its `-O0`/`-O1` behaviour is covered by `check_sqlite_verify.sh`
below and by the four-level suites in Section 4. The Lua row is in
`docs/dcc-lua-build-verify-report.md`.

`-O3` buys dcc nothing on `speedtest1` (15 685 ms vs 15 919 ms, within noise),
so `-O2` is the level to compare, at **2.6×** gcc. The same shape appears under
the suite's own flags in `check_sqlite_verify.sh`'s best-of-3 reading of
2026-11-12: 23 393 / 21 871 / 21 619 / 21 806 ms for dcc `-O0`…`-O3`. Those
absolute numbers are not comparable with the bare-flag row above (different
compile flags), and the gcc reference arm there is `gcc -O2` only.

**Measurement validity.** Every level is a clean rebuild: `make` does not track
`CFLAGS`, so deleting only the binary would reuse the previous level's `.o`
files, and the gcc reference would then measure dcc code. `bench_lua_sqlite.sh`
runs `make clean` per build; the numbers above come from clean builds.

## 6. Reproduce

```bash
DCC=~/dcc/target/release/dcc
SQ=~/sqlite

# 1. SQLite smoke query (the shell built from the amalgamation)
cd "$SQ"
for o in 0 1 2 3; do
  "$DCC" -O$o -o sq_$o shell.c sqlite3.c -lpthread -ldl -lm
  ./sq_$o :memory: "CREATE TABLE t(a); INSERT INTO t VALUES(1),(2),(3); \
      SELECT 'ok '||sum(a)||'/'||count(*) FROM t;"   # expect: ok 6/3
done

# 2. Upstream suites — the scripted way (serial; they share one machine-wide lock)
bash ~/dcc/scripts/setup_sqlite_suite.sh
LEVELS="0 1 2 3" TEST_TIMEOUT_S=5400 bash ~/dcc/scripts/check_sqlite_suite.sh

# 3. SQLite: complete test files + workload content hash (Section 4.2)
#     Builds any missing -O1/-O3 object set itself (BUILD_ONLY), never skips a level;
#     expect RESULT: PASS and the same sha256(dcc) at the top and bottom of summary.txt.
LEVELS="0 1 2 3" bash ~/dcc/scripts/check_sqlite_verify.sh

# 4. SQLite: every executable test file, one process per file (Section 4.3)
#     1 183 files, ~48 min at -O2; expect RESULT: PASS, and NO-CAP only for files whose
#     ifcapable gate is off (listed by verdict in results.tsv, not counted as passes).
LEVELS="2" bash ~/dcc/scripts/check_sqlite_allfiles.sh

# 5. Section 4.3's wide-feature fixture: recovers the ifcapable-off files (FTS3/4, STAT4, …)
#     Recompiles the 10 of 88 TUs whose text mentions a capability macro, then reruns
#     the NO-CAP list from step 4 against the new pair of fixtures.
OUT=/tmp/sqlite_wide bash ~/dcc/scripts/build_sqlite_wide_fixture.sh
FILES=$(awk -F'\t' '$5=="NO-CAP"{printf "%s ", $2}' /tmp/sqlite_allfiles/results.tsv |
        tr ' ' '\n' | grep -v -E 'test/(win32|shell)' | tr '\n' ' ')
SQ_RUN=/tmp/sqlite_wide/run OUT=/tmp/sqlite_allfiles_wide FILES="$FILES" \
    FILE_TIMEOUT=300 bash ~/dcc/scripts/check_sqlite_allfiles.sh

# 5. Performance (Section 5)
ITERATIONS=5 bash ~/dcc/scripts/bench_lua_sqlite.sh
```

## 7. What is not verified

The list below is a boundary of **coverage** or of *evidence scope*, not a known break;
Sections 4.1, 4.2 and 4.3 give the evidence for everything that *has* run. The final bullets
record defects these runs did find — all fixed and pinned by regression cases.

- **1 121 of the tree's 1 183 executable `test/*.test` files** (all but the 13 runners) are
  executed as complete files at `-O2` with gcc's result lines (Section 4.3): 1 000 under the
  official recipe — 998 identical, 2 unstable with gcc against itself — and 121 more under
  a wide-feature fixture that turns `fts*`/`analyze*`/`snapshot*` on. That is 1 327 745
  counted tests, plus `ext/session`'s 42 files (17 973). The 62 that remain are 53
  feature-off files (`ifcapable` stops them before the first assertion) and 9 that stop
  without a summary line under gcc as well; Section 4.3 names both sets and the reason for each.
  Section 4.2's nineteen-file, 2 302-test block stays as the four-level byte-for-byte subset.
- `quick.test` is **not** a blanket exclusion of the family tests: its
  `permutations.test` list `allquicktests` *includes* `mmap1..3`, `wal2`, `wal3` and
  `wal9` (they are inside the 618 691 count), and Section 4.2 runs all six end to end. What it
  *does* exclude are individual heavy files — `mmap4`, `walcrash*`, `walslow`,
  `walprotocol`, `walthread`, `sessionbig*`, `sessionB` — and none of those is run here.
- `ext/session` is a separate story: the official `testfixture` is built without
  `SQLITE_ENABLE_SESSION`/`SQLITE_ENABLE_PREUPDATE_HOOK` (`main.mk` gives those only to
  the shell's `SHELL_OPT`), so `session1..9` stop at `ifcapable !session` without
  executing a case — under gcc as well. Section 4.2 rebuilds the four TUs that carry the switch
  and runs two of the nine as complete files at four levels; Section 4.3 later runs all 44
  `ext/session/*.test` files with that fixture: 42 execute real cases (17 973 tests,
  identical lines), `changesetfuzz1`/`sessiondiff` stop at `ifcapable`.
- `speedtest1`'s `rtree`/`json`/`star` testsets carry only the weaker Section 4.2 criterion
  (identical step sequence, identical final-database `.dump` hash, `integrity_check =
  ok`, `--size 10`). `--verify` cannot score them: `json`/`star` print the empty hash and
  `rtree` does not finish even under gcc. Final-content equality is not the per-query
  hash, and `rtree` at full size remains unmeasured.

- Targets other than x86-64 Linux (`ptrdiff_t` / integer widths differ).

### Defects these runs found (all fixed)

- Two `-O2`/`-O3` miscompiles that the completed runs exposed are **fixed**:
  *H* — a 64-bit shift whose left operand is a cast literal was re-derived as `int` during
  SSA→AST rebuild, so `MASKBIT(i)` (`((Bitmask)1) << i`) was mis-booked and the query
  planner emitted a byte code that never opened the last cursor (case
  `shift_of_cast_literal_keeps_64bit_width`); *I* — LICM hoisted `aQ[iMid].iFirst` out of a
  loop because the member-read branch of the invariance test never looked at the subscript,
  so `sqlite3_qrf_wcwidth()` indexed with an uninitialized slot (case
  `licm_does_not_hoist_over_loop_variant_subscript`).
- The frame-depth defect the Section 4.2 workload found is **fixed**: `max_expr_depth` never
  walked `switch` bodies (nor `StmtExpr` / compound-literal initialisers), so
  `temp_slots` stayed at its floor and a spilled temporary overwrote a parameter slot —
  `speedtest1 --testset orm` died with `rc=139` at step 110 at every level (Section 4.1's
  table, case `switch_case_expression_depth_fits_temp_slots`).
- The ASan-only codegen defect that used to be open here is **fixed**: the store check for a
  member/array-element assignment received the address left in `%rax` by the previous
  instruction instead of `&lhs` (three causes: a load check wrapped around the store target,
  `Expr::AddrOf` silently emitting nothing for a shape it didn't recognise, and
  `gen_lvalue_addr` not seeing through the instrumentation's comma). It is now pinned by two
  running cases — `asan_aggregate_member_assign_store_addr` (formerly `#[ignore]`d) and
  `asan_array_element_member_store_addr` (three-line form: `A[0].f = 10;`).
- The `recoverfault` OOM cases fail under the reference compiler too, so they say nothing
  about dcc; `zipfile-25.0` is a host zlib behaviour difference.

- Deep-corpus evidence: the SQLite side is the complete `quick.test` above
  (all four levels), the complete-file sweeps of Section 4.2 and Section 4.3
  (1 121 of 1 183 files at `-O2`, reproduced file for file at `-O3`, plus
  `ext/session` and the 19 four-level files), and the upstream `speedtest1`
  workload in four configurations (`main,cte,orm,fp` under `--verify`, plus
  `rtree`/`json`/`star` without it), whose timing is the Section 5 SQLite row.
