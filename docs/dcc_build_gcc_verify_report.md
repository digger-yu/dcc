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

### 3.2 Stage B — 55 driver TUs

`$OUT/flags.nul` holds the NUL-separated compile flags; a per-TU `extra/<tu>.nul`
adds TU-specific defines. Six workers run concurrently (`JOBS=6`).

Measured wall time per TU (latest full round, 2026-11-22):

| TU | s | TU | s | TU | s |
|---|---:|---|---:|---|---:|
| box-drawing | 30 | canvas | 31 | common-targhooks | 229 |
| diagnostic | 77 | diagnostic-color | 1 | diagnostic-format-json | 50 |
| diagnostic-format-sarif | 69 | diagnostic-format-text | 36 | diagnostic-global-context | 30 |
| diagnostic-macro-unwinding | 150 | diagnostic-path | 47 | diagnostic-show-locus | 53 |
| diagnostic-spec | **442** | driver-i386 | 169 | edit-context | 31 |
| errors | 1 | file-find | 1 | gcc | 231 |
| gcc-main | 102 | gccspec | 195 | gcc-urlifier | 62 |
| ggc-none | 28 | hash-table | 29 | hooks | 181 |
| i386-common | 255 | input | 39 | intl | 30 |
| json | 37 | json-parsing | 44 | memory-block | 28 |
| options | 292 | options-urls | 217 | opts | 297 |
| opts-common | 55 | opts-diagnostic | 89 | opt-suggestions | 132 |
| prefix | 31 | pretty-print | 80 | ruler | 33 |
| sbitmap | 31 | selftest | 28 | selftest-diagnostic | 29 |
| selftest-diagnostic-path | 31 | selftest-json | 33 | selftest-logical-location | 27 |
| selftests | 31 | sort | 0 | spellcheck | 290 |
| style | 33 | styled-string | 34 | table | 42 |
| theme | 36 | tree-widget | 39 | vec | 34 |
| widget | 39 | | | | |

* sum of per-TU times: **4 691 s**
* slowest TU: `diagnostic-spec`, **442 s**
* wall clock for the whole round: **≈14 min** at `JOBS=6` on 8 cores
* compiled: **55 / 55**, failures: **0**

### 3.3 Stage C — link

```
[OK] xgcc linked successfully        (script line: "xgcc 链接成功")
[link] 0 unresolved symbols          (script line: "未解析符号 0")
```

Binary facts:

| Metric | Value |
|---|---|
| `xgcc` size | 7 351 376 B |
| `.text` / `.data` / `.bss` | 5 507 489 / 676 360 / 20 688 B |
| ELF type | `ELF 64-bit LSB executable, x86-64, dynamically linked` |
| `obj/` size | 7 MB across 59 objects |

There are **no** unresolved names: every symbol referenced by the 55 driver
objects, the dcc-built `libcpp.a` / `libbacktrace.a`, `libiberty.a` and the
surrogate runtime is defined by something on the link line. The remainder of
this report records how the last symbols were closed (§5.16, §7.1).

## 4. Verification results

### 4.1 Per-TU compile and object checks

* `tu_results.tsv`: all 55 lines read `rc=0`, and the `first-error` column is
  `<none>` for every TU.
* `.comment` check (§2) passes for all 55 objects, `genversion.o`,
  `version_probe.o` and `dccpp_runtime.o`.
