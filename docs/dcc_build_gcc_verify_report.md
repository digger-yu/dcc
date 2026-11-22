# DCC — GCC 15.3.0 driver (`xgcc`, x86-64): build & verification results

**Status (2026-11-22).** The 54 translation units that make up the `xgcc` driver are
compiled **only by dcc**, linked by `ld`, and the resulting binary reports
`xgcc (GCC) 15.3.0` with exit code 0. The driver also compiles and runs real C
programs end to end (`hello.c`, `calc.c` at `-O2 -Wall`; program output is
identical to the host gcc build of the same sources); `cc1`/`cc1plus` are not
built by dcc yet, so
stage D points `-B` at the host build tree for the C front end, assembler and
collector — every byte of the **driver under test** is dcc output (§2).

The rounds recorded here closed the gap between a driver that links and one that
is usable (§5.10–§5.12): a dropped `vec<T>::iterate` overload (invisible from
`--version` until the driver actually called it), a `switch`-in-`for` miscompile
that made the driver loop forever on any input file, and a class
copy-initialization lowered as a byte copy that double-freed `std::string`.
§5.1–§5.9 are the earlier rounds that brought the 54 driver TUs to 54/54.
The latest round (§5.14–§5.15) restores C++ access control on the native path —
with `friend class`/`friend struct` and function-local classes — and makes a
template function instance keep one link name no matter which namespace it lands
in; the regression baseline is now **empty** (§4.5).
Two remaining gaps are documented in §7: `cc1` is not dcc-built, and
`diagnostic_context` currently has three different layouts across the 54 TUs
(0x138 / 0x178 / 0x238 for `m_output_sinks`), which crashes `xgcc -v` and the
missing-`cc1` error path.

## 1. Sources and environment

| Item | Value |
|---|---|
| dcc | this repository at `386adc97`; `cargo build --release -j8` → `target/release/dcc` (`dcc 0.1.0`) |
| GCC | 15.3.0 source tree `/root/gcc-15.3.0` (`gcc/BASE-VER` = 15.3.0); configured host tree `/root/gcc-15.3.0/build` |
| Build dir | `/root/gcc-15.3.0/build-dcc-only` (54 driver objects + `genversion.o` + `version_probe.o` + `dccpp_runtime.o`) |
| Compiler flags | `-std=gnu++14 -Ulikely -Uunlikely -DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H`, plus the `-I` set taken from `gcc/Makefile` (script §3) |
| Linker | GNU ld 2.46 (`binutils`), invoked directly; no gcc driver in the link step |
| Host libs | host `libstdc++`, `libgmp`, `libm`, `libgcc_s`, and `build/libiberty/libiberty.a` |
| Host gcc | `/usr/local/bin/gcc` 15.3.0 — used **only** as the comparison baseline in stage D, never to compile a driver TU |
| Host | Linux x86-64, 8 cores; driver build run at `JOBS=6` |

## 2. What "dcc-only" means here

* The 54 TUs are exactly the ones `gcc/Makefile.in` puts on the `xgcc` link line:

  * `GCC_OBJS` — `gcc.cc gcc-main.cc ggc-none.cc gcc-urlifier.cc options-urls.cc`
  * `c/gccspec.o` — `c/gccspec.cc`
  * `OBJS-libcommon` — `diagnostic*.cc`, `edit-context.cc`, `pretty-print.cc`,
    `intl.cc`, `json*.cc`, `sbitmap.cc`, `vec.cc`, `input.cc`, `hash-table.cc`,
    `memory-block.cc`, `selftest*.cc`, `sort.cc`, `text-art/*.cc`
  * `OBJS-libcommon-target` — `prefix.cc`, `opts*.cc`, `options.cc`, `hooks.cc`,
    `common/common-targhooks.cc`, `common/config/i386/i386-common.cc`,
    `file-find.cc`, `spellcheck.cc`, `opt-suggestions.cc`
  * plus `errors.cc` (driver-time symbols such as `progname`)

  The full list is embedded in `scripts/build_gcc_with_dcc.sh` (lines 248–303).

* **Every object is checked to be dcc output**: the build asserts that
  `readelf -p .comment <obj>` contains no `GCC:` producer string. A direct
  `readelf -p .comment obj/gcc.o` prints nothing at all.

* **The link is `ld`, not gcc**:

  ```
  ld -o xgcc -z muldefs --warn-unresolved-symbols \
     crt1.o crti.o <54 objects> dccpp_runtime.o -lstdc++ -lgmp -lm \
     -L<build>/libiberty -liberty -l:libgcc_s.so.1 \
     -dynamic-linker /lib64/ld-linux-x86-64.so.2 -L/usr/lib/x86_64-linux-gnu -lc crtn.o
  ```

  `-z muldefs` folds the duplicate constant symbols dcc still emits per TU;
  `--warn-unresolved-symbols` (not `--unresolved-symbols=ignore-all`) keeps
  archive extraction working for libiberty while leaving unresolved names at 0.

* **What is *not* dcc-built**: `cc1`, `cc1plus`, `as`, `collect2`. Those are not
  part of the 54 TUs. Stage D (§4.3) therefore uses the host build tree for the
  C front end via `-B`; the driver itself — argument decoding, specs, jobserver,
  subprocess invocation, linker driver — is entirely the dcc-built `xgcc`.

## 3. Build process

```bash
cd /root/dcc
cargo build --release -j8

JOBS=6 OUT=/root/gcc-15.3.0/build-dcc-only \
  bash scripts/build_gcc_with_dcc.sh
```

The script runs three stages and writes a machine-readable trail into `$OUT`:

