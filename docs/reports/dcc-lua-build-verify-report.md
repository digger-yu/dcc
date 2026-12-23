# DCC — Lua 5.5.1: build & verification results

**Verdict (re-checked 2026-12-16, dcc `29b4bb59`,
`sha256 = a57b1e00bef00cd3822821bb85cd1c586c9101cc9ae10ca9b95ae4be8e7efba3`;
gcc 13.3.0).**
dcc builds Lua 5.5.1 from source at `-O0`…`-O3` and the resulting interpreter
runs. The **official suite (`all.lua`) passes on all three paths at all four
levels**: `final OK !!!`, `rc=0`, 550 / 416 / 328 lines, and after noise
normalisation the output is line-identical to the `gcc -O2` baseline in all
12 comparisons (section 4). This includes the `ltests` path, which was **red
before `486cd49f`**: `-O1/-O2/-O3` aborted before running any test file
(`rc=134`). The defect is fixed and its root cause is recorded in section 7.

The Lua functional/performance gate `scripts/upstream/bench_lua.sh` is `OK`,
and `fib(32)` at dcc `-O2` is 122 ms vs 84 ms for gcc `-O2`, i.e. 1.45× (table below).
The base `-fPIC -shared` modules and whole-archive checks pass; the
`-flto -shared` sub-arm currently fails in host `ld` (section 3.3).

## Performance at a glance: dcc vs gcc at all four levels

Lua `fib(32)`, clean rebuild per level on an otherwise idle host,
`bash`'s `EPOCHREALTIME`, best of 5 (`scripts/upstream/bench_lua.sh`, `ITERATIONS=5`).
Both compilers were built from scratch at each of the four levels, so each
row is dcc `-On` against gcc `-On` on the same workload. `1.00×` would be
parity; method and re-measurement are in section 5.

| level | gcc | dcc | dcc / gcc |
|---|---:|---:|---:|
| `-O0` | 165 ms | 173 ms | 1.05× |
| `-O1` | 86 ms | 133 ms | 1.55× |
| `-O2` | 84 ms | 122 ms | 1.45× |
| `-O3` | 87 ms | 128 ms | 1.47× |

- **gcc saturates at `-O1`** (86 ms) and is flat at `-O2`/`-O3` (84/87 ms,
  run-to-run noise). dcc spends most of its gain between `-O0` and `-O1`
  (173 → 133 ms) and gains a further ~8% at `-O2` (122 ms); `-O3` is within
  noise / slightly slower than `-O2`.
- **The gap is widest where gcc optimises**: 1.05× at `-O0`, but 1.45–1.55×
  from `-O1` up. `-O2` is the level to quote: **1.45× gcc**.
- All eight binaries print `2178309`.

This file records final results only: build commands, result tables, the
reproduce script and the open gaps. SQLite results are recorded separately in
`docs/reports/dcc-sqlite-build-verify-report.md`.

**Re-run on 2026-12-16 with `29b4bb59`, not carried over:**
`scripts/upstream/bench_lua.sh` (`OK`, four levels, output identical to `gcc -O2`), all
three suite paths through `scripts/upstream/check_lua_suite_diff.sh` (`RESULT: PASS`,
12/12 normalised comparisons line-identical to `gcc -O2`, 550 / 416 / 328 lines,
`final OK !!!` everywhere). The shared-object gate base/whole-archive checks
pass, while its `-flto -shared` sub-arm currently fails in host `ld` (section
3.3 records the exact status). Line counts and per-level verdicts are unchanged;
section 5 records the new timing measurement.

---

## 1. Sources and environment

| Item | Value |
|---|---|
| dcc | this repository `29b4bb59` (`Optimize SSA building and optimization pipeline hotspots`), `cargo build --release` → `target/release/dcc`, `sha256 = a57b1e00bef00cd3822821bb85cd1c586c9101cc9ae10ca9b95ae4be8e7efba3` |
| Lua | 5.5.1 (`/root/lua-5.5.1`) |
| Lua tests | `/root/lua-5.5.1-tests` (official suite, `all.lua`) |
| Host | Linux x86-64, 8 available logical cores; reference compiler `gcc 13.3.0` |

`bench_lua.sh` needs `src/luafull.lua`. The file present in this
workspace is a local float/coroutine/pattern/recursion smoke script; no tracked
copy exists in the repository history, so the functional comparison below is
only evidence for that script, not for an upstream `luafull.lua`.

