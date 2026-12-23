# dcc: SQLite verification

**Gate 1 (correctness) PASS; gate 2 (per-file) FAIL (2 issues — the same six
pre-existing diffs at `-O0` and at `-O2`, last per-file snapshot 2026-12-13).**
The `-O2` crash family that used to make gate 1 red is **fixed**
(2026-12-13): the SSA physical-register-home allocator handed one register
number to two live locals, so 12 test files died with SIGSEGV and three more
(`vtabH-3.0`…`-3.2`) failed with a bogus `SQL logic error`. That family was a
**regression introduced by `f20264b8`** (address-escape scoping), bisected on
2026-12-13 and fixed by a second live-range criterion on the rebuilt AST.
Host: Linux x86-64, 8 cores, gcc 13.3.0.
Latest gate re-run 2026-12-16: dcc `33484dcb` (compiler code `29b4bb59`),
`sha256 a57b1e00bef00cd3822821bb85cd1c586c9101cc9ae10ca9b95ae4be8e7efba3`.

Two gates, two verdicts:

| gate | verdict |
|---|---|
| `scripts/upstream/check_sqlite_verify.sh` (`-O0` and `-O2`, re-run 2026-12-16) | `RESULT: PASS` — the speedtest1 content hash, all six result families, rtree/json/star and `select1`…`select5` are byte-identical to gcc at both levels; `test/wal3` (which used to SIGSEGV) runs to completion with 490 tests and 0 errors |
| `scripts/upstream/check_sqlite_suite.sh` (per-file, `-O0` and `-O2`; latest snapshot 2026-12-13) | `RESULT: FAIL (2 issue(s))` — the **same six** diffs at `-O0` and at `-O2` (was: six at `-O0`, nine at `-O2`, plus 12 files that crashed at `-O2`); not re-run on 2026-12-16 |

The six remaining failures are **not** new: the baseline binary (the same tree
at commit `4530d12b`, i.e. without the SSA fix `486cd49f`) fails the identical
six, with the identical values. They are open upstream-behaviour gaps,
listed under "Latest" below.

The nine that were reported before are now **six**: `vtabH-3.0`…`-3.2` were
never a separate upstream gap — they were symptoms of the same
physical-register-home collision (a clobbered home raised `SQL logic error`
inside the virtual-table constraint path) and pass now that the collision is
fixed.

"Pre-existing" describes provenance, not acceptability. The six are real
semantic differences in code that dcc generated: SQLite reads back state
that dcc's binary produced, and it does not match what gcc's binary
produces. They are open correctness defects to be fixed, not waived; the
gate stays red until they are.

## Performance at a glance: dcc vs gcc at all four levels

SQLite 3.54.1, `speedtest1 --verify --testset main,cte,orm,fp --memdb :memory:`,
median of 5 interleaved rounds, both compilers rebuilt from clean at every
level (`scripts/upstream/bench_sqlite.sh`, re-run 2026-12-16 at `33484dcb`).
`1.00×` would be parity.

| level | gcc | dcc | dcc / gcc |
|---|---:|---:|---:|
| `-O0` | 8346 ms | 10942 ms | 1.31× |
| `-O1` | 4774 ms | 7926 ms | 1.66× |
| `-O2` | 4123 ms | 7585 ms | 1.84× |
| `-O3` | 4051 ms | 7627 ms | 1.88× |

- gcc gains most at `-O0` → `-O1` (8346 → 4774 ms, −43%), another 14% at
  `-O2`, then flattens (`-O3` 4051 ms).
- dcc gains at `-O0` → `-O1` (10942 → 7926 ms, −28%), another ~4% at
  `-O2`, and is flat at `-O3` (7627 ms).
- So the gap is narrowest at `-O0` (1.31×) and settles at 1.84–1.88× from
  `-O2` on. Quote `-O2`: **1.84× gcc**.
- All eight builds produce the same verification hash
  `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`.

Measurement recipe and caveats: "Performance: measurement detail" below.

## 2026-12-16: current HEAD re-measurement

Current compiler: `33484dcb` (compiler code `29b4bb59`),
`sha256 a57b1e00bef00cd3822821bb85cd1c586c9101cc9ae10ca9b95ae4be8e7efba3`,
gcc 13.3.0, source `/root/sqlite-src-3540100` (SQLite 3.54.1), host
Linux x86-64, 8 cores. Full benchmark output is in the run log
`bench_sqlite.sh` (`COMPILE_ROUNDS=3 RUN_ROUNDS=5`).

### Runtime and correctness

`speedtest1 --verify` median of 5 interleaved rounds, ms:

| level | gcc | dcc | dcc / gcc |
|---|---:|---:|---:|
| `-O0` | 8346 | 10942 | 1.31× |
| `-O1` | 4774 | 7926 | 1.66× |
| `-O2` | 4123 | 7585 | 1.84× |
| `-O3` | 4051 | 7627 | 1.88× |

All eight binaries (gcc/dcc × O0..O3) produce
`Verification Hash: 65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`.
Compared with the 2026-12-13 current-HEAD table above, `-O2` drops from
8654 to 7585 ms and `-O3` from 8755 to 7627 ms; the dcc/gcc ratio improves
from 2.15× to **1.84×** at `-O2`.

### Compile time and peak RSS

`sqlite3.c + shell.c` single-command build (`bench_sqlite.sh` compile
phase, median of 3 interleaved rounds, one clean build per sample):

| level | gcc ms | dcc ms | dcc/gcc speed | gcc peak RSS | dcc peak RSS |
|---|---:|---:|---:|---:|---:|
| `-O0` | 3477 | **2841** | 1.22× faster | 286784 KB | 377980 KB |
| `-O1` | 10274 | **6457** | 1.59× faster | 348020 KB | 446224 KB |
| `-O2` | 21472 | **11976** | 1.79× faster | 374336 KB | 493812 KB |
| `-O3` | 28346 | **12020** | 2.36× faster | 372612 KB | 497392 KB |

The separate four-level compile gate (`scripts/upstream/check_sqlite_compile_perf.sh`,
median of 3 rounds, `sqlite3.c` alone) passed at the same compiler commit:
dcc O0/O1/O2/O3 = **2355 / 5399 / 9337 / 9376 ms**, all within the gate
limits.

### Correctness gate re-run

`scripts/upstream/check_sqlite_verify.sh` with freshly built `testfixture` objects
(`LEVELS="0 2"`, current dcc SHA before/after unchanged): **`RESULT: PASS`**.
- `select1.test`…`select5.test` result lines are byte-identical to gcc at
  `-O0` and `-O2`; all report 0 errors.
- Family samples (`mmap1/2/3`, `wal2/3/9`, `where2/3`, `join`, `join5`,
  `index`, `index2`, `session1/3`) are line-identical to gcc at `-O0` and
  `-O2`, 0 errors.
- `speedtest1 --verify` hash equals gcc at `-O0` and `-O2`.
- `rtree`, `json`, `star` step sequences and `.dump` content hashes match
  gcc at both levels, with `PRAGMA integrity_check = ok`.

## 2026-12-13: current HEAD vs the recorded baseline — faster at every level

The 2026-12-13 comparison used the **2026-12-10** baseline (dcc `9778e4c1…`,
commit `5fdc69e9`). This section re-measures against it with the same workload,
same source tree, and **both dcc binaries built and interleaved in one
session** so the comparison is not cross-session (the ±5% drift caveat
below does not apply to the deltas here). The current top table is the
separate 2026-12-16 run above.

- current dcc: commit `f2112b2a`, `sha256 52c72d5bbb1d546352f7d3bd04794ec99465cf11a78e99ae6399b26461891018`
- baseline dcc rebuilt from `5fdc69e9`: `sha256 cb2c135dd864e0986803a9601a0fc1ecfa5c201f83e4a6b9863532522e3d1c7b`
  (the report's `9778e4c1…` was built from a *dirty* tree, so it is not
  byte-reproducible; the rebuilt clean binary is the comparable artifact)
- gcc 13.3.0, host Linux x86-64, 8 cores, source `/root/sqlite-src-3540100`

### Runtime: 7 interleaved rounds, 12 configurations

| level | gcc | dcc baseline | dcc current | current vs baseline | current / gcc | baseline / gcc | same-direction samples |
|---|---:|---:|---:|---:|---:|---:|---:|
| `-O0` | 8189 ms | 11902 ms | **11448 ms** | **−3.81%** | 1.40× | 1.45× | 7/7 |
| `-O1` | 4651 ms | 9129 ms | **8889 ms** | **−2.63%** | 1.91× | 1.96× | 7/7 |
| `-O2` | 4027 ms | 9011 ms | **8654 ms** | **−3.96%** | 2.15× | 2.24× | 7/7 |
| `-O3` | 4015 ms | 9060 ms | **8755 ms** | **−3.37%** | 2.18× | 2.26× | 7/7 |

**Every level is faster, and every level's improvement is in the same
direction in every single sample** (7/7 per level, 28/28 overall) — this is
not a noise artefact. An independent second `-O2` batch (5 rounds, separate
session) reproduced it: baseline 9016 ms vs current 8636 ms (−4.2%).

The dcc/gcc ratio improves from 2.24× to 2.15× at `-O2`, and the
four-level aggregate moves 2.08× → 2.03×.

### Dynamic instruction count: the low-noise confirmation

Wall clock alone cannot resolve sub-1% changes on this workload (see the
"measurement floor" section below). callgrind gives the unambiguous
number — `--testset main`, whole run:

| build | callgrind Ir | vs baseline |
|---|---:|---:|
| gcc `-O2` | 16 712 131 052 | — |
| dcc baseline `-O2` | 43 753 597 029 | — |
| **dcc current `-O2`** | **40 412 365 309** | **−3 341 M (−7.64%)** |

The dynamic instruction count drops **7.64%**, far more than the 3.96%
wall-clock gain: part of the removed work was cheap (well-predicted,
parallel) and part was expensive, and the wall clock reflects the mix.
This is the strongest single piece of evidence that the improvement is
real.

### Static effect on `sqlite3.c`

Two builds of the same TU. The *plain* column is the report's historical
TU (`sqlite3.c` alone, so the gcc reference 218 879 matches the number
recorded above); the *runtime* column adds the benchmark's
`-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1`.

| TU | build | instructions | vs baseline | `(%r13)` frame refs |
|---|---|---:|---:|---:|
| plain | gcc `-O2` | 218 879 | — | 2 610 |
| plain | dcc baseline `-O2` | 402 835 | — | 102 644 |
| plain | **dcc current `-O2`** | **384 955** | **−17 880 (−4.44%)** | 106 366 (+3.6%) |
| runtime | gcc `-O2` | 227 191 | — | 2 666 |
| runtime | dcc baseline `-O2` | 418 017 | — | 106 755 |
| runtime | **dcc current `-O2`** | **399 346** | **−18 671 (−4.47%)** | 110 560 (+3.6%) |

Per level (runtime TU): `-O0` 372 956 → **350 593** (−5.99%),
`-O1` 385 693 → **367 746** (−4.65%), `-O2` −4.47%, `-O3` 419 043 →
**400 299** (−4.47%).

### Why the frame-reference count went *up* while everything got faster

The `(%r13)` count rises 3.6%, which looks like a regression but is not.
Breaking the frame accesses down by shape (plain TU):

| shape | baseline | current | delta |
|---|---:|---:|---:|
| `movslq` load (8-byte sign-extended) | 14 119 | **0** | **−14 119** |
| 8-byte-ish frame access (incl. `cmpq`, `leaq`) | 14 414 | **2 715** | −11 699 |
| 4-byte-ish frame access | 88 230 | **103 651** | +15 421 |

The 32-bit value model (`DCC_INT32`, commit `f2112b2a`) retires the
"load an `int` as 64-bit sign-extended" shape entirely: 14 119 `movslq`
frame loads become 14 119 ordinary 32-bit loads. The frame is *touched
the same number of times*, but each touch moves **half the bytes**, and
the sign-extension instruction disappears. Counting instructions that
mention `(%r13)` cannot see that, which is why the raw count rose while
the dynamic instruction count fell 7.64%.

Per-function attribution of the frame delta (plain TU, top 3):
`sqlite3VdbeExec` +978 frame refs / −809 instructions, `sqlite3_randomness`
+297 / −120, `jsonTranslateTextToBlob` +105 / −415. The pattern is the
same everywhere: the same slot is read with a narrower load.

### Compile time also improved

`sqlite3.c` single-TU wall clock, same host, one run per cell:

| level | gcc | dcc baseline | dcc current |
|---|---:|---:|---:|
| `-O0` | 2754 ms | 3745 ms | **2348 ms** |
| `-O1` | 8113 ms | 7461 ms | **5780 ms** |
| `-O2` | 17585 ms | 9554 ms | **8232 ms** |
| `-O3` | 23975 ms | 9695 ms | **8189 ms** |