| Artifact | Contents |
|---|---|
| `$OUT/report.txt` | human-readable stage log (timings, link result, `--version` output) |
| `$OUT/tu_results.tsv` | `name  rc  seconds  first-error` for all 54 TUs |
| `$OUT/results/<tu>.tsv` | per-TU result file written by the worker |
| `$OUT/log/<tu>.log` | full dcc diagnostics for that TU |
| `$OUT/log/xgcc-link.log` | `ld` output, including every undefined reference |
| `$OUT/log/xgcc-version.log` | stdout/stderr of `xgcc --version` |

### 3.1 Stage A — version generation

`genversion.cc` is compiled by dcc into `genversion.o`, linked by `ld`, and run to
produce `version.h`:

```
#define GCC_major_version 15
#define version_string "15.3.0"
#define pkgversion_string "(GCC) "
```

A second dcc-built program, `version_probe`, links the same `version.h` and prints
the line a real driver would print before any argument handling:

```
$ ./version_probe
gcc (GCC) 15.3.0
```

This separates "dcc can compile and run a deceptively simple GCC program" from
"the driver starts and decodes arguments", which is what stage B/C test.

### 3.2 Stage B — 54 driver TUs

`$OUT/flags.nul` holds the NUL-separated compile flags; a per-TU `extra/<tu>.nul`
adds TU-specific defines. Six workers run concurrently (`JOBS=6`).

Measured wall time per TU (latest full round, 2026-11-21):

| TU | s | TU | s | TU | s |
|---|---:|---|---:|---|---:|
| box-drawing | 32 | canvas | 31 | common-targhooks | 140 |
| diagnostic-color | 1 | diagnostic-format-json | 50 | diagnostic-format-sarif | 74 |
| diagnostic-format-text | 49 | diagnostic-global-context | 30 | diagnostic-macro-unwinding | 117 |
| diagnostic-path | 40 | diagnostic-show-locus | 49 | diagnostic-spec | **400** |
| diagnostic | 89 | edit-context | 31 | errors | 1 |
| file-find | 1 | gcc-main | 152 | gcc-urlifier | 60 |
| gcc | 210 | gccspec | 154 | ggc-none | 31 |
| hash-table | 28 | hooks | 98 | i386-common | 173 |
| input | 36 | intl | 28 | json-parsing | 37 |
| json | 33 | memory-block | 28 | opt-suggestions | 105 |
| options-urls | 197 | options | 190 | opts-common | 51 |
| opts-diagnostic | 67 | opts | 204 | prefix | 28 |
| pretty-print | 57 | ruler | 35 | sbitmap | 27 |
| selftest-diagnostic-path | 31 | selftest-diagnostic | 30 | selftest-json | 33 |
| selftest-logical-location | 27 | selftest | 27 | selftests | 32 |
| sort | 0 | spellcheck | 204 | style | 36 |
| styled-string | 37 | table | 39 | theme | 33 |
| tree-widget | 36 | vec | 31 | widget | 35 |

* sum of per-TU times: **3 795 s**
* slowest TU: `diagnostic-spec`, **400 s**
* wall clock for the whole round: **≈13 min** at `JOBS=6` on 8 cores
* compiled: **54 / 54**, failures: **0**

### 3.3 Stage C — link

```
[OK] xgcc linked successfully        (script line: "xgcc 链接成功")
[link] 6 798 unresolved symbols      (script line: "未解析符号 6798 条")
```

Binary facts:

| Metric | Value |
|---|---|
| `xgcc` size | 19 797 664 B |
| `.text` / `.data` / `.bss` | 17 526 225 / 370 288 / 20 240 B |
| ELF type | `ELF 64-bit LSB executable, x86-64, dynamically linked` |
| `obj/` size | 30 MB across 57 objects |

The 6 798 unresolved names are symbols defined in GCC objects that are **not** in
the 54-TU driver set (`build1`, `bitmap_clear`, libbacktrace entries, …). `ld`
warns but links; the dynamic loader binds the ones that some other library
provides, and anything else stays 0 until a code path actually calls it.

## 4. Verification results

### 4.1 Per-TU compile and object checks

* `tu_results.tsv`: all 54 lines read `rc=0`, and the `first-error` column is
  `<none>` for every TU.
* `.comment` check (§2) passes for all 54 objects, `genversion.o`,
  `version_probe.o` and `dccpp_runtime.o`.
* No TU log contains an `error`/`panic` line: for every name in
  `tu_results.tsv`, `grep -E '^error|panic' log/<tu>.log` is empty
  (54/54 checked individually; the directory also holds a few stale
  oddly-named logs from an earlier debugging session, which are ignored).

### 4.2 `xgcc --version`

```
$ ./xgcc --version
xgcc (GCC) 15.3.0
Copyright (C) 2025 Free Software Foundation, Inc.
This is free software; see the source for copying conditions.  There is NO
warranty; not even for MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.

rc=0
```

The version string comes from the dcc-generated `version.h` (§3.1) and the
driver's argument path, so this exercises `decode_argv`, `set_up_specs`,
`putenv_COLLECT_AS_OPTIONS` and `maybe_print_and_exit` in dcc-compiled code.

### 4.3 Compiling C programs with the dcc-built driver (stage D)

`cc1`/`cc1plus`/`as`/`collect2` come from the host build tree via `-B`; only the
driver is dcc's. Two programs were used, one trivial and one with recursion,
structs, loops and a switch:

```c
/* hello.c */
#include <stdio.h>
static int add (int a, int b) { return a + b; }
int main (void)
{
  int n = add (20, 22);
  printf ("hello from dcc-built gcc: %d\n", n);
  return n == 42 ? 0 : 1;
}
```