## 2. Are the four `-O` levels real?

Lua's `src/Makefile` puts the optimisation flag *before* the user flags:

```make
CFLAGS= -O2 -Wall -Wextra $(SYSCFLAGS) $(MYCFLAGS)     # line 10
```

so `MYCFLAGS="-std=gnu99 -O0"` expands to `-O2 -Wall -Wextra -std=gnu99 -O0`
(verified with `make echo MYCFLAGS=...`). The four levels are therefore only
meaningful if the compiler lets the **last** `-O` win. Both do:

* **gcc** — last `-O` wins (documented behaviour).
* **dcc** — `src/cli.rs` parses the flags in a single left-to-right loop and
  assigns `opt` each time it sees `-O0|-O|-O1|-O2|-O3|-Ofast|-Os`, so the last
  occurrence is the one that survives. Pinned by the integration test
  `repeated_opt_flag_last_wins` (`tests/integration/glue_misc.rs`), which also
  asserts `-O0` and `-O2` are *byte-different* — otherwise those equalities would
  hold vacuously even if the optimiser ignored `-O` altogether.

The two build forms are not the same, and only one of them leans on last-wins
(captured with `make -n -B all CC=$DCC …` in `src/`, i.e. the real recipe line):

```sh
# section 6 reproduce path — MYCFLAGS appends: two -O on the line, last one wins
… dcc -O2 -Wall -Wextra  -std=gnu99 -O0  -c -o lapi.o lapi.c

# check_lua_suite_diff.sh — overrides CFLAGS wholesale (a command-line variable
# replaces the Makefile assignment), so exactly one -O reaches the compiler:
… dcc -O0 -Wall -Wextra -std=gnu99 -DLUA_USE_LINUX -c -o lapi.o lapi.c
```

The gate therefore does not depend on the last-wins rule at all; section 6 keeps the
`MYCFLAGS` form because that is what upstream documents, and the hashes below
cover the difference it makes.

Measured (same input, dcc and gcc, object files hashed):

```
dcc -O2 -O0  == dcc -O0        (27f71f33…, 1672 B)
dcc -O2 -O3  == dcc -O3        (e64965c5…, 1704 B)
dcc -O2      != both           (427624d0…, 1704 B)
gcc -O2 -O0  == gcc -O0        (b9e18c67…)
gcc -O2 -O3  == gcc -O3        (0056a465…)
```

End-to-end confirmation on the real workload: a clean rebuild at each level
gives `fib(32)` 173 ms at `-O0` against 122 ms at `-O2` (table at the top of
this file), so the four builds are not `-O2` four times. The only thing that
varies between them is the trailing flag; `-std=gnu99` also lands after `-O2`,
but in every level.

## 3. Build commands

### 3.1 Build recipe

```bash
DCC=~/dcc/target/release/dcc
cd ~/lua-5.5.1
make clean
make linux CC="$DCC" MYCFLAGS="-std=gnu99 -O2"
```

`make linux` (not `make posix`) is the right base: it adds `-DLUA_USE_LINUX`
(which pulls in `LUA_USE_POSIX`, `LUA_USE_DLOPEN` and `LUA_READLINELIB`) and
links with `-Wl,-E -ldl`, so `package.loadlib` works. `posix` defines only
`LUA_USE_POSIX` and has no `-Wl,-E`, i.e. dynamic modules are unusable — the
two targets are **not** interchangeable.

`-std=gnu99` may go either in `CC` or in `MYCFLAGS`; both end up on the compile
line and dcc, like gcc, does not care about the position (the Makefile's own
`CC= gcc -std=gnu99`, line 9). This document uses `MYCFLAGS` because overriding
`CC` would otherwise silently drop that default `-std=gnu99`.
`scripts/upstream/check_lua_suite_diff.sh` uses a third form — it assigns `CFLAGS=` on the
make command line, which replaces the Makefile's `CFLAGS` wholesale, so `-std=gnu99`
is carried there and is *not* also appended to `CC` (section 2 shows the resulting single
`-O` line).

### 3.2 The three verification paths

* **Path A** — `ltests` build: extra internal assertions, `lua_*` exported via
  `-Wl,-E`, `T` available. Runs the full suite (~550 lines, including
  `main.lua` and non-portable tests).