dcc is now 2.1× faster to compile than gcc at `-O3` (was 2.5× slower on the
baseline at `-O0`, 0.4× faster at `-O3`).

### Correctness

All 12 builds (gcc / baseline dcc / current dcc × `-O0`..`-O3`) produce the
same verification hash
`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`.

`scripts/upstream/check_sqlite_verify.sh` at `-O2` on the current binary:
**`RESULT: PASS`** — `speedtest1 --verify` hash equals gcc, and the
`select` / family / `session` / `rtree` / `json` / `star` result families
are byte-identical to the gcc reference (rtree/json/star content hashes
`b36c386a…`, `5a70fefb…`, `248453ac…` on both compilers).

### Where the gain comes from: per-commit attribution

The baseline→HEAD range contains 33 commits. Rebuilding the two commits
that carry the int-model work isolates the contribution (same recipe, one
interleaved batch of 7 rounds, five binaries rotated):

| build | commit | `sqlite3.o -O2` insns | runtime median | vs previous stage |
|---|---|---:|---:|---:|
| gcc | — | 227 191 | 4018 ms | — |
| dcc baseline | `5fdc69e9` | 418 017 | 9004 ms | — |
| + 32-bit int model (opt-in) | `b40bb43d` | 410 885 | 8862 ms | −1.58%, 7/7 same direction |
| + SSA/label work | `a2dbce15` | 401 197 | 8815 ms | −0.53%, 3/7 same direction (inside noise) |
| **+ int32 value model landed** | **`f2112b2a`** | **399 346** | **8667 ms** | **−1.68%, 7/7 same direction** |

The single largest contributor is `f2112b2a` — the commit that made the
32-bit int model the **default** and folded frame-resident `a = a op imm`
into one memory ALU. `b40bb43d` (the same model, opt-in) contributes
−1.58%. The middle stage (`a2dbce15`) is inside the noise floor at
3/7 same direction, so it is not claimed as a win.

Cumulative: 9004 → 8667 ms (**−3.74%**), dcc/gcc 2.24× → **2.16×**.

### What this section does *not* claim

The per-file SQLite suite (`scripts/upstream/check_sqlite_suite.sh`) was **not**
re-run for this comparison. The nine open per-file defects listed below are
unchanged by this work and remain open; the numbers here say nothing about
them either way.

> Later correction (fourth pass, below): three of those nine —
> `vtabH-3.0`…`-3.2` — were not upstream gaps at all but symptoms of the
> physical-register-home collision, and are fixed now. Six remain open.


## 2026-12-13 (second pass): small-size `memcpy` inlining — −3.23% at `-O2`

The root-cause analysis in `docs/reports/dcc-codegen-quality-gap.md` ranked
"inline small constant-size `memcpy` calls" first: gcc expanded them into
mov sequences, dcc called libc for every one, and the **dynamic** call count
was 2.35× gcc's on the hot paths.

**What changed** (`src/codegen/x86_64/special/builtins.rs`): when the length
argument of `memcpy` / `__builtin_memcpy` is a compile-time constant in
`[0, 32]`, dcc now emits an exact-length load/store sequence instead of a
libc call (8/4/2/1-byte widths, no over-copy, no `rep movsb`). The
threshold is `DCC_INLINE_MEMCPY_MAX` (default 32, 0 disables) so the effect
can be A/B'd with one binary.

**Baseline for this section** is commit `c9fb0f7a`, rebuilt from a clean
worktree (`/tmp/dcc-head`) so both sides are in one interleaved session.

### Runtime: 4 configurations, 7 interleaved rounds, `-O2`

`speedtest1 --verify --testset main,cte,orm,fp --memdb :memory:`, order
rotated every round.

| configuration | median | min | max | vs baseline |
|---|---:|---:|---:|---:|
| `head-2` (baseline `c9fb0f7a`) | 8641 ms | 8618 | 8717 | — |
| `mc0-2` (address-escape scoping only) | 8749 ms | 8676 | 8799 | +1.25% (0/7 same direction) |
| **`new-2` (both changes + the ABI fix)** | **8362 ms** | 8289 | 8457 | **−3.23% (7/7 same direction)** |
| `gcc-2` | 4028 ms | 3959 | 4059 | — |

dcc/gcc moves 2.145× → **2.076×**. Every sample of `new-2` is faster than
the paired `head-2` sample.

### Dynamic instruction count (`callgrind`, `--testset main`)

| build | total Ir | libc `memcpy` calls | `__memcpy_avx_unaligned_erms` self Ir |
|---|---:|---:|---:|
| gcc `-O2` | 16 711 630 008 | 24 152 327 | — |
| dcc baseline | 40 412 707 070 | **56 717 706** | 808 582 777 |
| + address-escape scoping only | 41 218 351 229 | — | — |
| **+ memcpy inlining** | **40 891 560 892** | **24 260 189** | **375 985 933** |

The libc `memcpy` call count drops from 56.7 M to 24.3 M — essentially
level with gcc's 24.2 M — and the AVX memcpy body runs half as many
instructions.

### Honest attribution

The two changes in this batch are **separate commits** because they do not
have the same sign:

| change | dynamic Ir | runtime |
|---|---:|---:|
| address-escape scoping (alone) | +1.99% | +1.25% |
| memcpy inlining (relative to the above) | **−0.79%** | **−4.43%** |
| combined (vs `c9fb0f7a`) | +1.18% | **−3.23%** |

The address-escape scoping is a **correctness** fix (it stops a function's
own parameter from losing its register home because an *unrelated* function
in the same program took the address of a same-named variable). It is
**not** a performance win: moving locals into registers costs
memory→register moves, and it also removes the "frame-resident" property
that the `a = a op imm` memory-ALU fold depends on (fold hits on
`sqlite3.o -O2`: 568 → 439). It is committed separately so it can be
reverted on its own.

### A separate ABI defect found on the way

The builtin argument staging (`push64`/`pop64`) wrote **raw** push/pop
bytes, so it never entered the `stack_shift` ledger that the call path
uses to decide how much `sub rsp, N` to emit around a call. With one
staging slot live, a call inside the next argument (`memcpy(g(), buf,
16)`) entered the callee with a frame off by eight bytes — a callee using
`movaps` on an aligned stack slot would fault with #GP. `__builtin_memcpy`
already had the defect; the memcpy inlining widened it to plain `memcpy`
calls. Measured with a callee that reports the alignment of its own
16-byte aligned local: gcc reports 0 everywhere, the raw staging path
reports 8 for `memcpy(g(), buf, 16)` and for `__builtin_memcpy(g(), buf,
16)`. `push_reg`/`pop_reg` now go through the typed `Codegen::push`/`pop`
(same bytes, same gas text, but the ledger follows). On SQLite the fix is
byte-for-byte neutral: `sqlite3.o -O2` differs by 37 instructions over the
whole tuple.

### Static effect (`sqlite3.o -O2`)

| metric | gcc | dcc baseline | dcc after |
|---|---:|---:|---:|
| `call <memcpy>` static sites (linked binary) | 132 | 284 | **187** |
| `sqlite3.o` instructions | 227 191 | 399 346 | 403 949 |
| `(%r13)` frame references | 3 271 | 55 554 | **52 369** |

### Threshold scan

Same binary, only `DCC_INLINE_MEMCPY_MAX` changed (5 interleaved rounds,
medians): 0 → 8748 ms, 16 → 8401 ms, 32 → 8428 ms, 64 → 8394 ms,
128 → 8408 ms. 16/32/64/128 are indistinguishable; 0 is clearly worse.
Default is **32**.

### A near neighbour that was implemented, measured, and dropped

The same treatment was applied to `memset` (constant fill value and length
≤ 32 → build the repeated-byte pattern and store it). It was **reverted**
after the measurement: static memset call sites 313 → 261 and dynamic libc
memset calls 8 641 789 → 6 669 999 (−23 %), but the total dynamic
instruction count fell by only 29.2 M (**−0.07 %**) and the runtime got
**0.8 % worse** (only 1 of 7 rounds faster).

The reason is that a *call count ratio* is not a benefit metric. glibc's
`__memset_avx2_unaligned_erms` is already very cheap for a small size —
removing one call saves about 15 instructions — while the memcpy case saves
about 35 per call (AVX dispatch plus call overhead). And the memsets that
dcc calls 8.6 M times are overwhelmingly **runtime-length** ones: of the
313 static sites in `sqlite3.c`, only 52 have a foldable length.

### Correctness

All four builds produce the same verification hash
`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`.

The `DCC_INT32` / `DCC_INT32_RMW` fallback arms are unchanged: the
frame memory-ALU fold hit count on `sqlite3.o -O2` is 439 (default) /
74 (`DCC_INT32_RMW=0`) / 74 (`DCC_INT32=0`), and `DCC_INT32=0` is
byte-identical to `DCC_INT32=0 DCC_INT32_RMW=0` (the fold is disabled
together with the value model).


## 2026-12-13 (third pass): a real miscompile — "read on the right" is not a compound assignment

`f2112b2a` (the int32 value model + frame RMW fold) introduced a **miscompile**,
not merely a codegen-quality regression: dcc computed `x = 5 - x` as `x -= 5`.

### Root cause

The parser desugars `LV op= R` into `Assign{l: LV, r: Binop{op, …}}` and, for
**commutative** integer operators, swaps the operands so that the RHS is
evaluated first (`x += f()` ⇒ `x = f() + x`, read on the right). "Read on the
right" therefore has two origins:

* the parser's swap — where the expression **is** a compound assignment;
* a user-written reversed expression (`x = 5 - x`) — where it is **not**.