```c
/* calc.c (excerpt) */
static int fib (int n) { return n < 2 ? n : fib (n - 1) + fib (n - 2); }
struct pair { int lo; int hi; };
static struct pair minmax (const int *a, int n) { /* loop + if/else */ }
int main (void) { /* printf ("fib(10)=%d min=%d max=%d\n", …) */ }
```

Commands and observed results:

```
$ OUT=/root/gcc-15.3.0/build-dcc-only
$ $OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello
rc=0
$ ./hello
hello from dcc-built gcc: 42
rc=0

$ $OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc
rc=0
$ ./calc
fib(10)=55 min=-8 max=99
rc=0
$ gcc -O2 calc.c -o calc_host && ./calc_host
fib(10)=55 min=-8 max=99
```

The driver was exercised with `-o`, `-O2` and `-Wall`; the subprocess chain
`xgcc → cc1 → as → collect2 → ld` runs to completion and both executables are
correct. (A standalone `-c` invocation is only covered as the compile step of
the link flow; see §7 for the `cc1`-less case.)

### 4.4 Reproducers for the defects fixed in this cycle

| Fixture | Shape | Before | After |
|---|---|---|---|
| `/tmp/dccbug/vecit.cpp` | two same-arity out-of-class `V<T>::iterate` definitions, call the `T*` one | call emitted, **definition missing** (`U`) | definition emitted (`W`) |
| `/tmp/dccbug/vecit6.cpp` | both overloads called | only the `T**` body emitted | both bodies emitted |
| `/tmp/dccbug/vecit8.cpp` | `T = struct`, only the `T**` overload called; the `T*` body contains `*p = 0` | error: `conversion from 'int' to non-scalar type 'S'` | compiles; only the called body is instantiated |
| `/tmp/dcctest/brk.cpp` | `for { switch { case 1: have = 1; break; } if (have) break; }` | `break` jumped back to the loop head (infinite loop) | jumps to `loop_end`; runtime `1 3`, same as g++ |
| `/tmp/dcctest/str3.cpp` | `std::string x = "";` | `free(): double free detected in tcache 2` | runs, prints `x=''` |
| `/tmp/dcctest/str1.cpp` | `struct S { std::string a = ""; std::string b = ""; };` | link error: undefined `string_dtor_base` | links and runs, prints `a='' b=''` |

### 4.5 Regression gate

```
$ bash scripts/gcc_blockers_gate.sh --no-gcc
[1] cargo build --release              OK
[2] cargo test --release vs baseline   baseline 0 / current 0 — no new failures
[3] shim_header_odr_check.sh           PASS=53 FAIL=0; single-TU OK; two-TU link OK,
                                       multiple definition=0
[4] 54-TU build                        skipped (--no-gcc)
overall gate verdict                   PASS
```

(The gate script itself prints its labels in Chinese; the readings above are
translated. Its last line is `总判据 / 全部通过` = "overall verdict / all passed".)

**State of `[2]`.** The baseline file (`scripts/baseline_test_failures.txt`) is
now **empty**: the suite has no failing test names on this tree, and `[2]` reads
`基线失败 0 条 / 本次失败 0 条`. The gate still keeps the file (empty rather than
absent) so that any future regression is reported as a *new* failure instead of
being silently swallowed by a missing baseline. The parser fix from the previous
round is still in force: `[2]` reads only the first `failures:` block (4-space
indent, no internal whitespace, stopping at the blank line) instead of swallowing
assertion output, and it fails outright when the log contains `could not
compile`.

## 5. Defects fixed in this cycle

### 5.1 `std::map` surrogate header was an ordinary class, not a template (sarif)

`src/cpp/stdlib/headers/map` declared a non-template `class map`, so
`std::map<K,V>` never entered `TemplateRegistry` and every use died with
`unknown class type: __dcc_template_std_map_…`. Rewritten as
`template <typename Key, typename Value, typename Compare, typename Alloc> class map`
backed by `std::pair<K,V>[1024]`, with the member set GCC sarif actually uses
(`find/end/begin/insert(pair)/iter->second/operator[]/count/erase`). Original
first error gone; the next error was the local-class issue of §5.5.

### 5.2 D1172 regression: member function template specializations (3 TUs)

`fd070cbe` left a body-bearing member specialization neither injected into the
host class nor emitted as an out-of-class definition, so `table::emplace_back`,
`styled-string::insert<pair>` and `pretty-print::push_back<...>` failed with
`member not found`. Fixed by (a) injecting only the declaration into the class,
(b) appending the body-bearing specialization to the declaration stream as an
out-of-class definition (after every class is registered), and (c) deduplicating
by host + name + parameter list + cv/static. All three TUs returned to `rc=0`;
`json` and `diagnostic-format-json` did not regress.

### 5.3 D1175: an implicit member call grabbed a non-template overload (table)