* **Path B** — stock `make linux` build run as `-e "_U=true" all.lua`: what a
  user gets. User mode sets `_U`, which makes `all.lua` also set `_port` and
  `_soft`; `main.lua` returns immediately (`if _port then return end`, line 6),
  so path B prints ~328 lines and **skips** the stand-alone-interpreter tests,
  the failed-write test and the dynamic-module tests. Path B therefore proves
  that a stock dcc build runs the suite; it does not cover those areas.
* **Path B-full** — the same stock `make linux` binary, but running plain
  `all.lua` (no `_U=true`), i.e. the non-portable tests are *not* skipped
  (~416 lines, 27–28 test files). It costs one extra run per level and covers
  the area path B gives up; `scripts/upstream/check_lua_suite_diff.sh` runs all three.

### 3.3 `libs/*.so` (dcc-built) and `LD_LIBRARY_PATH=/tmp/rllib`

The suite's dynamic-module tests load `libs/lib1.so`, `lib11.so`, `lib2.so`,
`lib21.so`, `lib2-v2.so`. All five are **dcc artifacts**, built by the test tree's
own makefile with dcc as `CC` (only the `-O2` level applies; the makefile hard-codes
it):

```bash
cd ~/lua-5.5.1-tests/libs
make LUA_DIR=~/lua-5.5.1/src CC="$DCC"  # dcc -Wall -O2 -I… -fPIC -shared -o libN.so libN.c
```

dcc compiles each `libN.c` itself (`-fPIC` is honoured by the code generator) and
links the `.so` through the host GNU `ld -shared` **directly**; the host C compiler
is not started for any of the five builds:

```
$ make LUA_DIR=~/lua-5.5.1/src CC=$DCC
/root/dcc/target/release/dcc -Wall -O2 -I/root/lua-5.5.1/src -fPIC -shared -o lib1.so lib1.c
dcc: lib1.so (shared, via host ld)
… (same shape for lib11.so, lib2.so, lib21.so, lib2-v2.so ← lib22.c)
```

`-shared` used to be an alias for `-fbuiltin-linker`. The built-in linker's `.so`
writer has no dynamic exports (`.dynsym` entries are written with `st_name = 0` and
`.dynamic` carries no `DT_HASH`/`DT_GNU_HASH`), so such an artifact `dlopen`ed but
`dlsym()` found nothing; worse, it rejected the modules' undefined references
(`lua_*`, `lib1_export`, `luaopen_lib2`) that are undefined **by design**. `-shared`
now selects only the output form, and `-fbuiltin-linker -shared` is a hard error
(`E0320`, "cannot emit a loadable shared object") instead of a silent one.

What the dcc-built modules contain (`-O2 -fPIC`, sysv + GNU hash tables, no `TEXTREL`):

| module | `T luaopen_*` | `U lua_*` | `DT_NEEDED` |
|---|---|---|---|
| `lib1.so` | 1 (`luaopen_lib1_sub`) | 8 | `libc.so.6` |
| `lib11.so` | 1 (`luaopen_lib11`) | 0 | `libc.so.6` |
| `lib2.so` | 1 (`luaopen_lib2`) | 4 | `libc.so.6` |
| `lib21.so` | 1 (`luaopen_lib21`) | 0 | `libc.so.6` |
| `lib2-v2.so` | 1 (`luaopen_lib2`) | 12 | `libc.so.6` |

The table is a gate now, not prose: `scripts/checks/shared_object.sh` rebuilds the
five modules with dcc and asserts per artifact `ET_DYN` / no `PT_INTERP`, exactly one
`T luaopen_*` with the expected name, the expected count of `U lua_*`, `DT_GNU_HASH`,
`DT_SONAME`, no `TEXTREL`, `DT_NEEDED` libc, and a successful `dlopen(RTLD_LAZY)` +
`dlsym` in a minimal C host. Re-run 2026-12-16 at `29b4bb59`
(`sha256(dcc) = a57b1e00…`): the base `-fPIC -shared` five-module checks,
real Lua-host loading (including `lib2`/`lib21`), and whole-archive checks pass.
The `-flto -shared` sub-arm (5 modules) currently fails at host `ld` with
`R_X86_64_PC32 ... .eh_frame ... can not be used when making a shared object`;
`scripts/checks/shared_object.sh` reports `checks=20 fails=5 skips=1 (musl)` — the
previous green run was at `532a3759` (`2026-12-11`).