Three sites matched on that shape alone ("one operand of the binop is
structurally equal to the lvalue") and therefore turned the second case into
the first:

| site | effect |
|---|---|
| `src/codegen/x86_64/emit/expr/dispatch.rs` — the single-evaluation compound path (`gen_compound_assign_single_eval`) and the frame RMW fold it feeds (`try_int32_rmw`) | `*p = 5 - *p` computed `old - 5` ⇒ observed **5**, expected **−5**; the frame fold emitted `subl $5, -off(%r13)` |
| `src/ssa/build.rs` — the SSA read-modify-write lowering (`lower_mem_rmw`) | same wrong value |
| `src/opt.rs` — the call-into-assignment rewrite | **not** affected: `Dest::CompoundAssign` rebuilds `op(call, lvalue_read)` / `op(lvalue_read, call)` with the original operand order, so only the (unspecified) evaluation order changes |

Subtraction is **not** commutative, so `5 - x` and `x - 5` are different
values; the fold silently swapped them.

### What SQLite hit

`src/test_md5.c` contains two such expressions:

```c
t     = 64 - t;          /* src/test_md5.c:205 — MD5Update */
count = 64 - 1 - count;  /* src/test_md5.c:249 — MD5Final */
```

Both were folded to the wrong thing (`t -= 64`, `count -= 63`). Consequences,
both observed in the per-file suite:

* every md5 digest was wrong → `bigfile-1.1` "hash mismatch";
* `count` became `0xffffffc3`, so the length handed to `memset` was
  4 294 967 227 ⇒ **SIGSEGV** (`bigfile-1.4`).

The whole-suite fallout was `bigfile-1.1`, `bigfile-1.2`, `bigfile-1.3`
(hash mismatches) and `spellfix4-320`.

### Blast radius inside SQLite (source-level scan of every `x = … - x;`)

| site | affected? | why |
|---|---|---|
| `src/test_md5.c:205`, `src/test_md5.c:249` | **yes** | named local + constant RHS ⇒ hits the frame RMW fold |
| `src/util.c:1468` (`iRound = p->iDP - iRound`) | no | RHS is not a constant and the lvalue has no side effects ⇒ the fold does not apply (latent: it would break if the fold were widened) |
| `src/vdbe.c:2120` (`op = 2*OP_ShiftLeft + 1 - op`) | no | `op` is a `u8` local ⇒ the 32-bit frame fold does not apply |

### Fix

New predicate `semantics::reversed_compound_equivalent(op, ty)`: integer type
(not pointer/array) **and** `Add|Mul|Or|And|Xor` — i.e. exactly the parser's
own swap condition (`src/parser.rs`, the `is_commutative` computation at
line 20933). The two "read on the right" branches in
`src/codegen/x86_64/emit/expr/dispatch.rs` and `src/ssa/build.rs` now require
it.

`Sub`/`Div`/`Mod`/`Shl`/`Shr` are excluded deliberately: they are not
commutative, and `Shl`/`Shr` take their result type from the **left** operand,
so the reversed form cannot be repaired by swapping the IR operands.

Regression fixture: `tests/fixtures/opt/compound_assign_reversed_sub.c`
(local variable, side-effecting lvalue `*p`, struct field, array subscript,
the unsigned md5 shape, plus three reversed controls: `x -= 5`, `x = 5 + x`,
`x = 5 * x`, and one division control `x = 20 / x`). It is referenced by
`tests/integration/opt.rs::reversed_assignment_is_not_compound_assign`,
which runs it at `-O0/-O1/-O2/-O3`.

### Cost of the fix

The benchmark workload is **unaffected**: `sqlite3.o -O2` (same flags:
`-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS`) is **byte-identical**
between the unfixed HEAD binary and the fixed one —

```
5a70720bb0ada3161d7ebba66ba74ff4  sqlite3-buggy.o   (2 600 672 B)
5a70720bb0ada3161d7ebba66ba74ff4  sqlite3-fixed.o   (2 600 672 B)
```

— so the speedtest1 runtime and instruction counts are unchanged by
construction. The only TU whose code changes is the md5 test helper:
`src/test_md5.o` 143 752 B → 143 800 B (+48 B), i.e. two extra instructions
per occurrence, in a cold helper:

```asm
; before (wrong):  subl $0x3f,-0x158(%r13)          ; count -= 63
; after  (right):  mov  $0x3f,%eax
;                   mov  -0x158(%r13),%r8d
;                   sub  %r8d,%eax                  ; count = 63 - count
;                   mov  %eax,-0x158(%r13)
```

### Correctness

Per-file suite (`test/quick.test`, 1432 files, fresh `testdir/` each),
gcc `-O2` baseline = **0 failures**:

| build | failures | files without a summary line (rc≠0) |
|---|---:|---:|
| gcc `-O2` (baseline) | 0 | 0 |
| dcc `-O0` — before the fix | 6 | 21 |
| dcc `-O0` — **after the fix** | **6** | **0** (the whole suite now runs to the summary line) |
| dcc `-O2` — before the fix | 13 | 32 |
| dcc `-O2` — **after the fix** | **9** | 12 |

The four failures the regression introduced are gone at `-O2`
(`bigfile-1.1`, `bigfile-1.2`, `bigfile-1.3`, `spellfix4-320`), and the
remaining set is exactly the nine pre-existing ones
(`temptable2-4.1.4`, `vtabH-3.0`…`-3.2`, `walckptnoop-1.1`…`-1.5`).
At `-O0` the set is the six pre-existing ones
(`temptable2-4.1.4`, `walckptnoop-1.1`…`-1.5`).

The 12 files that still die at `-O2` (SIGSEGV) are **not** related to this
fix — `src/vdbesort.o` is byte-identical before and after it — and they are a
separate, pre-existing defect family (all of them in the sort/index family:
`decimal`, `sort5`, `sort2`, `index4`, `sortfault`, `collate5`, `dbstatus2`,
`vacuummem`, `wal3`, `sort`, `orderby1`, `index5`). The crash is a NULL
dereference inside `vdbeSorterMapFile` (`pFd->pMethods->iVersion` with
`pMethods == NULL`).

> **Update 2026-12-13 (fourth pass, below): that separate family is now
> fixed**, and so are `vtabH-3.0`…`-3.2` from the "nine pre-existing ones"
> above — both were symptoms of the same physical-register-home collision.
> The section is kept as written because it records how the defect was found.

## 2026-12-13 (fourth pass): the physical-register-home collision is fixed

The twelve `-O2` SIGSEGV files are **gone**. The defect was a real
miscompile in the SSA physical-register-home allocator: one register number
was handed to two locals that are simultaneously live, and the later write
clobbered the earlier value.

### Root cause (statement level)

The interference table is computed on the **SSA IR**, but the home is finally
attached to a variable of the **rebuilt AST**. The two live ranges can
disagree, because the rebuild inlines temporaries into their use site and
thereby *defers* a read of a variable:

```
IR:   c.2 = x & 63
      _tcast_1 = (int)c.2        ← the cast is a temporary
      a.1 = x
      a.2 = a.1 + 1
      ret _tcast_1

AST:  c = x & 63;
      a = x; a += 1;
      return (int)c;             ← folded back: the return reads the *variable* c
```

On the IR, `c.2` dies right after its definition (the cast consumed it), and
`a.1`/`a.2` were **sunk below it** by the scheduler (they are dead code:
`sink` is an empty function, so the call was DCE'd and nothing reads `a`).
Two non-overlapping ranges ⇒ one number may be shared. On the rebuilt AST,
`c` is live from the first statement to the `return`, crossing both writes to
`a` ⇒ the two really *are* simultaneously live ⇒ the shared number is wrong
and `return` hands back `a`'s value.

### Fix

A second, independent criterion on the **rebuilt AST**, applied *before* the
homes are delivered (`src/ssa/ast_liveness.rs` +
`src/ssa/regalloc.rs::revoke_ast_live_conflicts`):

| side | criterion | granularity | what it blocks |
|---|---|---|---|
| IR (pre-existing) | `liveness::compute` point-wise interference + the ∀ `ranges_disjoint` test | **per version** | the locals that were never allowed to be live together |
| AST (new) | one side's **write point** must not fall inside the other side's **live span** | **per local** | the locals that only became simultaneously live because the rebuild deferred a read |

Both must hold for a number to be shared. When they do not, the **colder**
local (fewer accesses; ties broken by name, so the outcome is deterministic)
loses its home and falls back to a frame slot — losing one register home
costs a little performance, sharing one costs a **silently wrong value**.

The AST criterion numbers **one position per operation** (a read or a write),
in evaluation order — not one per statement. The statement-level version was
tried first and produced **false positives**: in `z = (a << 2) + (b >> 1)` the
write of `z` and the read of `b` landed on the same number, so `z`'s write was
counted as landing inside `b`'s live span, two locals that could share a
number were split, and the `arithmetic_basic` disassembly snapshot changed
(frame 0x50 → 0x60). Per-operation numbering removed the false positive and
the snapshot is unchanged.

### Cost of the fix

`sqlite3.c -O2`, `DCC_REGALLOC_STATS=1`, per-function sums over 1526
functions. The "before" column is a **separate clean build of the parent
commit** (`b5fb9d60`) in an isolated worktree, so both sides come from the
same machine, the same toolchain and the same source:

| metric | before (`b5fb9d60`) | after |
|---|---:|---:|
| `bound=` (register homes actually handed out) | 3 909 | **3 908** |
| `spill_names=` (overflow-band slots) | 333 | 333 (unchanged) |
| `ast_conflict=` (homes revoked) | column absent | **1** — `vdbeSorterMapFile`, the function that was crashing |

One number is given up, in one function — the one whose value was wrong.

### Regression nails

- Fixture `tests/fixtures/opt/physreg_home_collision.c` (three triggering
  families plus three reverse controls). On the parent-commit binary it
  reports **8 failures**; on the fixed binary and on gcc it prints
  `physreg_home_collision: OK`.
- Test `tests/integration/opt.rs::physreg_home_collision_is_revoked_before_delivery`
  (`-O0`/`-O1`/`-O2`/`-O3`).
- Diagnostic column: `ast_conflict=` in the `DCC_REGALLOC_STATS=1` line.

### The twelve files

Rebuilt with the fixed compiler at `-O2`, all twelve now run to completion
with **0 errors**, and the test counts match the gcc reference item by item:
`sort` 99, `sort2` 11, `sort5` 16, `index4` 9, `index5` 4, `orderby1` 67,
`decimal` 50, `collate5` 38, `dbstatus2` 33, `vacuummem` 7, `wal3` 490,
`sortfault` 32 954.

### Gates on the fixed binary

`cargo test --release` green; `scripts/fixtures/check.sh` green (173
scanned); `scripts/checks/opt_equivalence.sh` 0 `OPT-DIFF`;
`scripts/checks/asm_text_parity.sh` no `PARITY-FAIL`;
`scripts/checks/rex_hygiene.sh` `REX-HYGIENE OK`;
`scripts/checks/reproducible_output.sh` green (14 610 combinations, 3 runs
each).

The two SQLite gates on the fixed binary (`sha256 9fe51424…`):

| gate | verdict |
|---|---|
| `scripts/upstream/check_sqlite_verify.sh` (`-O0` and `-O2`) | **`RESULT: PASS`** — `speedtest1 --verify` hash equals gcc's at both levels; `select1`…`select5`, the twelve family files (mmap1/2/3, wal2/3/9, where2/3, join, join5, index, index2) and the session files are byte-identical to gcc; rtree/json/star content hashes match and `PRAGMA integrity_check` is `ok` |
| `scripts/upstream/check_sqlite_suite.sh` (per-file, `-O0` and `-O2`) | `RESULT: FAIL (2 issue(s))` — the same **six** pre-existing diffs at both levels; `-O2` reaches the summary line (`6 errors out of 601148 tests`, 1432 files) where it previously stopped with 12 files missing one |

### A third symptom: `vtabH-3.0`…`-3.2`

The suite reported **nine** diffs at `-O2` before this fix and **six** after.
The three that disappeared are `vtabH-3.0`, `-3.1` and `-3.2`, which used to
*raise* `Error: SQL logic error` instead of completing the test. They were
never a separate upstream gap: the clobbered register home in the
virtual-table constraint path raised the generic error. All three report `Ok`
at `-O2` now, exactly as under gcc — and the `-O0` and `-O2` failure sets are
identical for the first time.

### Limits of this fix

The change is a **guard**, not a redesign: the number allocation still runs
on the IR, and the guard only revokes a home when the rebuilt AST shows the
two locals are simultaneously live. A trigger that neither criterion sees
would still miscompile. The diagnostic column `ast_conflict=` in the
`DCC_REGALLOC_STATS=1` line is the tripwire: on the whole SQLite tree it
reads **1** (`vdbeSorterMapFile` — the function that was crashing), so the
guard fires rarely and only where it should.

## Per-file suite: SQLite 3.54.1 (latest per-file snapshot, 2026-12-13)

Source: `/root/sqlite-src-3540100`.
Each test file runs in its own process with a fresh `testdir/`; criterion is
the gcc `-O2` baseline.

| build | result |
|---|---|
| gcc `-O2` | `0 errors out of 600731 tests`, 1432 files, 7 skipped |
| dcc `-O0` | `6 errors out of 601148 tests`, 1432 files, 7 skipped |
| dcc `-O2` | `6 errors out of 601148 tests`, 1432 files, 7 skipped |

The suite script's own verdict is `RESULT: FAIL (2 issue(s))` — one issue per
level, namely the diff against the gcc baseline below. The `-O2` level now
**reaches the summary line**: before the physical-register-home fix it stopped
with 12 files missing a summary line (SIGSEGV).

Six test names fail under dcc but pass under gcc, in two files — the **same
six at `-O0` and at `-O2`**:

| file | test | expected | got |
|---|---|---|---|
| `test/temptable2.test` | `temptable2-4.1.4` | `[1]` | `[0]` |
| `test/walckptnoop.test` | `walckptnoop-1.1` / `-1.2` | `[0 298 0]` | `[0 299 0]` |
| `test/walckptnoop.test` | `walckptnoop-1.3` / `-1.4` | `[0 298 298]` | `[0 299 299]` |
| `test/walckptnoop.test` | `walckptnoop-1.5` | `[0 298 0]` | `[0 299 0]` |

The two shapes:

- **`walckptnoop`** reads the frame count back from `PRAGMA wal_checkpoint`.
  dcc's WAL holds **one extra frame** (299 vs 298) after the 1000-row
  `INSERT` in test 1.0, so 1.1…1.5 all report 299.
- **`temptable2-4.1.4`** asserts `PRAGMA temp.page_count` lands in
  `(280, 300)`; dcc's value falls outside that window. Same "off by one
  page" family as the WAL count.

A third shape used to be in this list: **`vtabH-3.0`…`-3.2`**, where dcc
*raised* (`Error: SQL logic error`) instead of completing the test. It is
**fixed** with the physical-register-home collision (see "the
physical-register-home collision is fixed" above): a clobbered register home
in the virtual-table constraint path raised the generic error. The three
tests now report `Ok` at `-O2`, exactly as under gcc — the `-O0` and `-O2`
failure sets are identical for the first time, which is the cleanest
available evidence that the remaining six are a different, upstream-shaped
family.

All six are **pre-existing open defects, not regressions**: the baseline
binary (same tree, commit `4530d12b`, i.e. without `486cd49f`) fails the
identical six with the identical values. Replaying both aggregate logs
through the failure-name extractor gives the same six-name set on both
binaries and an empty set on gcc.

### The 417-test count difference is `tempfault.test`, not a defect

gcc reports 600731 tests, dcc 601148 — 417 more under dcc. The whole
difference sits in one file:

| file | gcc `-O2` | dcc `-O2` | errors |
|---|---:|---:|---|
| `test/tempfault.test` | 14559 tests | 14976 tests | 0 / 0 |

`tempfault.test` runs `do_faultsim_test 1 -faults *`, i.e. it injects a fault
at *every* injection point it reaches; how many points a run reaches depends
on the environment (page count, descriptor availability), not on the
compiler. Both compilers report **0 errors** in it. Every other file's
count is identical.

### The suite's failure-name extractor missed `vtabH`

`scripts/upstream/check_sqlite_suite.sh::extract_fails` only matched the
`! name expected: … got: …` lines. A test that *raises* instead of
mismatching produces no such line — the upstream TCL framework only
summarises it in a trailing `!Failures on these tests: …` line — so
`vtabH-3.0`…`-3.2` were silently absent from the diff and the gate
reported 6 names instead of 9. The extractor now also parses that
summary line; replaying the two archived aggregate logs through the
fixed extractor yields the same nine names on both binaries.

The verification gate (`scripts/upstream/check_sqlite_verify.sh`, `-O0` and `-O2`)
reports `RESULT: PASS`: `speedtest1 --verify` gives the same content hash as
gcc (`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`) at both
levels, and the `select` / family / `session` / `rtree` / `json` / `star`
checks pass with byte-identical result files. The current run covers 3.54.1
at `-O0` and `-O2`.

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

## Performance: measurement detail

The table at the top of this report is from SQLite 3.54.1 amalgamation +
`test/speedtest1.c` from the same tree,
`speedtest1 --verify --testset main,cte,orm,fp --memdb :memory:`,
median of 5 interleaved rounds (one execution per sample), clean builds,
gcc 13.3.0 (`scripts/upstream/bench_sqlite.sh`). The current table was measured
2026-12-16 with dcc
`a57b1e00bef00cd3822821bb85cd1c586c9101cc9ae10ca9b95ae4be8e7efba3`
(commit `33484dcb`), source tree `/root/sqlite-src-3540100`. The
historical 2026-12-10 baseline used
`9778e4c15f98cfb0caeb8138df569e2114ea1f73bb7282bcac14bb670666be79`
(commit `5fdc69e9`) and is preserved in the 2026-12-13 section above.

> **Comparability caveat.** These are separate sessions on a shared box.
> Absolute milliseconds drift by up to ±5% between sessions with
> background load, and what makes an A/B valid is that it is interleaved.
> A plain cross-session difference of **≤2% is noise**, not evidence of a
> code change; only the interleaved tables below should be read as deltas.

`-O3` buys nothing over `-O2`. The gate's own `speedtest1` measurement (a
different amalgamation — the configure-generated one, `best-of-3`) gives
gcc `-O2` 4874 ms and dcc `-O2` 12280 ms, i.e. 2.52×; the absolute numbers
are higher because that build enables more optional features.

The same recipe on the previously reported run (2026-12-09, combined
Lua+SQLite script) gave 8262/4670/4035/3955 ms for gcc and
11814/9045/9051/9020 ms for dcc — every level within 1.7% of the opening
table. That is below the ~2% noise floor noted above, so it is consistent
with the merge of the two benchmark drivers not moving the numbers; it is
not proof that it did not.

### Effect of the 2026-12-09 SSA fix on this workload

Same source tree, same measurement recipe, old binary `9d4092a2…`
(2026-12-05) vs final binary `9778e4c1…`:

| level | dcc before | dcc after | change | gcc before | gcc after |
|---|---:|---:|---:|---:|---:|
| `-O0` | 11710 ms | 11738 ms | +0.2% | 8155 ms | 8144 ms |
| `-O1` | 11816 ms | 9048 ms | **−23.4%** | 4595 ms | 4637 ms |
| `-O2` | 9155 ms | 8958 ms | −2.2% | 3951 ms | 3968 ms |
| `-O3` | 9215 ms | 9010 ms | −2.2% | 3959 ms | 3963 ms |

The gcc columns move by ≤1% between sessions (inside the noise floor), so
the `-O1` drop is not measurement drift: before the fix, dcc `-O1` was
*slower* than `-O0`
(11816 vs 11710 ms) because the SSA front end bailed out on every
short-circuit `&&`/`||` and `?:` and left those functions entirely in
frame slots. The fix (`src/ssa/build.rs`, commit `486cd49f`) makes the
purity test look at **all** basic blocks emitted since the expression
started, not just the current one, so those expressions now enter the SSA
pipeline and get a home register.

`-O0` is unaffected (no SSA there). `-O2`/`-O3` emit **byte-identical**
`sqlite3.o` before and after the fix (table below), so their ~2% movement
is measurement noise, not a code change.

Performance is not part of the correctness verdict.

### The fix does not change SQLite's own codegen

| object | source | pre-fix `4c04e3d2…` | post-fix `9778e4c1…` | identical |
|---|---|---|---|---|
| `sqlite3.o` `-O2` | release amalgamation | `2629f3d2…` (2 634 680 B) | `2629f3d2…` (2 634 680 B) | yes |
| `sqlite3.o` `-O3` | release amalgamation | `3eba5d06…` (2 639 664 B) | `3eba5d06…` (2 639 664 B) | yes |
| `sqlite3.o` `-O2` | configure amalgamation | `0c85fecb…` | `0c85fecb…` | yes |
| `speedtest1.o` `-O2` | configure amalgamation | 348 312 B | 348 320 B | no (+8 B) |

The SQLite library compiles to **byte-identical** objects before and after
the fix; only the upstream benchmark driver `speedtest1.c` — which is where
the short-circuit patterns live — changes, by 8 bytes. That is exactly why
the nine failing tests reproduce bit-for-bit on both binaries: the code
under test is the same code.

> Note when comparing objects across sessions: the benchmark must pin the
> source tree. `/root/sqlite` is SQLite **3.53.4** while
> `/root/sqlite-src-3540100` is **3.54.1**; objects built from the two
> differ in size (e.g. gcc `-O2` `sqlite3.o` 1 481 920 B vs 1 499 064 B) and
> are not comparable.

### Runtime: 2026-12-05 codegen pass

Where the 2.3× lives (callgrind, `--dump-instr=yes`, `--testset main`,
48.19 G instructions executed; per-mnemonic share of the whole run):

| shape | share | note |
|---|---:|---|
| `mov` total | 29.7% | of which frame-slot **load 9.9% + store 8.1%** |
| `add $imm,%reg` | 7.7% | address computation; ~18 k of them feed a self-load |
| `movsx/movzx` | 7.2% | `movslq %eax,%rax` 4.3%, `movzbq/movzwq` 2.9% |
| `push`/`pop` | 5.9% | staging + prologue (`push %r13` 1.0%, `mov %rsp,%r13` 1.1%) |
| `jmp` | 1.8% | |
| `nop` | 1.0% | nop'd callee-save slots in hot prologues |

i.e. the gap is **frame-slot traffic and expression staging**, not the
instruction *selection* of individual operators. Two instruction-level
peepholes that attack the cheapest parts of that list landed:

| change | rule | status |
|---|---|---|
| address-add fold | `add $N,%rX` + `mov (%rX),%rX` ⇒ `mov N(%rX),%rX` (`E9B6/7/BE/BF`, `63`, `8B`; self-load only, `rsp/rbp/r12/r13` bases excluded) | on (`DCC_ADDR_FOLD=0` off) |
| 4-byte nop | patched-out callee-save slots become one `0F 1F 40 00` instead of four `90` | on (`DCC_NOP4=0` off) |
| fall-through `jmp` drop | `jmp L` immediately followed by `L:` | **rejected**, see below |

Interleaved A/B (same machine, 7 rounds each, sqlite 3.54.1 `-O2`,
`--testset main,cte,orm,fp`; the box has background load, so only the
*interleaved* numbers are comparable — absolute ms drift by ±5% between
sessions):

| build | median | vs base | hash |
|---|---:|---:|---|
| base (both off) | 9886 ms | — | unchanged |
| + address fold | 9776 ms | −1.1% | unchanged |
| + fold + 4-byte nop | 9751 ms | −1.4% | unchanged |
| gcc `-O2` (same interleave) | 4136 ms | | `65386787` |

Static effect on `sqlite3.o` `-O2` (same objdump pass, gates off vs on):
instruction count 449 060 → 425 090 (−24 k, −5.3%); `add $imm,%reg`
47 500 → 28 351 (−19 k) — the folded adds all turned into displacements of
loads that were already there.

`jmp L`-to-next-label elimination was implemented and then **reverted**:
`tests/integration/opt_ssa_gate.rs::jmp_to_next_is_still_emitted_after_layout_negative_result`
pins this exact shape with the measured evidence that the same change was
3.8% slower, and with the change in place the sqlite `-S` output also
changed in ways no local benchmark could attribute. It also needs a label
rebase (two labels can sit on the same offset; retracting 5 bytes made a
`jne` land inside a `movsbq`, SIGILL) — the complexity is not worth the
unproven 1%.

Golden baselines refreshed (only the three shapes above; verified by
diffing `-S` and disassembled `.text` of the affected fixtures with the
three gates off vs on):

- `tests/disasm_snapshots_x86_64/*/expected.s`: 14 files, 238 insertions /
  501 deletions.
- `tests/fixtures/g10_{struct,float,stmt_expr}.sha256`: `.text` drift from
  the same pass (`builtin_lowlevel`/`string_const` re-hashed identical).
- `tests/targets/disasm_snapshot.rs`: `nopl` also folds into `<nop padding>` — the
  multi-byte nop is the same "never executed" padding as `90`.

Correctness on the new codegen: `cargo test --release` 4 087 + 1 890 + …
all green (0 failures), `scripts/fixtures/check.sh` green, and the SQLite
`--verify` hash above is byte-for-byte the gcc hash.

### Runtime: what does **not** work (measured 2026-12-05)

Each of these was tried against `sqlite3.o -O2` and rejected with a number,
so the next session does not re-litigate them.

**1. Inlining budget (`DCC_INLINE_BODY_TU_NODES`).** `sqlite3.c` is a "giant
TU" (max function body 17 050 nodes), so statement-position body splicing is
on with a 60 k-node budget; trace at `-O2` shows 2 164 inline decisions and
5 220 rejects (the "statement-position expansion budget exhausted" diagnostic).
Raising the budget makes the object *worse*:

| budget | `sqlite3.c -O2` compile | `sqlite3.o` insns |
|---|---:|---:|
| 60 000 (default) | 53.7 s | 425 090 |
| 120 000 | 58.3 s | 449 349 |
| unlimited | 233.4 s | 1 002 350 |

The reason is the same 2× body fatness as below: replacing `call`+prologue
(≈10 insns) with a copied body (≈30 insns at current codegen quality) is a
loss. Inlining is a *multiplier* on body quality, not a fix for it — gcc
inlines 40× more aggressively on `sqlite3SrcListDup` because its bodies are
small.

**2. Block-opt rule bits (`DCC_BLOCKOPT_RULES`).** Default (level 3) is
`0x102F`. `+R_CPYBASE` (the "base is a copy of another reg" rule, `0x10AF`)
buys **0** instructions on sqlite; all 13 bits on (`0x1FFF`) buys 987
insns = 0.23%.

**3. Instruction-selection peepholes**, all measured on the callgrind
dynamic stream (48.19 G insns) before writing any code:

| candidate | dynamic share | verdict |
|---|---:|---|
| in-place `addq $k, slot` for post-inc/dec on a slot | 0.05% | not worth it |
| `mov $imm,%rX` + `alu %rX,%rY` fusion (constant RHS) | 0.00% | already folded elsewhere |
| narrow self-extension idempotency (`movzbl`+`movzbq`) | 0.00% adjacent | not an adjacent pair |
| `movzbq (%rX),%rX` + `movslq %eX,%rX` ⇒ one `movsbl` | 0.08% | not worth it |
| `mov %rX,%rY` + `mov ...,(%rY)` base copy | 0.00% | negligible (4 static sites) |
| `jmp L` to next label | (see above) | rejected, pinned by a gate |

**4. Where the remaining 2.3× actually is.** Static instruction count
`sqlite3.o` dcc 469 832 vs gcc 235 078 = **2.00×**, dynamic 2.36× — so the
gap is instruction *count*, not IPC. Top dynamic instructions of the dcc
build: `push %rax` 1.90%, `mov (%rax),%rax` 1.76%, `movzbq (%rax),%rax`
1.39%, `pop %rax` 1.22%, `test %eax,%eax` 1.17%, `mov %rsp,%r13` 1.06%,
`push %r13` 1.04%, `nop` 1.01% (now ≈0.3% after the 4-byte nop),
`movslq %eax,%rax` 0.95%. Three structural facts behind that list:

- **frame-slot traffic 18.5%** (pre-slice measurement; 14.19% on the
  current binary, see "Frame-traffic breakdown") — every local that the SSA
  register allocator did not promote is re-read/re-stored per statement.
  Diffuse: the hottest single frame access is 0.06%; 4 000+ sites.
- **`int` arithmetic is 64-bit + truncated** — the backend keeps ints
  sign-extended in 64-bit registers, so every `int` op pays a
  `movslq %eX,%rX` afterwards (narrow self-extensions total 3.89% of all
  dynamic instructions). gcc does the op in 32 bits and pays nothing.
- **single-accumulator staging** — `push`/`pop` ≈3% (prologue 1% is
  irreducible), what remains is nested-expression and call-argument staging.

### Static decomposition: where the 176 k extra instructions are (2026-12-10)

`sqlite3.o -O2`, dcc 395 329 vs gcc 218 879 instruction lines (`objdump -d`),
difference **+176 450 = 1.81×**. Grouped by mnemonic and operand form:

| class | dcc | gcc | extra | share of gap |
|---|---:|---:|---:|---:|
| `mov` mem→reg (frame slot / deref) | 120 920 | 42 397 | +78 523 | **44.5%** |
| `add` (address arithmetic + int) | 32 420 | 6 198 | +26 222 | 14.9% |
| `movslq` (int truncation) | 26 766 | 2 354 | +24 412 | 13.8% |
| `mov` imm→reg | 21 401 | 6 362 | +15 039 | 8.5% |
| `mov` reg→mem | 12 602 | 1 479 | +11 123 | 6.3% |
| `mov` reg→reg | 32 455 | 21 439 | +11 016 | 6.2% |
| `jmp` | 16 034 | 9 613 | +6 421 | 3.6% |
| `movzbq`/`movzwq` | 8 897 | 0 | +8 897 | 5.0% |
| `push`/`pop` | 17 766 | 12 792 | +4 974 | 2.8% |
| `nop`/`nopl` (padding) | 9 918 | 5 557 | +4 361 | 2.5% |
| `lea` (dcc uses fewer) | 8 286 | 10 375 | −2 089 | — |

Of the 78 523 extra loads, **97 933 of dcc's loads are `X(%r13)` frame
slots** (gcc's stack reads are 25 607), i.e. frame residency is 41% of the
whole gap on its own.

**Where those frame slots live: 30.8% of the code (121 711 / 395 329) is in
180 functions that take the *unstructured* regalloc channel** (goto / label /
computed goto), which does not run SSA at all — no GVN, no CSE, no register
assignment. `sqlite3VdbeExec` alone has 195 candidates, all left in frame
slots. That is the single largest structural item left, and it is why the
frame-slot number is 3.8× gcc's.

Three paths have now been **measured and rejected** (do not re-litigate):

| candidate | measurement | verdict |
|---|---|---|
| second staging accumulator | `DCC_STAGE_PROBE` on `sqlite3.c -O2`: 8 359 picks, 23 fallbacks (0.3%) | already landed in `2501161d` |
| bind homes in unstructured functions (`DCC_SHARED_SLOTS_ALL=1`) | +0.25% instructions, **+1.8% runtime** (interleaved ×5) | pool is 6 registers vs 195 variables; the spill band costs the same as the original slot |
| fold `add $imm,%reg` into the following load's displacement | 26 565 `add $imm,%reg` total, only 5 182 (1.3%) are followed by a load on the same base | too small; the `DCC_ADDR_FOLD` slice already took the easy 19 k |

**Next ceiling, measured conservatively**: within a single basic block,
15 372 of the 62 640 `(%r13)` loads are repeated reads of a slot that
nothing rewrote in between and no `call` intervened — **3.89% of all
instructions**, and more in dynamic share because hot loops dominate. This
is what "basic-block value reuse / CSE" would buy; it needs escape facts
(already available as `escaped_names`) to prove a slot cannot be aliased.

> Measured 2026-12-10: the 15 372 figure was an upper bound. The implemented
> load-to-slot fact (`R_LOADSLOT`) removes **1 169** loads on this TU; keeping
> facts across aliasing stores on top of that (the escape refinement) buys
> only **359 more instructions**. See "Runtime: 2026-12-10 load-to-slot facts"
> below. The estimate assumed the first loaded register survives to the second
> read; in practice it is reused within a few instructions.

Any of the three is a structural change, not a peephole. Ceilings, in the
order they should be attempted:

1. **frame residency across statements/blocks** — the 18.5% (pre-slice) is
   the prize, but it is diffuse (4 000+ sites, hottest single site 0.06%) and
   it is the SSA allocator's job, not the emitter's.
2. **a second expression accumulator** — removes the residual `push`/`pop`
   staging (≈2%; the prologue 1% stays). The staging pool already exists
   (`alloc_callee_saved` + `pick_rhs_stage`); what is missing is a pool that
   survives nested binops instead of falling back to `push`/`pop`.
3. **a 32-bit integer form** — this one does *not* pay off as a slice: the
   truncation exists only because the `int` invariant is "sign-extended in a
   64-bit register", so a 32-bit op still needs the `movslq` to restore it.
   It only pays if the *consumers* become width-aware, i.e. it is a
   whole-value-model change, not an emitter tweak.

### Runtime: 2026-12-10 index-address and dead post-increment slice

Ceiling 2 above is **already closed** by `2501161d` (`stage_reserved` +
`pick_rhs_stage_avoiding`): on `sqlite3.c -O2` the RHS staging picker falls
back only 23 times out of 8 359 calls (0.3%), so `rhs_pure` is not where the
remaining `push`/`pop` lives.

The remaining pairs are two shapes, both measured and both removed:

| shape | site | fix |
|---|---|---|
| `a[i]` base kept on the stack while the index is evaluated (`push %rax; movslq n(%r13),%rcx; imul $s,%rcx,%rcx; pop %rax`) | `mem/access.rs` descriptor emitter, `mem/addr.rs` + `emit/expr/lvalue.rs` fallbacks | skip the pair when the index only writes its own destination (`rhs_only_writes_stage`, the same gate the Binop RHS uses) |
| `pc++` whose value nobody reads (`push %rax; add $0x1,%rax; mov %rax,-0x260(%r13); pop %rax`) | `emit/expr/increment.rs` | `gen_inc_dec` now takes the statement-level dead flag (`value_is_dead`, already set by `Stmt::Expr` and `for` steps) and drops the old-value `push`/`pop` for post-inc/dec |

Static effect on `sqlite3.c -O2` (`objdump`, whole TU):

| | before | after | delta |
|---|---:|---:|---:|
| instructions | 402 835 | 395 329 | −7 506 (−1.86%) |
| `push` | 11 269 | 7 586 | −3 683 |
| `pop` | 13 863 | 10 180 | −3 683 |
| gcc `-O2` reference | 218 879 | 218 879 | ratio 1.84× → 1.81× |

Interleaved runtime, `speedtest1 --verify --testset main,cte,orm,fp --memdb`,
9 rounds, one execution per sample, same host:

| build | median | vs gcc | vs previous dcc |
|---|---:|---:|---:|
| gcc `-O2` | 4 186 ms | 1.00× | — |
| dcc `-O2` before | 8 872 ms | 2.12× | — |
| dcc `-O2` after | 8 698 ms | 2.08× | **−1.96%** (mean −2.32%) |

Compile time is unchanged (9 072 → 9 108 ms median of 3, inside noise), the
`--verify` hash is byte-identical to gcc
(`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`), `cargo test
--release` is green, the gcc-torture suite is `pass=14868 fail=0` at
`-O0..-O3`, and `opt-eq` keeps the same five pre-existing `OPT-DIFF`
entries (reproduced on the pre-change binary).

The disassembly snapshots and the `g10_*` `.text` hashes were refreshed: the
whole diff is `push %rax`/`pop %rax` pairs plus the dead post-increment
`mov %rax,%rcx` / `mov %rcx,%rax`, and no other mnemonic changes count.

### Runtime: 2026-12-10 load-to-slot facts (`R_LOADSLOT`)

The slice above closed the staging pairs; the next block-level item is the one
named in the "Next ceiling" paragraph: a slot that was just **loaded** is read
again from `(%r13)` on the next use, because `blockopt` built "slot == reg"
facts only from stores (`note_store`). A `mov slot,reg` is the same fact, so
`observe` now records it (rule bit `R_LOADSLOT`, part of the level-3 default).

Only full 4/8-byte `MovRm` loads qualify: a 4-byte load's high half is already
tracked by `zext32`, 1/2-byte loads leave the high bytes alone, and `MovExt`
loads move the *extended* value, so none of those establish a fact. The fact
inherits every existing invalidation path: store to the slot (including a
partial overlap) invalidates it, a store through an unknown base clears all
slot facts, writing the register kills it, `call` follows the frame guard, and
labels/bare bytes reset the block state.

Static effect on `sqlite3.c -O2` with the suite's `-DSQLITE_ENABLE_RTREE
-DSQLITE_ENABLE_JSON1` (so the numbers are comparable with the runtime build):

| | before | after | delta |
|---|---:|---:|---:|
| instructions | 411 307 | 410 542 | −765 (−0.19%) |
| `(%r13)` loads | 73 342 | 72 198 | −1 144 (−1.6%) |
| facts created by loads | 0 | 51 920 | — |
| load facts that hit in `decide` | 11 776 | 12 945 | +1 169 |

With the bit cleared (`DCC_BLOCKOPT_RULES=0x102F`) the object is byte-identical
to the one the pre-change binary produced for the same source (RTREE build
`md5 62f8d7a6c404126391cd02932e43cfc0`; plain TU `3cd9dbfe…`), so the slice is
reproducible from the switch alone.

Interleaved runtime, same harness, 19 rounds in two batches (9 with base first,
10 with the new build first):

| build | median | vs previous dcc |
|---|---:|---:|
| dcc `-O2` before | 8 805 ms | — |
| dcc `-O2` after | 8 636 ms | **−1.9%** (18/19 same direction) |

Lua `fib(35)`, interleaved ×7: median 586 → 575 ms (−1.9%, 5/7 same
direction, one tie); `lvm.o` 12 586 → 12 579 instructions; `luafull.lua` output is
byte-identical. `--verify` hash on SQLite stays
`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39` (same as gcc).

Gate status for this slice: `cargo test --release` green (4 149 lib tests
plus all integration targets), gcc-torture `pass=14868 fail=0` at `-O0..-O3`,
`check.sh` green, `reproducible_output.sh` green (14 610
combinations, 3 runs each), `opt-eq` unchanged at the same five pre-existing
`OPT-DIFF` entries, `rex-hygiene` unchanged at the same two pre-existing
`d795_tls_local_exec.c` violations. One disassembly snapshot changed:
`va_arg_simple` loses the second `mov -0x18(%r13),%rcx` (the `va_list`
overflow pointer is already in `%rcx`; the intervening `movslq (%rcx),%rax`
only reads through it).

**Aliasing refinement rejected without shipping it.** Keeping slot facts across
stores through an unknown base unless the slot is in `escaped_frames` (the set
the call policy already carries) was measured by temporarily disabling the
clear entirely — an upper bound — and reverted: hits 12 945 → 13 856 and
instructions 410 542 → 410 183, i.e. **−359 more instructions for a whole
aliasing proof**. It is not worth the correctness surface; the remaining frame
reads are not hidden behind pointer stores.

## Build

Amalgamation:

```bash
DCC=target/release/dcc
$DCC -O2 -o sqlite3 shell.c sqlite3.c -lpthread -ldl -lm
```

`testfixture` is built one translation unit per process; its 88-unit single
`make` command OOMs dcc (SIGKILL 137).

## Open defects

None known from the SQLite `-O2` suite.

The six remaining failures (`temptable2-4.1.4` and `walckptnoop-1.1`…`-1.5`)
are **fixed** (commit `0479ec79`, 2026-12-16); they were one compiler codegen
bug, not a SQLite test-flakiness issue:

* root cause: in `Expr::Binop`'s `rhs_in_rcx` path, the condition hand-off left
  the comparison condition code in `last_cmp`; returning the borrowed `%rcx`
  with `pop` does not change CPU flags, but `emit_bytes` clears `last_cmp`
  metadata. The condition therefore fell back to `emit_truth_flags` and tested
  the left operand (`i == k - 1 ? 0 : 2` became `i == 0 ? 0 : 2`), making
  SQLite's `balance_nonroot` split one extra page;
* fix: save `pending_cc` before `pop` and restore it before the conditional
  return, so flags delivered by `cmp` stay visible to the branch site;
* regression fixture: `tests/fixtures/opt/conditional_rhs_rcx_flags.c` +
  `tests/integration/opt.rs::conditional_rhs_rcx_preserves_comparison_flags`
  (all optimization levels, gcc-expected output `959 687 685 7 13 19`);
* verification: rebuilt `testfixture` runs `temptable2` 257/257 and
  `walckptnoop` 12/12 with 0 errors (same as gcc), and `speedtest1 --verify`
  matches the gcc hash.

The third shape that used to be listed here — `vtabH-3.0`…`-3.2`, a raised
`Error: SQL logic error` where gcc completes the test — is **fixed**: it was
a symptom of the physical-register-home collision, not an upstream gap.

### Separately: twelve `-O2` test files crashed the testfixture — **fixed 2026-12-13**

Measured on 2026-12-13 with the per-file suite (`rc=139`, SIGSEGV):
`decimal`, `sort5`, `sort2`, `index4`, `sortfault`, `collate5`, `dbstatus2`,
`vacuummem`, `wal3`, `sort`, `orderby1`, `index5` — all in the sort/index
family. The fault is a NULL dereference in `vdbeSorterMapFile`
(`src/vdbesort.c:620`): `pFd->pMethods->iVersion` is read with
`pMethods == NULL` (faulting address `0x10`).

This family was **independent of the reversed-assignment fix** —
`src/vdbesort.o` is byte-identical before and after it — and it did not
appear at `-O0` (0 crashes there), so it belongs to the `-O2` code paths.

**Root cause found (2026-12-13)**: rebuilding the `testfixture` with
`DCC_OPT_SKIP=ssa_regalloc` makes **all twelve files pass** (0 errors out
of 99 / 11 / 16 / 9 / 4 / 67 / 50 / 38 / 33 / 7 / 490 / 32954 tests
respectively) ⇒ the crash family is the SSA physical-register-home
interference defect, i.e. two live locals share one register home and one
clobbers the other (`docs/architecture/p12-physreg-spill-design.md` §5 has the
statement-level root cause).

**Regression introduced by `f20264b8`** (bisected with the same build
argv, only the compiler swapped):

| compiler | `test/wal3` | `test/sort` |
|---|---|---|
| `a2dbce15` (before the int32 value model) | pass | pass |
| `0bbc1647` (= `f2112b2a` + memcpy inlining) | pass | pass |
| **`f20264b8`** (address escape scoped to the declaring function) | **SIGSEGV** | **SIGSEGV** |
| `b5fb9d60` (the bisection's end point) | SIGSEGV | SIGSEGV |

`f20264b8` narrowed the "may this local take a register home" test from a
program-wide name union to the declaring function, so far more locals became
register-resident — and that exposed the (older) interference defect.

**Fixed** in the fourth pass (see "the physical-register-home collision is
fixed" above): a second criterion on the rebuilt AST, applied before the
homes are delivered, revokes the home of one of the two colliding locals.
All twelve files now run to completion with 0 errors and the same test
counts as the gcc reference.

## Fixed defects

Runs before 2026-12-09 found and fixed these; each has a regression test.

| area | failure | fix |
|---|---|---|
| `bit_ccp` | `altercons2` hang: address escaped through declaration initializer | invalidate after folding initializer |
| x86-64 call | `sysfault` SIGSEGV: argument `objv` clobbered by callee slot | evaluate target first; save with `push`/`pop` |
| SSA MSF | `e_walckpt`/`wal*` failures: chained renames kept deleted names | resolve renames to chain tail |
| SSA rebuild | `vtabA-3.1`: statements nested into `then_`, `OP_VUpdate` skipped | `nearest_common_block` join fallback |
| `equal_prop` | `view-1.1.100`: stale equality after right-hand member store | kill facts referencing modified key |
| `bit_ccp` | `multiplex` SIGSEGV: taken branch writes lost | write branch env back to outer env |
| SSA physreg home | 12 `-O2` files SIGSEGV in `vdbeSorterMapFile`: two live locals shared one register number | second live-range criterion on the rebuilt AST, applied before the homes are delivered (`revoke_ast_live_conflicts`) |

Earlier runs fixed ten more: `extern` redeclaration, nested-call `rsp`
alignment, array-literal initializer, pointer-field subscript, ModRM/SIB
displacement, duplicated jump-table base, ASan store address, NULL member read,
LICM member subscript, frame `temp_slots`.

## Reproduce

```bash
DCC=target/release/dcc
$DCC -O2 -o sqlite3 shell.c sqlite3.c -lpthread -ldl -lm

# per-file suite: one process per test file, fresh testdir/ each time
OUT=/tmp/sqlite_suite_final \
SQLITE_SRC=/root/sqlite-src-3540100 \
SUITE_USER=dd SUITE_MODE=files LEVELS=2 \
    bash scripts/upstream/check_sqlite_suite.sh

# correctness gate: speedtest1 --verify + select/family/session/rtree/json/star
# the script reads the upstream workload from $SQ_RUN/../src-orig/test/speedtest1.c,
# so src-orig must point at the 3.54.1 source tree.
ln -sfn /root/sqlite-src-3540100 /tmp/sqlite_suite_final/src-orig
SQ_RUN=/tmp/sqlite_suite_final/run \
WORK=/tmp/sqlite_verify_final2 LEVELS=2 \
    bash scripts/upstream/check_sqlite_verify.sh

# runtime performance: source of the opening table; Lua numbers are in
# docs/reports/dcc-lua-build-verify-report.md. This run also feeds the compile-time and
# peak-RSS data in section 7 of docs/reports/dcc-gcc-bench-report.md.
RUN_ROUNDS=5 SQLITE_DIR=/root/sqlite-src-3540100 \
    bash scripts/upstream/bench_sqlite.sh
bash scripts/perf/bench_report.sh

cargo test --release
```

### Reproducing the 2026-12-13 baseline-vs-current comparison

The section above compares **two dcc binaries in one session**, so it does
not use `scripts/upstream/bench_sqlite.sh` (that script measures the working-tree
binary against gcc only). To repeat it, rebuild the baseline commit and
interleave the two:

```bash
# 1. baseline dcc from the commit the opening table was measured at
git worktree add --detach /tmp/dcc-base-5fdc 5fdc69e9
( cd /tmp/dcc-base-5fdc && CARGO_TARGET_DIR=/tmp/dcc-base-5fdc-target \
    cargo build --release )
BASE=/tmp/dcc-base-5fdc-target/release/dcc
CUR=$PWD/target/release/dcc

# 2. build the speedtest1 driver for each compiler at each level
DEFS="-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1"
cd /root/sqlite-src-3540100
for lvl in 0 1 2 3; do
  for pair in "gcc:gcc" "base:$BASE" "cur:$CUR"; do
    tag=${pair%%:*}; cc=${pair##*:}
    mkdir -p /tmp/sqlbench/obj/$tag$lvl
    $cc -O$lvl $DEFS -I. -c sqlite3.c        -o /tmp/sqlbench/obj/$tag$lvl/sqlite3.o
    $cc -O$lvl $DEFS -I. -c test/speedtest1.c -o /tmp/sqlbench/obj/$tag$lvl/speedtest1.o
    gcc -no-pie -o /tmp/sqlbench/bin/$tag-$lvl /tmp/sqlbench/obj/$tag$lvl/*.o \
        -lpthread -ldl -lm
  done
done

# 3. interleaved rounds: rotate the configuration order every round so a
#    per-round drift cannot favour one binary, one sample = one execution
#    (TIMEFORMAT='%R %U %S' is required; bash's default 'real 0m9.1s'
#    format does not parse with `read -r real user`).
TIMEFORMAT='%R %U %S'
for r in $(seq 1 7); do
  for j in $(seq 0 11); do
    idx=$(( (r + j) % 12 ))
    name=$(ls /tmp/sqlbench/bin | sed -n "$((idx+1))p")
    { time timeout 300 "/tmp/sqlbench/bin/$name" \
        --verify --testset main,cte,orm,fp --memdb :memory: ; } \
      2>&1 | awk -v n="$name" '/^real/{printf "%s\t%.0f\n", n, $2*1000}'
  done
done
```

The callgrind cross-check (dynamic instruction count, the low-noise metric)
is:

```bash
for b in gcc-2 base-2 cur-2; do
  valgrind --tool=callgrind --callgrind-out-file=/tmp/sqlbench/cg-$b.out \
      /tmp/sqlbench/bin/$b --testset main --memdb :memory: 2>&1 | grep 'refs:'
done
```

**Portability caveat.** The commands above are pinned to this machine:
`/root/sqlite-src-3540100`, `SUITE_USER=dd` (a local unprivileged account
used to run the suite), and the `/tmp/...` work dirs. An outside reader
must repoint all three. Two suite paths also read the host filesystem
directly — `vtabH.test` 3.1 globs `/` and compares it against the `fstree`
virtual table — so per-file results there depend on the machine layout,
which is one reason the per-file totals are not expected to match
bit-for-bit elsewhere.

## Limits

- x86-64 Linux only.
- 3.54.1 final gate: `-O0` and `-O2` (both the per-file suite and the
  verification gate were run at those two levels; the whole-suite
  `quick.test` at `-O0`..`-O3` was last run on 3.54.0).
- Tree-scale sweep: `-O2`/`-O3` only.
- 62/1183 files have no assertions (53 `ifcapable`-off, 9 no summary under gcc).
- `test/tempfault.test` executes a variable number of fault-injection points,
  so its test count differs between compilers (14 559 under gcc vs 14 976 under
  dcc) with 0 errors on both — the per-file totals are not comparable as counts.
- Performance is measured separately; this report is correctness only.

## Session 2026-12-05: two structural slices, both measured on `sqlite3.c -O2`

Both changes are emitter/allocator-level; each was measured in isolation against its
immediate parent (interleaved A/B, `--testset main,cte,orm,fp --memdb`, median of 5-7
rounds), and each keeps the `--verify` hash byte-identical to gcc
(`65386787 199446be…`).

### 1. Whole-tree RHS staging (`DCC_RHS_PURE`, now default on)

`rhs_only_writes_stage` used to be consulted only for leaf-shaped RHS (literal / name).
It is now the default for any RHS tree that provably writes nothing but the stage
register, which removes the `push %rax … pop %rax` (or LHS-slot store/load) around
`a + (b << 2)`, `a + (b & 7)` and friends.

Turning it on exposed three **wrong-value** holes; all three are fixed, and each fix
carries its own minimal repro in the code comment:

| hole | shape | why it broke |
|---|---|---|
| `setcc %al` | `base + !v`, `base + (_Bool)x` | materialising a boolean writes `%al`(=rax) unconditionally |
| pointer subtraction | `t*10 + (p - buf)` | `p - q` with `elem_size > 1` goes through `rax:rdx` `idiv` |
| stage-pool self-collision | `get_argv(av,i) != 'a' + 3*i` | `pick_rhs_stage` could return an **outer** stage register still holding a live value (3-level nest); fixed with `Codegen::stage_reserved` + `RegBank::pick_rhs_stage_avoiding` |

| measurement | value |
|---|---:|
| `sqlite3.o` insns | 425 090 → 421 925 (−0.74%) |
| runtime, interleaved A/B | **−0.97%** |

### 2. Extended pool no longer hands out homes (item 1, the slice that paid)

The 18.5% frame-slot traffic measured before these slices is **not**
"residency breaking": homes are already whole-function
(`regalloc.rs::plan_for` uses a single `[first, last]` span over the whole
CFG). The traffic comes from variables that never got a home, plus one
self-inflicted cost: `r8/r9` were home *candidates*, and those are exactly the
expression staging registers (`rhs_stage_candidates`). A home there costs a
`persist_ext_homes`/`restore_ext_homes` pair per call **and** squeezes staging into
`push`/`pop`.

| `DCC_EXT_POOL` | `sqlite3.o` insns | interleaved A/B |
|---|---:|---:|
| `r8,r9` (old default) | 421 925 | baseline |
| `0` (new default) | **415 605** (−1.50%) | **−0.82%** |

Default flipped; `DCC_EXT_POOL=r8,r9` restores the old behaviour, and the M1
mechanism stays pinned by a unit test through the new thread-local
`with_ext_pool_override` (env vars would race across parallel test threads).

### What was tried and rejected (do not re-litigate)

* **Relaxing `Span::entry_def` to `defassign::definitely_assigned`** for structured
  functions (`DCC_HOME_DEFASSIGN`, reverted): every newly admitted name landed in
  `r8/r9`, so `sqlite3.o` grew by 1 763 insns *and* the binary core-dumped in
  `--verify`. With `DCC_EXT_POOL=0` the same change makes **zero** difference, which
  is the proof that it only ever bound ext-pool numbers.
* **Inlining budget**, **block-opt rule bits**, and six peephole candidates: see the
  table above; all measured, all rejected.

### Session total

| | insns | runtime |
|---|---:|---:|
| before | 425 090 | baseline |
| after | **415 605** (−2.23%) | **−1.74%** |

Gates: `cargo test --release` 6 102 passed / 0 failed, `scripts/fixtures/check.sh`
green, SQLite `--verify` hash = gcc, `make opt-eq` shows only the five pre-existing
`-O2/-O3` diffs (`enum.c`, `nested_loops_run.c` timeout, `uint64_to_double_rounding.c`),
each verified identical with the old pool default.

## Frame-traffic breakdown (the measurement that decides what to do next)

`valgrind --tool=callgrind --dump-instr=yes` on `speedtest1 --testset main` built by dcc
(current default: `rhs_pure` on, extended pool not a home source), then per-instruction
classification of every `disp(%r13)` access:

**14.19%** of all dynamic instructions (43.228 G Ir) touch the frame (was 18.5% before
the two slices above).

| shape | share of frame Ir | sites |
|---|---:|---:|
| variable load (no home) | 41.40% | 6 905 |
| variable store (no home) | 24.75% | 3 251 |
| **param → slot (prologue)** | **17.58%** | 2 820 |
| short-gap slot reload (slot → reg within 8 insns, no call; mostly variables, see below) | 13.12% | 1 260 |
| call-arg stack staging | 1.99% | 452 |
| LHS staging store (+reload) | 0.83% | 89 |
| xmm/aggregate | 0.32% | 101 |

What this rules out (all measured, all rejected):

* **adding a 5th home register (rbp)** — the pool is *not* the shortage: 1 646 functions,
  `bound == cands` whenever `cands ≤ 4`, real `poolfull` counter = 9 across the whole TU;
* **relaxing `entry_def`** — with the extended pool out of the home pool this changes
  nothing at all (417 388 insns both ways); the extra names have no free number;
* **loop-depth-weighted home selection** (`DCC_HOME_LOOPW`) — 415 605 → 415 601 insns
  (noise) while frame accesses *rise* 108 784 → 109 881; reverted.

What it points at:

* **Parameters** are 17.58% of frame traffic and are the hottest single shape per site
  (prologue store + one load per use). `DCC_HOME_PARAMS=1` is the existing mechanism and
  it takes frame accesses down (108 784 → 106 609) but **core-dumps**. It is broken,
  not slow — that is the next thing to fix, and it is worth ~2.5% of all instructions.
* **Short-gap slot reloads** (13.12%, mostly variables — see the section below) are
  register pressure in the hottest functions, not the `push`/`pop` staging fallback.

### 3. Parameter homes: the 17.58% slice, unblocked by fixing a real bug

The breakdown above pointed at parameters. `DCC_HOME_PARAMS` already existed but
**miscompiled** `sqlite3.c` (first INSERT, SIGSEGV in
`sqlite3SrcListAppendFromTerm`), so it was never a candidate for the default.

Root cause (one branch, not a design flaw): the allocator hands a home to *any*
bindable parameter, but `emit/functions.rs` only moved the incoming value into that
home for parameters arriving in `rdi…r9`. Parameters 7+ arrive **on the caller's
stack**; that branch stored the slot and never wrote the home, while the body read
the home — i.e. it read the caller's `%rbx/%r12/…`.

```
sqlite3SrcListAppendFromTerm(Parse*, SrcList*, Token*, Token*, Token*, Select*, OnOrUsing*)
  prologue:  mov %r12,-0x10(%r13)      ; save (home for pOnUsing)
             mov 0x10(%r13),%rax       ; 7th param read off the stack
             mov %rax,-0x78(%r13)      ; …stored to a slot
  body:      mov %r12,%rax             ; but the home was never written ⇒ garbage
```

Fixed by giving the stack-parameter branch the same decision as the register branch
(`stack_param_home_moves`: `mov 16+off(%r13), home`). Second, narrower fix: functions
whose body contains inline-asm **constraints** get no parameter homes — otherwise the
asm register allocator runs out of legacy registers and the TU fails to compile
(`E0311 impossible constraint: 'q' has no free legacy register`, fixture
`asm_operand_callee_saved.c`).

| | before | after |
|---|---:|---:|
| `sqlite3.o` insns | 415 605 | 420 635 (+1.21%) |
| frame accesses | 108 784 | **106 606** (−2.00%) |
| `--verify` hash | gcc | gcc (identical) |
| runtime, 5 interleaved rounds | median 8683 ms | **8576 ms (−1.23%)** |
| runtime, 7 interleaved rounds (re-measured after the gate fixes) | median 8674 ms | **8605 ms (−0.80%)**, min-vs-min −0.28% |

Static instruction count goes *up* (parameters take registers that locals held) while
runtime goes down: a parameter's every use sits on the hot path, and the prologue
store disappears. Default flipped to on; `DCC_HOME_PARAMS=0` restores the old shape.
`param_home_is_on_by_default` and `stack_passed_params_reach_their_home` pin both the
default and the stack-parameter bug.

Session total so far: 425 090 → 420 635 insns, 9343 → 8576 ms (−8.2% runtime).

## The "staging reload" bucket is mostly variables, and the measurement floor

The 13.12% bucket labelled "staging reload" in the breakdown above turned out
to be **mostly variables, not staging**: the classifier only sees a
`mov disp(%r13),%reg` within 8 instructions of a store to the same slot, and
in `sqlite3VdbeExec` that is simply `opcode` being assigned and read back. Top sites (callgrind, `--testset main`):

| Ir | site |
|---:|---|
| 79 307 598 | `mov -0x2a0(%r13),%rcx` — the VDBE dispatch reloads `opcode` for the jump table |
| 24 048 050 | `mov -0x38(%r13),%rcx` — a variable assigned `2` a few instructions earlier |
| 23 968 452 | `mov -0x8(%r13),%rax` — same shape |
| 26 581 382 ×2 | `sqlite3VdbeOneByteSerialTypeLen`, a 10-instruction leaf function |

So the bucket is **register pressure**, not a missing peephole: `sqlite3VdbeExec` has
**199 home candidates and 4 registers** (`DCC_REGALLOC_DUMP`: `cands=199 bound=4`).
`vdbeRecordCompareInt`: `cands=9 bound=4`.

### The measurement floor (found the hard way)

Removing a genuinely redundant instruction pair with 26.6 M dynamic executions
(`movzbl %dil,%ecx` + `movzbq %cl,%rcx`, i.e. `zx8(zx8(x))`) shrinks `sqlite3.o` by
1 KB and 265 static instructions, and **measures +0.78% wall clock** (5 interleaved
rounds, every "on" sample above every "off" sample). The dynamic saving is 0.06% of
Ir — far below code-layout noise (±1% on this workload). Reverted, not because the
transform is wrong but because it is unmeasurable: any change below ~1% needs
callgrind Ir as the metric, and the wall clock stays as the ≥1% gate.

### The number that matters: dcc vs gcc on the same workload

| | instructions (callgrind Ir) | runtime (`--testset main`) |
|---|---:|---:|
| dcc `-O2` | 43.23 G | 2.87 s |
| gcc `-O2` | 16.71 G | 1.38 s |
| ratio | **2.59×** | **2.08×** |

Instruction classes (captured ~51% of each profile, so treat as ratios, not absolutes):

| class | dcc | gcc |
|---|---:|---:|
| mov/lea | **58.9%** | 46.0% |
| arith/set | 14.8% | 12.6% |
| push/pop | **10.3%** | 6.5% |
| branch/call | 9.3% | 18.1% |
| cmp/test | 4.8% | 9.3% |

The excess is dominated by `mov`: 9.57 G of the 14.56 G captured gap, against 2.32 G
of arith and 1.80 G of push/pop. That is the accumulator model of `emit/expr` (every
use funnels through `%rax`, then gets copied out), not any single shape. Killing it
means copy propagation / move coalescing over the emitted `Insn` stream, which needs a
generic operand rewrite for `X86_64Opcode`; there is no such helper today
(`Insn` exposes constructors only). That is the next real project. Its
upside is an **estimate, not a measurement**: the case rests on `mov` being
9.57 G of the 14.56 G captured gap, so removing copy/accumulator traffic
should exceed everything left in the frame-traffic bucket — but no
prototype exists, so no numeric factor is claimed.

## Per-function split of the frame traffic: no bigger single point — but a bigger _gate_

Fresh profile on the current default binary (`/tmp/final5.bin`, param homes on,
`--testset main`): **43.82 G Ir**, of which **5.998 G (13.69%)** touch `(%r13)`.
1168 functions have any frame access.

| frame Ir | % of frame | share of own body | function | shape |
|---:|---:|---:|---|---|
| 1.372 G | 22.9% | 27.5% | `sqlite3VdbeExec` | vload 54%, vstore 23%, strel 19% |
| 0.487 G | 8.1% | 28.1% | `sqlite3BtreeIndexMoveto` | vload 63%, vstore 19% |
| 0.325 G | 5.4% | 35.1% | `btreeParseCellPtr` | vstore 40%, vload 32% |
| 0.259 G | 4.3% | 27.4% | `vdbeRecordCompareInt` | vstore 52% |
| 0.216 G | 3.6% | 31.9% | `btreeParseCell` | vstore 33%, param 27% |
| 0.150 G | 2.5% | 37.4% | `sqlite3VarintValue` | vstore 52%, strel 25% |
| 0.144 G | 2.4% | 30.3% | `fetchPayload` | param 30%, vload 30% |
| … | | | top-16 together = **63.2%** | |

The tail is flat: nothing between #2 and #16 exceeds 8%, and the remaining 1152
functions share 37%.

Two cuts that decide what is actually attackable:

| slice | frame Ir | % of frame | functions |
|---|---:|---:|---:|
| reaches the allocator | 4.532 G | 75.6% | 772 |
| … of which `cands > 4` (pool-full) | **2.772 G** | **46.2%** | 167 |
| **never enters SSA at all** | **1.376 G** | **22.2%** | 392 |
| ↳ `&&`/`||` RHS has side effects / can trap | 0.998 G | 16.6% | 292 |
| ↳ `?:` branch has side effects | 0.292 G | 4.9% | 66 |
| ↳ `switch` not lowerable | 0.088 G | 1.5% | 21 |
| ↳ post-pipeline bail (short-circuit/loop) | 0.088 G | 1.4% | 17 |

**Conclusion.** There is no bigger single *function*: `sqlite3VdbeExec` is the top at
22.9% and it cannot be helped by another register (`cands=199 bound=4`, and its
`%rbp` is the dispatch-table base). The bigger single *point* is a gate, not a
function: **21.5% of frame traffic sits in 358 functions that the SSA front end
refuses to lower, and 16.6% of those points are one rule** — short-circuit `&&`/`||`
whose right operand has side effects or can trap. Those functions (`btreeParseCellPtr`,
`fetchPayload`, `freeSpace`, `patternCompare`, `btreeParseCellPtrIndex`, …) never get
a home register, so every local is a slot access.

Cost/benefit: lowering short-circuit and `?:` operands to explicit control flow (two
blocks + branch) instead of an eagerly evaluated `Select` would move 1.376 G Ir into
the pipeline — 3.1% of all dynamic instructions, versus ~0.5% available from the whole
"one more register" idea (which is capped by the 46.2% pool-full slice and by `%rbp`
being unavailable exactly where it would pay).

Caveat recorded for the param-home change: `sqlite3BtreeIndexMoveto` moved the other
way (0.408 → 0.487 G frame, 1.64 → 1.74 G body) because its four homes now hold
parameters that locals used to hold. Net across the workload is still −0.5 G frame.

### Runtime: 2026-12-12 short-circuit condition CFG — correct, but flat rebuild loses layout

The "biggest single point" above (16.6% of frame traffic in `&&`/`||` bail
functions) was prototyped end-to-end: `DCC_IF_COND_CFG=1` makes the strict
builder **retry only the functions whose first build bailed** on an
impure/trapping short-circuit, lowering `if` conditions to explicit
`sc.rhs` → then/else blocks (`Builder::lower_cond_to`). The retry result is
marked `force_flat`.

Measured on this tree (`sqlite3.c -O2`, same flags as the opening table):

| build | `sqlite3.o` | speedtest1 `--verify` | hash |
|---|---:|---:|---|
| gate off | 5,310,544 B | 8.177 s | `65386787…` |
| gate on (retry) | 5,499,696 B (+3.6%) | 8.622 s (**+5.4%**) | `65386787…` (same) |

- Correctness is fine: the shell workload is byte-identical to gcc and the
  `--verify` hash matches. 463 retry lines (probe + final build; ≈230
  functions) succeed.
- The **structured** rebuild cannot represent a condition that spans several
  basic blocks: without `force_flat` SQLite fails at runtime with
  `malformed database schema (z1) - invalid rootpage`. Flat rebuild is the
  only correct path today, and for these functions it loses the structured
  loop/if layout — hence the +5.4%.
- Therefore the gate stays **default off**. The next real step is not
  another allocator knob: it is teaching the structured rebuild to emit a
  multi-block condition (or lowering the condition in a way that preserves
  the structured shape). Frame traffic will drop once these functions get
  homes, but only if the rebuild does not pay it back in layout.

### 2026-12-12 (continued): value-level CFG — implemented, measured, still default off

The follow-up implements the "lower the operand, not the function" design
from the bullet above. `DCC_IF_COND_CFG=1` now changes the strict *retry*
builder as follows:

- `Builder::lower_short_circuit_cfg` lowers an impure `&&` / `||` in **any
  expression position** to `pre → sc.rhs / sc.join` (the `||` arms swap), with
  a named result local `__dcc_scN`; `Builder::lower_cond_cfg` does the same
  for `?:` (`cond.then` / `cond.else` / `cond.join`). `merge_join` inserts the
  result phi, exactly like an ordinary if/else.
- The retry is no longer `force_flat`: `DCC_IF_COND_FLAT=1` is the explicit
  A/B knob. Retry happens only when the first strict build bailed **because
  of** `&&`/`||`/`?:` (`Builder::bail_cond`); `DCC_IF_COND_ONLY=a,b` narrows it
  to names for ddmin.
- Three correctness hazards found by this work were fixed:
  1. **GVN constant coalescing across a phi-redefined base.** Multiple
     `__dcc_sc = 0` seeds were value-numbered to an earlier SSA version; after
     base collapse the merge read the phi's newer value (SQLite divided by
     zero in `sqlite3PagerSetPagesize`). Result locals use the `__dcc_` prefix
     that GVN already skips.
  2. **LICM hoisting the seed out of a loop.** `while (N-- > 0 && *a && ...)`
     kept the first iteration's seed because LICM treated `__dcc_sc` as a
     synthetic temp. The result names are now registered in
     `original_locals`, so LICM/GVN see a real named local.
  3. **Structured rebuild assumed every phi source shared the dest base.**
     Copy/Cast propagation can put `phi(dcc_sc, call_tmp)` into the IR; the
     structured path now emits real edge copies (`emit_phi_copies`) for
     mixed-base phis and reads the phi dest's own base at the join.
- The result is semantically clean: `speedtest1 --verify` produces the same
  hash `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39` for
  every configuration below; `cargo test --release`, the fixture gate, and
  the disassembly snapshots pass.

But the code-shape cost is real. All numbers are `sqlite3.c -O2` with
`-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1
-I.`, the same driver object, and interleaved speedtest rounds on this box:

| build | `sqlite3.o` | speedtest median (5 rounds) | hash |
|---|---:|---:|---|
| default (no P0 retry, no home fallback) | 2,612,304 B | 9.076 s | same |
| `DCC_IF_COND_HOMES=1` (analysis-only homes) | 2,642,160 B (+1.1%) | 9.064 s | same |
| `DCC_IF_COND_CFG=1` (loop-free retry + homes for loop functions) | 2,721,792 B (+4.2%) | 9.600 s (**+5.8%**) | same |
| `DCC_IF_COND_CFG=1` (all functions, structured) | 4,239,800 B (+62%) | 9.725 s (**+7.1%**) | same |
| `DCC_IF_COND_CFG=1 DCC_IF_COND_FLAT=1` | 3,008,184 B (+15%) | 10.000 s (**+10.2%**) | same |

Root cause of the size blow-up is `rebuild_cycle`: with `loop_ctx.is_some()`
it expands the loop body **per path**, so a multi-block condition inside a
loop duplicates the downstream code for every arm (nested conditions compound
it). Excluding loop-containing functions (`ssa::structure::body_has_loop`)
keeps the retry correct but still loses on run time. Therefore:

- `DCC_IF_COND_CFG` stays **default off**; it is a working, tested
  implementation, not a shipped optimization.
- `DCC_IF_COND_HOMES` is also **default off**. Its run time is noise and some
  functions grow their frame (`bar(int,double*)` goes from 0x30 to 0x40 by
  saving two callee-saved registers), matching the earlier
  `DCC_SHARED_SLOTS_ALL` +1.8% lesson.
- The next P0 step is a structured rebuild that can keep a multi-block
  condition inside a loop **without path-expanding the loop tail** (a
  loop-local merge/`stop_at` model, analogous to `branch_join` but active in
  `loop_ctx`). Until that exists, the honest choice is to leave the gate off.

### P1 status: reducible goto/label functions (already in tree)

`DCC_SSA_UNSTRUCT` is default-on in this tree: functions with
goto/label/computed-goto that are reducible are rebuilt through
`force_flat` (one block emitted once, labels/gotos preserved) and get the SSA
pass pipeline instead of analysis-only homes. `sqlite3.c -O2` with
`DCC_SSA_UNSTRUCT=0` vs the default produces the same verification hash and
the same speedtest result family; the object is 2,631,184 B vs 2,612,304 B
and the interleaved five-round medians were 8.916 s vs 9.054 s (difference
inside the ~2% noise floor). It is correct and slightly smaller, but this
workload does not show a wall-clock win; the frame-traffic census (not the
speedtest) is the right gate for P1, and it should be recorded there before
claiming a percentage.

### P2: source-level direct-home landed; P3–P4 not attempted

P2's first complete slice is now **on by default** and replaces the old
"every assignment goes through `%rax`" delivery for the safe subset:

- `DCC_DEST_ASSIGN` (declaration init) and `DCC_DEST_ASSIGN_STMT` (statement
  assignment) compute the RHS straight into the target local's callee-saved
  register home. `DCC_DEST_ASSIGN=0` / `DCC_DEST_ASSIGN_STMT=0` are the
  independent rollback arms.
- Guards are deliberately conservative: target must not be volatile/static/
  extern/TLS/register-asm/cleanup/alias/asm-labelled; both sides must be
  integer/pointer scalars; the RHS must not mention the target; and no RHS
  name may already live in the same home register (inliner/renaming conflict).
  `asm`/`StmtExpr` RHS forms are rejected.
- `X86_64Opcode::gp_reads_writes()` / `rewrite_gp_uses()` remain the generic
  operand-rewrite infrastructure (tested for `mov`/`lea`/`cmp`/`add`, XMM
  non-participation and barrier forms). `DCC_COPY_PROP=1` remains a default-off
  A/B slice; on SQLite it is neutral/slightly negative (2,612,304 →
  2,612,432 B, `mov`/`lea` 238,354 → 238,383).

Measured on `sqlite3.c -O2`:

| config | `sqlite3.o` | static insns | `mov`/`lea` | speedtest median | hash |
|---|---:|---:|---:|---:|---|
| before | 2,612,304 B | 401,225 | 238,354 | 9.118 s | `65386787…` |
| direct-home default | 2,611,536 B | 400,835 | 237,965 | 9.169 s | same |

The wall clock is inside the ±1% noise floor (five interleaved rounds), so no
runtime win is claimed; the static copy removal is real (−390 insns, −768 B)
and the verification hash is unchanged. The 13 `disasm_snapshots_x86_64`
cases that lost `mov %rax,tmp` were re-recorded intentionally.

A delay-and-drop prototype (`mov dst,src` buffered; pure reads rewritten;
`mov pd,ps; add pd,x -> lea pd,[ps+x]`) was implemented and removed: the
staging copies that survive are exactly those whose source is written during
RHS evaluation, so the pending copy is flushed before any consumer. A real
win now needs **producer** coalescing with liveness over a buffered
instruction stream, not more operand rewriting.

- **P3 (frame residency subset)** already has version-home/live-range
  splitting infrastructure (`DCC_VERSION_HOME`), but it is opt-in because it
  produces extra locals. On this tree `DCC_VERSION_HOME=1` on `sqlite3.c -O2`
  grows `sqlite3.o` from 2,612,304 B to 2,634,464 B and the interleaved
  five-round speedtest median from 8.948 s to 9.057 s (+1.2%): more locals
  are not free under the base-collapse rebuild. It needs a frame/run-time
  paired measurement on the exact spill-heavy functions before it can be
  called a win.
- **P4 (32-bit value model)** is a whole-value-model change: making 32-bit
  arithmetic width-aware while keeping consumers width-aware too. A movslq
  peephole would just move the sign-extension elsewhere.

The checked-in state is: P0 implemented behind explicit gates with fixed
correctness hazards and measured negative on `sqlite3.c`; P1 present and
verified; P2's source-level direct-home slice is on by default (static copy
removal, neutral wall clock), with producer coalescing still requiring a
buffered/liveness pipeline; P3/P4 untouched.

## Session 2026-12-16: P2/P3/P4 closeout

Three independent compiler changes landed after the switch-dispatch session:

1. **P4 correctness (commit `0479ec79`)**: `rhs_in_rcx` conditional hand-off
   now saves/restores `last_cmp` across the `pop %rcx` that returns the
   borrowed operand register. This fixes the SQLite `balance_nonroot`
   page/frame off-by-one family (`temptable2-4.1.4`, `walckptnoop-1.1…-1.5`)
   with a cross-optimization regression fixture.
2. **P2 home count**: non-structured analysis-only functions now reuse
   callee-saved homes driven by `liveness::compute_bases` (classic
   base-name liveness, not SSA-version liveness). `DCC_UNSTRUCT_SHARE=0`
   is the rollback arm. Unstructured candidate set stayed at 6 134 while bound
   homes rose from 891 to 2 675 (`pool-full` rejects 5 243 → 3 459), preserving
   the gcc verification hash. The same session fixed hard-coded `%rbx` PF
   scratch in SSE/x87/float128 `iseqsig`/`isinf`/`isnan` paths to `%ah` so a
   live `%rbx` home can no longer be clobbered.
3. **P3 producer coalescing**: `mov %src,%dst; add $imm,%dst` folds to
   `lea imm(%src),%dst`, and a following self-load folds into a single
   displaced load (typed and raw-byte encodings, including SIB bases);
   `DCC_MOV_ADD_LEA=0` reproduces the old object byte-for-byte.

Final `sqlite3.c -O2` comparison (same RTREE/MATH/THREADSAFE flags and
speedtest driver):

| config | `sqlite3.o` | static insns | speedtest main,cte,orm,fp | verify hash |
|---|---:|---:|---:|---|
| P4 baseline | 2,419,584 B | 353,497 | 7.258 s | `23674002…` |
| P2 only | 2,401,304 B | 352,663 | — | same |
| P3 only | 2,413,824 B | 352,275 | — | same |
| **P2 + P3** | **2,394,776 B** | **351,269** | **7.224 s** | **same as gcc** |
| gcc 13.3.0 object | 1,499,064 B | 227,335 | — | — |

The verification hash is `23674002 573a4409d3d2efb9a2072aff97c6cefa6111b1b90cc7a0ef`
for both gcc and dcc. Both rollback arms (`DCC_UNSTRUCT_SHARE=0`,
`DCC_MOV_ADD_LEA=0`) were exercised during the A/B runs; the full details
and gate results are in `docs/reports/dcc-codegen-quality-gap.md` §2.27.

4. **P0 switch/dispatch analysis IR exactness**: `Stmt::Switch` preludes now
   lower into a separate `sw.prelude` block outside the dispatch chain (only
   goto/label edges enter it, matching C semantics), and non-empty case
   fallthrough edges target the next case in source order instead of
   `sw.exit`. With "def/use complete + CFG edges complete", `plan_for` enables
   `compute_bases` sharing for `Dispatch`/`SwitchTable` functions as well
   (`DCC_UNSTRUCT_SHARE_SWITCH=0` rollback). `sqlite3VdbeExec` bound homes
   rose 4 → 85 (frame 912 → 864 B); whole-TU unstructured bound homes
   2 675 → 3 060. Object 2,394,776 → 2,387,864 B (−6,912 B, cumulative
   −31,720 B / −1.31% vs P4 baseline), static insns 351,269 → 350,802
   (−467, cumulative −2,695 / −0.76%), verify hash unchanged and equal to
   gcc. New fixture `switch_fallthrough_homes.c` (12 candidates, 8 bound,
   4 shared) passes at `-O0..-O3` and matches gcc; `testfixture` rebuild
   keeps `temptable2` 257/257 and `walckptnoop` 12/12 with 0 errors;
   `opt_equivalence.sh` reports 0 OPT-DIFF over 619 fixtures.

5. **P3 chained offset folding**: `fold_addr_add_into_load`,
   `fold_typed_self_load` and `fold_lea_self_load` now accept self-loads that
   already carry a displacement and add the incoming offset with an i32
   overflow check. The emit entry chains all four fold rules in a loop so
   each rollback (restoring `peep_last`) feeds the next rule:
   `mov base,tmp; add $A; add $B; mov (%tmp),tmp` and
   `lea A(%base),tmp; add $B,tmp; mov (%tmp),tmp` collapse to one displaced
   load. New fixture `member_offset_chain_fold.c` passes at `-O0..-O3` with
   the gcc-matching output `825502172 sink=9264`. `sqlite3.o` drops from
   2,387,864 to **2,375,064 B** (−12,800 B; cumulative −44,520 B / −1.84%
   vs the P4 baseline) and static insns from 350,802 to **348,269**
   (−2,533; cumulative −5,228 / −1.48%), verify hash unchanged and equal to
   gcc; `testfixture` rebuild keeps `temptable2` 257/257 and `walckptnoop`
   12/12 at 0 errors; `opt_equivalence.sh` 0 OPT-DIFF,
   `check.sh` passes.