`record_member_demand` consulted template candidates only, so
`std::vector<int>::insert(end, count, value)` was matched to `insert<InputIt>`
(with `InputIt = int`, the body's `*i` then failing). The fix suppresses template
specialization injection when the host already has a non-template member with the
same name and arity, falling back to ordinary overload resolution; explicit
`template-id` calls keep their own path.

### 5.4 D1176: unqualified member template call inside a derived class (sarif)

`sarif_invocation` inherits `json::object` and calls `set<json::array>(...)` from
its constructor. Inherited member templates are not in `class_member_names`, so
the guard missed them, the name was qualified to `json::object::set`, and the call
took the free-function-template path — producing a `FreeFn` without `this`, whose
body then reported `undeclared identifier`. Fixed by resolving the owner through
`member_template_owner_via_bases`; when registration fails, the `<args>` are
stripped and the call becomes an ordinary member access.

### 5.5 D1186: member bodies of by-value nested classes are deferred (diagnostic-path)

`build_class_members` pass 0 promotes a nested class referenced by value from an
outer data member, but it used to build the nested class's member bodies at the
same time — while later members of the outer class were not yet registered. Since
a class body is a complete lookup domain ([class.member.lookup]/1),
`path_label_effects::has_in_edge` calling `path_label::get_prev_event` (declared
later) failed with `member 'get_prev_event' not found`.

The fix sets `defer_pending_bodies` while the promotion happens; nested member
bodies go into the existing `deferred_instance_members` pool and are replayed at
the end of `build_hir_from_decls` under the "needed by this TU" criterion. Layout
and declarations are still registered in pass 0, so the by-value completeness
check of pass 1 and the complete-class context of pass 3 are unaffected.

A side effect closed `diagnostic-path`'s `per_source_line_info` incompleteness:
the early body used to pin the first `hash_map<…>` instantiation cap before
`event_range`, which is no longer the case. 54/54, with `gcc`, `vec`, `table` and
`styled-string` unchanged.

### 5.6 Driver defines aligned with `build/gcc/Makefile`

The driver's `HOST_FLAGS` had drifted from the Makefile the host tree was
configured with. The important entry is `TOOLDIR_BASE_PREFIX="../../../"`: an
absolute value trips the assertion at `gcc.cc:5522`. The script now passes the
same defines as the host `gcc/Makefile`.

### 5.7 A conditional region's stop point is the first one encountered

`rebuild_bb` used `join.or(stop_at)`, letting an inner join override an outer stop
point. If the outer stop lies upstream of the inner join, the arm inlined the
outer continuation, and the sibling arm then received nothing because of
`visited` — `if (c) { if (d) return; f (1); } f (2);` lost `f (2)` on the `c ==
false` path (xgcc `end_going_arg`/`store_arg`). Fixed by keeping the outer
`stop_at` when `can_reach_block (stop_at, join)`.

### 5.8 Scalar placement new must store its initializer

For `::new (slot) T (obj)` on a scalar `T`, the lowering computed the target
address but never stored the initializer, so `vec::quick_push` wrote nothing.
Fixed in `src/cpp/lower_ir.rs` (scalar placement new emits the store to the
given address).

### 5.9 `switch` case statements must drain `stmt_prelude`

`parse_switch_stmt` did not drain `stmt_prelude` before each case statement, so
statement-expression preludes from obstack macros leaked before the whole
`switch`/`while`. Every character then appended `%O` to the spec output, which
expanded to `.o.o.o.o-.om.ot…`. Fixed by draining per case statement.

### 5.10 `vec<T>::iterate`: overload identity and only the called body is instantiated

Symptom: `xgcc --version` died at `putenv_COLLECT_AS_OPTIONS` with `call 0`
(`rip = 0`); the call target was
`vec<char_p, va_heap, vl_ptr>::iterate (unsigned, char_p *)`, which had **101
references and 0 definitions** across the 54 objects. Two defects stacked:

* **parser** — `same_member_def` identified members by (kind, name, arity), so
  the two out-of-class definitions `iterate (unsigned, T *)` and
  `iterate (unsigned, T **)` were considered the same member and the first one
  was dropped when merging. `do_spec_1`'s `FOR_EACH_VEC_ELT (vec<char_p>, …)`
  uses exactly the `T *` overload. Fixed by comparing `member_param_tys` when
  **both** declarations have bodies; declaration/definition pairs and member
  template constructors keep the loose identity required by D413.
* **sema** — `odr_used_sym_of` recorded a `MethodRef` as a use. A `MethodRef` is
  created at name lookup with the **first** candidate of the overload set, before
  `refine_method_overload` picks the real one, so the wrong candidate's body was
  instantiated. For `T = struct`, the `T *` body's `*ptr = 0` is ill-formed, which
  is why keeping both definitions used to drop the build to 45/54. Fixed by not
  recording `MethodRef`; the selected symbol is recorded by the enclosing `Call`
  (`HirCallee::Direct/Virtual`) in the same funnel, and the unused body is not
  instantiated ([temp.inst]/8).

Evidence: `vecit.cpp`/`vecit6.cpp`/`vecit8.cpp` (§4.4); in `gcc.o`,
`vec<char_p>::iterate` now emits both `T*` and `T**` bodies (`W`), while the
`struct` instantiation emits only the called `T**` body.

### 5.11 A `switch` arm must not inline the post-switch continuation

Symptom: `xgcc` **looped forever** on any input file (`--version` has no input
file, which is why stage C did not see it).

Root cause is in the SSA→AST structured rebuild. In

```c
for (...) { switch (...) { case OPT_c: have_c = 1; break; } if (have_c) break; }
```

the case arm's `Terminator::Jump (switch_end)` was recursively inlined, so the
post-switch `if (have_c) break;` ended up **inside** the `switch` case body. The
`break` then lexically bound to the `switch` instead of the `for`, and the loop
never exited. The disassembly showed the break jumping to a trampoline that
returned to the loop head instead of `for_end`.

Fix: `RebuildCtx` gained `hard_stop`, which — unlike the straight-line-only
`stop_at` — is honoured inside loops. Each switch arm rebuilds with the switch's
join block (its immediate post-dominator) as `hard_stop`; the arm terminates there
and gets a `Stmt::Break`, and the continuation is emitted **once after**
`Stmt::Switch` by the same level. Inside a loop body the join is only accepted if
it is still in `body_set` or is the loop header; exits out of the loop keep using
`rebuild_cycle`'s exit plan.

Evidence: `brk.cpp` jumps to `loop_end` after the fix; the runtime output `1 3`
matches g++. 54/54 unaffected.

### 5.12 Class copy-initialization constructs in place; member destructor uses the link name

Symptom: compiling any C file with the dcc-built driver aborted with
`free(): double free detected in tcache 2` in
`driver::detect_jobserver → jobserver_info::jobserver_info`.

* **sema** — `T x = e;` (copy-initialization) built a `T` temporary and then
  copied it into `x` **byte by byte**. For a class that owns a heap buffer
  (`std::string` in the dcc surrogate runtime), the temporary's destructor and
  `x`'s destructor both freed the same pointer. The initializer still goes through
  the legacy `coerce_to` path — that keeps the gcc wording for refusals and the
  `explicit` rule — and only the final **transfer into the local** changes: if the
  coerced value has the same class type and the class declares a copy/move
  constructor, the local is built with `ctor_init_expr`
  ([class.copy.elision]/1). Implicitly synthesized copies and PODs keep the byte
  transfer. An earlier version that planned the constructor up front was rejected
  because it changed four diagnostics/semantics tests; the full story and the
  final verification are in §5.13.
* **lower_ir** — member/base/virtual-base destructor calls were named from the
  class symbol's **source name** (`class_sym.name`). Namespaced classes have two
  different names: `std::string` has `name = "string"` and
  `linkage_name = "std_string"`. The call site produced `string_dtor_base`, which
  is never emitted (undefined at link time, `call 0` at run time). Fixed by using
  the same source of truth as the definition side, `symbol_name`.

Evidence: `str3.cpp` and `str1.cpp` (§4.4) now link and run; after this fix the
linker's unresolved-symbol count dropped from 6 971 to 6 798 and the driver
completes a real compile+link (§4.3).

### 5.13 Restoring the test target surfaced four copy-initialization regressions

The lib test target could not be built from `d466cb99` until `babeea7f` (§4.5), so
these four tests had not run while the copy-initialization fix was developed. The
**first** version of that fix (§5.12) planned the constructor up front and broke
all four:

| Test | Observed failure |
|---|---|
| `cpp_d462_copy_init_calls_converting_ctor` | `noconv n = t;` rejected with `cannot convert 'tag' to 'int' in constructor argument` instead of the gcc-family `conversion from 'tag' to non-scalar type 'noconv'` |
| `cpp_d466_class_rvalue_enters_const_ref_ctor` | same wording change for `noconv n = tag();` |
| `cpp::native::tests::d466_call_result_at_a_class_target_asks_about_the_target_not_the_callee` | `noconv(const other&)` against a `tag` argument rejected with `reference binding a class 6 object to 7, which is not a base class of it` |
| `cpp_converting_constructor_call_and_copy_init_rejections` | a real semantic regression: `struct E { explicit E(int); }; E e = 4;` was **accepted** (gcc rejects it; an `explicit` constructor may not take part in copy-initialization) |

Root cause: `plan_ctor_args` is the **direct-initialization** planner. Entering it
before the legacy `coerce_to` path (a) moved refusals into `coerce_ctor_args`, so
the message changed, (b) let reference-binding diagnostics escape instead of the
"non-scalar type" family, and (c) did not exclude `explicit` constructors. A first
mitigation that pre-checked viability with `resolve_ctor_symbol` was still too
lenient — that resolver has a "same arity, take the first" fallback, so
`noconv(int)` looked viable for a `tag` argument. A stricter gate based on
`rank_candidate_params` restored the wording but still admitted `explicit`, which
is why the fix was redesigned rather than patched.

Final design (`d751f7e0`): nothing is planned up front. The legacy `coerce_to`
path keeps ownership of conversions, refusals and the `explicit` rule; only the
final **transfer into the local** changes — when the coerced value has the same
class type and the class **declares** a copy/move constructor, the local is built
with `ctor_init_expr` ([class.copy.elision]/1). PODs and classes with only an
implicitly synthesized copy keep the previous byte transfer.

Verification after the redesign:

* the four tests pass on the current tree (§4.5 reports an empty baseline):

  ```
  cargo test --release --lib d466_call_result_at_a_class_target
                                                          1 passed; 0 failed
  cargo test --release --test integration cpp_d46
                                                          9 passed; 0 failed
  cargo test --release --test integration \
      cpp_converting_constructor_call_and_copy_init_rejections
                                                          1 passed; 0 failed
  ```

  (`cpp_d46` selects the D461–D466 constructor group, including both
  copy-initialization tests below.)
* the original fixtures still work: `str3.cpp` (`std::string x = "";`) and
  `str1.cpp` (struct with two `std::string` members) compile, link and run
  without `free(): double free`;
* at the time of `d751f7e0` the suite still carried a 169-name baseline; the
  current tree reports **0** failing test names (§4.5), and no test that was
  green before the fix changed state.

**Regression tests, in detail.** The four tests already existed from the D372 /
D462 / D466 rounds; the copy-init fix had to make them pass again without
weakening what they pin. Each one guards a different half of the behaviour:

* **`cpp_d462_copy_init_calls_converting_ctor`**
  (`tests/integration/cpp_lang.rs`, fixture
  `tests/fixtures/cpp/d462_copy_init_calls_converting_ctor.cpp`)
  * g++ `-std=c++20 -fsyntax-only` must accept the fixture (it has to be
    standard C++, not a dcc-only shape);
  * dcc compiles it with `--cxx-native=on`, the object is host-linked and
    **run**, and the exit code must equal g++'s — `box q = t;` and the other
    cells sum to `9/5/9/1/2 = 26`, so a missing constructor call cannot hide
    behind a coincidentally equal value;
  * the refusal cell `noconv n = t;` (only `noconv(int)` available) must fail
    with `non-scalar type`: no fallback to a byte copy.

* **`cpp_d466_class_rvalue_enters_const_ref_ctor`**
  (`tests/integration/cpp_lang.rs`, fixture
  `tests/fixtures/cpp/d466_class_rvalue_into_const_ref_ctor.cpp`)
  * same compile/link/run-vs-g++ shape for a **class rvalue** entering
    `const other&` (`56+14+40+0 = 110`);
  * the functional-notation cell `Q(4)` (the callee really is a type name)
    must stay accepted, so the new `const`-rvalue rule is not a blanket
    "accept anything";
  * `noconv n = tag();` must be rejected with the same `non-scalar type`
    wording.

* **`cpp::native::tests::d466_call_result_at_a_class_target_asks_about_the_target_not_the_callee`**
  (`src/cpp/native.rs`, lowered through `lower_decls_native`)
  * four `ACCEPT` cells: `return a * 8;`, `Ps s = t * 2;`, `Q a = Q(4);` and
    `OC n = tag();` — the request must ask about the **target class**, not
    about a class named like the callee;
  * two `REJECT` cells: `noconv n = tag();` and a `noconv(const other&)` that
    cannot bind `tag`; both must error with `non-scalar type`.

* **`cpp_converting_constructor_call_and_copy_init_rejections`**
  (`tests/integration/cpp_lang.rs`, asm fingerprint + five refusal cells)
  * `copy_site` (`W w = 4;`), `value_arg` (`take_value(5)`) and `ret_site`
    (`return 7;`) must each contain a `call …ctor…` in the emitted assembly —
    a value that merely reads correctly through object bytes cannot pass;
  * `copy-init-explicit`, `copy-init-explicit-long`, `copy-init-aggregate`,
    `argument-explicit` and `return-explicit` must all be rejected with
    `conversion from … non-scalar`, and g++ must reject the same cells.

The three-layer guard is deliberate: a silent bit-copy can produce the right
value by accident, so the tests combine (a) running the object and comparing
with g++, (b) requiring an actual constructor call in the assembly, and
(c) requiring the gcc-family refusal wording where no conversion exists.

### 5.14 Access control restored: friends, local classes, overload keys

The native path had inherited a blanket "members are always accessible" rule
from the old C→C translation path (the generated C had to touch fields
directly). Once native became the only output path, that permission silently
defeated `private`/`protected` — the cross-TU module test that requires a
rejection was green for the wrong reason, and three `D216` unit tests were
written to expect acceptance.

* `check_member_access` now implements [class.access]: the four legal paths
  (same class, nested class reading its outer class, derived class reading a
  `protected` base member, friend) pass, everything else returns
  `'X' is a private/protected member of 'C'`.
* `friend class X;` / `friend struct X;` (qualified names included) used to be
  parsed and thrown away, so a friend class could not reach the private
  members it is entitled to (`profile-count.h`, `hash-table.h`). The parser now
  carries the name as a sentinel member; sema records it in
  `ClassInfo::friend_classes`, and the access check lets member functions of a
  friend class through ([class.friend]/1 — friendship is neither inherited nor
  transitive).
* A class defined inside a function body is hoisted to file scope by the
  parser, which loses the enclosing function's access rights
  ([class.local]/1). The hoist leaves a sentinel member; sema marks
  `ClassInfo::is_local`, and the access check accepts a context whose owner
  chain contains such a class. A local class cannot escape its TU, so this
  approximation cannot open a module interface.
* The class body's `member_access` table keyed **functions by bare name**, so
  two same-name overloads with different access levels overwrote each other
  (`hash-table.h`: public `is_empty ()`, private `is_empty (value_type &)`).
  Function keys now include the parameter text, member-template wrappers are
  unwrapped, and a name-only fallback keeps synthesized members (whose written
  parameter text can differ) from being misjudged as private.

Evidence: `cpp_module_cross_tu_private_access_rejected` and the three `D216`
unit tests now pass with the rejecting expectation, and all 54 driver TUs still
compile (§4.1).

### 5.15 One instance, one link name (pretty-print, opts-diagnostic)

A function template instance is emitted under a flat, TU-unique C name
(`__dcc_tplfn_<template>_<candidate>_<arguments>`), but `compute_linkage_name`
still prefixed the namespace of the declaration's scope. The same
specialization could therefore exist as two symbols: the definition (placed by
its first use point inside namespace `N`) computed `N___dcc_tplfn_…`, while a
top-level declaration computed `__dcc_tplfn_…`.

`gcc/pretty-print.cc` hit the consequence through two independent uses of
`va_heap::reserve<char const*>`: one inside `pp_markup`, one inside the
top-level `vec_safe_reserve` instance. The D244 placement cap hoisted the
top-level caller above the `pp_markup` node, so its call was emitted before the
instance existed and failed with
`'__dcc_tplfn_va_heap_reserve_494_p_c_char' not found in qualified name`.
`gcc/opts-diagnostic.cc` failed on the analogous `std::forward` instance.

Fix, in two parts:

* `compute_linkage_name` returns the flat name for `__dcc_tplfn_*` functions
  ([temp.type]/1: one specialization, one entity; the namespace is a placement
  detail, not part of the instance's identity), and instance call sites are
  always spelled as **bare** names. Bare lookup from the use point walks
  outward, so it finds the instance whether it lands in the enclosing namespace
  or at file scope.
* When a later request for an already-created instance comes from outside the
  namespace that received its definition, a declaration-only twin is emitted at
  the caller's position with a dependency edge from the caller. The edge both
  orders the declaration first and lets the caller's placement cap flow down to
  it, so the declaration can never end up after the use that needs it. This is
  the same mechanism as the existing D288 declaration twin, extended to
  cross-namespace uses.

Evidence: all 54 driver TUs compile and link again (§4.1), and the
`d391_enum_param_template` g++ cross-check fixture — a template used both inside
and outside its namespace — still compiles and runs to the same result as g++
(§4.4).

## 6. Reproduce

```bash
DCC=/root/dcc/target/release/dcc
SRC=/root/gcc-15.3.0
OUT=/root/gcc-15.3.0/build-dcc-only

# 0. dcc itself
cd /root/dcc && cargo build --release -j8

# 1. quick gate (build + test baseline + surrogate header ODR/link)
bash scripts/gcc_blockers_gate.sh --no-gcc

# 2. full round: 54 driver TUs + ld link + xgcc --version (≈13 min at JOBS=6)
JOBS=6 OUT=$OUT bash scripts/build_gcc_with_dcc.sh

# 3. read the trail
cat $OUT/tu_results.tsv            # expect 54 × rc=0
cat $OUT/report.txt                # expect the "[DONE] …" line (full dcc-only gcc build achieved)
$OUT/xgcc --version                # expect rc=0, "xgcc (GCC) 15.3.0"

# 4. compile and run C programs with the dcc-built driver
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello && ./hello
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc && ./calc

# 5. defect fixtures (see §4.4)
$DCC -c /tmp/dccbug/vecit8.cpp -o /tmp/vecit8.o
$DCC -c /tmp/dcctest/brk.cpp   -o /tmp/brk.o
```

The fixtures under `/tmp` are not versioned; their shapes are the table in §4.4
and each is under 30 lines.

## 7. What is not verified / known gaps

* **`cc1` / `cc1plus` are not dcc-built.** Without `-B` the driver cannot compile
  any input: it tries to execute `cc1`, fails, and enters `fatal_error`, which
  currently crashes inside the diagnostics subsystem (next bullet). Stage D
  therefore proves the **driver**, not dcc's C code generation — the C front end
  is the host one. See §7.1: the link-time unresolved-symbol debt is now down to
  **9 unique names**, and how each one arises is recorded there.
* **`diagnostic_context` has three different layouts across the 54 TUs.** The
  offset of `m_output_sinks` in the weak constructor is `0x138` in most TUs,
  `0x178` in `diagnostic-macro-unwinding.o` and `gcc-urlifier.o`, and `0x238` in
  `diagnostic.o`. The linker picks one weak constructor; call sites compiled with
  another layout then read garbage (`supports_fnotice_on_stderr_p` walks a bogus
  sink pointer and calls 0). This is what crashes `xgcc -v` and the missing-`cc1`
  error path. Closing it means making layout computation independent of per-TU
  state; the successful compile path does not touch it.
* **The test baseline is empty on this tree.** After the fixes recorded here the
  suite reports **0** failing test names and `scripts/baseline_test_failures.txt`
  is empty; the gate still compares against that file, so any future regression
  appears as a *new* failure. During the cycle the baseline was a snapshot (169
  names at its widest), and compiler changes were attributed by also running the
  suite on a reference worktree at `8c0966ad` carrying the same test-target
  fixes: it produced exactly those 169 names (0 introduced, 0 lost, including
  the four copy-initialization tests detailed in §5.13).
* **Weak-symbol merging is permissive.** `-z muldefs` lets the linker keep the
  first of several strong constant definitions. This is correct for value-equal
  compile-time constants, but an ODR violation between TUs would be silently
  merged rather than diagnosed. The `diagnostic_context` case is the visible
  instance of the same class of problem.
* **The C++ runtime is a surrogate.** Driver code is compiled against
  `src/cpp/stdlib/headers/*` and `dccpp_runtime.c` (`dccpp_string_*`, …), not
  against the libstdc++ ABI. The driver only exchanges C ABI data with `cc1`,
  `as` and `ld`, so this is acceptable here, but a dcc-built `cc1plus` would have
  to agree with the compiler proper on these class layouts.
* **No optimization level is specified for the driver TUs** (dcc default). The
  numbers in §3.2 are for that configuration; `-O2` builds are not measured.
* **Only x86-64 host builds are exercised.** Cross-compilation and 32-bit hosts
  are out of scope for this report.

## 7.1 Unresolved symbols: 6 779 → 9 (2026-11-22)

`ld --warn-unresolved-symbols` used to report **6 779** lines (213 unique names).
After this round the same link reports **13 lines / 9 unique names**, and all
54 driver TUs compile. The big drops came from fixing the causes rather than
adding definitions:

| Cause | Fix |
|---|---|
| C++ `inline`/template definitions were emitted for **every** inline body in every TU (2 988 defs in `diagnostic-spec.o`, host `g++` 14), pulling libbackend symbols (`build1`, `mode_for_size`, `ggc_*`, …) into the link | new `opt::drop_unused_cxx_vague_defs` (reachability fixpoint from hard roots) + internal `static` bodies with no reference; runs only on the C++ native path |
| Namespace-scope out-of-class `inline` definitions were emitted strong; out-of-class member `inline` with an **elaborated return type** (`inline enum E C::f()`) lost the inline bit | parser/sema linkage joins (`CxxLinkage::from_decl` + `pending_decl_spec`) |
| `__attribute__((alias("…")))` was dropped by the C++ parser (`ggc-none.cc`'s four aliases) | alias/weak carried through `CppDecl` → `CxxSymbol` → forced `body:None` alias decl (codegen already supported it) |
| Deferred template member bodies were re-deferred during drain and overwritten by `= pool` (366 lazy builds, 0 definitions in `diagnostic-path.o`) | drain restores the defer flag, `draining_deferred_bodies` guard, requeue-to-fixpoint, `build_decl_lazy` save/restore |
| libcpp/libbacktrace were host-built archives; dcc's flat C++ link names do not match Itanium names | both libraries are now compiled by dcc (`build_libcpp` / `build_libbacktrace`); `lex.cc` uses upstream's portable `search_line_acc_char` branch via `GCC_VERSION=4000`, `line-map.cc` gets the two rival declarations it does not include |
| C++ front end gaps hit while compiling libcpp: `mutable` aggregate sub-field write, const/non-const member overload fallback, function-local typedef name not registered, reference-to-array declarators | sema/parser fixes, each with a regression test |
| C gaps hit while compiling libbacktrace: base-type `const` lost on the 2nd+ declarator, `NULL (void*)` to function pointer rejected | parser fixes |
| Duplicate function definitions from lazy replay (38 copies of one symbol in `diagnostic-path.o`) | native emits one entry per link name |

The 9 remaining names and the exact reason each is still open:

| Symbol | Why it is still unresolved |
|---|---|
| `attribute_urlifier_get_url_for_quoted_text_PKcmK` | defined in `gcc/gcc-attribute-urlifier.cc` (in `OBJS-libcommon`, missing from the TU list); that TU currently fails on `unknown class type: simplifiable_subreg` during a header template instantiation |
| `host_detect_local_cpu` | `EXTRA_GCC_OBJS = driver-i386.o`; `driver-i386.cc` currently fails on an out-of-class conversion-operator template definition (`poly_int<N,C>::operator C () const`) |
| `diagnostic_context_add_sink_…` / `_set_output_format_…` | `opts-diagnostic.o` deduces `auto sink` from `output_factory::make_sink` with a namespace-prefixed type name (`gcc_diagnostics_output_spec_…`); `diagnostic.o` defines the same member under the plain `unique_ptr` name |
| `__dcc_template_std_pair_p_mem_location_p_vec_usage_ctor_complete` | template ctor instance used by `vec.o` but its definition is not emitted there (deferred-body requirement check) |
| `__dcc_template_widest_int_storage_n131072_ctor_base_RKl`, `__dcc_tplfn_wi_neg_86_long` | same template-instantiation gap (`opts.o`, `spellcheck.o`) |
| `std_random_access_iterator_tag_ctor_complete`, `text_art_styled_string_ctor_complete_RKCtext_art_styled_string` | implicit copy/default ctor used in another TU but only the defining TU could emit it |
| `diagnostic_text_output_format_print_path_RKCdiagnostic_path` | defined in `diagnostic-path.cc`; see the known defect below |

**Known defect (must be fixed before trusting the driver):** `diagnostic-path.cc`'s
lazy replay can attribute a function body to the wrong symbol. 73 weak inline
functions in `diagnostic-path.o` have bodies of the wrong size (e.g.
`pp_prefixing_rule` 913 B instead of 54 B — the body is another function's
cleanup tail). `build_gcc_with_dcc.sh` puts that object last on the link line so
the linker keeps the correct copy from the other TUs; this makes
`xgcc --version` work but is a build-order mitigation, not a fix. The same
mechanism can miscompile ordinary C++ input.

## 8. Negative results (tried and not adopted)

Recorded so the same global changes are not reintroduced blindly:

1. **Globally tightening the member identity key** (`member_param_tys` in the
   identity of every member) previously drove `gcc/opts` to 17/20 and manufactured
   undefined `vec_iterate` symbols. The root cause was the `MethodRef`-as-use bug
   (§5.10), not the identity key; the final exception is still limited to
   body-bearing ordinary member-function pairs. Declaration/definition halves and
   member-template constructors keep the loose identity D413 depends on.
2. **Narrowing D307's reverse edge** (attach the edge only when the request name
   contains the enclosing instance name) breaks placement of
   `std::swap<env_manager::kv>` and similar instances.
3. **Hoisting "instances whose arguments mention a nested type of the class" after
   the class** advances `diagnostic-path` to `get_prev_event` but hits implicit
   default-constructor completeness in `gcc.cc`'s `env_manager`. The working
   answer is D1186 (defer nested member bodies), not moving the instance.
4. **Moving `build_class_members` pass 2 wholesale** drops the build from 48 to 39
   TUs.
5. **Adjusting `finalize_out` anchors/caps globally** leaves consumers in front of
   the producer; it must be done together with dependency edges.
6. **Reporting a member demand from a free-function-template placement site by
   "name contains `::`"** misfires on real free templates such as `std::forward`
   (pretty-print/table regression); the owner must be resolved through the base
   chain.

## 9. Red lines / do not redo

* A top-level initializer that cannot be folded must **not** be silently
  zero-initialized; aggregate `InitList` runtime per-member writes are not
  implemented.
* Stage A's `gcc (GCC) 15.3.0` is printed by `version_probe`, not by the driver.
  The driver's own proof is `xgcc --version` in §4.2.
* A `switch` arm must never inline the post-switch continuation: the lexical
  owner of a `break` is part of the program's meaning (§5.11).
* Class copy-initialization must not byte-copy a non-trivially-copyable class
  (§5.12). When a constructor accepts the initializer, the object is built in
  place.
* Destructor call names must come from `symbol_name` (link name), never from the
  class symbol's source name (§5.12).
* Tightening member identity keys must remain limited to the body-bearing
  ordinary member-function pair; declaration/definition halves and member-template
  constructors need the loose identity (D413).
* Do not trust a weak definition just because it is emitted: `diagnostic-path.o`
  currently carries 73 weak inline bodies that belong to other functions
  (§7.1). Until the lazy-replay attribution bug is fixed, keep that object last
  on the link line and do not treat `xgcc --version` as proof that the driver's
  weak copies are correct.