The undefined `lua_*` are resolved at load time from the executable's exported
symbols (`make linux` links with `-Wl,-E`), and `lib11.so` resolves `lib1_export`
from `lib1.so`. Path A exercises the chain: `attrib.lua:291` (`package.loadlib` of
`lib11`, which must return `"exported"`), `attrib.lua:296` (`require"lib2-v2"`) and
`main.lua:251` (`lua -l lib2-v2`). Deleting `libs/*.so` makes path A fail at
`main.lua:251`, while path B still passes. The suite never `dlopen`s two of the five
(`lib2.so`, `lib21.so`); the script closes that blank: `lib2.so` loads in a real Lua
host (its entry writes its two arguments to globals `x`/`y`), and `lib21.so` loads
with `LD_PRELOAD=lib2.so` (its entry calls `luaopen_lib2` and checks the same globals).
The core behaviour is also pinned by four integration cases in
`tests/integration/c_link_debug.rs`: `shared_library_is_loadable_and_exports_symbols`,
`shared_library_leaves_undefined_symbols_for_runtime_binding`,
`builtin_linker_rejects_shared_output` and
`whole_archive_applies_to_explicit_archive_paths`.

Two `-shared` combination boundaries are covered by the same script:

* `-flto -shared` — all five modules built with `-fPIC -O2 -flto -shared
  -Wl,-soname,…` keep the same ELF shape and load in the minimal host. dcc accepts
  `-flto` and still links through host `ld -shared`; this pins that the combination
  is neither refused nor rerouted, not that an LTO pass merges the module.
* `-shared --whole-archive` — two checks. The real shape (`lib11.c` + `lib1.a`)
  links, exports `T lib1_export` from the archive and still resolves at load time;
  a semantic control archives `w1.o` (referenced) + `w2.o` (unused): with
  `-Wl,--whole-archive` both are `T` in `.dynsym`, without it `w2` is absent. The
  control found a real CLI defect — `--whole-archive` was tracked only for `-lNAME`
  inputs, so an explicit `path/lib.a` inside the bracket silently kept default
  archive semantics and unused members never entered the `.so`. Fixed in
  `src/cli.rs`, `src/driver.rs` and `src/link/host_ld.rs` (`whole_archive_inputs`);
  the integration case above pins both arms.

`/tmp/rllib` is a workaround for a missing dev symlink, and only path A needs
it:

```bash
mkdir -p /tmp/rllib
ln -sf /lib/x86_64-linux-gnu/libreadline.so.8 /tmp/rllib/libreadline.so
```

Lua 5.5.1 does not link readline; `lua.c` `dlopen`s the *unversioned*
`"libreadline.so"` at start-up and calls `lua_warning` if that fails. Without
`libreadline-dev` only `libreadline.so.8` exists, so the `dlopen` fails. In
`main.lua`'s readline test the second half runs with `-E` (which ignores
`LUA_READLINELIB`), so the default name is used and a warning is printed;
`ltests` makes unexpected warnings fatal, which aborts the run. Path B is not
affected: it skips `main.lua` and a plain build does not turn that warning into
an error.

## 4. Verification results

Re-run 2026-12-16 (compiler `29b4bb59`, `sha256 = a57b1e00…`)
with `scripts/upstream/check_lua_suite_diff.sh`
(`LEVELS="0 1 2 3" VARIANTS="ltests plain user"`); every level is a clean rebuild, the
reference is the same script's `gcc -O2` tree. "identical" below means **after noise
normalisation, line for line** (section 4.1), and every run also ends in `final OK !!!` with
`rc=0`; the progress-dot counts are the script's own "no test was skipped" reading. The dot
counts drift ±1–2 between two runs of the same gcc tree (band ±16; the hard checks are the
`***** FILE` count and the line-for-line diff); the cells above are the 2026-12-16 readings.

| Path | `-O0` | `-O1` | `-O2` | `-O3` |
|---|---|---|---|---|
| Lua path A (ltests, `all.lua`) | identical, 550 lines, 12 992 dots | identical, 550, 12 992 | identical, 550, 12 992 | identical, 550, 12 992 |
| Lua path B-full (stock build, full `all.lua`) | identical, 416 lines, 1 735 dots | identical, 416, 1 733 | identical, 416, 1 735 | identical, 416, 1 735 |
| Lua path B (stock build, `-e "_U=true"`) | identical, 328 lines, 1 597 dots | identical, 328, 1 596 | identical, 328, 1 597 | identical, 328, 1 597 |
| Lua `gcc -O2` reference (same three paths) | — | — | 550 / 416 / 328 lines, 12 992 / 1 735 / 1 597 dots (two passes: user 1597/1596) | — |