* No TU log contains an `error`/`panic` line: for every name in
  `tu_results.tsv`, `grep -E '^error|panic' log/<tu>.log` is empty
  (55/55 checked individually; the directory also holds a few stale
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

| Fixture (versioned under `tests/fixtures/cpp/`) | Shape | Before | After |
|---|---|---|---|
| `template_member_iterate_overload_ptr.cpp` | two same-arity out-of-class `V<T>::iterate` definitions, call the `T*` one | call emitted, **definition missing** (`U`) | definition emitted (`W`) |
| `template_member_iterate_overload_both.cpp` | both overloads called | only the `T**` body emitted | both bodies emitted |
| `template_member_iterate_unused_bad_body.cpp` | `T = struct`, only the `T**` overload called; the `T*` body contains `*p = 0` | error: `conversion from 'int' to non-scalar type 'S'` | compiles; only the called body is instantiated |
| `switch_break_in_loop_continuation.cpp` | `for { switch { case 1: have = 1; break; } if (have && i == 3) break; }` | `break` jumped back to the loop head (infinite loop) | jumps to `loop_end`; runtime `1 3`, same as g++ |
| `copy_init_string_local.cpp` | `std::string x = "";` | `free(): double free detected in tcache 2` | runs, prints `x=''` |
| `copy_init_string_member.cpp` | `struct S { std::string a = ""; std::string b = ""; };` | link error: undefined `string_dtor_base` | links and runs, prints `a='' b=''` |

The earlier copies lived under `/tmp/dccbug` and `/tmp/dcctest` and were not
versioned; by 2026-11-23 those directories were gone. The six files above were
reconstructed from this table and are now pinned by integration tests
(`cpp_template_member_iterate_*`, `cpp_switch_break_in_loop_continuation`,
`cpp_copy_init_string_*`), so §4.4 no longer depends on a volatile directory.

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

Evidence: `template_member_iterate_overload_ptr.cpp` /
`template_member_iterate_overload_both.cpp` /
`template_member_iterate_unused_bad_body.cpp` (§4.4); in `gcc.o`,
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

Evidence: `switch_break_in_loop_continuation.cpp` jumps to `loop_end` after the
fix; the runtime output `1 3` matches g++. 54/54 unaffected.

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

Evidence: `copy_init_string_local.cpp` and `copy_init_string_member.cpp`
(§4.4) now link and run; after this fix the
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

### 5.16 Closing the last unresolved symbols (2026-11-22 cycle)

The previous cycle ended at 9 unique names. This cycle closes them by fixing
the causes; the sections below name each source change.

* **GNU `asm` statements in C++** (`parser.rs` → `hir.rs` → `sema.rs` →
  `lower_ir.rs`; the legacy text path re-emits the statement). `CppStmt::Asm`
  keeps the template string, the `volatile` flag, named outputs/inputs with
  their constraint strings and a clobber list. Lowering reuses the existing
  `InlineAsm` channel, and `constraint_prefers_memory` stays the only judge of
  `"m"` vs register operands, so `config/i386/driver-i386.cc`
  (`host_detect_local_cpu`) compiles unchanged.
* **`T()` is not `T(0)`** ([expr.type.conv]/2). The parser now emits
  `CppExpr::ValueInit(ty)` for a zero-argument functional cast. A class target
  goes through zero-argument `build_class_temporary` (implicit default ctor or
  trivial in-place initialization); a scalar target is a typed zero. This is
  what removed `std_random_access_iterator_tag_ctor_complete`: the tag class has
  no `tag(int)` constructor, and `iterator_category()` was being lowered as one.
* **Implicit move constructor** ([class.copy.ctor]/8-9). `resolve_copy_ctor`
  used to synthesize a copy constructor whenever the move half was requested.
  For `styled_string (const styled_string &) = delete` that produced an entity
  the language deleted while the legal move had none. `ensure_implicit_move_ctor`
  now synthesizes the `C&&` half, marked through the same
  `mark_synthesized_copy_move_ctors` write as the copy half.
* **`abs` overloads and typedef folding.** `<cstdlib>` gained the global and
  `std::` `abs(int/long/long long)` overloads, and the plain-overload guard
  (`arg_binds_directly`) now folds typedefs before comparing types. Without the
  fold, `abs ((ssize_t)…)` in `spellcheck.h` carries the *spelled* type
  `Class("ssize_t")`, looks like a class conversion and lets the `wi::abs<T>`
  template win; that instance's body reaches `wi::sub` → `wi_sub_large`, which
  lives in libbackend and is not on the driver link line.
* **Lazy-retry field deduplication.** `build_member_var` now reuses the `Field`
  symbol of the same name in the same class instead of appending a second one.
  The lazy pull-ahead path may rebuild one `CppDecl::Class` several times; each
  retry used to append a full field list, and `build_class_abis` lays a class out
  from its owned symbols. `diagnostic_context` grew 360 → 976 bytes in
  `diagnostic.o` while other TUs stayed at 360, so `color_init` from
  `diagnostic.o` read `global_dc + 0x238` past a 360-byte object and crashed the
  driver at startup.
* **Vague-definition pruning is now a real fixpoint.** Two bugs were fixed in
  `opt::drop_unused_cxx_vague_defs`:
  * reachability scans **every** declaration with a given link name, not just
    the last one — lazy replay can leave several copies with different bodies;
  * the ABI-data keep set and the code keep set are iterated together. A vtable
    that is referenced only by a constructor which *itself* becomes reachable
    after the first ABI round must still be kept. `diagnostic-format-sarif.o`
    was the witness: its `diagnostic_text_output_format` constructor stored the
    address of a stack temporary as the vptr because its `&_ZTV29…` arrived one
    round too late, and the linker picked that weak copy.
* **Template type requests stop at function types.** `[temp.inst]/2` only
  requires declarations for pointer/reference/function positions;
  `request_type_instances` no longer descends into `MangleType::Function`.
  `gcc/target.h`'s `bool (*avoid_store_forwarding_p)(vec<store_fwd_info>, …)`
  therefore no longer instantiates `vec<store_fwd_info>` for layout.
* **Forward-class placeholders.** The pre-scan reuses the forward symbol for a
  later definition, and does not create a placeholder when the TU contains the
  complete definition or the short name is already taken by a complete class
  (`json.h`'s `class string;` vs `std::string`; `hard-reg-set.h`'s
  `class simplifiable_subreg;` still gets its placeholder).
* **TU list.** `config/i386/driver-i386.cc` joins the list
  (`$(EXTRA_GCC_OBJS)`); `gcc-attribute-urlifier.cc` stays out because the real
  `xgcc` link line does not contain it, and the unused `attribute_urlifier`
  vtable is now dropped by the pruning pass.

### 5.17 Weak-inline body attribution: failed bodies no longer leak their cleanup

Two independent defects made a weak inline definition carry code that belongs
to a different function. Both are real miscompilations of ordinary C++ input,
not artefacts of the driver build:

* **A failed `build_body` left its scope-exit frame on the Sema stack.** The
  `DtorFrame::Block` pushed by `build_body` was popped only on the normal exit;
  lazy pull-ahead continues building other declarations after a body fails, so
  the abandoned frame survived. Every later `return` collects
  `pending_scope_exit_locals (false)` from the whole stack, so the next function
  body got the *previous* function's destructor calls in front of its own code.
  In `diagnostic-path.o` this hit 73 weak inline definitions; `pp_prefixing_rule`
  was 391 B instead of 36 B, carrying ten `Destroy` calls for
  `print_path_summary_as_text`'s `vector<thread_event_printer>`,
  `ascii_theme` and `unique_ptr` locals. `Sema::build_body` is now a wrapper
  around `build_body_inner` that, on the error exit, truncates `dtor_frames` to
  its entry depth and restores `func_temps`. `build_decl_lazy` additionally
  restores `current_fn_sym` / `current_fn_params` / `dtor_frames` /
  `func_temps` on the Err path of a retried declaration. Regression test:
  `failed_body_build_rolls_back_scope_dtor_frames`.
* **An enum comparison could be bound to a class `operator==` through two
  user-defined conversions.** `try_binary_operator_overload` accepted any
  viable user-defined candidate whenever an operand was class *or enum*, without
  ranking it against the built-in operator. `diagnostic-spec.cc`'s
  `hash_table<…nowarn_spec_t…>::find_slot_with_hash` therefore compiled
  `insert == INSERT` (`insert_option`) as `nowarn_spec_t (insert) ==
  nowarn_spec_t (INSERT)` — `nowarn_spec_t` has a converting constructor from
  `opt_code` and a free `operator==` — and the weak copy grew from 2 709 B to
  3 349 B. Candidates that need the rank-3 user-defined conversion are now
  rejected when **neither** operand is a class, so the built-in operator wins as
  [over.match.oper]/1 requires. Regression test:
  `enum_comparison_does_not_use_a_class_operator_via_udc`.

Verification: a fresh `diagnostic-path.o` and `diagnostic-spec.o` have **zero**
size disagreements over their common weak symbols (`find_slot_with_hash` is
`0xa95` for `mem_location` and `0xad9` for `p_c_void` in both), and
`pp_prefixing_rule` is a single `lea 0x24(%rdi); ret` body. A full 59-object
audit (`nm -S` over the 55 driver TUs plus libcpp/libbacktrace) still reports
8 weak names whose size differs, each by exactly 2 bytes: one extra
`mov $0,%al` before a non-variadic call (`pp_set_prefix`, `pp_format`,
`pp_begin_url`, `pp_end_url`, `hash_table::expand`,
`diagnostic_context_get_file_cache`, one constructor). The instruction streams
are otherwise identical, and AL is dead for a non-variadic callee, so this is
a cosmetic codegen shape — not another function's body.
`build_gcc_with_dcc.sh` no longer moves `diagnostic-path.o` to the end of the
link line; the full round links with 0 unresolved symbols and
`xgcc --version` exits 0.

## 6. Reproduce

```bash
DCC=/root/dcc/target/release/dcc
SRC=/root/gcc-15.3.0
OUT=/root/gcc-15.3.0/build-dcc-only

# 0. dcc itself
cd /root/dcc && cargo build --release -j8

# 1. quick gate (build + test baseline + surrogate header ODR/link)
bash scripts/gcc_blockers_gate.sh --no-gcc

# 2. full round: 55 driver TUs + ld link + xgcc --version (≈14 min at JOBS=6)
JOBS=6 OUT=$OUT bash scripts/build_gcc_with_dcc.sh

# 3. read the trail
cat $OUT/tu_results.tsv            # expect 55 × rc=0
cat $OUT/report.txt                # expect "[link] 0 unresolved symbols" and the "[DONE] …" line
$OUT/xgcc --version                # expect rc=0, "xgcc (GCC) 15.3.0"

# 4. compile and run C programs with the dcc-built driver
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ hello.c -o hello && ./hello
$OUT/xgcc -B/root/gcc-15.3.0/build/gcc/ -O2 -Wall calc.c -o calc && ./calc

# 5. defect fixtures (see §4.4; versioned under tests/fixtures/cpp)
$DCC -c tests/fixtures/cpp/template_member_iterate_unused_bad_body.cpp -o /tmp/vecit8.o
$DCC -c tests/fixtures/cpp/switch_break_in_loop_continuation.cpp -o /tmp/brk.o
# all §4.4 assertions (compile + symbol + g++ cross-check + std::string runtime):
cargo test --release --test integration cpp_template_member_iterate
cargo test --release --test integration cpp_switch_break_in_loop_continuation
cargo test --release --test integration cpp_copy_init_string
```

The six §4.4 fixtures are versioned under `tests/fixtures/cpp/` and each is
referenced by an integration test; nothing in §4.4 depends on `/tmp` anymore.

## 7. What is not verified / known gaps

* **`cc1` / `cc1plus` are not dcc-built.** Without `-B` the driver cannot compile
  any input: it tries to execute `cc1`, fails, and enters `fatal_error`. Stage D
  therefore proves the **driver**, not dcc's C code generation — the C front end
  is the host one. See §7.1: the link-time unresolved-symbol debt is now **0**.
* **`diagnostic_context` layout divergence is fixed, but the mechanism that
  caused it is only guarded, not removed.** dcc computes a class layout from the
  symbols owned by that class, and the lazy pull-ahead path can rebuild the same
  `CppDecl::Class` more than once; every retry used to append a fresh set of
  `Field` symbols (`diagnostic_context` was 360 B in most TUs, 488 B in
  `diagnostic-macro-unwinding.o`/`gcc-urlifier.o`, 976 B in `diagnostic.o`).
  Field registration now reuses the symbol of the same name in the same class,
  so all TUs agree (360 B / `m_output_sinks` at `0x138`) and `xgcc --version`
  runs. Any *new* non-idempotent registration added to the retry path would
  reintroduce the same class of bug.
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
  merged rather than diagnosed. The fixed `diagnostic_context` case was the
  visible instance of the same class of problem.
* **The C++ runtime is a surrogate.** Driver code is compiled against
  `src/cpp/stdlib/headers/*` and `dccpp_runtime.c` (`dccpp_string_*`, …), not
  against the libstdc++ ABI. The driver only exchanges C ABI data with `cc1`,
  `as` and `ld`, so this is acceptable here, but a dcc-built `cc1plus` would have
  to agree with the compiler proper on these class layouts.
* **No optimization level is specified for the driver TUs** (dcc default). The
  numbers in §3.2 are for that configuration; `-O2` builds are not measured.
* **Only x86-64 host builds are exercised.** Cross-compilation and 32-bit hosts
  are out of scope for this report.

## 7.1 Unresolved symbols: 6 779 → 0 (2026-11-22)

`ld --warn-unresolved-symbols` used to report **6 779** lines (213 unique names).
The 2026-11-22 full round links with **0** unresolved references, and all 55
driver TUs compile. Every drop came from fixing a cause in dcc, not from adding
definitions or stubs:

| Cause | Fix |
|---|---|
| C++ `inline`/template definitions were emitted for **every** inline body in every TU (2 988 defs in `diagnostic-spec.o`, host `g++` 14), pulling libbackend symbols (`build1`, `mode_for_size`, `ggc_*`, …) into the link | `opt::drop_unused_cxx_vague_defs` (reachability fixpoint from hard roots) + internal `static` bodies with no reference; runs only on the C++ native path |
| Namespace-scope out-of-class `inline` definitions were emitted strong; out-of-class member `inline` with an **elaborated return type** (`inline enum E C::f()`) lost the inline bit | parser/sema linkage joins (`CxxLinkage::from_decl` + `pending_decl_spec`) |
| `__attribute__((alias("…")))` was dropped by the C++ parser (`ggc-none.cc`'s four aliases) | alias/weak carried through `CppDecl` → `CxxSymbol` → forced `body:None` alias decl (codegen already supported it) |
| Deferred template member bodies were re-deferred during drain and overwritten by `= pool` (366 lazy builds, 0 definitions in `diagnostic-path.o`) | drain restores the defer flag, `draining_deferred_bodies` guard, requeue-to-fixpoint, `build_decl_lazy` save/restore |
| libcpp/libbacktrace were host-built archives; dcc's flat C++ link names do not match Itanium names | both libraries are compiled by dcc (`build_libcpp` / `build_libbacktrace`) |
| C++ front end gaps hit while compiling libcpp: `mutable` aggregate sub-field write, const/non-const member overload fallback, function-local typedef name not registered, reference-to-array declarators | sema/parser fixes, each with a regression test |
| C gaps hit while compiling libbacktrace: base-type `const` lost on the 2nd+ declarator, `NULL (void*)` to function pointer rejected | parser fixes |
| Duplicate function definitions from lazy replay (38 copies of one symbol in `diagnostic-path.o`) | native emits one entry per link name |
| `gcc-attribute-urlifier.cc`'s `attribute_urlifier` vtable kept the `targetm` slot alive even though no driver object constructs the class | weak `_ZTV`/`_ZTI`/`_ZTS` data that nothing references is dropped whole (§5.16) |
| `config/i386/driver-i386.cc` (`host_detect_local_cpu`) could not be compiled: GNU `asm` statements in C++ | `CppStmt::Asm` parsed into HIR and lowered onto the existing `InlineAsm` channel (§5.16) |
| `driver-i386.cc` also failed on `struct vector_costs *(*create_costs)(…)` class members | declarator disambiguation for elaborated-type-specifier + function pointer (§5.16) |
| `std_random_access_iterator_tag_ctor_complete`: `T()` was lowered as `T(0)` | `CppExpr::ValueInit` (`[expr.type.conv]/2`) and zero-argument temporary construction (§5.16) |
| `text_art::styled_string` move construction had no entity (`copy ctor = delete`) | implicit move constructor synthesized when the move half is requested (§5.16) |
| `wi_sub_large`: `spellcheck.h`'s unqualified `abs((ssize_t)…)` was hijacked to the `wi::abs<T>` function template | `abs` overloads in the `<cstdlib>` surrogate + typedef folding in the plain-overload guard (§5.16) |
| `std::pair<mem_location*, vec_usage>` default constructor / `widest_int_storage` ctor instances | `ValueInit` + trivial in-place initialization gates; verified on `vec.o` |
| `diagnostic_context_add_sink_…` / `_set_output_format_…` (one instance, two link names), `diagnostic_text_output_format_print_path` | flat class-instance names, one entry per link name, and the `opts-diagnostic` deferred-body fixes from the previous cycle |
| `diagnostic_context` had **three different layouts** across TUs (360 vs 488 vs 976 bytes) and `color_init` in `diagnostic.o` read `global_dc + 0x238`, past the 360-byte object | lazy-retry now reuses field symbols instead of appending a second field list; all TUs agree on 360 bytes / `m_output_sinks` at 0x138 |
| `gcc-urlifier`/`diagnostic-macro-unwinding` layout variants | same fix; verified with `nm -S` (`global_diagnostic_context` = 0x168) and the generated offset in `diagnostic.o` |

The layout fix is the one that turned a link that merely *warned* into a driver
that *runs*: `xgcc --version` now prints the three-line banner with rc=0 (§4.2),
and stage C ends with `[DONE] 完整 dcc-only gcc 构建达成`.

**Fixed 2026-11-23 — lazy-replay body attribution.** `diagnostic-path.cc` no
longer emits weak inline bodies that belong to another function. Root cause and
fix are in §5.17: a failed `build_body` kept its `DtorFrame` (and temporary-slot
list / `current_fn_*` context) on the Sema stacks, and the next built function
collected those abandoned locals in its `return` path; separately, enum
comparisons could bind to a class `operator==` through two user-defined
conversions. A fresh `diagnostic-path.o` and `diagnostic-spec.o` now agree on the
size of every common weak symbol, `pp_prefixing_rule` is its real 36-byte body,
and `build_gcc_with_dcc.sh` no longer reorders `diagnostic-path.o` on the link
line. Both defects have Sema regression tests
(`failed_body_build_rolls_back_scope_dtor_frames`,
`enum_comparison_does_not_use_a_class_operator_via_udc`).

### 7.2 Toward a dcc-built cc1: the `configure` C++14 probe

`scripts/cc1plus_bootstrap.sh` configures GCC with `CC=CXX=dcc`. Until this
cycle it stopped inside `configure` at the C++14 feature probe with

```
error[E0500]: ... unknown class type: __dcc_template_check_void
```

The probe declares two same-named class templates in different namespaces
(`cxx11::test_static_assert::check` and
`cxx11::test_double_right_angle_brackets::check`) and uses a bare
`check<void>` inside the second one. `TemplateRegistry::canonical_name`
deliberately refuses to resolve a bare name when the TU has several declaration
prefixes (D268), so the specialization was flattened into the unregistered
`__dcc_template_check_void`.

`TemplateRegistry::canonical_name_in_scope` now resolves an unqualified
template name against the lexical namespace chain (innermost first, falling
back to `canonical_name`). It is used by native instance requests, Sema's
`Template` / `TplMember` type conversion, and `TplStaticAccess` /
`static_assert` constant folding. Regression test:
`cpp_namespace_same_named_template_resolves_by_scope` with
`tests/fixtures/cpp/namespace_same_named_template.cpp`.

Result: `configure` advanced past `check<void>` and stopped on the next
construct of the same probe, `cxx11::test_variadic_templates`:

```cpp
namespace n {
template <int...> struct sum;
template <int N0, int... N1toN> struct sum<N0, N1toN...> {
  static constexpr auto value = N0 + sum<N1toN...>::value;
};
template <> struct sum<> { static constexpr auto value = 0; };
static_assert (sum<1, 2>::value == 3, "");  // error: undeclared tpl static access
}
```

The pack argument itself was already handled (`sum<2>` — the shorter argument
list — was instantiated and its initializer folded). The defect was
**placement**: the reference collector's class-body arm suspended the
namespace chain for every `CppDecl::Class`, including dcc's own synthetic
`__dcc_template_*` instance classes. A synthetic instance carries
`InstPoint::ns` precisely because the pipeline placed it inside a namespace;
its body is not a source-level lexical boundary. Clearing the chain dropped
the derived `sum<2>` at TU top level — before the `namespace n` node —
while its consumer `sum<1,2>` was built later *inside* that namespace, so
`sum<2>::value` had only a forward symbol and the fold reported
`undeclared tpl static access: value`.

The collector now keeps the chain for instance classes
(`is_instance_class_name`); source class bodies keep the old truncation.
Placement safety is unchanged: `merge_instantiated`'s `is_named_namespace_at`
gate still refuses any slot that is not the same-named namespace and falls
back to top level. The derived instance now lands inside `n`, ordered before
its consumer by the existing dependency edge (`emit_order`). Regression test:
`cpp_variadic_static_const_fold_dependency_in_namespace` with
`tests/fixtures/cpp/template_variadic_static_const_fold.cpp` (all six
`sum<…>` assertions from the probe, cross-checked against g++).

Result: the whole `test_variadic_templates` block compiles. The next stop was
`cxx14::test_return_type_deduction`:

```cpp
namespace cxx11 { namespace test_rvalue_references {
template <int N> struct answer { static constexpr int value = N; };
answer<1> f(int&); answer<2> f(const int&); answer<3> f(int&&);
} }
namespace cxx14 { namespace test_return_type_deduction {
auto f(int& x) { return x; }         // same name, different namespace
decltype(auto) g(int& x) { return x; }
static_assert(is_same<int, decltype(f(x))>::value, "");  // failed
} }
```

The pre-fold pass that resolves `decltype` template arguments kept one
signature table keyed by the **bare** function name, so the three
`test_rvalue_references::f` overloads and `test_return_type_deduction::f`
formed a single candidate set; the call `f(x)` tied and the `decltype` stayed
unresolved. `is_same<int, decltype(f(x))>` then matched the primary template
(`value = false`) and the assertion failed.

`build_decltype_fn_sigs` now records every signature under both its
namespace-qualified name and its bare name, and `call_ret_ty` performs
[basic.lookup.unqual]/1 lookup along the use point's `InstPoint::ns` chain
(innermost first, first hit wins), with the bare key as fallback for class
bodies, inline namespaces and `using`-introduced declarations. Regression test:
`cpp_decltype_template_arg_uses_written_namespace` with
`tests/fixtures/cpp/template_decltype_arg_scope.cpp`.

Result: the entire C++14 probe compiles and **`configure` now completes with
`CC=CXX=dcc`** (`config.status` → `Makefile`, exit code 0). The next stage of
the cc1 bootstrap is `make all-gcc`, covered in §7.2.1.

### 7.2.1 First `make all-gcc` rounds

`make -j4 -k all-gcc` with `CC=CXX=dcc` first produced 46 errors and no `gcc/`
objects. The failures clustered in three support components; fixing them moved
the build into libcody/libcpp and exposed the gaps listed at the end.

1. **zlib (C frontend)**: K&R definitions such as
   `uLong adler32_z (adler, buf, len)` with the type table
   `const Bytef *buf;` were typed as `unsigned char *`. The K&R declarator
   rebuild stripped `Ptr` layers with `.base`, dropping the pointee
   `QualType`'s `const`, so the definition conflicted with the prototype
   (`E0007`). The first declarator now keeps the complete parsed type, and
   the base layer's cv survives the subsequent-declarator assembly.
2. **libcpp (C++ frontend, `-O2`)**: glibc's `<string.h>` / `<strings.h>`
   provide `extern "C++"` inline overloads under `__OPTIMIZE__` whose bodies
   call `__builtin_memchr` / `__builtin_strchr` / `__builtin_strrchr` /
   `__builtin_strstr` / `__builtin_strpbrk` / `__builtin_index` /
   `__builtin_rindex`. Those names were C-accounting-only (`cr`), which does
   not inject names into the C++ pipeline, so every libcpp TU stopped at
   `undeclared identifier: __builtin_memchr`. They are now eager builtins with
   const-correct signatures; the backend forwards `index`/`rindex` to libc.
3. **libcody configure (driver)**: the autoconf link+run probe calls
   `fopen`/`fclose`, but C++ inputs reached `run_cpp_driver` before the
   host-link fallback, and the built-in ET_EXEC linker cannot resolve libc
   symbols. `run_cpp_driver` now applies `needs_host_cc_link` with the same
   semantics as the C path.
4. **libcody build (C++ frontend)**: libstdc++'s
   `union [[gnu::may_alias]] _Any_data` was rejected because the attribute
   between the tag keyword and the tag name was not skipped, degrading the
   declaration to `Opaque`. Aggregate/class lookahead and parsing now skip an
   attribute-specifier-seq after the tag keyword.
5. **libcody `S2C` (template deduction)**: a string literal is a
   `const char[N]` lvalue, but deduction saw `char *`, so
   `const char (&)[I]` never deduced `I`. Deduction now types literals as
   arrays, `collect_bindings` binds dependent array bounds from the actual
   length and decays arrays only for non-reference parameters, and the
   parenthesized-declarator cv lands on the element instead of the reference.

The bootstrap script records two build-time exceptions
(`DCC_BOOTSTRAP_STRICT=1` disables them): the libcpp `lex.cc`/`line-map.cc`
compat headers already used by the xgcc build, and building the host-only
libcody library with the host `g++` (dcc has no anonymous-union member
promotion yet). libcpp is built at `-O0` in the bootstrap because dcc does not
implement GNU `gnu_inline` "no out-of-line definition" semantics: glibc's
`__extern_always_inline` overloads would otherwise be emitted as weak
definitions with the same name as the libc function and recurse into
themselves at runtime.

Open gaps found in this round (not yet fixed):

* GNU `__gnu_inline__` / `extern inline` emission (self-recursive weak copies).
* Anonymous union/struct member promotion in the C++ frontend (libcody
  `Packet`).
* Variadic function-pointer types (`typedef void (*f)(int, ...)`): lto-plugin
  calls through such a pointer and is rejected with "too many arguments".
* Pointer-to-`_Bool` implicit conversion is rejected as an int-conversion
  error; C11 6.3.1.2 allows any scalar value to convert to `_Bool`.
* Block-scope `const char (&r)[N] = "…";` still reports "address of
  non-addressable object".

### 7.2.2 Second round: `all-gcc` reaches the `gcc/` sources

Three structural fixes moved the build past the support libraries:

1. **Stale libcpp pre-build (bootstrap script).** The compat headers are
   injected with `-include`, which `-MMD` records in `.deps/lex.Po`. Every
   rewrite of a header therefore made `lex.o` stale, and the top-level make
   recompiled it with its own command-line `CXXFLAGS` (no compat header),
   reintroducing `__builtin_ia32_pmovmskb128`. The script now rewrites a header
   only when its content changes and compares mtimes in the pre-build guard.
2. **lto-plugin with the host gcc (build-time exception).** dcc emits no PIC
   objects, so the plugin link failed on `R_X86_64_PC32 against stderr`.
   `libiberty/pic/libiberty.a` and the plugin are pre-built by the host gcc.
3. **gcc sub-configure with the host g++ (build-time exception).** autoconf's
   `AC_CHECK_TYPE(ssize_t/rlim_t/…)` writes fallback definitions
   (`#define ssize_t int`) into `confdefs.h` when a probe fails. One such
   failure poisons every later probe that includes `system.h`, because glibc's
   `typedef __ssize_t ssize_t;` then expands to `typedef __ssize_t int;`.
   `auto-host.h` ended up with `HAVE_DECL_*` = 0 for 60+ names and the first
   `gcc/` TU died on `'strsignal' conflicts with a previous declaration`.
   `gcc/configure` now runs under the host `g++` while the make command line
   still passes `CC=CXX=dcc` (the same split as GCC's own bootstrap);
   `config.cache` must not be carried across compiler changes.

With those in place the first `gcc/` objects compiled. Gaps fixed to get there:

* C-style casts to integer types were treated as identity, so
  `(unsigned long)-1 >> 63` folded to `-1` and `stdint.m4` reported
  "uint64_t or int64_t not found". Cast folding now normalises through the
  target width and signedness; typedef targets are expanded to their
  underlying type before folding.
* `-print-prog-name=ld` (single dash, `=`-joined) was rejected; `gcc/configure`
  probes it.
* Type-ids with a grouped declarator (`(char *(*)) name`, the
  `gcc_AC_CHECK_DECLS` probe template) were not parsed, and block statements
  had the same gap for `char *(*pfn) = …;` (a `char **`).
* The `<cstring>` shim did not include the system `<string.h>`, so
  `(void) strsignal;` was undeclared in probes compiled without
  `HAVE_CONFIG_H`; `<cstdlib>` lacked `setenv`/`unsetenv`.
* Block-scope `static` objects kept the default external linkage on their
  per-TU `__dcc_static_<n>` names, so any two objects collided
  (`multiple definition of '__dcc_static_0'`); they are now `STB_LOCAL`.
* `if`/`while`/`do`/`switch` conditions used `parse_expr`, which stops at the
  assignment level, so comma conditions (`gcc/genhooks.cc`) degraded to
  `OpaqueStmt`.

The generators (`genhooks`, `gengenrtl`, `genmodes`, `gengtype`) now link but
crashed at run time when built with `-O2`; the same sources built with `-O0`
produce correct output. The root cause is a dcc optimisation defect (a
regalloc decision made before the body is rebuilt conflicts with
`address-escaped` facts that only the rebuilt body shows — reported as
`regalloc 后置校验命中` for `defs[idx].enumname` in `always_void_p` /
`special_rtx` / `excluded_rtx`). It is recorded as an open defect; as a
build-time exception the generators are built with `-O0` for now, while cc1
itself still uses `-O2`.

`cc1` / `cc1plus` are still not dcc-built.

### 7.2.3 Round three: generator links, more gcc/ objects

With the generators at `-O0`, the next round linked and ran the generators and
added more `gcc/build/*.o` objects (`sort`, `errors`, `genhooks`, `gengenrtl`,
`genenums`, …). Three more defects surfaced and were fixed:

* **`constexpr` objects at namespace scope kept external linkage**
  ([basic.link]/3). `gcc/vec.h:569`'s `constexpr vnull vNULL{ };` was emitted
  as a strong definition in every TU that includes `vec.h`, so
  `read-md.o` and `genmddeps.o` collided on `vNULL`. Namespace-scope `const`
  objects are now `STB_LOCAL` (extern declarations still return early as
  declarations).
* **Object-only links lacked the C++ runtime.** `dcc -o build/genenums *.o`
  has no extension to derive the language from, and dcc's direct `ld` driver
  did not add `-lstdc++ -lm -lgcc_s`, so the link failed on
  `__cxa_pure_virtual` / `__gxx_personality_v0` / `_Unwind_Resume`. The
  `-static-libstdc++` switch (present on every GCC builder link) now marks the
  link as needing the C++ runtime.
* **Comma expressions in statement conditions** (see §7.2.2) — these blocked
  `genhooks.cc` until fixed.

Current state: the 22 `gcc/build/*.o` objects from round three still build; of the
14 failing generator TUs, **eleven now build** (`rtl`, `genattrtab`, `genautomata`,
`genemit`, `genpreds`, `gensupport`, `read-rtl`, `gentarget-def`, `genoutput`,
`print-rtl`, `genrecog`).  The first five
came from round 13's fixes (recorded in the ledger); round 14 added:

* `<string>::find (const char *)` / `find (const char *, size_t)` and
  address-of a prefix increment (`&(++p)` is the operand object) — `gensupport`;
* range-based `for` over a braced-init-list materialises a hidden `const T[N]`
  and iterates element pointers — `read-rtl`;
* member typedefs and nested class names inherited through a **template-instance**
  base (`nofree_string_hash::value_type`, `state::range`), plus the
  instance-aware base chain in the deduction-side member-alias lookup —
  `gentarget-def` and part of `genrecog`;
* instantiation requests whose arguments still name a formal template parameter
  are dropped, so they cannot pull real instances before their enclosing class
  (the `std::is_trivially_copyable<T>` request used to cap every `vec`
  instantiation at index 4094) — `genrecog`;
* anonymous aggregate members (`union { … } u;`) now take the access level of
  their declaration instead of the class default — `genrecog`.

Round 15 added the two remaining deductions of that chain:

* deduction keeps the **pointee** cv at every structural level (`U *` against
  `const X *` deduces `U = const X`; the top-level cv is still dropped, but only
  for the argument itself), the pattern side of a `const T *` partial
  specialization sees that cv, and a member-template call with explicit prefix
  arguments deduces its tail from the same cv-aware argument types —
  `genoutput`'s `inchash::hash::add_object (op_info->mode)` and the `is_a`
  family in `print-rtl`;
* an **explicit specialization** of a member function template
  (`template <> template <> bool is_a_helper<const rtx_insn *>::test (const_rtx)`)
  wins over the generic member template of the instance class; deferring that
  call to sema's class-scope lookup also removes a **silent wrong value**
  (generic body `false` vs. specialization `true`) — `print-rtl`;
* overload viability compares the **template arguments** of same-named class
  template instances (the pattern side is padded with default arguments first),
  so `debug_helper (vec<T> &)` and `debug_helper (vec<T, va_gc> &)` no longer
  collapse into the first viable candidate — `print-rtl`'s `DEFINE_DEBUG_VEC`;
* a global object's member address (`&global.field`) is emitted as a link-time
  address constant with the field offset taken from the ABI layout —
  `genoutput`'s `odata_end = &null_operand.next`.

Round 16 closed the last generator TU (`genrecog`), which had been failing on a
function-scope typedef used as a template argument.  All eleven tracked
generator TUs now produce objects:

* **block-scope typedefs take part in template-argument identity** — the rewrite
  walk keeps a lexical alias stack next to the variable scopes and folds a
  declaration's type (and its written AST node) before it enters the
  environment, so `typedef std::pair<parameter *, unsigned> pending_param;
  auto_vec<pending_param, 32> v;` requests the same specialization the collector
  already expanded instead of minting
  `__dcc_template_auto_vec_pending_param_n32` (whose body then failed on
  `alignas (T)` with `unknown class type: pending_param`);
* **inherited member operators are found on instance classes** — the member
  lookup chain maps a template-specialization base back to its instance class
  name (`inst_owner`), so `auto_vec<T, N>::operator[]` (declared in
  `vec<T, va_heap>`) yields the element type and `&worklist[0] + n` becomes
  deducible;
* **qualified nested class names resolve through `qual_path`** — the local
  declaration channel now also qualifies a nested **class** (not only member
  typedefs), for `state::range r (start, end);`;
* **settlement passes drain the worklist** — instances materialised by the
  ctor / member-template / deferred passes are queued but were never walked,
  leaving raw template calls in their bodies; the worklist is now re-drained
  until the settlement passes stop producing new instances;
* **deferred-pass anchors use the filtered coordinate** — the second walk used
  the raw `rewritten` index as `point.top`, which can exceed the merged
  declaration count, so instances were appended after every source declaration
  (and therefore after their use point → `undeclared identifier:
  __dcc_tplfn_…`);
* **[expr.cond]/3 conversions and prvalue address materialisation** — a
  class-typed conditional converts its differently-typed arm through the
  converting constructor, and `&` on a prvalue (a conditional, or a scalar such
  as `-x` bound to `const T &`) materialises a temporary before taking its
  address.

`scripts/check_fixtures.sh`, the library suite and the integration suite stay
green with two new versioned fixtures
(`template_arg_function_scope_typedef`, `conditional_class_enum_ref_binding`).
`cc1` / `cc1plus` are still not dcc-built.

Round 17 closed `genmatch`, the last red TU of the remaining-generator batch
(the other 22 build; `genversion` needs the Makefile-provided `BASEVER` /
`DATESTAMP` / `DEVPHASE` / `REVISION` / `PKGVERSION` / `BUGURL` defines and
builds with them). `genmatch.cc` surfaced five independent defects:

* **typedef chains through inherited members take part in type identity** —
  `TplMember` heads that name a *plain* class now fold through the base chain
  (`nofree_string_hash` → `string_hash` → `pointer_hash<const char>`'s
  `value_type`), both in the argument-identity folder and, for inherited member
  typedefs, in the `Class` arm.  Without it `std::pair<T::value_type, int>` and
  `std::pair<const char *, int>` were two entities (`invalid initialization of
  reference of type …`).
* **member-type completeness lands on the chain's terminal type** — a field
  written through a member typedef (`Key m_key`, `Key = Traits::key_type`) is a
  `TplMember` node; the request now carries the chain tail and the resolver
  answers `{instance}::member` once the head instance exists, so the
  `std::pair<…>` it names is instantiated *and* ordered before its consumer.
  This is what `__has_trivial_destructor (hash_entry)` needs (it recurses into
  fields: `type trait requires a complete type: … is incomplete`).
* **block-scope `enum` definitions and nested types inside local aggregates** —
  a bare `enum E { … };` statement set its "no declarator" flag from a token
  that `parse_enum_decl` had already consumed, and the local-aggregate hoist
  guard rejected nested type definitions; both statements of
  `diag_vfprintf`'s `union { enum arg_kind m_kind; …; struct { … } m_Z; }
  args[DIAG_ARGMAX];` degraded to `OpaqueStmt`.
* **overload viability sees through references to pointers** — `vec<T*>`'s
  `operator[]` returns `T*&`, which the class-family comparison read as "not
  comparable" and therefore *accepted* the scalar `is_a (machine_mode)`
  candidate for `is_a <expr *> (e->ops[0])`; the instantiated body then left
  `T::includes_p` unresolved (`'T' not found in qualified name`).  The
  comparison now peels references (still at most one pointer).
* **unqualified member lookup and qualified member-template calls follow base
  classes** — inherited data members (`parent` in `dt_operand::get_name`) now
  contribute an argument type, and `sinfo_hashmap_traits::is_empty` (declared
  and defined out-of-line in its base `simple_hashmap_traits<…>`) resolves to
  the base instance's member template and is instantiated there.

`genmatch.o` is 2,230,640 bytes with 80 strong `T` symbols.  Three new fixtures
(`local_enum_anonymous_union`, `inherited_member_typedef_identity`,
`inherited_static_member_template`) run under `cpp_gcc_cross_check`.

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
* A failed function-body build must unwind `dtor_frames`, `func_temps` and the
  `current_fn_*` context before lazy replay continues (§5.17). A leaked
  scope-exit frame makes the next `return` emit another function's destructor
  tail into what becomes a weak inline definition. Do not reintroduce a
  link-order placement of `diagnostic-path.o` to paper over weak-copy
  mismatches; compare `nm -S` sizes across TUs instead.
* With no class operand, a user-defined operator that needs a user-defined
  conversion must not beat the built-in operator (§5.17). Enum comparisons are
  otherwise silently rerouted through unrelated converting constructors.

## 10. cc1 front end (C) — first station (2026-11-24)

The next milestone is `cc1`. Its link line is `C_OBJS` (11 `gcc/c/*.cc` TUs +
`c-family/stub-objc.o`) + `C_COMMON_OBJS` (20 TUs) + `C_TARGET_OBJS`
(`i386-c.o`, `glibc-c.o`) + `attribs.o` + `cc1-checksum.o` + `BACKEND`
(`libbackend.a`). The host build tree keeps `cc1` but its `libbackend.a` is a
*thin* archive whose member objects have been deleted, so the link step cannot
run against it; the station therefore compiles the 33 front-end TUs one by one
(`.work_tmp/cc1_frontend/build_frontend.sh`, flags from the build Makefile).

`c/c-lang.cc` is the first green TU: **30 736 B**, 12 strong `T` symbols, no
`.comment` producer string. Seven independent defects had to be closed
(details in the ledger round 18):

1. class members spelled `NamedType const name` / `enum rid const rid : 16`
   (`ENUM_BITFIELD`) were routed to `Unsupported` and degraded to Opaque;
2. an `extern` object declaration without an initializer is not a definition
   and must not require a complete type (`attribs.h` declares
   `scoped_attribute_specs` tables before the struct is defined);
3. the top-level cv of an array element belongs to the element type
   (`const T a[4]`, `int *const a[4]`);
4. a reference to an array must carry the element cv in its `to_cv`, otherwise
   `T (&)[N]` cannot bind `const T *const[N]`;
5. elaborated tag spellings leaked into instantiated class names
   (`…_struct scoped_attribute_specs`), splitting one specialization into a
   forward shell and the real class;
6. the `convert_type` recursion guard then mistook the legal
   `struct X → X` step for self-recursion once `type_key` normalized tags;
7. aggregate initialization `lang_hooks = { …, c_objc_attribute_table, … }`
   never asked the field's constructor template to be materialized.

Gates: lib 3907 passed / 2 ignored, integration 1760 passed, fixtures scan
green (`scanned=151`, `fixtures=1251`). Two new cross-checked fixtures cover
the `ENUM_BITFIELD` + `extern` shape and the `array_slice<const T *const>`
aggregate-construction shape. Remaining: the other 32 front-end TUs, and a
`libbackend.a` rebuild (host objects) before a real `cc1` link can be tried.

Follow-up on the same station (2026-11-24): `c/c-convert.cc` used to stop at
`invalid conversion from 'char *' to 'tree_node *' in call argument
(使用点: canonicalize_attr_name)`. `gcc/attribs.h` declares two same-named
functions — a two-parameter template `(const char *&, T &)` and a
one-parameter `(tree)` overload — so `canonicalize_attr_name (s, len)` deduces
the template successfully. The native pass still handed the call back to sema
because `plain_overload_not_worse` treated "no plain overload with the same
arity" as undecidable. It now applies [over.match.viable]/1: a plain candidate
with fewer parameters is not viable unless its last parameter is a C ellipsis
(fewer arguments may still be absorbed by trailing defaults, so that case stays
undecidable), and the deduced template wins. The TU advances past that error to
the next independent one (`case label must be an integer constant
expression`). Gates: lib 3907 passed / 2 ignored, integration 1761 passed,
fixtures green (`scanned=151`, `fixtures=1252`); new cross-checked fixture
`cc1_same_name_template_arity`.

Follow-up 2 (2026-11-24): the enum initializer `TDF_ERROR = ((uint32_t)1 << 30)`
(`gcc/dumpfile.h:204`) failed to fold, so the enumerator silently fell back to
"next value" and `case TDF_ERROR:` lost its constant identity. The cast target
`uint32_t` stayed `Class("uint32_t")` in the parser's constant folder, which
only understands builtin integer leaves; `expand_alias_type` expands alias
templates, not plain typedefs. The parser now keeps a typedef-name → target
type table (`typedef_targets`) and resolves it in the Cast arm of the existing
`fold_int_const_expr` (the sema counterpart is `expand_typedefs_in_const_expr`);
targets declared inside `extern "C" { … }` are absorbed from the sub-parser
next to `type_names`, which is exactly where glibc's `__uint32_t` lives. The
warning is gone and `c/c-convert.cc` advances to the next independent error,
`case mode_chars[access_none]:` (`attribs.h:387`) — a `constexpr char[]` member
indexed by an enumerator, which sema's case folding cannot evaluate yet.
Gates: lib 3907 passed / 2 ignored, integration 1762 passed, fixtures green
(`scanned=151`, `fixtures=1253`); new cross-checked fixture
`cc1_enum_typedef_cast`.

Follow-up 3 (2026-11-24): `case mode_chars[access_none]:` (`gcc/attribs.h:387`)
is a `static constexpr char[5]` member indexed by a nested enumerator. Two gaps
stacked: the parser's constant-array content table was only filled for global
objects (`finish_global_var`), never for class-scope `MemberVar` arrays, and
out-of-class member definitions (`attr_access::from_mode_char`) parsed their
bodies without the class scope that in-class members get. Both now use the
existing `const_arrays` table and `class_const_scope`: static member arrays with
an in-class initializer register under `Class::name` through the same
`const_init_elems` entry as globals ([class.static.data]/5), the object model
exposes those entries as bare names while a class scope is active, and
`out_of_class_member_from_parts` sets that scope while parsing a member body
([basic.lookup.unqual]/8). No second evaluator was added. `c/c-convert.cc` is
now fully green (85 592 B object, rc 0). Gates: lib 3907 passed / 2 ignored,
integration 1763 passed / 6 ignored, fixtures green (`scanned=151`,
`fixtures=1254`); new cross-checked fixture `cc1_constexpr_array_case`.

Follow-up 4 (2026-11-24): the latent silent wrong value registered at the
start of round 18 is now closed. `static const int sz = (int) sizeof (e);`
where `e` is a nested class defined earlier in the same class body printed a
different garbage number on every run, in class templates and in plain
classes alike. `build_class_members` folds static data member initializers in
its data-member pass (pass 1) while nested classes are only built in pass 3,
and pass 0 hoisted only nested classes referenced *by value* from non-static
fields. `fold_sizeof_type` therefore failed on an incomplete `e`, returned
`None` with `missing_dep == false`, left no entry in `static_const_values`,
and every use degraded to a nameless `HirExprKind::Global` that lower_ir reads
from an unallocated stack slot. Pass 0 now also hoists nested classes that
were declared *before* a static data member whose initializer names them in a
type operand (`sizeof`/`alignof`, the cast family, `T()`, type traits,
`offsetof`), collected by one recursive walk that reuses `sub_exprs_mut`, and
closed over member typedef aliases with the existing rule. Later-declared
nested classes are deliberately not hoisted: [class.mem]/6 excludes static
data member initializers from the complete-class context and g++ rejects that
program. Both forms now fold to the g++ value (8 and 16) deterministically
across three runs. Gates: lib 3907 passed / 2 ignored, integration 1764
passed / 6 ignored, fixtures green (`scanned=151`, `fixtures=1255`); new
cross-checked fixture `cc1_sizeof_nested_static_const`. Residual: on the
invalid later-declared form dcc still accepts the program silently (g++ does
not); the proposed "static const without a folded value is a hard error"
safety net was not added because legitimate `static const int x;` plus an
out-of-class definition share the same read seam.

Follow-up 5 (2026-11-24): the array element's top-level cv is now part of the
semantic type. `CxxType::Array` became a named variant
`Array { cv, to, len }`, where `cv` is the *element* top-level cv of that
layer ([dcl.array]/1; each layer of a multidimensional array carries its
own). `convert_type` no longer drops the inner `Qualified` wrapper for arrays,
the reference arms read `Array.cv` instead of the temporary
`mangle_array_element_cv` bridge (removed), and the reverse bridges re-wrap it
only when non-NONE so cv-free keys and manglings are unchanged. Real consumers
were wired: `denoted_object_cv` (pointer/reference to array), `ref_bind_cv_error`,
`decayed_array_ptr_ty` (uses the current layer's cv, falling back to the symbol
flag only for cv-free array shapes so multidimensional `const` is not lifted to
the outer pointer), `decay_argument_type`, `auto_deduce_ptr_ty`, the
`op_arg_rank` array arm ([conv.qual]/4), `extern_entity_ty_matches`,
`global_var_redeclaration`, and the `type_sig` array arm (`A4_Ki`). Layout
never reads it. Two parenthesised-declarator probes that bypass `full_ty`
also dropped the specifier cv for `const T (*p)[N]` (local variable and
parameter); both now push it into the array element before wrapping the
dimension. Gates: lib 3908 passed / 2 ignored, integration 1767 passed /
6 ignored, fixtures green (`scanned=151`, `fixtures=1258`); three new
cross-checked fixtures
(`cc1_array_element_cv_pointer`, `cc1_array_const_pointer_elements`,
`cc1_array_const_2d`) plus a negative `read-only` unit test for
`p[0][0] = 9`. `c/c-lang.cc` and `c/c-convert.cc` stay green. Residual:
pointer-to-array qualification *adding* element cv (`int (*)[3]` to
`const int (*)[3]`) is still rejected, S3 (removing the reference bridge) was
not done, and a generic object-top-level cv representation remains deferred —
non-array objects still carry their top-level cv in the symbol `is_const` /
`is_volatile` flags, not in `CxxType`.

Follow-up 6 (2026-11-24): two TUs stopped in the same family — a function
template call with explicit template arguments where a further parameter is
deduced. `c/c-typeck.cc` reported `no matching function for call to
'as_a(scalar_float_mode)'` for `as_a <scalar_float_mode> (mode_to_inner (…))`
(`tree.h`'s `SCALAR_FLOAT_TYPE_MODE`, `real.h`'s `FLOAT_MODE_FORMAT`): the
argument is a `scalar_mode` wrapper class with `operator machine_mode ()`, while
`as_a<T>`'s parameter is the non-dependent `machine_mode`. The D279 viability
gate (`call_arg_compatible`) compares class-family names only and vetoed the
candidate even though a user-defined conversion sequence is a valid implicit
conversion sequence ([over.best.ics]/1); since the template arguments were all
explicit and nothing needed deduction, that veto emptied the candidate set.
`PlainClassInfo` now records the conversion targets of class-scope conversion
functions, and the gate admits a class-valued argument whose class declares a
conversion function to the parameter type (aliases folded, one identity
source). Pointer/array/template-specialization shapes keep the old veto, so
D279's `is_a <rtx_expr_list *> (rtx)` and D374's `dyn_cast<T>(opt_mode<…>)`
stay correctly rejected. `c/gimple-parser.cc` reported the same "all candidates
excluded" for `safe_dyn_cast <gswitch *> (*gsi_last_bb (bb))`: the deduced `U`
comes from a class-typed `operator*` call, but `infer_expr_ty`'s Deref arm only
knew `Pointer`, so argument-type inference failed and the call was never
monomorphized. That arm now falls back to `member_operator_ret` with
`Operator::Mul` at arity 0 ([over.deref]/1), the same operator lookup the index
arm uses — `Mul` rather than `Deref` because declaration-side `operator *` is
always parsed as `Mul` and sema names the member call the same way. A new
cross-checked fixture covers all three shapes (`as_a` through the conversion
function, `as_a` on `opt_mode<…>` as a negative control for candidate order, and
`safe_dyn_cast` through `*iterator`); both compilers print `5 5 / 9 / 1`. Both
TUs advance to their next independent errors: `c/c-typeck.cc` (rc 1, 481 s) now
stops at `'eq_p_large' not found in qualified name …` in a `wi::eq_p` instance,
and `c/gimple-parser.cc` (rc 1, 591 s) at `unsupported statement kind:
OpaqueStmt(…IS_ADHOC_LOC…)` in its own location macros — both unrelated to this
family. Gates: lib 3908 passed / 2 ignored, integration 1768 passed / 6 ignored,
fixtures green (`scanned=151`, `fixtures=1259`).

Follow-up 7 (2026-11-25): three C front-end TUs stopped in the same
`gcc/vec.h` family — `c/c-decl.cc` at
`no matching function for call to 'vec_safe_push(r_p_t_vec_p_c_goto_bindings_va_gc, r_p_c_goto_bindings)'`,
`c/c-parser.cc` and `c-family/c-common.cc` at the same diagnostic for
`vec_safe_reserve (… , int/uint)`. Two independent gaps stacked on those
calls. First, `typedef struct c_goto_bindings *c_goto_bindings_p;` makes the
vector element type carry the elaborated spelling `struct c_goto_bindings`
while the argument `g` is declared with the bare name; [dcl.type.elab] says
the tag is not part of the type identity (`type_key` already strips it, so
instance keys/names were never split), but `fold_arg`'s `Class` arm only used
the stripped name for lookups and its fallback returned the original spelling
via `ty.clone()`. The deducer then bound `T` twice with two spellings of one
type and its literal-equality conflict check rejected the whole candidate set.
The fallback now returns the bare name whenever a tag was stripped. Second,
`vec_safe_reserve (…, bool exact = false)` is normally called with two
arguments; D111's arity gate demands a "safe leaf" default for every omitted
parameter, but `true`/`false` are parsed as `Cast(Bool, IntLit(0/1))` (D64
keeps the bool type identity) and the leaf classifier only knew the
int/float/string literals, so `leaf` stayed empty and the candidate was
rejected. A bool literal is context-independent like the other literals and
is now recorded as a leaf. A new cross-checked fixture
(`cc1_vec_safe_deduce`) makes the defaulted argument's *value* observable
(`g_last_exact`): calls without the third argument must pass `false`, only an
explicit `true` may be true; both compilers print
`gotos 2 11 22 exact=0 / reserve 1 exact=0 nelems=1 / reserve2 1 exact=1 nelems=4 / space 1`.
All three TUs advance to their next independent errors: `c/c-decl.cc` (rc 1,
385 s) and `c/c-parser.cc` (rc 1, 376 s) both stop at
`unsupported statement kind: OpaqueStmt(…IS_ADHOC_LOC…)` in their own location
macros, and `c-family/c-common.cc` (rc 1, 501 s) at
`no matching function for call to 'maybe_ne(poly_int<1,long>, poly_int<1,long>)'`
in a `poly-int.h` instance — all unrelated to this family. Gates: lib 3908
passed / 2 ignored, integration 1769 passed / 6 ignored, fixtures green
(`scanned=151`, `fixtures=1260`).

Follow-up 8 (2026-11-25): three C front-end TUs stopped at one and the same
message, `'eq_p_large' not found in qualified name (完整路径 wi::, 限定符解析为
类别名 '<not a class>')` at use site
`__dcc_tplfn_wi_eq_p_176_t_generic_wide_int_t_wide_int_ref_storage_n0_n1_int`
(`c/c-typeck.cc`, `c-family/c-lex.cc`, `c-family/c-pretty-print.cc`).
`gcc/wide-int.h` declares `wi::eq_p` inside a `namespace wi` block (`:578`),
defines it out of namespace (`:2244`) and, between those two points, reopens
`namespace wi` to declare `eq_p_large` (`:2104`); the instance body calls the
unqualified `eq_p_large`, which two-phase lookup binds at the *definition*
point. Two independent placement rules made that impossible. First, the
registry kept only the anchor of the *first* declaration of a name
(`set_anchor`'s `or_insert`), so a function template with a declaration and a
later out-of-namespace definition was anchored at the declaration; the
instance was thereby emitted before the reopened namespace block that declares
`eq_p_large`. Second, declaration and definition were one emitted item, so
D244's upper-bound (`caps`) propagated along the dependency edges
(`cap[c] = cap[n]`) pulled that single item back to the consumer's position
(459) even after the anchor had been corrected. The fix records a per-candidate
anchor on `TemplateDecl` (the `prefer-def` choice is the definition) and
splits the entity: a body-less declaration is emitted at the use point and
stays subject to the `caps` chain, while the definition (body) is emitted
detached (no call edge, no cap) at `max(definition anchor, use point)`; sema
merges the pair as an ordinary prototype plus definition, exactly like the
existing D288 twin. A new cross-checked fixture
(`cc1_namespace_tpl_body_lookup`) reproduces the three-part shape and both
compilers print `1 0 0 / 1 0 1`. All three TUs advance to their next
independent errors: `c-family/c-lex.cc` (rc 1, 305 s) at
`unknown class type: named_items (使用点: timer)`, `c-family/c-pretty-print.cc`
(rc 1, 243 s) at `unsupported opaque declaration: tree
get_continuation_for_phi (gphi *, ao_ref *, bool, …`, and `c/c-typeck.cc`
(rc 1, 488 s) at `unsupported statement kind: OpaqueStmt(" (tree t =
builtin_typetail; …")`. Gates: lib 3908 passed / 2 ignored, integration 1770
passed / 6 ignored, fixtures green (`scanned=151`, `fixtures=1261`).

Follow-up 9 (2026-11-25): two TUs (`c-family/c-attribs.cc`,
`c-family/c-warn.cc`) stopped at `unparsable class member declaration in class
'function_arg_info'` on the fourth member of `gcc/calls.h` — the constructor
`function_arg_info (tree type, bool named)`. Constructor detection was not the
problem: the class-member dispatch takes `Ident` + `(` to `parse_ctor` without
looking at the parameter list, and the first two constructors parsed fine. The
failing step was the mem-initializer argument `(type)->type_common.mode`. The
`(T)`-is-a-cast decision in `parse_primary` asks `is_known_type_name`, whose
full-source scan collects every `typedef … NAME;`, including libstdc++'s
`typedef T type;` — so the global name `type` is a "known type". Constructor
parameters enter `value_name_scopes` only after the initializer list
(`note_body_param_names` runs later), so the shadowing parameter could not
rescue the parse, and the old negative list (`;` `,` `)` `}` `:` `]`) did not
exclude `->`; the parser consumed `)` as if a cast and failed at `->` with
`Unsupported("expression")`. Because the whole constructor then degraded to
`Opaque`, sema emitted its hard D324 error. The decision is now the grammar
itself: after `(type-id)` the parser tries one unary-expression, and a
non-fatal failure falls back (through the existing full parser snapshot) to a
parenthesized expression; tokens such as `->`, `.`, `?` and `=` can never start
an operand, so they need no second table. A new cross-checked fixture
(`cc1_ctor_param_typedef`) pins the four-constructor shape, the member-body
`((type)->…)` form where a member hides the global typedef, `(v).m` / `(v)?:`,
and the still-must-be-a-cast `(type) 3`. Both TUs advance: `c-attribs.cc`
(rc 1, 370 s) to `member 'length' not found`, and `c-warn.cc` (rc 1, 324 s) to
`cannot convert 'binary_op_rich_location *' to 'unsigned long' in call
argument` at `warn_tautological_bitwise_comparison`. Gates: lib 3908 passed /
2 ignored, integration 1771 passed / 6 ignored, fixtures green
(`scanned=151`, `fixtures=1262`).

Follow-up 10 (2026-11-25): the remaining `unknown class type` family split
into two independent causes. `c-family/c-lex.cc` and `c-family/c-pch.cc`
stopped at `unknown class type: named_items (使用点: timer)` — `gcc/timevar.h`
declares `class named_items;` inside `class timer` (`:176`), then uses it as a
pointer member (`:199`) and as a friend (`:201`), while the definition lives
only in `timevar.cc`. The class-member dispatcher recognised `struct`/`union`
inline declarations only, so the `class` spelling degraded to `Opaque`; more
importantly, the elaborated-type-specifier was never registered as an
*incomplete nested class*, so the bare name in the pointer member resolved to
nothing. A third gap turned `struct Tag;` followed by `Tag *p;` into a bogus
by-value field, because the bodyless aggregate path did not mark its `;` as
consumed. The parser now routes `class/struct/union [attrs] Tag ;` to the
existing opaque aggregate branch and emits only that declaration; sema
registers the self-referential `Typedef` as an incomplete nested class in the
pre-pass (before data members), keeping `is_complete` false so by-value uses
still fail as g++. `c-family/c-format.cc` stopped at `unknown class type:
pool_allocator (使用点: __dcc_template_object_allocator_format_wanted_type)`:
`gcc/alloc-pool.h` typedefs `pool_allocator` (`:477`) before
`object_allocator<T>` (`:480`) whose field is `pool_allocator m_allocator;`.
The instance body's non-dependent names must be looked up at the template
definition point ([temp.res]/1), but D244's placement upper bound records the
raw use point and propagates down dependency edges, so an early pointer use
pulled the instance before the typedef and sema could not resolve the alias.
`InstPoint` now carries `def_floor` (the template definition anchor) and
`finalize_out` applies it as a floor for class instances only — the class
counterpart of follow-up 8's rule for function instances. Two new
cross-checked fixtures (`cc1_incomplete_nested_friend` printing `16 16 / 0 1 1 0`,
`cc1_tpl_body_enclosing_name` printing `8 16 / 3 5 1`) fail before the change
and match g++ after it. All three TUs advance to their next independent
errors: `c-lex.cc` (rc 1, 411 s) at `member 'len' not found`, `c-pch.cc`
(rc 1, 286 s) and `c-format.cc` (rc 1, 117 s) both at `undeclared identifier:
__dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)`. Gates: lib
3908 passed / 2 ignored, integration 1773 passed / 6 ignored, fixtures green
(`scanned=151`, `fixtures=1264`).

Follow-up 11 (2026-11-25): both remaining TUs stopped on a missing member
again, this time without a use point. `c-family/c-lex.cc` reported `member
'len' not found`; `DCC_MEM_DEBUG` showed the object's class complete with a
single base that was still a shell (`is_complete=false`, 0 bases) — the
access is `x.len` in `wide_int_storage::from` (`gcc/wide-int.h:1289`), where
`wide_int_ref` is `generic_wide_int<wide_int_ref_storage<false,true>>` and
`len` lives two levels down in `wi::storage_ref`. `DCC_TPL_DEBUG` plus
`DCC_DECL_ORDER` showed both instances anchored on the `from` body but raised
to the end of the declaration stream (indices 13401/13402) by
`merge_instantiated`'s yield rule, so the body was built first and the base
instance was only the pass-1 forward symbol. The old error text claimed "no
such member" for what was really "not built yet" — the same discipline the
code already applied to the object type (`Incomplete *p; p->x;` must not
degrade into `member not found`), just missing the base-chain half. Sema now
has `first_incomplete_base` (BFS over `ClassInfo::bases`) and a single
`member_missing_msg` used by all four member-access arms; when the walk is
cut by an incomplete base the diagnostic becomes
`invalid use of incomplete type '<base>'`, which reconnects to the existing
lazy pull-forward (`build_decl_lazy` → `class_decl_index`), so the base
instance is built first and the declaration replayed. `c-family/c-attribs.cc`
reported `member 'length' not found` for `if (!spec.length ())`
(`:5407`): dcc's `<string>` surrogate had `size ()` but not
`[string.accessors]/1`'s `length ()`; it was added (`return` the same
`dccpp_string_size`). One fixture (`cc1_member_len_lookup`, both compilers
printing `7 7 7 32 8`) pins both shapes — the three-level
`generic_wide_int`/`ref_storage`/`storage_ref` chain with the accessor
defined out of class, and `length ()` through an unevaluated `decltype`
(the harness links with `gcc`, so no `std::string` runtime references); it
reports `member 'length' not found` before the surrogate fix. Both TUs
advance to their next independent errors: `c-lex.cc` (rc 1, 339 s) at
`undeclared identifier: __dcc_tplfn_wi_neg_p_174_t_generic_wide_int_t_wide_int_ref_storage_n0_n1 (使用点: print_dec_buf_size)`
and `c-attribs.cc` (rc 1, 481 s) at `undeclared identifier:
__dcc_tplfn_operatorml_330_n1_ushort_int (使用点: mode_to_bits)`. Gates: lib
3908 passed / 2 ignored, integration 1774 passed / 6 ignored, fixtures green
(`scanned=151`, `fixtures=1265`).

Follow-up 12 (2026-11-25): five TUs stopped in one cluster — synthesized operator /
function-template instances were not visible at their use point. Four of them
(`c-lex` at `print_dec_buf_size`, `c-pch` / `c-format` / `c-attribs` at
`mode_to_bits`) reported `undeclared identifier: __dcc_tplfn_*`; `c-common`
reported `no matching function for call to 'maybe_ne(poly_int<1,long>,
poly_int<1,long>)'`. The first group was a placement bug: the instance did exist
(`[INST]` anchor 555, the index of `mode_to_bits`) but `merge_instantiated`'s
yield rule raised the whole item to `j + 1`, where `j` is a late reopened
`namespace wi` node (anchor 13100) holding a class instance that the operator
instance depends on transitively (`wi::extended_tree<131072>`); the final order
then put it at item 13412, long after the call site. The yield rule is right for
the *definition*, but the anchor is also the instance's use point, where
[dcl.fct]/6 asks only for a declaration — the same split round 18 (follow-up 8)
already made in `ensure_fn_instance`. The raise now first leaves a
`make_decl_only` twin at the original anchor for the five function variants and
moves only the body. The second group was a deduction bug: `TplEnv` records
instance members through `index_class(Some(reg))`, which folds every class
template spelling to its instance name, while the template's parameter patterns
stay `Template{poly_int,[N,C]}`; `collect_bindings_at` has no `(Template, Class)`
arm, so no binding was taken and every candidate was rejected. `TemplateRegistry
::unfold_instance_type` now maps an instance name back to its class-template-id,
but only when `instance_identity` reproduces the name verbatim through
`declared_instance_name` (no guessing from prefixes or arity), and
`deduce_args_with_prefix` applies it before folding so all four deduction
routes share one rule ([temp.type]/1). A header-prefix probe
(`config.h`/`system.h`/`coretypes.h`/`target.h`/`c-common.h`) reproduces the
`mode_to_bits` error before the fix and advances past it after. All five TUs
move to their next independent errors: `c-lex.cc` (rc 1, 344 s)
`unknown class type: child_map_t (使用点: timevar_def)`, `c-attribs.cc`
(rc 1, 422 s) `conversion from 'char' to non-scalar type 'string' in assignment
(使用点: build_attr_access_from_parms)`, `c-pch.cc` (rc 1, 348 s) `unknown class
type: scoped_attribute_specs (使用点:
__dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)`, `c-format.cc`
(rc 1, 125 s) `unsupported statement kind: OpaqueStmt(" += __builtin_offsetof
(allocation_object, u.data); …")`, and `c-common.cc` (rc 1, 1894 s) `invalid use
of incomplete type '__dcc_template_poly_int_n1_ulong'`. One fixture
(`cc1_operator_tpl_instance`) pins all three shapes (`operator*`/`operator-` on
a `poly_int`-like class called from non-template inlines, a `neg_p`-like free
template, and `maybe_ne` inside an instance member body); both compilers print
`24 8 4 24 1` and exit 0, and the third shape fails before the deduction fix.
Gates: lib 3908 passed / 2 ignored, integration 1775 passed / 6 ignored,
fixtures green (`scanned=151`, `fixtures=1266`).


Follow-up 13 (2026-11-25): three C front-end TUs stopped in one
class/instance-completeness cluster, with independent root causes.

`c-family/c-lex.cc` reported `unknown class type: child_map_t (使用点:
timevar_def)`. In `gcc/timevar.h` a member typedef
(`:132 typedef hash_map<timevar_def *, timevar_time_def> child_map_t;`) is
referenced only from a *nested* class field (`:157 child_map_t *children;`),
and that nested class is built in pass 0 because the outer class stores an
array of it by value (`:184`). Pass 0's member-typedef hoisting (D112) only
looked at the outer class's own data members and member-function signatures.
It was extracted into one `hoist_member_typedefs` and now runs before pass 0
with the nested classes it will build in the candidate set, then again as
pass 0c (the shared `hoisted_tds` keeps it idempotent); a typedef counts as
hoisted only once a `TypeAlias` symbol really exists, because the `Typedef`
arm returns `Ok` even when its target cannot be resolved. The same fixture
pins a second gap in that shape: a class-scope forward declaration
registered through `register_class` + `pop_scope` left a class scope behind,
so `find_forward_class_symbol` treated it as already defined and the real
definition became a second ClassId (`invalid use of incomplete type
'inner'`); `register_nested_forward_class` registers the symbol without a
class scope, like `register_forward_class`.

`c-family/c-pch.cc` reported `unknown class type: scoped_attribute_specs
(使用点: __dcc_template_array_slice_q_c_p_c_scoped_attribute_specs)`.
`gcc/target.h:169` instantiates `array_slice<const struct
scoped_attribute_specs *const>` while the struct is never declared in the TU
(its definition lives in `attribs.h`, which c-pch.cc does not include).
`fold_args`/`type_key` strip the elaborated tag for type identity, so the
instance body saw a bare `Class("scoped_attribute_specs")` with no symbol.
`instantiate_class_ref` now restores the written spelling on the instance
body (`redecorate_elaborated_args`), which reconnects to sema's existing
[dcl.type.elab]/2 "the first tag introduces an incomplete class" path;
identity still strips the tag, so no second entity appears.

`c-family/c-common.cc` reported `invalid use of incomplete type
'__dcc_template_poly_int_n1_ulong'`. `DCC_DECL_ORDER` showed
`maybe_ne<1,unsigned long>` anchored at 459 and `poly_int<1,unsigned long>`
at 514 (the class template's definition), with the failure inside the
function instance body. Two placement rules in `fn_inst_point` predate the
declaration/definition split and pulled the body back to the caller (the old
D(sp) clamp, and the D204 fallback for deferred-pass instances). They are
removed: the `make_decl_only` twin already covers [dcl.fct]/6 at the use
point, and the definition now sits at max(definition anchor, use point)
([temp.res]/1, [temp.point]/1); `def_after_use` compares the top anchor
first and the in-namespace index only on a tie, so a cleared namespace chain
no longer reads as "earlier". `merge_instantiated`'s yield rule was also
narrowed for class instances: raising now uses a layout closure (base
classes plus by-value non-static data members) instead of the transitive
instantiation closure, so instances that only appear in signatures are no
longer pushed past their consumers (`raise-anchor` lines 17 → 9). This did
not close the c-common error: it still reports the same diagnostic, so the
function-instance placement is only one necessary condition and the class
instance side needs the post-fix `[INST]`/`[ORDER]` dump (recorded as a
residual in the ledger).

Verification: two cross-checked fixtures. `cc1_nested_typedef_in_nested_class`
(a `timevar.h`-shaped class with a member typedef used by a nested class field,
a forward declaration plus later definition, and a by-value array) prints
`104 16 / 7 1 4` on both compilers. `cc1_instance_completeness` covers the
elaborated template argument (`array_slice<const struct S *const>` plus a
named `box<struct never_defined>` object) and a call inside an instance body
whose callee template is defined later; both print `24 0 1 / 16 0 1 / 5`.
A `config.h`/`system.h`/`coretypes.h`/`timevar.h` header probe stops at
`unknown class type: child_map_t` before the fix and exits 0 after it.
`c-lex.cc` (rc 1, 836 s) and `c-pch.cc` (rc 1, 725 s) both advance past their
first error and stop at the same new independent one: `invalid use of
incomplete type '__dcc_template_hash_map_p_c_tree_node_int___dcc_template_simple_hashmap_traits___dcc_template_default_hash_traits_p_c_tree_node_int'`.
The collector's `CppExpr::New` arm ignores the type spelling (`New(_, args)`),
so `new decl_to_instance_map_t (count)` (`gcc/debug.h:274`, the only by-value
use of `typedef hash_map<const_tree, int> decl_to_instance_map_t;` at `:268`)
never requests the class instance; sema registers only a forward shell and
`new` demands completeness ([expr.new]/4). A seven-line reproducer is in the
ledger. `c-common.cc` (rc 1, 2538 s) still reports its poly_int instance
error. Gates: lib 3908 passed / 2 ignored, integration 1777 passed /
6 ignored, fixtures green (`scanned=151`, `fixtures=1268`).

Follow-up 14 (2026-11-25): `c-family/c-pch.cc` is now green (rc 0, 489 s,
81 600 B object) and `c-family/c-lex.cc` advances past its first error. Both had
stopped at `invalid use of incomplete type
'__dcc_template_hash_map_p_c_tree_node_int___dcc_template_simple_hashmap_traits___dcc_template_default_hash_traits_p_c_tree_node_int'`.
`CppExpr::New` carries its type operand as a plain `String`, and the reference
collector's arm was `New (_, args)` — it walked only the argument list and threw
the spelling away, so `new <alias>` never requested a class instance.
`gcc/debug.h:264` typedefs `decl_to_instance_map_t` and uses it by value only
through `:268`/`:274`'s `new decl_to_instance_map_t (count)`; sema therefore
registered a forward shell and [expr.new]/4's completeness requirement rejected
it. The arm now folds the spelling through `mangle_type_from_text` (the same
encoder `rewrite_new_ty_spelling` and sema's `type_name_to_cxx_type` use) and
walks the result with `Need::Complete`, so the existing alias pass-through in
`collect_template_refs_from_type`'s `Class` arm requests the *target*
specialization — aliases and alias chains resolve there, direct template-id
spellings become `Template { … }` with the declaration-side encoding (D170), and
no `hash_map`/`child_map_t` special case exists. The seven-line reproducer from
the ledger now compiles (g++ and dcc both rc 0; `DCC_TPL_DEBUG` shows
`refs item#src template map_t` and the emitted instance class). A new
cross-checked fixture `cc1_new_alias_instance` covers a namespace-scope alias, an
alias chain and a directly written template-id through
`sizeof (new T (…))` (unevaluated, so no `operator new` is required by the
host-gcc link, while [expr.new]/4 still demands completeness); both compilers
print `8 8 8`, and the pre-fix binary reports
`invalid use of incomplete type '__dcc_template_pair_box_p_c_void_int'`. A
member-alias probe (`new child_map_t (…)` with a by-value nested-class array)
also fails before and passes after. `c-lex.cc` (rc 1, 396 s) now stops at
`invalid conversion from 'overflow_type *' to 'overflow_type *' in call argument
(使用点: __dcc_tplfn_wi_mul_219_t_generic_wide_int_t_widest_int_storage_n131072_t_generic_wide_int_t_widest_int_storage_n131072)`
— identical source and target spellings, an identity/cv issue unrelated to
`new`. Gates: lib 3908 passed / 2 ignored, integration 1778 passed / 6 ignored,
fixtures green (`scanned=151`, `fixtures=1269`). Residuals: `NewArr`'s type
spelling is still dropped (same [expr.new]/4 rule, left for the next round), and
`sizeof (new <member alias> (…))` still reports `unknown type name` from sema's
`type_name_to_cxx_type` on that operand path.

Follow-up 15 (2026-11-25): `c-family/c-lex.cc` is now green (rc 0, 605 s,
344 600 B object). It had stopped at `invalid conversion from 'overflow_type *'
to 'overflow_type *' in call argument (使用点: __dcc_tplfn_wi_mul_219_…)` —
identical source and target spellings. `DCC_CONV_TRACE` showed two genuinely
different enumerations: `Enum(61)` in the global scope (`enum overflow_type`
from `c-family/c-common.h:1485`) versus `Enum(43)` in `namespace wi`
(`gcc/wide-int.h:377`). `wi::mul` is a namespace-qualified out-of-namespace
definition (`wide-int.h:3069`), so its parameter list must be looked up in
`wi` ([basic.lookup.unqual]/8), but the instantiated signature was resolved at
the use point (global scope) and bound to the global enumerator, while the
callee inside the body (`mul_internal`) had the `wi` one. A second occurrence
was the local declaration `wi::overflow_type wioverflow;`: the parser keeps
only the last segment (D612) and the owner side channel was applied only to
class scopes. The fix qualifies bare names in a function-template instance's
signature (return type, trailing return type, parameter list) at the template's
declared namespace before placement, using only the registry's existing
`type_name_prefixes` / `const_scope_prefixes` tables and rewriting solely on an
exact scope hit; and the `LocalVar` owner restoration gains a namespace
predicate (`find_namespace_scope` + `lookup_qualified` finding a
class/enum/alias), chained with the existing member-typedef and nested-class
predicates. A standalone reproducer (global and `wi` enumerations plus a
qualified definition) fails before and compiles after, and the same-name class
half (`wi::widget w; w.wi_w`) reports `member 'wi_w' not found` before the fix.
New cross-checked fixture `cc1_same_type_alias_arg` prints `42 1 7 1000` on both
compilers. Gates: lib 3908 passed / 2 ignored, integration 1779 passed /
6 ignored, fixtures green (`scanned=151`, `fixtures=1270`). Residuals: the same
lookup rule is still missing on non-template namespace-qualified definitions
(`void wi::f (overflow_type *)` resolves its parameter globally, verified with a
probe), class-scope alias owners (D1091 α/β/γ) are unchanged, and `NewArr`'s
type spelling is still not collected.

Follow-up 16 (2026-11-25): failure family E (`unsupported opaque declaration`)
in three TUs, two distinct shapes. (1) `c-family/c-cppbuiltin.cc` stopped at
`void final (rtx_insn *, FILE *, int);` (`gcc/output.h:70`): `final` and
`override` are lexed as `CppTok::Kw`, and although `at_name_ident`/`expect_ident`
already accept them as identifiers ([lex.key]/1, [class.virtual]/2: only the
virt-specifier position is a keyword), four lookahead/dispatch sites each
hand-copied a `TokKind::Ident` test — the top-level function-vs-variable
lookahead, the class-scope builtin-type branch, `parse_member_decl_qualified`,
and the second-token arm of the class-scope Identifier branch. A declaration
whose declarator name is `final` matched neither the function nor the variable
form and fell to the top-level recovery (`CppDecl::Opaque`). The name-position
table is now a single token-level predicate (`tok_is_name_ident`, with
`at_name_ident` delegating to it) read by all four sites, and the Identifier
branch routes `Kw(Final|Override)` to the existing `parse_member_decl_qualified`
entry (D1193). (2) `c-gimplify.cc` and `c-pretty-print.cc` both stopped at
`get_continuation_for_phi (…)` (`gcc/tree-ssa-alias.h:151-159`). Bisection
shows the unnamed reference parameter, the unnamed function-pointer parameter
and an enumeration default all parse on their own; the only fatal spelling is a
**function-pointer parameter with a default argument**
(`bool (*)(edge, void *) = nullptr`). `parse_param_list` carried the default
argument consumer only at the tail of the ordinary declarator branch; the
function-pointer and parenthesized-declarator branches push the parameter and
`continue` immediately, so `= nullptr` stayed in the stream, the next iteration
treated `=` as a type start and the whole declaration degraded to Opaque. The
consumer is now `parse_param_default(&params)` (same D111 safe-leaf / D387 raw
semantics and the same depth-skip fallback) invoked by all three branches
(D1194). Cross-checked fixtures `cc1_contextual_final` (overloaded free
function `final`, `void *final (int)`, plus a `int kind () final;` control that
proves the virt-specifier position still works) prints `42 7`, and
`cc1_unnamed_fnptr_param` (the real declaration plus a default argument that
must actually take effect) prints `4 8 10` on both compilers. All three TUs now
pass family E and stop at new independent errors: `c-cppbuiltin.cc` rc 1,
356 s, `invalid conversion from '__dcc_template_opt_mode_scalar_float_mode *'
to 'machine_mode *' in call argument (使用点: c_cpp_builtins)`;
`c-gimplify.cc` rc 1, 282 s, and `c-pretty-print.cc` rc 1, 265 s, both
`invalid conversion from 'gimple *' to 'gimple *' in call argument
(使用点: gimple_assign_lhs)` — the same-spelling/two-entity family seen in
follow-up 15, left for the next round. Gates: lib 3908 passed / 2 ignored,
integration 1781 passed / 6 ignored, fixtures green (`scanned=151`,
`fixtures=1272`).

Follow-up 17 (2026-11-25): the same-spelling conversion rejections in
`c-family/c-cppbuiltin.cc`, `c-family/c-gimplify.cc` and
`c-family/c-pretty-print.cc` came from two overload-viability holes, not from
duplicated entities. `DCC_CONV_TRACE` showed both `gimple` sides to be the same
`ClassId`, differing only in pointee cv (`const gimple *` versus `gimple *`).
(1) The per-argument probe `arg_binds_directly` behind
`plain_overload_not_worse` compared only the top-level type: both
`opt_mode<scalar_float_mode> *` and `machine_mode *` are pointers, so it
answered "plain is not worse", the D374 gate dropped the successfully deduced
template (`mode_iterator::start`, `machmode.h:1115/1124`) and sema saw only the
non-template overload, rejecting the conversion. The probe now descends through
pointer layers (`mangle_binds_directly`) and enforces "cv may be added, never
dropped" with `CvBits::covers`. (2) `call_arg_compatible`, the
[over.match.viable] sieve for explicit template arguments, compares only
class-family names and ignored pointee cv: `GIMPLE_CHECK2<const gassign *> (gs)`
with `gs : const gimple *` accepted both `GIMPLE_CHECK2` templates
(`gimple.h:98/104`) and took the non-const one first; the instantiated
`gimple *` parameter then rejected the const argument inside
`gimple_assign_lhs`. The sieve now vetoes a pointer pair whose target pointee cv
does not cover the argument's. Both reproducers fail before and compile after,
and the real-header probe (`coretypes.h`/`tree.h`/`gimple.h` plus
`gimple_assign_lhs (g)`) reports the same error before (115 s) and rc 0 after.
New cross-checked fixture `cc1_same_spelling_entities` (qualified
`mode_iterator::start` call plus `GIMPLE_CHECK2<const gassign *>`) prints
`7 35` on both compilers, and reverting only the native half reproduces the
opt_mode error in `main`. All three TUs pass this family and stop at new
independent errors: `c-cppbuiltin.cc` rc 1, 541 s, `global object
'gt_ggc_r_gt_c_family_c_cppbuiltin_h' has a static initializer that is not
representable at link time (dynamic initialization is not emitted); refusing to
silently zero-initialize it`; `c-gimplify.cc` rc 1, 289 s, `undeclared tpl
static access: test`; `c-pretty-print.cc` rc 1, 269 s, `conversion from
'__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n0' to
non-scalar type '__dcc_template_generic_wide_int_wide_int_storage' in
initialization (使用点: pp_c_integer_constant)`. Gates: lib 3908 passed /
2 ignored, integration 1782 passed / 6 ignored, fixtures green
(`scanned=151`, `fixtures=1273`).

Follow-up 18 (2026-11-25): the `IS_ADHOC_LOC` `OpaqueStmt` recorded for
`c-decl.cc`, `c-parser.cc` and `gimple-parser.cc` does **not** reproduce at
HEAD. The statement is `c_expr::get_location` (`gcc/c/c-tree.h:201-207`); its
condition expands through `IS_ADHOC_LOC` (`line-map.h`), `LOCATION_LOCUS`
(`input.h`) and `EXPR_LOCATION` / `EXPR_HAS_LOCATION` (`tree.h`) into
`((IS_ADHOC_LOC (…)) ? get_location_from_adhoc_loc (…) : (…)) != 0`. Four
independent checks. (1) All four TUs (including `c-typeck.cc`) re-run at HEAD
with `DCC_PARSE_DEBUG=1` report zero `[stmt-recover]` events, and none of the
four logs contains `IS_ADHOC_LOC` or `OpaqueStmt`. (2) The `c-decl.cc`
preprocessed stream truncated right after `struct c_expr` (120,693 of 146,727
lines) also compiles with zero recoveries. (3) The expanded condition copied
verbatim into a hand-written source — keeping the `tree_code_type_tmpl <0>::
tree_code_type[(int) (…)]` spelling — compiles to the same output on both
compilers. (4) Replaying `30ccd0bb` (the HEAD at the time the 11-24 logs were
written) and rebuilding shows no such recovery either; its first error is still
the pre-`501b6e32` `vec_safe_push` family. The record therefore came from an
older binary (the work tree reuses `target/release/dcc` across commits), and the
"first error" is emission-order dependent (native walks `HashMap`s, seeded per
process): at HEAD `c-decl.cc` rc 1 (558 s) and `c-parser.cc` rc 1 (582 s) both
stop at `cannot convert '__dcc_template_std_unique_ptr_deferred_diagnostic' to
'int' in built-in operator operand (使用点: operatorcvb)`; `c-typeck.cc` rc 1
(750 s) at `invalid initialization of reference of type 'const
__dcc_template_poly_int_n1___dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n1 &'
from expression of type
'__dcc_template_generic_wide_int___dcc_template_wide_int_ref_storage_n0_n0'`;
`gimple-parser.cc` rc 1 (793 s) at `no match for 'operator|=' (operand types
are '__dcc_template_generic_wide_int_wide_int_storage' and
'__dcc_template_generic_wide_int_wide_int_storage')`. No `src/` change was
needed; the new fixture `cc1_adhoc_loc_if.cpp` pins the shape and prints
`42 / 2147483690 / 2147483756 / 2147483764 / 1 0` on both compilers. It uses
the C++20 `constexpr inline tree_code_type[]` table because the gnu++14
spelling `tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]` hits a
*separate* open defect: a class template's static constexpr array is
materialised as an uninitialised local temp (`lea -48(%r13)`, no symbol, no
`.data`), so a runtime subscript reads zero — with
`enum E{A=1,B=2,C=3}; template<int N> struct T{static constexpr enum E
v[]={A,B,C};}; template<int N> constexpr enum E T<N>::v[];` the expression
`T<0>::v[1] + T<0>::v[gi] + (int) (T<0>::v)[2]` yields 7 under g++ and 88
under dcc, while a non-template class's identical array emits `lea S_v(%rip)`
correctly. Gates: lib 3908 passed / 2 ignored, integration 1783 passed /
6 ignored, fixtures green (`scanned=151`, `fixtures=1274`).

Follow-up 19 (2026-11-25): the class-template static constexpr array is now a
real object. `T<0>::v[1] + T<0>::v[gi] + addr()` printed a different garbage
number on every run because the read side (`TplStaticAccess` →
`HirExprKind::Global`) was already right, while nothing ever created the
entity: `build_class_member` folded scalar static members into
`static_const_values` (no storage needed, the use site folds to a literal) but
left array members with no symbol at all, so lower_ir missed the name and
codegen fell back to the old D368 "allocate a local stack slot for the
reference" path. `-S` before: `lea -48(%r13)`, no symbol, no `.data`; after:
`lea __dcc_template_T_n0_v(%rip)`, and `nm` shows
`V __dcc_template_T_n0_v`. The fix adds one registration: a static data
member with an initializer whose type is an array of scalar elements
(Bool/Integer/Float/Enum/Wchar/Char16/Char32 — the same set the data-section
folder accepts) creates a `Variable` symbol in the enclosing namespace under
the out-of-class spelling `Class::member`, so a later out-of-class redeclaration
is the same entity; the link name comes from the existing
`static_data_member_def_linkage_name`/`static_data_member_symbol` pair, the
initializer goes into `global_var_inits`, and the linkage is `Vague`. To make
that linkage reach the object file, `StaticObjectDef` gained
`is_vague_linkage` and `native` now projects it to `VarDecl::is_weak` (the ELF
layer already documents "inline variable / template static data member → V/W");
without it two TUs including the same table would both emit strong definitions.
Nothing is special-cased by name, and primary template bodies are skipped
(instances carry the substituted initializer). The gnu++14 shape from
`gcc/tree-core.h:2393-2408` (`template <int N> struct tree_code_type_tmpl { …
}; template <int N> constexpr enum tree_code_class
tree_code_type_tmpl<N>::tree_code_type[];` with the
`tree_code_type_tmpl <0>::tree_code_type[(int) (CODE)]` macro) now compiles
and runs: g++ 7, dcc 7, at `-O0` and `-O2`, three runs each. Two shapes that
were silently wrong before are also fixed, since they are the same gap on the
non-template half: `struct S { static constexpr int v[2] = {3,4}; }` read stack
garbage, and the same plus `constexpr int S::v[2];` read zero; both now match
g++. The plain out-of-class definition form (`static const int v[2];` +
`const int S::v[2] = {3,4};`) is unchanged. A two-TU link with the same table
in both objects links and agrees with g++. New cross-checked fixture
`cc1_static_constexpr_array_tpl` prints `0 2 2 / 11 22 22 / 1 3` on both
compilers (the unmodified baseline prints garbage). Gates: lib 3908 passed /
2 ignored, fixtures green (`scanned=151`, `fixtures=1275`), integration 1770
passed / 6 ignored; the 14 failures are all host-gcc diagnostic comparisons in
`tests/integration/c_lang.rs` and reproduce identically on the unmodified
baseline (1769 passed / 15 failed there, the extra one being the new fixture
failing as expected). Residual: arrays of class/pointer/nested-array elements,
the instance-class routability of non-array static members, and `.rodata`
placement are unchanged.

The wide-int / poly_int conversion cluster is closed for two more TUs. Four
independent causes sat behind the four first errors. (1) A pair of overloads
that differ only in arity (`tree_to_wide_ref to_wide (const_tree)` vs `wide_int
to_wide (const_tree, unsigned)`, `tree.h:6400-6409`) had their return type
recorded as a single last-declaration-wins value, so a one-argument call was
treated as same-class copy-initialisation and the target class's converting
constructor template was never materialised; the native `fn_rets` table now
stores `(arity, type)` pairs and `infer_call_arg_ty` picks the unique
arity match (class results only, so nothing downstream of scalar calls
changes). (2) `request_call_arg_ctor_conversions` gave up whenever a name had
more than one same-arity overload, so the shared first parameter of
`print_hex (const wide_int_ref &, char *)` / `(…, FILE *)`
(`wide-int-print.h:34-35`) never got its conversion request; the "unique
signature" test is now per parameter position, which is exactly
[over.match.best]'s guarantee: whichever overload wins, that conversion is
needed. (3) The constructor arity fallback picked the first injected candidate,
and because `rank_candidate_params` reports only the worst position, "first
parameter exact, second `int`→`unsigned`" and "first parameter needs a user
conversion" both ranked `Inexact`; with several `fixed_wide_int_storage<N>`
constructor specialisations in the class body the arbitrary winner was
`generic_wide_int<extended_tree<131072>>`, and lowering then refused the
reference binding against an `extended_tree<128>` object. The fallback now
applies [over.match.best]/2 componentwise dominance (never worse in any
position, better in at least one), keeping the old order when no unique
dominator exists. (4) Compound assignment operators declared by the
`ASSIGNMENT_OPERATOR` macro in `wide-int.h:807-825` are member templates; they
have no sema symbol, and class-template instances carry `class: Some(instance)`
while `decl_from` only accepts free operators. `a op= b` now registers the D426
member-materialisation request on demand (with an O(1) `class_op_templates`
pre-screen) and `register_instance_operator_template` registers exactly the
requested operator with the clone's `class` cleared; registering every operator
eagerly turned the registry's fingerprint `retain` into an O(n²) scan
(gimple-parser went from 793 s to beyond 53 min). Two new cross-checked
fixtures pin the shapes: `cc1_wideint_conv` prints `42 5 2 42 2 5 / 42 5` on
both compilers (the baseline rejects it at the converted-reference and at the
constructor-choice error) and `cc1_wideint_operators` prints `82 18` (the
baseline reports `no match for 'operator|='`). Per-TU reruns with one binary:
`c-family/c-ada-spec.cc` rc 0 (211 s) and `c-family/c-pretty-print.cc` rc 0
(380 s) are now green; `c/c-typeck.cc` rc 1 (863 s) advances to
`cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument
(使用点: convert_for_assignment)`, which is outside this cluster; and
`c/gimple-parser.cc` no longer reports `no match for 'operator|='` but does not
finish within 5400 s (rc 124, CPU-bound at ~534 MB RSS) - the earlier "793 s
first error" was an early exit, so the two numbers are not comparable; locating
that hot spot is the next station. Gates (`LC_ALL=C`): lib 3908 passed / 2
ignored, integration 1786 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1277`).

Follow-up 20 (2026-11-26): `c/c-decl.cc` and `c/c-parser.cc` both stopped at
`cannot convert '__dcc_template_std_unique_ptr_deferred_diagnostic' to 'int'
in built-in operator operand (使用点: operatorcvb)`. The use site is not
`unique_ptr`'s own `operator bool` but `name_hint::operator bool`
(`gcc/c-family/name-hint.h:96`), whose body compares the
`std::unique_ptr<deferred_diagnostic>` member against `NULL`. In C++ `NULL`
is the null pointer constant `0` (type `int` here), and sema's "exactly one
operand is a class" arm converted the class operand to *the other operand's
type* unconditionally, so it looked for `unique_ptr → int`. The shim only
offers `explicit operator bool` (not a candidate in a non-contextual implicit
conversion such as `!=`) and an implicit `operator T*()` (not `int`), hence
the rejection; g++ resolves the same expression through libstdc++'s
`operator!= (const unique_ptr&, nullptr_t)`, whose body is the contextual
`!__x`. The contextual-bool paths themselves (`if (p)`, `!p`, `p ? a : b`)
already accepted `explicit operator bool`, `p == nullptr` already worked, and
g++ likewise rejects `p == 0` for a class whose only conversion is explicit
`operator bool`. The fix is confined to `src/cpp/sema.rs`: for `==` / `!=`
where the other operand is a null pointer constant (`is_null_pointer_const`,
the single source for [conv.ptr]/1) and the target is not `CxxType::NullPtr`,
the conversion target becomes `bool`. Any implicit conversion function of the
class then feeds it through the second stage of [conv.user]/1 (the shim's
`operator T*()` followed by pointer→bool); explicit-only classes stay
rejected exactly as g++ does, and the truth value is unchanged for integer,
floating, pointer and member-pointer conversions, so no other class's
existing behaviour moves. No `unique_ptr` special case was added. Minimal
probe `struct U { void *p; explicit operator bool () const; operator void *()
const; }; u != 0;` now compiles (rc 0, g++ rc 0) while the explicit-only
`P p; p != 0;` still fails on both compilers. Per-TU reruns: `c/c-decl.cc`
rc 1 advances to `cannot convert 'gcc_rich_location *' to 'unsigned long' in
call argument (使用点: implicit_decl_permerror)` and `c/c-parser.cc` rc 1
advances to the same family at `(使用点: c_parser_struct_or_union_specifier)`.
New cross-checked fixture `cc1_contextual_bool` (custom explicit-bool `P` plus
the `<memory>` shim, including a `name_hint`-shaped member) prints
`1 0 1 0 1 0` on both compilers. Gates (`LC_ALL=C`): lib 3908 passed / 2
ignored, integration 1787 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1278`).

Follow-up 21 (2026-11-26): the four TUs then met one more shared error,
`cannot convert 'gcc_rich_location *' to 'unsigned long' in call argument`
(use points `implicit_decl_permerror`, `c_parser_struct_or_union_specifier`,
`convert_for_assignment`, and `warn_tautological_bitwise_comparison` with the
two-level derived `binary_op_rich_location *`). GCC's
`diagnostic-core.h:141-143` declares two same-arity `error_at` overloads,
`(location_t, const char *, ...)` and `(rich_location *, const char *, ...)`,
and `diagnostic_option_id` is a class implicitly constructible from `int`
while the argument is an enumerator. `rank_candidate_params` only reports the
*worst* tier of a whole signature, so both candidates rated `User`
(pointer→integer was merely "Inexact", the option-id slot forced a
user-defined conversion); the tier ladder found nothing, the declaration-order
fallback took the `location_t` overload, and the call site rejected the
pointer. The missing axis is [conv.ptr]/1 + [over.match.viable]/1: a
non-reference integral, floating-point or enumeration parameter can never
accept a pointer, array, function or member-pointer argument (that is
`reinterpret_cast`'s job). `candidate_cv_viable` in `src/cpp/sema.rs` now
applies exactly that predicate, reusing the existing single sources
`is_integral_dest_ty` / `is_pointer_like_ty`, keeping `bool` destinations
viable ([conv.bool]) and leaving reference parameters to the binding axis.
The pointer overload becomes the only viable candidate regardless of
declaration order; when every candidate is that shape nothing is pruned, so no
new rejection surface is opened. Per-TU reruns (serial): `c/c-decl.cc` rc 1
advances to `member 'insert' not found`, `c/c-parser.cc` rc 1 to
`unsupported opaque declaration: gt_pch_p_8c_parser (__attribute__
((__unused__))`, `c/c-typeck.cc` rc 1 to a wide-int reference-init instance
whose source is `generic_wide_int_wide_int_storage`, and
`c-family/c-warn.cc` rc 1 to `address of complex expression`; the
pointer→integer error is gone from all four. New cross-checked fixture
`cc1_pointer_integer_overload` fixes the integral overload first, the C
ellipsis form, the two-level derived pointer and the pointer→bool guard, and
prints `2 2 2 1` on both compilers. Gates (`LC_ALL=C`): lib 3908 passed / 2
ignored, integration 1788 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1279`).

Follow-up 22 (2026-11-26): the two TUs then surfaced two `<string>`-shim gaps,
both in `src/cpp/stdlib/headers/string` (the same family as the `length ()`
gap): `c/c-decl.cc` reported `member 'insert' not found` at
`get_parm_array_spec`'s `spec.insert (0, "[")` (c-decl.cc:6395), and
`c-family/c-attribs.cc` reported `conversion from 'char' to non-scalar type
'string' in assignment` at `build_attr_access_from_parms`'s `spec = '+'`
(c-attribs.cc:5831). The first is [string.modifiers]/2
`insert(size_type, const CharT*)`, absent from the shim entirely; it is
implemented on the existing `dccpp_string_*` runtime by building a fresh
buffer (prefix, inserted text, suffix) and swapping `p_`. The second is
[string.op=]/2 `operator=(charT)`, while the shim only had `const char*` and
`const string&` assignments, so `char` matched neither; the new overload is
`clear` + `push_back`. Both are minimal single-overload additions. Minimal
repros (`spec.insert (0, "[")` on `"2]"` and `spec = '+'`) were rejected by
the baseline and now compile and run with the same values as g++ (`3` / `1`).
Per-TU reruns (serial): `c/c-decl.cc` rc 1 advances to `cannot convert
'c_declspec_word' to 'const c_declspec_word[6]' in initialization (使用点:
grokdeclarator)` (about 600 s), and `c-family/c-attribs.cc` rc 1 advances to
`member 'resize' not found` (570 s), the `resize`/`operator[]` residue already
registered in Follow-up 11 and left untouched. New cross-checked fixture
`cc1_stdlib_shim_gaps` pins both members with unevaluated `decltype` (the
fixture is linked by host `gcc` without libstdc++ or the dccpp runtime, and
prints `8 8` on both compilers). Gates (`LC_ALL=C`): lib 3908 passed / 2
ignored, integration 1789 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1280`).

Follow-up 23 (2026-11-26): two independent defects. First, the `<string>` shim
still lacked `resize` and `operator[]`, both used by
`build_attr_access_from_parms` (c-attribs.cc:5833-5870): `spec.resize (n + 1)`
grows the string, `sprintf (&spec[specend], ...)` writes through `operator[]`,
and a second `resize` truncates the trailing NUL. The non-const subscript must
therefore return `char&` into the runtime buffer, so
`src/cpp/stdlib/runtime/dccpp_runtime.c` gained `dccpp_string_resize` (fill new
slots with the given char, truncate otherwise) and `dccpp_string_data_mut`,
and `src/cpp/stdlib/headers/string` wraps them in two `resize` overloads plus
one `char& operator[](size_t)`. A runtime probe (`"ab"`, resize 5, resize 2,
resize 4 with `'x'`, then write `"yz"` through `&s[5]` and resize twice)
matches libstdc++ byte for byte (`5 2 4 a b x x` / `abxxqy`). Second,
`c/c-decl.cc:7651` initialized a local `const enum c_declspec_word a[]` and the
whole braced list — typed by its first clause (`build_expr`'s `InitList` arm)
— was handed to the declaration's implicit-conversion check as a scalar
source. An `int` element made that check a no-op, but an enum source hit the
`[conv.prom]/3` arm and was rejected because the destination was neither the
same enum nor arithmetic: `cannot convert 'c_declspec_word' to 'const
c_declspec_word[6]' in initialization`. `[conv]` has no conversion to an array
type at all, so `scalar_conversion_rejection` now returns `None` for array
destinations, next to the existing `...`/`void` exemption; element delivery
still happens in `deliver_data_list_*` and `emit_agg_place`, and non-enum
arrays already took this path, so no readings move. The shim fixture now pins
`resize(1)`, `resize(2)` and `&s[i]` via `decltype` (prints `8 8 4 4 8`) and a
new cross-checked fixture `cc1_array_init_from_enum` covers the c-decl shape,
including the unsized bound and the explicit-bound non-const form (prints
`4 0 24 36`). Per-TU reruns (serial): `c-family/c-attribs.cc` rc 1 advances to
`address of complex expression`, `c/c-decl.cc` rc 1 advances to `undeclared
identifier: __unused__ (使用点: gt_ggc_mx)`. Gates (`LC_ALL=C`): lib 3908
passed / 2 ignored, integration 1790 passed / 6 ignored / 0 failed, fixtures
green (`scanned=151`, `fixtures=1281`).

Follow-up 24 (2026-11-26): two clusters, three TUs turned green. First, the
GTY-generated `gt-c-c-decl.h` / `gt-c-c-parser.h` place `ATTRIBUTE_UNUSED`
(expanded to `__attribute__ ((__unused__))`) inside declarators in three
positions: after a parameter declarator (`c_token& x_r ATTRIBUTE_UNUSED`),
before a parameter's decl-specifier (`ATTRIBUTE_UNUSED void *this_obj`), and
between `*` and the declarator name (`c_token * ATTRIBUTE_UNUSED x = &x_r;`).
dcc consumed only cv / `*` / `__restrict` in the ptr-operator loop, so the
attribute word became the declarator name and `((__unused__))` its argument
list (`undeclared identifier: __unused__`), while a leading parameter
attribute made the whole function declaration opaque and the class-scope
`function vs variable` lookahead advanced one token at a time through the
multi-token attribute (misclassified as a function name). All six sites now
delegate to the existing single consumers `skip_leading_attributes` and
`skip_gnu_suffixes`; the member lookahead jumps to the balanced end returned
by `attribute_specifier_seq_end_at`. Second, `gcc/tree.h:6816`'s
`int_bit_position` builds
`((wi::to_offset (…) << LOG2_BITS_PER_UNIT) + wi::to_offset (…)).to_shwi ()`,
where both operators are namespace function templates whose return type is a
dependent member alias (`WI_BINARY_OPERATOR_RESULT`). `binop_tpl_site` used to
skip template rewriting whenever *any* plain function of the same name existed
in the TU (the `<string>` shim's `operator+(const string&, const char*)`, plus
standard-library `operator<<` overloads pulled in by `system.h`), so
`generic_wide_int`'s `+`/`<<` fell back to built-in binary operations typed as
the left operand's class, and the implicit `this` of `.to_shwi ()` raised
`address of complex expression` in `c-attribs.cc` and `c-warn.cc` alike. The
gate now asks the existing `plain_overload_not_worse` per argument, free
operator signatures are recorded in `fn_params` by the seed pass, dedup hits in
`ensure_fn_instance` re-register the instance return type in the current
environment, and `resolve_member_aliases` folds the dependent member alias
before outer deduction (same `resolve_type_chain` authority as D212). New
cross-checked fixtures `cc1_gty_unused_attr` and
`cc1_address_of_lvalue_expr` pin both shapes. Per-TU reruns (serial):
`c/c-parser.cc` rc 0 (3 024 264 B), `c-family/c-attribs.cc` rc 0
(1 162 032 B), `c-family/c-warn.cc` rc 0 (1 361 744 B); `c/c-decl.cc` rc 1
advances to `unknown class type: __dcc_template_struct vec_c_token_va_gc`.
Gates (`LC_ALL=C`): lib 3908 passed / 2 ignored, integration 1792 passed /
6 ignored / 0 failed, fixtures green (`scanned=151`, `fixtures=1283`). The
cc1 front end is now 23 of 35 TUs green.

Follow-up 25 (2026-11-26): `c/c-decl.cc` reached the last line before
`#include "gt-c-c-decl.h"` and then failed with
`unknown class type: __dcc_template_struct vec_c_token_va_gc`. GTY writes the
class-template-id as an elaborated-type-specifier
(`struct vec<c_token,va_gc> * x = (struct vec<c_token,va_gc> *) x_p;`,
`gt-c-c-decl.h:2311`), and the type-id parser stored `class-key ident` into
`full_name` (`Class("struct vec")`, kept for the legacy C spelling) before
copying that same string into the template-id's `name`. The tag therefore
became part of the template name, so the registry lookup failed
(`canonical_name("struct vec")` != `vec`, so no instance was even attempted,
not even the hard "deduction failed" diagnostic), while
`instantiated_class_name` / `type_key` flattened `::` but not the tag and
minted `__dcc_template_struct vec_token_va_gc` (an illegal C identifier).
Per [dcl.type.elab]/1 + [temp.type]/1 `struct vec<T,A>` and `vec<T,A>` are the
same class-template-id, so the parser now normalises the template-id's name
through the single existing authority `sema::elaborated_tag_name`; the
identity side (`fold_arg` / `type_key`) is unchanged. New cross-checked
fixture `cc1_elaborated_tpl_id` covers a member declaration, a local variable
type, a C-style cast, the `class` key and `sizeof`, and pins instance identity
by assigning elaborated and bare pointer types to each other (`3 4 9 16`,
rc 0 on both compilers). `c/c-decl.cc` was rerun serially: rc 1 after about
14 minutes, past this error, stopping at the next independent one,
`too many arguments to function 'gt_pch_nx' (3 of 1 parameters supplied)
[candidate parameters: (bool)] (使用点: __dcc_tplfn_gt_pch_nx_535_c_token_va_gc)`
— left unfixed and reported verbatim. Gates (`LC_ALL=C`): lib 3908 passed /
2 ignored, integration 1793 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1284`). The cc1 front end is still 23 of 35 TUs
green; `c/c-decl.cc` advanced but did not turn green.

Follow-up 26 (2026-11-26): `c/c-decl.cc` stopped at
`too many arguments to function 'gt_pch_nx' (3 of 1 parameters supplied)
[candidate parameters: (bool)] (使用点: __dcc_tplfn_gt_pch_nx_535_c_token_va_gc)`.
The repro is eight lines (`inline void h (bool) {}` plus a function template
whose body declares `extern void h (T *, int, int);` and calls it with three
arguments) and fails identically without any template at all, so the vec.h
templates were never the problem. Both the parser and sema used to swallow a
block-scope `extern` function declaration as a no-op, so the name never
entered any scope. That was harmless for `extern void gt_ggc_mx (T &);` (the
target overload is declared elsewhere) but not for
`gt_pch_nx (vec<T, A, vl_embed> *, gt_pointer_operator, void *)` at
`gcc/vec.h:1466-1500`, whose body's
`extern void gt_pch_nx (T *, gt_pointer_operator, void *);` is the only
source of the element-type overload: the generated
`gt-c-c-decl.h` defines the non-template `gt_pch_nx (struct c_token *, …)`
after `gt_pch_p_18vec_c_token_va_gc_`, so the instantiated body (`T =
c_token`) saw only `ggc.h`'s one-parameter `gt_pch_nx (bool)` and rejected
three arguments. Per [basic.scope.pdecl]/7 + [basic.link]/6 such a
declaration declares the function in the innermost enclosing namespace, so
the parser now parses its signature (return type, optional `::`-qualified
name, parameter list, specifiers/attributes, `;`) into a bodyless
`CppDecl::FreeFn` and rolls back to the old wholesale swallow if that parse
fails (function-pointer variables etc., same lexer snapshot mechanism as
`parse_bitfield_width`), and sema registers it through the existing
`build_decl` while `current_scope` is the nearest namespace/global scope —
the same posture the variable form of block-scope `extern` already uses, so
the later namespace definition merges into the same symbol via
`find_fn_redeclaration`. New cross-checked fixture `cc1_gt_pch_tpl_overload`
mirrors vec.h's real shape (primary template with a defaulted third
parameter, `vl_embed` partial specialization, the `extern` declaration in the
three-parameter template body) and orders the `c_token` overload after the
use point, as `gt-c-c-decl.h` does (`3 110 120 130`, rc 0 on both compilers).
`c/c-decl.cc` was rerun serially: rc 1 after about 12 minutes, past this
error, stopping at the next independent one,
`'m_entries' is a private member of '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'`
— left unfixed and reported verbatim. Gates (`LC_ALL=C`): lib 3908 passed /
2 ignored, integration 1794 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1285`). The cc1 front end is still 23 of 35 TUs
green; `c/c-decl.cc` advanced again but did not turn green.

Follow-up 27 (2026-11-26): `c/c-decl.cc` stopped at
`'m_entries' is a private member of '__dcc_template_hash_table_c_struct_hasher_n0_xcallocator'`.
A minimal repro is a class template with
`template <typename E> friend void gt_ggc_mx (HT<E> *);` whose function-template
body reads `h->m`. The parser consumed and then dropped the template header of
a friend declaration (D327) and parsed the entity as an ordinary member, so
sema registered the friend as one concrete function symbol whose parameter even
named a bogus instance `__dcc_template_HT_E`; the use point is the distinct
specialization symbol `__dcc_tplfn_gt_ggc_mx_1_int`, so `friend_grantors_of`
matched nothing and a legal access was rejected as if written outside any
class. Per [temp.friend]/1 a template friend grants access to all of its
specializations, and because a class-template body is expanded per instance,
every instance inherits that declaration. The parser now keeps the header
(same single header machine, dispatched through `tpl_entity_via_member_arms`)
and rewrites the entity into `Template { MemberFn { is_friend: true } }`, the
only shape reserved for friend function templates, so ordinary member function
templates remain distinguishable. Sema records the names in
`ClassInfo::friend_fn_templates` and matches the current
`__dcc_tplfn_<template>_<cand>_<args>` symbol against the registry's candidate
indices, which bounds the match so template names that are prefixes of one
another cannot be confused. The friend branch returns before any parameter
conversion, which also removes the bogus `HT<E>` instantiation and the
unrelated `unknown class type: T` rejection. New cross-checked fixture
`cc1_instance_access_control` covers two instances, member and member-template
access, a friend struct and friend templates (`2 1 11 107 1 2 3 3`, rc 0 on
both compilers); a `native_hir_of_src` unit test pins that a same-named but
non-friend function template is still rejected. `c/c-decl.cc` was rerun
serially: **rc 0 after about 27 minutes**, so this TU turned green and the cc1
front end is now 24 of 35. Gates (`LC_ALL=C`): lib 3909 passed / 2 ignored,
integration 1795 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1286`).

Follow-up 28 (2026-11-26): three statement-level parser gaps were closed.
`c-family/c-pragma.cc:729` wrote `enum { bad, push, pop } action = bad;` in a
second function after another function had already declared
`enum { set, push, pop }`; D43 hoisting flattened the first enum and recorded
its enumerators in the TU-wide constant table, so the second one tripped the
"fresh name" guard and the whole statement degraded to `OpaqueStmt` (and even
if hoisted, `push` would name the wrong enum type:
`cannot convert '__anon_enum_2' to '__anon_enum_3'`). Block-scope enum
definitions whose enumerator names collide with anything already registered
are now kept in place instead: the parser queues
`CppStmt::Decl(CppDecl::Enum)` in `stmt_prelude` and sema registers it in the
current block scope, so the type and its enumerators pop with the block
(same posture as block-scope typedefs); template bodies keep the old clean
rejection. `c-family/c-format.cc` stopped at
`OpaqueStmt(" += __builtin_offsetof (allocation_object, u.data); …")`: the
`offsetof` arm accepted only a bare identifier as member-designator, while
[cmacro]/4 allows an `identifier ( . identifier | [ constant-expression ] )*`
chain. It is now parsed as a `.`-chain and `IrLowerer::offset_of_class_member`
accumulates segment offsets over the same flattened field tables used by
`&o.f`; the one further gap the statement exposed — a bare nested class name
of a *class-template instance* in a type position, which only exists under its
D301 flat name — is resolved through `nested_type_in_class` before the
`unknown class type` hard error. `c-family/c-omp.cc` failed with
`nested declaration statement not yet supported` because a block-scope
`using namespace omp_addr_tokenizer;` reached sema's catch-all; the statement
arm now reuses `build_decl`, attaching the using-directive to the current
block scope. Three cross-checked fixtures pin the shapes
(`cc1_stmt_enum_decl` `0 1 2 0 1 2`, `cc1_stmt_compound_assign_offsetof`
`8 0 8 8`, `cc1_stmt_nested_decl` `4`), and the unit test that pinned the old
rejection was rewritten around the new in-place contract. `c-pragma.cc` and
`c-omp.cc` were rerun serially: both **rc 0** (1202 s and 272 s), turning the
cc1 front end green at **26 of 35**; `c-format.cc` (378 s) advanced past all
three to the independent link-time initializer gap
`global object 'print_char_table' has a static initializer that is not
representable at link time …`. Gates (`LC_ALL=C`): lib 3909 passed / 2
ignored, integration 1798 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1289`).

Follow-up 29 (2026-11-26): two TUs stopped at the same family,
`global object '<name>' has a static initializer that is not representable at
link time (dynamic initialization is not emitted)` —
`gt_ggc_r_gt_c_family_c_cppbuiltin_h` and `print_char_table`. Both
initializers are in fact constant; the writer simply did not know two address
shapes. First, the member chain in `static_addr_from_member` accepted only a
bare `Ident`/`QualifiedAccess` root with `Member` steps, so a constant array
subscript in the middle (`&lazy_hex_fp_values[0].hex_str`, from
`build/gcc/gt-c-family-c-cppbuiltin.h`) made the whole chain fail; the chain
is now a sequence of `Index(i128)`/`Field` steps decomposed from
`Member`/`BinOp(Index, …)`, and the AST is built level by level with element
and field types taken from the layout layer, so the existing recursive
`AddrOf(Index)`/`AddrOf(Member)` arms of `const_eval::eval_full` produce the
`R_X86_64_64` addend with no second offset computation. Second, the `&arr[i]`
arm matched only an integer literal, while `gcc/tree.h` defines
`integer_type_node` as `integer_types[itk_int]`, so every `format_type_detail`
row in `print_char_table` initialized its `type` field with
`&integer_types[itk_int]`; the parser-side `fold_static_init_operands` does not
descend into an `AddrOf` root (address constants are their own root kind), so
`arr + itk_int` folded but `&arr[itk_int]` did not. The link-time index now
goes through the same `const_init_int` used by `arr + k`, and an index that
cannot be folded still returns `None` rather than guessing. The
named-global-object root requirement is unchanged (`&p->f`/`&(*p).f` still
rejected). New cross-checked fixture `cc1_link_time_static_init.cpp` mirrors
both real tables (member-of-element addresses, `1 * (CNT)`, `sizeof (arr[0])`,
function-address casts, `LAST_GGC_ROOT_TAB`, partial `NOLENGTHS`) and
dereferences them at run time: `1 1 1 25 hx sfx 42 7 24`, rc 0 on both
compilers. `c-family/c-cppbuiltin.cc` and `c-family/c-format.cc` were rerun
serially: both **rc 0** (576 s and 347 s, zero `^error` lines), so the cc1
front end is now **28 of 35** green. Gates (`LC_ALL=C`): lib 3909 passed /
2 ignored, integration 1799 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1290`).

Follow-up 30 (2026-11-26): `gcc/attribs.cc` stopped at
`range-based for over a C array: begin/end lowering not implemented (task #24)`
(first hit `attribs.cc:186`, `for (auto scoped_array : attribute_tables)`, where
`attribute_tables` is `static array_slice<const scoped_attribute_specs *const>[2]`).
`build_range_for` implemented only the braced-init-list half of [stmt.for]/1.2
(a hidden `const T[N]`) and rejected every real array outright, correctly: an
`auto &&__range = a` reference lowers to `T (*)[N]`, so `__range + k` scales by
`sizeof (T[N])` (`int a[3]; auto &&r = a; int *t = r + 1;` yielded `a + 12`
instead of `a + 4`), and such a loop never terminates. The array arm now emits
`&__range[0]` / `&__range[N]` as `AddrOf(Index)`, whose step comes from the
element type through the existing subscript lowering (the same truth source as
`lower_index`), so 1-D and 2-D (`auto &row`, 12-byte rows) share one path; the
braced-list arm and class ranges (`begin()`/`end()` members, then free
functions) are untouched. `build_addr_of_inner` no longer folds `&a[i]` into
`a + i` when the base is a *reference* to an array (that fold kept the
`LValueRef(Array)` type, hence the `sizeof (T[N])` scaling); plain array objects
keep folding, so the D538 use-point counts are unchanged. `own_denoted_cv` now
reads `Array.cv` for reference-to-array types: `auto &&` deduction records the
element cv there (D535) while an explicit `const int (&)[N]` records it in
`to_cv`, and reading only the latter let `for (int &x : ca)` silently bind a
non-const reference to a const array — it now fails with the same
`discards qualifiers` diagnostic as g++. New cross-checked fixture
`cc1_range_for_c_array.cpp` mirrors the attribs.cc two-level “C array of class
objects, then a class range” loop and covers by-value/by-reference element
declarations, 2-D rows with in-place writes, struct arrays, member arrays, a
function-local `static` array and a const array (`6 246 42114 17 56`, rc 0 on
both compilers); a `native_hir_of_src` unit test pins five accepted shapes and
two rejections (pointer range-for, const array bound to `int &`).
`gcc/attribs.cc` was rerun serially: rc 1 after 505 s, past task #24, stopping
at the next independent error `undeclared identifier: begin (使用点:
handle_ignored_attributes_option)` — `attribs.cc:237` iterates `vec<char *> *`,
and `gcc/vec.h:455` provides `template<...> T* begin (vec<T,A,L> *v)`, reachable
only through argument-dependent lookup with a pointer argument
([basic.lookup.argdep]/2 lists the pointed-to class). Left unfixed and reported
verbatim. Gates (`LC_ALL=C`): lib 3910 passed / 2 ignored, integration 1800
passed / 6 ignored / 0 failed, fixtures green (`scanned=151`,
`fixtures=1291`). The cc1 front end remains at 28 of 35 green.

Follow-up 31 (2026-11-26): argument-dependent lookup for an unqualified function
call whose argument is a *pointer or reference to a class template
specialization* is now implemented, closing `gcc/attribs.cc`'s
`undeclared identifier: begin (使用点: handle_ignored_attributes_option)`
(`attribs.cc:237`, `for (auto opt : v)` with `v` of type `vec<char *> *`).
Four independent gaps stacked behind that one message. (1) Sema's
`adl_namespaces_for_type` handled only a top-level `CxxType::Class`; pointer,
reference and array types were delegated to `adl::collect_adl_namespaces_for_type`,
whose `extract_class_namespace` has no symbol table and always returns empty, so
a pointer argument contributed no associated namespace. It now recurses through
the pointer/reference/array layers itself and, for an instantiated class name,
walks `templates.instance_identity` back to the primary template's declared
namespace (the same rule as native's `adl_namespaces_of_class`). (2) The
`begin`/`end` of a range-for are implicit calls created by sema's
`build_range_for`; they never pass through native's `fn_call_site`, so the
function template was never monomorphized and no symbol existed to find. Native
now calls `materialize_range_free_fn` for a range that is neither an array nor a
class with a same-named member, running the *same* deduction and
`ensure_fn_instance` path as a source-level call; sema's `range_free_callee_name`
consumes the resulting instance name only when the symbol actually exists and
otherwise falls back to ordinary unqualified lookup, so a guard that declines to
instantiate can never produce a dangling name. (3) `fn_call_site` only expanded
an unqualified template name along the lexical namespace chain; it now also
consults the associated namespaces of the argument types (pointers, references,
class template specializations and their template arguments). (4) The pattern
side spelled `vec<T>` while the argument side carried the registered name
(`ns::vec`), so `Template`-`Template` comparison rejected every candidate; a new
`qualify_pattern_templates` completes short class-template names from the
template's declaration namespace, and `free_call_instance` deliberately matches
registered names *exactly* (`deduce_for_call_exact`) instead of using
`canonical_name`'s unique-short-prefix rewrite — otherwise an unrelated
namespace's `begin` would be pulled in. All name formatting goes through the new
`template::fn_instance_c_name` (native's `tplfn_c_name` delegates to it), so the
instance created by the rewriter and the one consumed by sema cannot diverge.
New cross-checked fixture `cc1_adl_pointer_arg.cpp` covers pointer- and
reference-argument range-for, explicit unqualified calls, nested namespaces and
both a function template and a non-template inline function (`10 10 4 10 1 10`,
rc 0 on both compilers); `cpp_cc1_adl_pointer_arg` additionally compiles a
non-ADL control (a viable same-named template in a namespace *not* associated
with the argument) and asserts that both dcc and g++ reject it.
`gcc/attribs.cc` was rerun serially: rc 1 after about ten minutes, past the
`begin` error, stopping at the next independent error `unsupported type: Auto`
(no use site attached; left for the next station). Gates (`LC_ALL=C`): lib 3910
passed / 2 ignored, integration 1801 passed / 6 ignored / 0 failed, fixtures
green (`scanned=151`, `fixtures=1292`). The cc1 front end remains at 28 of 35
green.

Follow-up 5 (2026-11-26): the next `gcc/attribs.cc` error,
`unsupported type: Auto` with no use site, had been left attributed to the
range-for desugaring of follow-up 4. It is not. `build_range_for` declares
`__range` / `__begin` / `__end` as `decltype(auto)`, which the `LocalVar` arm
deduces immediately, and the `for (auto x : a)` / `for (auto &x : a)` forms
already compiled before this change. `DCC_SEMA_TRACE=1` names the culprit
declaration: `FreeFn(__dcc_tplfn_remove_attributes_matching_672_auto)`, i.e.
native materialized `remove_attributes_matching<auto>` because
`infer_expr_ty` had no `CppExpr::Lambda` arm, so `auto predicate = [value](…)
-> bool { … }` (`attribs.cc:1608` and `:1621`) stayed `Auto` and was passed to
the function template at `:1572`. Renaming the type alone would not work:
closure classes are synthesized by sema only while lowering the *caller*, and
function instances are emitted before their callers (dependencies first), so
the instance body's `predicate (…)` would have no `operator()` to resolve.
The fix is split on the two sides, with sema still the only place that builds
a closure class. native's `deduce_local_auto` now deduces a bare `auto`
initialized by a lambda to `Class(<parser closure name>)` and records that
lambda's signature (parameter list, trailing return type, `mutable`) in the
template registry; `ensure_fn_instance` records which closure names actually
reach a template argument list (`collect_lambda_class_names` walks pointers,
references, cv, arrays, function types, template arguments and packs), so
lambdas that never escape are untouched. Before the second pass,
`Sema::predeclare_escaping_lambda_closures` registers those classes and,
when a trailing return type is available, their `operator()` declaration —
declaration only, the same discipline as the D492 instance-member prepass —
and `build_lambda_closure` reuses that ClassId, scope and symbol
(`on_existing`) instead of minting a second class; `convert_type` maps the
parser name to that ClassId directly, since it corresponds to no declaration.
Names are allocated in sorted order because `HashSet` iteration order varies
per process. New cross-checked fixture `cc1_lambda_as_tparam.cpp` covers
by-value, captureless and by-reference captures against both a function
template and a range-for class range (`21303`, rc 0 on both compilers);
`cc1_range_for_c_array.cpp` gained the `for (auto x : a)` and
`for (auto &x : a)` forms with its output unchanged (`6 246 42114 17 56`);
`cc1_lambda_as_template_argument_gets_closure_type` pins the three positive
shapes and the honest rejection of a lambda whose return type must be
deduced (no `operator()` signature can be predeclared). `gcc/attribs.cc`
was rerun serially: rc 1 after about nine minutes, past the `Auto` error,
stopping at the next independent error `unsupported opaque declaration:
char attr_access::mode_names[][11];` (the out-of-class definition of a
two-dimensional char array). Gates (`LC_ALL=C`): lib 3911 passed / 2
ignored, integration 1802 passed / 6 ignored / 0 failed, fixtures green
(`scanned=151`, `fixtures=1293`). The cc1 front end remains at 28 of 35
green.

The next station was `gcc/attribs.cc`, which stopped on
`unsupported opaque declaration:  char attr_access::mode_names[][11];` —
the out-of-class definition of `attr_access`'s two-dimensional mode-name
table. The out-of-class classifier in the parser only skipped a single
`[...]` group after the member name, so the second group failed the
terminator test, the declaration fell through both the function and the
variable entry points and was downgraded to `CppDecl::Opaque`; the same
happened even when the definition spelled the complete bounds. Three tight
fixes close it: `qualified_chain_ends_with` now loops over all array
suffixes (the declarator grammar has no limit on their number), the new
`Sema::adopt_static_member_decl_ty` takes the omitted outermost bound and
the element type back from the in-class declaration
([class.static.data]/2), reusing one `static_data_member_field` lookup
shared with the linkage-name path, and `static_array_member_needs_storage`
accepts nested arrays with a scalar leaf so the in-class initializer of a
`char names[4][11]` member is emitted instead of a zero-filled entity. In
the real TU `readelf -sW obj/attribs.o` shows a 44-byte weak
`attr_access_mode_names` whose bytes are exactly `none\0…read_write\0`.
`gcc/attribs.cc` now compiles green: rc 0 in 720 s, 384 360 B object (text
212 079 / data 6 600 / bss 56), no further error. New cross-checked
fixture `cc1_out_of_class_array_def.cpp` covers the GCC shape plus the
definition-with-initializer and fully-spelled-bounds variants. Gates
(`LC_ALL=C`): lib 3911 passed / 2 ignored / 0 failed, integration 1803
passed / 6 ignored / 0 failed, fixtures green (`scanned=151`,
`fixtures=1294`). The cc1 front end is at 29 of 35 green.

Follow-up 6 (2026-11-26): the class-template instance-completeness station
closed two independent placement defects and confirmed that a third had
already been fixed. `gcc/c-family/c-spellcheck.cc` used to stop at
`class 'best_macro_match' does not have any field named
'__dcc_template_best_match_goal_t_candidate_t'`: its out-of-class constructor
writes `: best_match <goal_t, candidate_t> (…)`, where both arguments are the
*base class's own member typedefs* inherited into the derived scope. Native
flattened the mem-initializer-id from its written form, producing a
specialization name that never existed. The flattening now resolves each
argument through the unique template base's class-body typedefs
(`[class.base.init]/2` + `[temp.type]/1`) and only accepts the base when the
substituted arguments match its own; otherwise the old path (and sema's honest
diagnostic) is kept. `gcc/c-family/c-common.cc` stopped at
`invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'` because
the class-instance definition floor is applied *after* the D242 dependency
raise and the D244 cap pass: the cap chain pushed both
`maybe_ne<1,unsigned long>` and `poly_int<1,unsigned long>` to 459, the floor
then moved only the class to its template definition anchor 514, and the
function body was built at 459. A post-floor relaxation now raises dependents
to the floored position; pure declarations (the `make_decl_only` twins) are
never moved, class instances follow only their layout closure (bases plus
by-value members), and function definitions keep every dependency edge. The
third registered error, the `hash_map<const_tree,int>` forward shell in
`c-family/c-opts.cc`, is not reproducible at HEAD: requesting instances from
`new` type spellings (ledger round 18 continuation 14, commit `6c0275b9`) had
already closed it, and the TU now stops at an unrelated return-type deduction
error. New cross-checked fixture `cc1_instance_completeness_2.cpp` covers the
base-instance constructor and a by-value member-alias field (`16 3 1 7` /
`32 0 16` on both compilers). TU reruns, serially and with the same binary:
`c-spellcheck.cc` rc 0 in 225 s (green), `c-common.cc` rc 1 in 28 min 3 s
stopping at `unknown class type: input_nelts (使用点:
__dcc_template_poly_int_n1_long)`, and `c-opts.cc` rc 1 in 7 min 25 s stopping
at `unable to deduce return type of 'operatorcl'` (Bool vs Int). Gates
(`LC_ALL=C`): lib 3911 passed / 2 ignored / 0 failed, integration 1804 passed
/ 6 ignored / 0 failed, fixtures green (`scanned=151`, `fixtures=1295`).
The cc1 front end is now at 30 of 35 green.

Follow-up 7 (2026-11-26): `gcc/c-family/c-opts.cc` used to stop at
`unable to deduce return type of 'operatorcl'` (Bool vs Int) for the
`deprecated_in` lambda at `c-opts.cc:1029` (`return !!warn_deprecated;` /
`return (warn_deprecated && cxx_dialect >= d);`). The registered plan of
reconciling `bool` and `int` through the usual arithmetic conversions was
measured against g++ 15.3 and discarded: both the lambda and the plain auto
function forms are ill-formed (`inconsistent types 'bool' and 'int' deduced
for lambda return type`, `inconsistent deduction for auto return type: 'bool'
and then 'int'`), and [dcl.spec.auto]/9 only asks for one type. The actual
defect was sema's result type for `&&` and `||`: it shared
`relational_result_type()` (`int`, the C rule) with the comparison operators,
while `lower_logical_and` / `lower_logical_or` have always produced
`Type::Bool` and native's `infer_expr_ty` / `binop_ty` also record `Bool`.
Only the HIR type was `int`, so the two returns were judged incompatible. The
fix is one arm in `sema.rs`: `&&` / `||` now yield `CxxType::Bool`
([expr.log.and]/1); the comparison operators keep their existing record
(another family). This only changes type bookkeeping (implicit conversions,
overload viability, auto deduction), not emission. Negative controls stay
errors on both compilers: `return true; return 1;` and class-vs-`int`
branches. New cross-checked fixture `cc1_lambda_return_deduce.cpp` covers the
lambda, `operator()` and auto function shapes for `&&` / `||` (`11010101` on
both compilers), and the lib unit test
`cc1_lambda_return_deduce_keeps_single_type` pins the positive shape plus
both rejections. `c-family/c-opts.cc` is now green: rc 0 in 734 s, a
160 856-byte object with 20 text symbols, no further error. Gates
(`LC_ALL=C`): lib 3912 passed / 2 ignored / 0 failed, integration 1805 passed
/ 6 ignored / 0 failed, fixtures green (`scanned=151`, `fixtures=1296`).
The cc1 front end is now at 31 of 35 green.

Follow-up 8 (2026-11-26): `gcc/c-family/c-common.cc` used to stop at
`unknown class type: input_nelts (使用点: __dcc_template_poly_int_n1_long)`.
The name is a member function of `vec_perm_indices`
(`gcc/vec-perm-indices.h:77`), used unqualified in the out-of-class body at
`vec-perm-indices.h:122` (`element_type limit = input_nelts (),
elem_within_input;`) and, in the same file, at `:145` (`return clamp (…)`).
Native's "is the callee a type" question (`callee_written_type` →
`callee_names_a_fn`, D466) only read the three global tables (instance symbol
prefix, `plain_fns`, `only_fn_templates_named`); it never consulted the
enclosing class scope, which [basic.lookup.unqual]/7-8 requires before any
outer scope, so `input_nelts ()` was taken as an [expr.type.conv]/1
construction of a class named `input_nelts`. That produced a constructor demand
for `element_type` (= `poly_int<1,long>`) with `Class("input_nelts")` as the
argument; the catch-all constructor template `poly_int (const Cs &...)`
(`gcc/poly-int.h:386`) was materialized with `Cs = {input_nelts}` and injected
into the instance body, and sema then failed to resolve that parameter type in
the instance's scope. `callee_names_a_fn` now also walks the current class
scope chain (`class_scope_chain`, the single source for member lookup) and
reports a hit for member functions, member function templates and data members,
so unqualified calls in member bodies are no longer mistaken for type names;
nested class names stay on the type branch. The next error in the same
statement family was `unknown class type: element_type`: the demand table's one
canonicalization entry (`fold_class_alias`) folded TU-level and qualified member
typedefs but not *bare* member typedefs of the current class chain, leaving the
same class with two identities (the alias spelling and `poly_int<1,long>`), so
the copy axis missed and a second specialization with a `const element_type&`
parameter was injected. `fold_class_alias` now asks the existing member-alias
source (`member_alias_status` + `resolve_member_aliases`) for bare names too,
folding only what resolves and leaving everything else byte-identical. New
cross-checked fixture `cc1_member_call_in_tpl_body.cpp` reproduces the GCC shape
(`poly_int` template plus catch-all constructor template, private member alias,
out-of-class `clamp` / `nth` bodies) and prints `5` on both compilers; with
only `native.rs` reverted it stops on the exact `input_nelts` error. A header
probe (`config.h`, `system.h`, `coretypes.h`, `vec-perm-indices.h`, no use site)
advanced from `input_nelts` to `base class 'parent' not found for using
declaration` (`gcc/int-vector-builder.h:39`). `c-family/c-common.cc` was rerun
serially with the same binary: rc 1 after about 29 minutes, past the whole
family, stopping at the next independent error `unknown class type: nelts_of
(使用点: __dcc_template_poly_int_n1_ulong)` (the dependent qualified call
`Derived::nelts_of (vec)` at `gcc/vector-builder.h:271`). Gates (`LC_ALL=C`):
lib 3912 passed / 2 ignored / 0 failed, integration 1806 passed / 6 ignored /
0 failed, fixtures green (`scanned=151`, `fixtures=1297`). The cc1 front end
remains at 31 of 35 green.

Follow-up 9 (2026-11-26): the dependent qualified call `Derived::nelts_of (vec)`
is now closed. The demand that broke `c-family/c-common.cc` comes from
`gcc/vector-builder.h:347` (`poly_uint64 nelts = Derived::nelts_of (vec1);`),
not from the `gcc_assert` at `:271` as first recorded: `Derived` is a class
template parameter of `vector_builder<T, Shape, Derived>` (`:111`), `nelts_of`
is never declared by that class (`:98` is a doc comment only) and the CRTP
derived builders supply it as a static member function
(`tree-vector-builder.h:53`, `rtx-vector-builder.h:54`). `:270`'s
`Derived::shape_nelts (shape)` does not reproduce because `shape_nelts` *is*
declared in the class at `:90`. Per [temp.dep.type]/[temp.dep.expr] the
qualified name is dependent and must not be taken as a type at the definition
point, and once the instance body is substituted the head becomes a concrete
class whose member tables are the right source. `callee_written_type` sent
every qualified callee to `Class(tail)`; the constructor-demand path then
initialized `poly_uint64` from an explicit `Class("nelts_of")` argument, the
catch-all constructor template `poly_int (const Cs &...)`
(`gcc/poly-int.h:386`) was materialized with `const nelts_of&` and injected
into the instance body, and sema failed to resolve that parameter type in the
instance scope. A new single predicate (`qualified_names_value_member`, used
by all three callee arms) answers both halves: the head being a template
parameter in the current walk context means the whole name is dependent, and a
concrete head is asked through the existing member tables (`class_mfns`,
`class_fields`) along `class_and_bases` -- a hit means a member call, while
nested class names (absent from both tables) stay on the type branch.
Non-class hosts exit early so namespace-qualified casts pay nothing. New
cross-checked fixture `cc1_dependent_qualified_call.cpp` reproduces the GCC
shape and prints `42` on both compilers; the minimal probe fails before the
change with the exact `unknown class type: nelts_of (使用点:
…poly_int…)` error, still fails with only the dependent-head half, and passes
once both halves are in. `c-family/c-common.cc` was rerun serially (2021 s,
rc 1), past this family, stopping at the next independent error `cannot use
member function 'vector_builder::new_vector' without an object: the
qualified-id names a non-static member of the template instantiation`
(`parent::new_vector (…)` at `gcc/tree-vector-builder.h:82`, a legal
[class.mfct.non-static]/2 `this->Base::f (…)` call that sema's D270 check
rejects; separate defect, not fixed). Gates (`LC_ALL=C`): lib 3912 passed /
2 ignored / 0 failed, integration 1807 passed / 6 ignored / 0 failed,
fixtures green (`scanned=151`, `fixtures=1298`). The cc1 front end remains at
31 of 35 green.

Follow-up 10 (2026-11-26): `parent::new_vector (...)` inside a member function
is now accepted. The call comes from `gcc/tree-vector-builder.h:82` (same shape
at `gcc/rtx-vector-builder.h:86`), where `parent` is the class typedef
`vector_builder<tree, tree, tree_vector_builder>` and `new_vector` is a
protected non-static member of the base (`gcc/vector-builder.h:143`). Per
[class.mfct.non-static]/2 an id-expression naming a non-static member function
inside a member function of that base's derived class is shorthand for
`this->parent::new_vector (...)`; only outside a member context (or when the
named class is unrelated to the current class) is it the no-object error of
[expr.prim.id.qual]/2. sema's D270 arm in the `TplStaticAccess` branch rejected
every non-static member regardless of `current_class`; it now emits
`Global(sym)` (the same exit the `QualifiedAccess` arm uses for `Method`) when
the named instance class is the current class or one of its bases, lets the
`Call` arm's implicit-this path insert `this` (including the base-subobject
pointer adjustment) after the usual access check, and keeps the D270 error for
free functions or unrelated classes. A second, narrower fix makes `using Alias
= Tpl<...>;` record the structured `(template name, args)` in `typedef_alias`
instead of a debug string, so the class-template form of the same call resolves
the template instance at its use site. New cross-checked fixture
`cc1_base_qualified_member_call.cpp` covers both forms (protected base member,
out-of-class definition, concrete typedef alias, and class-template `using`
alias) and prints `5 2 3 42` on both compilers; the same test also pins the
negative control (`parent::f ()` in a free function stays rejected with
`without an object`, and g++ rejects it too). `c-family/c-common.cc` was rerun
serially (2456 s, rc 1), past this family, stopping at the next independent
error `base class 'parent' not found for using declaration`
(`gcc/int-vector-builder.h:39` `using parent::new_vector;`, the separate
using-declaration defect already recorded). Gates (`LC_ALL=C`): lib 3912 passed
/ 2 ignored / 0 failed, integration 1808 passed / 6 ignored / 0 failed,
fixtures green (`scanned=151`, `fixtures=1299`). The cc1 front end remains at
31 of 35 green.

Follow-up 11 (2026-11-26): the two remaining template-lookup gaps on this
station are closed. (1) `using parent::new_vector;` (`gcc/int-vector-builder.h
:39`) names the base through the member typedef `parent`
(`typedef vector_builder<T, poly_uint64, int_vector_builder> parent;`).
[namespace.udecl]/3 and [dcl.typedef]/1 allow that: the nested-name-specifier
is a typedef-name that denotes a direct base class. sema's using-declaration
arm compared only the literal symbol names of `info.bases`, so the alias never
matched the instantiated base name. It now expands `base_name` in the current
class scope through the existing `lookup_in_class` + `class_of_symbol` pair
(TypeAlias / Alias / Dependent chains, instance names included) and compares
the resolved class name with each direct base. (2) `undeclared tpl static
access: test` in `c-family/c-gimplify.cc` comes from the explicit
specialization `template <> template <> is_a_helper<cgraph_node *>::test
(symtab_node *)` at `gcc/cgraph.h:2153`, whose use point is
`cgraph_node::get` at `:1344` (an earlier decl whose member body instantiates
`dyn_cast<cgraph_node *>`); `gcc/gimple.h:968` already has 40+ same-named
specializations that are processed first. sema's lazy pull (D1150) took
`fn_decl_index[name].iter().find(|i| *i != decl_idx)` and only afterwards
filtered processed decls, so once the first same-named decl had been built the
filter emptied the candidate and reported "no target"; the identical shape
existed in the `undeclared identifier` branch. Both now select the first
*unprocessed* same-named decl (`i != decl_idx && !processed.contains(&i)`).
New cross-checked fixtures `cc1_using_base_alias.cpp` (concrete typedef alias,
class-template typedef alias, and C++11 `using parent = ...`; prints
`11 26 35 7`) and `cc1_tpl_static_test.cpp` (prior same-named specializations,
an early member-body use point, and the target specialization after it; prints
`1 1 2 3`) pass on both compilers. `c-family/c-gimplify.cc` is now green
(rc 0, 250 504 B object, ~1000 s); `c-family/c-common.cc` advances past the
using-declaration family (rc 1, 2440 s) to the next independent error
`cannot convert 'machine_mode' to 'long *' in call argument (使用点:
unsafe_conversion_p)`, a separate defect not fixed here. Gates (`LC_ALL=C`):
lib 3912 passed / 2 ignored / 0 failed, integration 1810 passed / 6 ignored /
0 failed, fixtures green (`scanned=151`, `fixtures=1301`). The cc1 front end
is now at 32 of 35 green.

Follow-up 12 (2026-11-26): the `machine_mode -> long *` argument error is
closed. Its true source is `gcc/real.h:542-543`, the same-arity overload pair
`real_isinteger (const REAL_VALUE_TYPE *, format_helper)` /
`real_isinteger (const REAL_VALUE_TYPE *, HOST_WIDE_INT *)`, called from
`c-family/c-common.cc:1557` inside `unsafe_conversion_p` with
`TYPE_MODE (expr_type)`, i.e. an enumerator. `format_helper` (real.h:216-235)
has a `template<typename T> format_helper (const T &)` constructor, so the
first overload is reachable through one user-defined conversion, while the
second one would need an integral-to-pointer conversion, which does not exist
implicitly ([conv.ptr]/1, [over.match.viable]/1; a literal `0` is the only
exception). sema's candidate filter had the pointer-argument-to-integral-
parameter axis (D1181) but not its mirror image, so the `long *` overload
stayed in the candidate list and was ranked `Inexact` by `rank_param_arg`
while the legitimate one ranked `User`; since `Inexact < User`, the infeasible
candidate won and `coerce_to` then hard-failed with the message above. The fix
(D1195) adds the reverse axis to `candidate_cv_viable`: a non-reference
pointer parameter with an integral/enum/bool argument (per `is_int_like_ty`)
that is not a null pointer constant (asked through the single source
`is_null_pointer_const`, so `f (0)` stays legal) makes that candidate
infeasible; if every candidate is filtered out the original list is returned
unchanged, so no new rejection surface is introduced. A reduced TU holding
both real functions verbatim reproduced the error before the fix (rc 1,
2 m 53 s) and compiles rc 0 after it (3 m 15 s). New cross-checked fixture
`cc1_overload_pointer_param.cpp` mirrors the true source order (the
single-signature `exact_real_truncate` call at c-common.cc:1509 precedes the
overload pair), plus the null-pointer-constant and `long`/`bool` controls;
both compilers print `1 1 0 8`. `c-family/c-common.cc` was rerun serially
(2495 s, rc 1) and now stops at the next independent error
`'step' is a private member of
'__dcc_template_int_vector_builder___dcc_template_poly_int_n1_long'`
(a member access-control defect, not fixed here). Gates (`LC_ALL=C`): lib 3912
passed / 2 ignored / 0 failed, integration 1811 passed / 6 ignored / 0 failed,
fixtures green (`scanned=151`, `fixtures=1302`). Known residual: native's
`request_call_arg_ctor_conversions` only registers a constructor-template
demand when every same-arity candidate writes the same type at that position,
so a TU whose only use of such a class is an overloaded call would never
materialize the specialization; this TU is not hit because
`int_safely_convertible_to_real_p` (c-common.cc:1499) calls the
single-signature `exact_real_truncate` first. The cc1 front end remains at
32 of 35 green.


Follow-up 13 (2026-11-27): the `'step' is a private member of
'__dcc_template_int_vector_builder___dcc_template_poly_int_n1_long'` error is
closed. The member really is private (`gcc/int-vector-builder.h:41-45`), and
`int_vector_builder` really does declare `friend class vector_builder<T,
poly_uint64, int_vector_builder>;` (`:33`), so the access performed by
`vector_builder::elt` through `derived ()->step (...)` (`gcc/vector-builder.h
:251-254`) is legal per [class.friend]/1; the missing step was recognizing that
the friend declaration names exactly the base specialization whose member body
is being built. `parser::parse_friend_decl` skips the template argument list of
`friend class X<...>;` and records only the template name, and sema's
class-friend check compared that name with the context class's *synthesized*
instance name, which can never be equal. The fix adds
`Sema::class_friend_matches`, which keeps the literal-name match for plain
class friends and, for a context that is an instance of that class template,
resolves the instance back to its primary template through the existing
`TemplateRegistry::instance_identity` account (instance name -> (primary
template name, args)) rather than by textual prefix, since template names can
prefix each other. Every other access path is untouched, and an identical shape
without the friend declaration is still rejected (the new test pins both dcc
and g++ rejecting it). New cross-checked fixture `cc1_crtp_access.cpp` mirrors
GCC 15.3 (`vector-builder.h` `elt`, the template-id friend of
`int-vector-builder.h`, `tree-vector-builder.h:31`'s specific-specialization
friend in a plain derived class, and a friend-free public `static constexpr`
CRTP read); both compilers print `45 43 42`. `c-family/c-common.cc` was rerun
serially (2961 s, rc 1) and advances past access control to the next
independent error: `global object 'c_default_pointer_mode' has a static
initializer that is not representable at link time (dynamic initialization is
not emitted)`, a separate defect not fixed here. Gates (`LC_ALL=C`): lib 3912
passed / 2 ignored / 0 failed, integration 1812 passed / 6 ignored / 0 failed,
fixtures green (`scanned=151`, `fixtures=1303`). Known residual: because the
friend's argument list is still dropped at parse time, the match is per class
template, so other specializations of the same template would also be treated
as friends; narrowing that requires carrying the argument list into
`ClassInfo::friend_classes` and substituting it per instantiation. The cc1
front end remains at 32 of 35 green.

Follow-up 43 folds comma expressions in global initializers. Generated
`insn-modes.h` spells each mode name as `((void) 0, E_VOIDmode)`, so
`machine_mode c_default_pointer_mode = VOIDmode;` is a comma tree. The parser
and the native initializer evaluators now take the right operand and accept
the discarded left side only when it folds to a constant (`(void) 0` shells
are peeled); anything with runtime effects still returns None, so the
"not representable at link time" diagnostic is preserved rather than
silently zero-initializing. A new cross-checked fixture covers enum
identifiers, comma forms, `void` cast shells and dynamic-init negatives.
`c-family/c-common.cc` was rerun (2307 s, rc 1): the initializer error is
gone and the next independent error is
`invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`.
Gates (`LC_ALL=C`): lib 3912 passed / 2 ignored / 0 failed, integration 1813
passed / 6 ignored / 0 failed, fixtures green (`scanned=151`).

Follow-up 44 (2026-11-27): the `invalid initialization of reference of type
'const __dcc_template_poly_int_n1___dcc_template_ref_storage_n0_n1 &' from
expression of type '__dcc_template_generic_wide_int___dcc_template_int_storage'`
error is closed. Its true source is `gcc/c/c-typeck.cc:11367`,
`wide_int_to_tree (type, wide_int::from_array (val, 2, ...))`, where `wide_int`
is the alias `generic_wide_int<int_storage>` and `from_array` is a static member
function declared in the storage base class. g++ accepts the argument against
`const poly_wide_int_ref &` (`poly_int<1, wide_int_ref>`) through exactly one
user-defined conversion, the variadic constructor template
`template <typename ...Cs> poly_int (const Cs &...)`; the second
`wide_int -> wide_int_ref` conversion happens while initializing that
constructor's parameter and is not part of the same implicit conversion
sequence ([over.ics.user]/1). dcc's gap was not the reference binding: the
parser spells the call as `TplStaticAccess { name: generic_wide_int,
args: [int_storage], member: from_array }` (D270/M29), and `infer_expr_ty` had
no arm for it, so the argument type stayed unknown,
`request_call_arg_ctor_conversions` silently skipped the demand, and the
constructor template was never materialized. The fix adds that arm: the written
template-id is mapped to its instance class through the existing
`class_owner_of` bridge (D1079: one seat reads the written form) and the member
is looked up along `class_lookup_chain`, because `from_array` is inherited from
the storage base ([basic.lookup.qual]/1, [class.member.lookup]/1). Chained
forms (`tail` non-empty) are left to the existing paths. New cross-checked
fixture `cc1_polyint_ref_bind.cpp` mirrors the true shape, including a return
type that is still incomplete inside the class body (`gcc/wide-int.h:1155`);
both compilers print `11 7 11 11`. `c/c-typeck.cc` was rerun (rc 1) and
advances to the next independent error: `cannot bind non-const lvalue reference
of type '__dcc_template_vec_p_omp_addr_tokenizer_omp_addr_token_va_heap_vl_
embed * &' to a value of type '__dcc_template_vec_p_omp_addr_token_va_heap_vl_
embed *'`, a separate defect not fixed here. Gates (`LC_ALL=C`): lib 3912
passed / 2 ignored / 0 failed, integration 1814 passed / 6 ignored / 0 failed,
fixtures green (`scanned=151`, `fixtures=1305`). The cc1 front end remains at
32 of 35 green.

Follow-up 45 (2026-11-27): three `cpp_abi_*` fixtures that had been regressed by
the generator work were restored. `make test` had been red since 2026-11-23
even though the narrower cc1 gates were green, because the ABI target is not
part of the cc1 station's gate list. Bisecting each fixture against the
2026-11-10 baseline found three independent first-bad commits.

`d195_lazy_instantiation_via_alias` broke at `4fb6fdea` (generator TU). That
commit added a filter dropping instantiation requests whose arguments still
name a template formal parameter, but it asked the TU-global
`formal_param_names` set. A real class named `storage` therefore collided with
`template <typename storage> class gw`, and `typedef gw<storage> wide;` was
never instantiated, so `wide v;` reported
`invalid use of incomplete type '__dcc_template_gw_storage'`. The filter now
uses `ctx_dep_params`, the walk's own parameter set (the D440 rule already used
for dependency tests).

`d591_dependent_alias_to_nested_enum` broke at `b81fac0c` (incomplete nested
classes). The new class-body forward-declaration rule matched any self-named
`Typedef{Class(Tag), Tag}`. An instantiated dependent alias
`typedef typename traits_e<T>::kind kind;` is flattened to exactly that shape
(`Class("kind")`), so `kind` was registered as an incomplete nested class and
the field `kind f;` reported `invalid use of incomplete type 'kind'`. The
parser now keeps the tag keyword in the target of a class-body forward
declaration (`Class("class Tag")` / `Class("struct Tag")`), and sema only treats
a self-named typedef as a forward declaration when
`elaborated_tag_name(target) == Some(name)`. Namespace-scope forward
declarations keep their old encoding and top-level registration path.

`d600_member_typedef_to_member_type_in_its_own_class_body` broke at `5706665`
(genrecog TU). Two scope-blind fallbacks bound the wrong same-named nested
type: with `struct C { enum E; typedef E t; };` and
`struct H8 { enum E; typedef E t; t v; };`, the early member-typedef
pre-registration (which runs before nested enums are hoisted) resolved `E` to
`C::E` and reported `cannot convert 'E' to 'E' in assignment`; the analogous
`N` shape bound an alias to `A::N` and reported `conversion from 'N' to
non-scalar type 'N'`. The early pre-registration pass now defers aliases whose
bare target names a member type of the same class that is not yet in the class
scope, letting the regular pass after enum hoisting bind them; and
`resolve_class_symbol` prefers the candidate whose qualified name is
`<current class>::name` before the general short-name fallback.

Gates (`LC_ALL=C`, full `make test`, exit 0): lib 3912 passed / 2 ignored /
0 failed; integration 1814 passed / 6 ignored / 0 failed; ABI 9 passed /
0 failed; fixtures green (`scanned=151`, `fixtures=1305`); fixture-gate
selftest 5/5.

Follow-up 46 (2026-11-27): `c/c-typeck.cc` is now green. The remaining error was
`cannot bind non-const lvalue reference of type
'__dcc_template_vec_p_omp_addr_tokenizer_omp_addr_token_va_heap_vl_embed * &'
to a value of type '__dcc_template_vec_p_omp_addr_token_va_heap_vl_embed *'`,
raised while instantiating `va_heap::release (vec<T, va_heap, vl_embed> *&)`.
Its true source is `gcc/omp-general.h:310-324`: `omp_addr_token` is declared as
a class inside `namespace omp_addr_tokenizer`, then aliased at global scope by
`typedef omp_addr_tokenizer::omp_addr_token omp_addr_token;`. Declarations
inside the namespace spell the class, declarations outside spell the alias, and
`c/c-typeck.cc:15836` writes `auto_vec<omp_addr_token *, 10>` under
`using namespace omp_addr_tokenizer;`. All three denote one type
([dcl.typedef]/1), but `TemplateRegistry::fold_arg` only folded a bare name
through its namespace-scope alias when `type_name_prefixes` had a single entry.
Here the alias lives at global scope and the class in the namespace, so the
table has two prefixes, folding was refused, and `vec<omp_addr_token *>` split
into `vec<omp_addr_token*>` and `vec<omp_addr_tokenizer::omp_addr_token*>`
instance families; `release` was instantiated for both, hence the reference
bind failure.

The fix widens that one gate: a bare name is also folded when the alias target
is a `Class` whose qualified spelling equals
`TemplateRegistry::unique_class_chain` for that short name (the D619 account of
"the one class this short name names"). Alias targets that are not classes
(`typedef int X;` with a same-named namespace class) or whose chain names a
different class stay unfolded, so the old guard against silently picking a
foreign class is unchanged. New cross-checked fixture
`alias_qualified_one_type.cpp` pins specialization matching, overload
resolution and a `wrap<X> *&` parameter binding across the two spellings; both
compilers print `spec 7 7` / `overload 11` / `reset 1`.

`c/c-typeck.cc` was rerun with `build_frontend.sh` (rc 0, 1283 s) and produces
`build-dcc-cc1/obj/c_c-typeck.o` (2 163 368 B, 112 strong `T` symbols), so the
cc1 front end is now **33 of 35** green. Gates (`LC_ALL=C`, full `make test`,
exit 0): lib 3912 passed / 2 ignored / 0 failed; integration 1815 passed /
6 ignored / 0 failed; ABI 9 passed / 0 failed; fixtures green
(`scanned=151`, `fixtures=1306`); fixture-gate selftest 5/5.

Follow-up 46 addendum (2026-11-27): `c-family/c-common.cc` was rerun with
`build_frontend.sh c-family/c-common.cc 3600`. The previous first error
(`invalid use of incomplete type '__dcc_template_poly_int_n1_ulong'`) no longer
appears; the log carries only `static_assert` warnings and then the process is
OOM-killed by the host (`rc 137`, 2055 s, `total-vm 10.4 GB`, `anon-rss 6.7 GB`
on a 7 GB box, dmesg `Out of memory: Killed process … (dcc)`). No error line is
produced, so the TU now advances past the diagnosed defect until the machine
runs out of memory; this is recorded as the current blocker rather than retried
on the same box. The cc1 front end remains at 33 of 35 green (the two remaining
TUs are blocked by resource, not by a first error with a known root cause).