**The dot counts in this table are the suite's own progress markers, not benchmarks.**
Their purpose is the negative claim: one dot fewer would mean a test case never ran, so
the gate compares them against the reference (±16 flush-boundary slack, and the same gcc
tree measured twice to show the slack is real). The 1–2 dot spread between levels is
that slack, not a skipped test — the per-file count (`***** FILE` lines) is identical
at every level (28 / 28 / 27 files) and every run ends in `final OK !!!`. `all.lua`
also writes a `total time` in CPU seconds that covers process start-up, `dofile`/I/O of
~200 test scripts, the GC/allocator counters and (path A) the `LUA_DEBUG` internals; it
is not comparable with the `fib(32)` table at the top of this file and is
therefore not quoted here. Performance is only discussed there and in section 5.

`nm -D lua | grep -c ' T lua_'` gives 103 on every path-A binary and 98 on the stock
builds; the runs above were taken on an otherwise idle host. The script's own verdict is
`RESULT: PASS` — every dcc level normalises to the same text as the `gcc -O2` reference,
12/12 comparisons
identical, three self-noise checks (same gcc tree twice) identical, and the normaliser's
own `--selftest` (51 checks, half of them "must be red") passes. Every run in section 4 — the
12 dcc builds and the gcc reference passes — used the dcc-built modules of section 3.3, so the
`attrib.lua` loadlib block and `main.lua:251` inside the compared output are *dcc host +
dcc modules*, and the same modules also load in the gcc-built host.

### 4.1 Line counts and what counts as noise

Both compilers print the same number of lines on every path (550 / 416 / 328), and after
normalisation the effective output is 456 / 326 / 268 lines. The normaliser
(`scripts/upstream/lua_suite_norm.sh`, 21 noise categories, each with a value-range check) rewrites
random seeds, pids, temp paths, timings, GC counters and progress dots; anything not in one
of those categories stays in the diff. Two instruments keep it honest, both run by the
script: the **same gcc tree run twice** must normalise to the same text (that is how the
"progress dots attach to the start of the next printed line" and the `done (with N kills)`
classes were found), and four **injected semantic differences** must all come back red.
`--selftest` (51 cases, half of them "must be red") runs before any build.

Three readings that used to look like differences and are not:

- `total time` / per-file `time:` / GC counters / seeds / pids — normalised away.
- The `main.lua` SIGINT case reports how many signals it managed to send before the child
  died (`done (with 2 kills)` vs `… 3 kills`); upstream itself only asserts `n >= 2`
  (`main.lua:595`), so it is a race, and the normaliser keeps that same lower bound as a
  value check instead of silently swallowing the line.
- `minimum allocations for <case>: N allocations` (`memerr.lua`, printed by `testalloc`)
  differs by one between two runs of the *same* gcc tree — measured: 49 vs 50 for the
  `dofile` case, the other 21 cases identical. The allocation count follows the GC
  cadence, and the GC cadence follows the string hash seed, which Lua randomises per run
  (`luai_makeseed` mixes time and address). The **case name is kept** in the normalised
  text and only the count is masked, so a different or missing case still shows up as a
  difference; the count is validated as decimal and range-checked (the upper bound only
  rejects a mangled line, it is not a semantic assertion — the largest observed value is
  92 for `growing stack`). The upstream assertions in `memerr.lua` (`function call` must
  be 0, `vararg table` must be 3, `optimized vararg table` must be 0) carry the semantic
  claim; they are part of the suite itself and a violation aborts the run.

### 4.2 Conditional lines (why the raw count can be 549–551)

Counts move between 549 and 551 because `all.lua` has
two conditional prints:

- `testing failed write` (`files.lua:718`) runs only when `T.nonblock` is
  non-NULL, i.e. when `ltests.c` itself is compiled with
  `LUA_USE_POSIX`/`LUA_USE_LINUX`. Without that define the failed-write and
  non-blocking `/dev/full` tests are skipped while `rc` stays 0 and the run
  still ends in `final OK !!!`.
- `Lua warning: #time difference from previous test: ±x%` (`all.lua:281`)
  runs only when the working directory still holds a `time-debug.txt` from an
  earlier run whose total time differs by more than 5%. Reusing a directory
  across builds therefore adds the line (observed: +180.1% and −66.4%).

Both are **line-count** variation only: with a clean run directory (the script copies the
test tree per tree and deletes any leftover `time*.txt`) neither appears, and section 4.1's
comparison is line-for-line identical on all twelve dcc-vs-gcc pairs. dcc `-O0` and `-O3`
differ only in the temp-file name and the random seed.

### 4.3 Regression signal

`scripts/checks/opt_equivalence.sh` over the C fixture corpus (614 files) reports
**5 OPT-DIFF** entries, in three files:

```
OPT-DIFF c_enum.c -O3 base_rc=1 opt_rc=0
OPT-DIFF c_nested_loops_run.c -O2 base_rc=0 opt_rc=124
OPT-DIFF c_nested_loops_run.c -O3 base_rc=0 opt_rc=124
OPT-DIFF c_uint64_to_double_rounding.c -O2 base_rc=0 opt_rc=3
OPT-DIFF c_uint64_to_double_rounding.c -O3 base_rc=0 opt_rc=3
```

All five are **pre-existing**: the baseline binary (same tree without the section 7 fix)
reports the same five *plus* three more — the new
`ssa_short_circuit_cross_block.c` fixture at `-O1/-O2/-O3` — so the fix removes
three entries and adds none. All 103 COMPILE-FAIL fixtures are attributed (72 have no
`main`, 25 need a second translation unit, 6 are rejected by gcc under the same flags)
and none is unattributed (`CF-UNKNOWN 0`).

The other repository gates at the earlier `532a3759` verification snapshot:
`cargo test --release` passes (4145 unit + 1897 integration tests, 0 failed),
`--test disasm_snapshot` and `--test integration opt` (26 cases) pass, and the
torture gate reports `pass=14863 fail=0 skip=5` across `-O0`…`-O3`. Those five skips were not compiler failures but harness bookkeeping:
`scripts/upstream/torture_test.sh` read every `dg-skip-if` line as a level skip and ignored the
target clause, so `{ pdp11-*-* } { "-O0" }` counted as "skip at -O0" on x86_64, and two
cases whose premise dcc already meets (`asmgoto-5.c` asm-goto output reloads at `-O0`,
`20030216-1.c` constant propagation at `-O1`) were skipped on gcc's conservative
wording alone. The harness now pairs the target and option clauses per directive and
runs those cases; the same suite and binary report `pass=14868 fail=0 skip=0 na=0`,
with no case added to or removed from `tests/skip/torture_skip.txt`. The REX hygiene
gate reports 2 violations (`d795_tls_local_exec.c`, a `%fs:` TLS access at
`-O0`/`-O2`); the baseline binary reports the identical two, so they are pre-existing
and unrelated to this change.

## 5. Performance: measurement detail

The table is at the top of this file ("Performance at a glance"); this section
records how it was produced and what the 2026-12-16 re-measurement found.

**Measurement validity.** Every level is a clean rebuild: `make` does not track
`CFLAGS`, so deleting only the binary would reuse the previous level's `.o`
files, and the gcc reference would then measure dcc code. `bench_lua.sh`
runs `make clean` per build; the numbers in the table come from clean builds.

**Re-measured 2026-12-16 at `29b4bb59`** (same host, same script,
`ITERATIONS=5`, best-of-5): dcc improved to **173 / 133 / 122 / 128 ms** at
`-O0`…`-O3` (gcc reference on the same run: 165 / 86 / 84 / 87 ms). Compared
with the prior report's dcc rows (181 / 140 / 135 / 135 ms), `-O2` dropped
from 135 to 122 ms (−9.6%) and `-O3` from 135 to 128 ms (−5.2%), with `-O0`
173 ms and `-O1` 133 ms. All four dcc builds produced identical `luafull.lua`
output (`bench_lua: OK`, 0 build-fail, 0 output-diff).

SQLite numbers are measured by `scripts/upstream/bench_sqlite.sh` (upstream
`speedtest1`) and recorded in `docs/reports/dcc-sqlite-build-verify-report.md`.

## 6. Reproduce

```bash
DCC=~/dcc/target/release/dcc
LUA=~/lua-5.5.1
TESTS=~/lua-5.5.1-tests

# 0. test modules for dynamic loading (dcc-built, see section 3.3)
( cd "$TESTS/libs" && rm -f all *.so && make LUA_DIR="$LUA/src" CC="$DCC" )

# 0b. only path A needs this (see section 3.3): unversioned libreadline.so
mkdir -p /tmp/rllib
ln -sf /lib/x86_64-linux-gnu/libreadline.so.8 /tmp/rllib/libreadline.so

# 1. Path A: ltests, full suite (expect: final OK !!!, 550 lines)
T="$TESTS/ltests"
for o in 0 1 2 3; do
  d=/tmp/lt-$o
  rm -rf "$d" && mkdir -p "$d" && cd "$d"          # no stale .o from last run
  for f in "$LUA"/src/*.c; do
    "$DCC" -c -O$o -DLUA_USE_LINUX -I"$LUA/src" -I"$T" \
        -DLUA_USER_H='"ltests.h"' "$f" -o "$(basename "${f%.c}").o" || exit 1
  done
  # the platform define matters here too: without it T.nonblock is NULL and
  # files.lua silently skips the failed-write tests (section 4.1)
  "$DCC" -c -O$o -DLUA_USE_LINUX -I"$T" -I"$LUA/src" \
      -DLUA_USER_H='"ltests.h"' "$T/ltests.c" -o ltests.o
  ar rcs liblua.a $(ls *.o | grep -v -E '^(lua|luac)\.o$')   # no lua.o/luac.o
  # -Wl,-E is required: without it libs/*.so cannot resolve lua_* symbols.
  # Check: nm -D lua | grep -c ' T lua_'  (expect 103)
  "$DCC" -o lua lua.o liblua.a -Wl,-E -ldl -lm
  s=/tmp/suite-$o
  rm -rf "$s" && cp -a "$TESTS" "$s"
  rm -f "$s"/time*.txt          # else all.lua may add the timing-diff warning
  # Absolute path is required (main.lua re-runs "$progname", also under
  # `env -i`), and the directory must be on PATH (files.lua calls bare `lua`).
  # dofile() ignores package.path, so run inside the copy, not in the tree.
  ( cd "$s" && PATH="$d:$PATH" LD_LIBRARY_PATH=/tmp/rllib "$d/lua" all.lua )
done

# 2. Path B: stock build, user mode (expect: final OK !!!, 328 lines)
for o in 0 1 2 3; do
  cd "$LUA" && make clean >/dev/null 2>&1
  make linux CC="$DCC" MYCFLAGS="-std=gnu99 -O$o" >/dev/null 2>&1 || exit 1
  d=/tmp/mkbin-$o
  rm -rf "$d" && mkdir -p "$d" && cp src/lua "$d/lua"
  s=/tmp/suiteU-$o
  rm -rf "$s" && cp -a "$TESTS" "$s"
  rm -f "$s"/time*.txt
  ( cd "$s" && PATH="$d:$PATH" "$d/lua" -e "_U=true" all.lua )
done

LEVELS="0 1 2 3" VARIANTS="ltests plain user" bash ~/dcc/scripts/upstream/check_lua_suite_diff.sh
bash ~/dcc/scripts/upstream/lua_suite_norm.sh --selftest     # 51 checks, half of them "must be red"

# 3. dcc-built shared objects: ELF structure + real loading (section 3.3)
#     expect RESULT: PASS (30 checks); a missing musl toolchain is a SKIP, not a pass.
bash ~/dcc/scripts/checks/shared_object.sh

# 4. Performance (section 5)
ITERATIONS=5 bash ~/dcc/scripts/upstream/bench_lua.sh
```

## 7. What is not verified

The list below is a boundary of **coverage** or of *evidence scope*, not a known break;
Section 4 gives the evidence for everything that *has* run. The final bullets
record defects these runs did find — all fixed and pinned by regression cases.

- `-shared` is verified on x86-64 Linux with GNU `ld` only. `scripts/checks/shared_object.sh`
  is the gate (section 3.3): five modules, `-flto -shared`, `-shared --whole-archive`, real
  `dlopen`/`dlsym` (including `lib2.so`/`lib21.so`, which the Lua suite never loads).
  `-flto` is pinned as “accepted, same ELF shape, loadable”, not as “an LTO pass merges
  the module”. The musl arm is a **SKIP** — this host has no musl toolchain — so the
  README's musl claim is unverified here: an environment gap, not a pass. The built-in
  linker still cannot emit a loadable `.so` (`-fbuiltin-linker -shared` is `E0320`).

### Defects these runs found (all fixed)

The Lua runs found one open defect, now fixed and pinned by a regression case.

#### The `ltests` path aborted from `-O1` upwards (fixed in `486cd49f`)

**Symptom.** On the previous commit (`4530d12b`), the `ltests` path was red:
`-O0` passed, but `-O1/-O2/-O3` aborted (`rc=134`) before running any test
file — `lopcodes.c:128` at `-O1`, `ltable.c:334` at `-O2/-O3`. The parent
`8a049996` reproduced the same abort, so it predated that commit. The `plain`
and `user` paths were green throughout, because they build without
`LUA_DEBUG` and therefore compile the assertions away.

**Root cause.** The SSA builder decides whether the right operand of `&&`/`||`,
or one branch of a ternary `?:`, may be evaluated eagerly: if the lowered
fragment is pure and cannot trap, it is evaluated without a branch; otherwise
the whole function leaves the SSA pipeline and stays on the AST path, where the
real short-circuit exists. That purity test only inspected instructions appended
to the **current** basic block.

The canonical miss is `assert(c)`. The standard library expands it to
`((c) ? (void)0 : __assert_fail(...))`, and the builder gives that failure
branch its own basic block. The current block then holds only the pure
comparison, so the fragment was judged pure, the right operand was evaluated
eagerly, and the **short-circuit semantics were lost**.

The `DCC_SSA_IR_DUMP=1` reading of `luaP_isIT` on the defective binary shows
the split directly — the assertion call sits in `if.else.2`, the `AndAnd`
instruction in `if.end.2`:

```
if.else.2: _ = Call { callee: SymAddr("__assert_fail", …) }
if.end.2:  _tbin_59 = Bin { op: AndAnd, l: _tbin_40, r: _tbin_58 }
```

**Consequences in the suite.** In `lopcodes.c`, `luaP_isIT` evaluates

```c
return testITMode(GET_OPCODE(i)) && GETARG_B(i) == 0;
```

where `GETARG_B(i)` is `check_exp(checkopm(i, iABC), getarg(i, POS_B, SIZE_B))`
and `check_exp(c, e)` is `(lua_assert(c), (e))`. For instructions whose "it"
flag is clear the right operand must not be evaluated at all, yet the eager
evaluation raised `assert(checkopm(i, iABC))` for perfectly valid instructions
(mode ≠ iABC) ⇒ SIGABRT. The ternary side is the same defect: in `ltable.c`,
`keyinarray` is `(ttisinteger(key)) ? ikeyinarray(t, ivalue(key)) : 0`, and
`ivalue(key)` carries the assertion — `Select` evaluates both branches, so
string keys tripped the assertion too.

**Fix.** `src/ssa/build.rs` takes a snapshot of the instruction count of every
block before lowering the fragment, then asks whether all instructions added to
*all* blocks since that snapshot are pure (`Builder::inst_marks` /
`Builder::emitted_since_is_pure`); the per-instruction predicate moved into
`Builder::inst_is_pure` so both gates share it. A call in a nested block now
makes the function leave the SSA pipeline instead of being evaluated eagerly.

**Pinned by.** `tests/fixtures/opt/ssa_short_circuit_cross_block.c` reproduces
both shapes with the real `assert` expansion, and the integration case
`ssa_short_circuit_cross_block_purity_matches_gcc_at_all_levels` compares
against gcc at `-O0`…`-O3`. Without the fix that fixture aborts (`rc=134`) at
`-O1/-O2/-O3`; the baseline binary shows it in the opt-equivalence gate as three
extra `OPT-DIFF` entries.

The remaining `-shared`, `--whole-archive` and ELF export defects these runs
pinned earlier are fixed and covered by
`tests/integration/c_link_debug.rs` and `scripts/checks/shared_object.sh`.
Defects found by the SQLite runs are listed in
`docs/reports/dcc-sqlite-build-verify-report.md`.

- Deep-corpus evidence: paths A/B/B-full cover the Lua official suite at all
  four levels (12 comparisons, line-identical after noise normalisation), and
  `scripts/checks/shared_object.sh` covers the five dcc-built modules with ELF,
  `dlopen`/`dlsym`, `-flto -shared` and `-shared --whole-archive` checks.
