# DCC

> A tiny C compiler written in Rust: own preprocessor, IR, optimizer, back ends, assembler and linker — no LLVM.

## What is this

dcc compiles C (C89 … C23 plus GNU extensions) and a C++11–23 subset straight into object
files and executables. Every layer is in this one crate: preprocessing, parsing, typed IR,
an SSA optimizer, per-architecture mini-assemblers, ELF/COFF writers and an ELF/PE linker.

It is meant for the boring, demanding part of systems programming — kbuild, bootloaders,
freestanding code, toolchain test suites — where a fast, reviewable compiler beats a clever one.

> "Make doesn't strictly require GCC, but you obviously need a C compiler to build C code.
> Try dcc; it's noticeably faster."
>
> "This is a personal research project. It is not production-ready. Bugs and missing
> features are known. Issues and patches are welcome, but I cannot promise timely
> responses."

Status: **alpha**. Proven so far: whole-tree dcc build on Linux 7.1 x86_64 → `vmlinux` and a
QEMU boot reaching `/init`, both through the PVH entry and from an all-dcc `bzImage` (16-bit
setup path included, via `src/codegen/x86_16/`); self-hosting `dcc0 → dcc1 → dcc2`; GCC
torture suite 100 % pass on x86_64 (see Testing).

| | |
|---|---|
| Languages | C89/99/11/17/23 + GNU, C++11–23 subset, inline asm |
| IR | typed IR + lightweight SSA |
| Objects | ELF64, ELF32, COFF; executables ELF (exec/PIE/shared) and PE32+ |
| Back ends | x86-64, AArch64, RISC-V 64, ARM (ARM/Thumb), MIPS 32/64, plus the 16-bit x86 mode (`-m16` → `src/codegen/x86_16/`) |
| Targets | Linux (glibc/musl), freestanding, bare-metal triples, Windows (COFF + PE32+) |
| Extras | LTO, DWARF 4/5 + BTF + eh_frame/ORC, sanitizers, PGO/GCOV/AutoFDO/LBR/MemProf/Topdown, OpenMP·CUDA·HIP offload (`.dcc.offload` + PTX/AMDGCN), PCH, header + incremental caches, self-hosting diff |

## Why no LLVM

Recorded in [`docs/architecture/adr.md`](./docs/architecture/adr.md); in short:

- **Build cost.** LLVM is ~1 M lines of C++ and tens of minutes to bootstrap. dcc is one
  `cargo build --release`, and `dcc -c` writes the object file directly from its own
  mini-assembler — no `as`, no LLVM-IR round trip, one pass per translation unit.
- **The workload does not need it.** The target audience builds with `-O0`…`-O2`; what matters
  there is correct codegen for exotic GNU-isms (statement expressions, `asm goto`, per-CPU
  segments, `__int128`, nested functions) and kbuild-level flag compatibility, not the last few
  percent of vectorizer quality.
- **Own IR = own guarantees.** Output must be byte-deterministic, because self-hosting is
  verified by diffing objects (`--bootstrap-compare`). A shared back end would hide the passes
  that decide that.
- **The low layers are the point.** Writing the ELF/COFF/PE containers, the `.dcc.lto` bitcode,
  BTF, ORC unwinding, IFUNC resolvers and the mini-assemblers is what makes kernel and
  bootloader builds possible at all.

Cost paid: fewer optimizations, and per-architecture gaps that must be tracked explicitly
instead of being inherited. Those gaps are published by artifact probe, not by claim —
[`docs/reference/backend_feature_matrix.md`](./docs/reference/backend_feature_matrix.md).

Related decisions: Rust, not C++ (ADR-001); AST-as-IR (ADR-002); global type registry so the
kernel's ~30 k header includes are parsed once (ADR-003); `-std=gnu23` by default to match host
gcc 15, while the kernel path passes `-std=gnu11` explicitly (ADR-004, superseded by `D813`);
`mmap` I/O (ADR-006); cross-target from day one (ADR-007).

## Quick start

```bash
cargo build --release                    # -> target/release/dcc
target/release/dcc hello.c -o hello && ./hello

make test                                # Tier-0 gates (see Testing)
make bootstrap                           # dcc0 -> dcc1 -> dcc2, byte + semantic comparison
bash scripts/upstream/setup_torture.sh            # sparse-fetch gcc.c-torture (~2 k + ~1.7 k tests)
bash scripts/upstream/torture_test.sh all
```

Building needs a Rust 2021 toolchain **and** a host C compiler: the `zstd` crate compiles C
sources through `zstd-sys`. Host `cc` / `ld` / `objcopy` are used when dcc delegates linking
(the default for `ET_EXEC`) and by a few gate scripts.

## Usage

`dcc [options] file…` — the authoritative list is `src/session/cli/`; `--help` prints the summary.

| Group | Flags |
|---|---|
| Actions | `-c` `-S` `-E` `-r` `-o <f>` `-fsyntax-only` `-dump-ast` `-dM` `-j<N>`/`--jobs` |
| Language | `-std=c89…c23` `-std=gnu89…gnu23` `-std=c++98…c++23` `-std=gnu++11…gnu++23` `-x c\|c++\|assembler…` `-ffreestanding` `-fpermissive` |
| Optimizer | `-O0` `-O1`/`-O` `-O2` `-O3` `-Og`(= `-O1`) `-Os`(= `-O2` + size mode) `-Ofast`(= `-O3 -ffast-math`) `-flto` `-fipa-sra` |
| Debug | `-g0`…`-g3` (`-g` = `-g2`) `-gdwarf-4`/`-gdwarf-5` `-gsplit-dwarf` |
| Target | `--target <triple>` `--sysroot=<dir>` `-march=` `-mtune=` `-mcpu=` `-m16` `-m32` `-mthumb` `-mfloat-abi=soft\|softfp\|hard` `-mno-red-zone` `-mno-sse` `-mno-sse2` |
| Preprocessor | `-D` `-U` `-I` `-isystem` `-iquote` `-idirafter` `-include` `-nostdinc` `-MD -MMD -MP -MF -MT -MQ` `-Wp,<opts>` `-trigraphs` `-fpch-create=<f>` `-fpch-include=<f>` |
| Linker | `-pie` `-shared` `-static` `-l` `-L` `-u` `-e` `-T <script>` `--whole-archive` `-Wl,--exclude-libs=` `-Wl,--dynamic-linker=` `-Wl,--build-id=` `-Wl,--gc-sections` `-Wl,--gdb-index` `-z relro\|now\|execstack\|max-page-size=N` `-rpath` `--vdso=<f>` `-fuse-ld=dcc\|gold\|lld\|bfd` `-fbuiltin-linker` |
| Instrumentation | `-fsanitize=address\|kernel-address\|hwaddress\|undefined\|thread\|memory\|dataflow\|cfi\|fuzzer` `-fsanitize-coverage=` `-fprofile-generate` `-fprofile-use` `-ftest-coverage` `-fprofile-arcs` `-fauto-profile` `-flbr-profile` `-fmemory-profile` `-ftopdownmetrics` `-fopenmp` `-fcuda` `-fhip` `-finstrument-functions` `-pg` `-mfentry` |
| Diagnostics | `-fdiagnostics-color=always\|never\|auto` `-fdiagnostics-format=github\|clang\|msvc\|vi\|sarif` `--bootstrap-compare=<ref.o>` `-v` `--profile-parse` |
| Emitters | `--emit-module-file=<f.bmf>` (C++ modules) `--cxx-native=auto\|on\|off` `--asm-fallback=gas\|error` `--incremental`/`-fcached` |
| Accepted, no effect | `-pipe`, `-specs=`, most `-W…`, and `--output-format=binary\|hex\|ihex` (parsed; not wired to the link step yet, output stays ELF) |

Honesty rules the CLI follows: an unrecognized `-f…` warns instead of being swallowed;
inline asm that cannot be encoded is `E0311` unless `--asm-fallback=gas` is given.

## Example

```c
#include <stdio.h>

int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }

int main(void) {
    printf("dcc: fib(20) = %d\n", fib(20));
    return 0;
}
```

```console
$ dcc -O2 -o hello hello.c && ./hello
dcc: fib(20) = 6765

$ dcc -O2 -S -o hello.s hello.c      # assembly, no assembling
```

Cross compiling (`-c` writes the target object directly; system headers need a `--sysroot`
for anything but freestanding code):

```console
$ dcc --target aarch64-linux-gnu -O2 -c -o add.o add.c
$ dcc --target riscv64-linux-gnu -O2 -c -o add.o add.c
$ dcc --target x86_64-pc-windows-msvc -c -o add.obj add.c   # COFF
$ dcc --target x86_64-linux-gnu -m16 -c -o setup.o setup.c   # ELF32/EM_386, .code16gcc
$ make CC="$PWD/scripts/kernel/dcc-kernel-cc.sh" \
       HOSTCC="$PWD/scripts/kernel/dcc-host-wrapper.sh" -j"$(nproc)" vmlinux   # all-dcc kernel tree
$ bash scripts/kernel/runtime_closure.sh --audit    # no .cmd may start with gcc
```

## Architecture

```
source → preproc → parser/semantics → typed IR (the AST stays the single source of truth)
       → SSA build → pass pipeline (opt · loop · regalloc) → SSA rebuild
       → codegen (per-arch mini-assembler + DWARF/BTF/eh_frame writers)
       → object (ELF64 / ELF32 / COFF)
       → link (built-in ELF + PE, or host `cc` / `ld -r`)
```

Caches beside the pipeline: preprocessed-header cache `~/.dcc/cache`, PCH files, and the
incremental build cache `.dcc-cache/` (source + flag hash → skip unchanged files).

≈698 k lines of Rust code in one crate (cloc on `src/`, inline unit-test modules included),
two binaries (`dcc`, `fixdep` — the Kbuild dependency tool).

| Path | Responsibility |
|---|---|
| `src/session/driver/` | phase orchestration, host-tool delegation, verbose reports |
| `src/session/cli/` | options, target triples, sanitizer/profile flags |
| `src/frontend/preproc/` | macros, includes, `#pragma`, `#embed`, header cache, PCH |
| `src/frontend/parser/` `src/frontend/semantics/` `src/ir/mod.rs` | C front end and typed IR |
| `src/optimize/opt/` `src/ssa/` `src/optimize/loop_opt/` `src/optimize/ast_gvn.rs` `src/optimize/ipa_sra.rs` | AST + SSA optimizer |
| `src/codegen/<arch>/` | lowering, mini-assembler, ABI, per-arch ELF/COFF emission |
| `src/codegen/shared/` | back-end registry, capability `FeatureSet`, ELF writer, asm engine |
| `src/link/` | resolution, layout, relocation, PLT/GOT, `.gnu.hash`, symver, IFUNC, eh_frame, build-id, ar/DSO/vDSO, linker scripts, PE |
| `src/cpp/` | C++ lexer/parser/sema, mangling, templates, modules (BMF), coroutines; lowers to C text or to IR |
| `src/session/debug/` | DWARF 4/5, BTF/BTF.ext, `.eh_frame`/CFI, ORC, `.gdb_index`, split DWARF |
| `src/session/sanitizer/` | KASAN/HWASAN(MTE)/UBSAN/KCSAN/MSAN/DFSAN/CFI/KCOV instrumentation |
| `src/profile/` | PGO, GCOV, AutoFDO, LBR, MemProf, Topdown, perf events, offload |
| `src/session/lto.rs` `src/link/lto_bitcode.rs` | `.llvm.lto` text summary + `.dcc.lto` (`DBC\0`) cross-TU passes |
| `src/session/bootstrap.rs` | three-level (byte/struct/semantic) self-compile comparison |
| `src/common/mmap_io.rs` `src/common/node_pool.rs` `src/common/timing.rs` | I/O and allocation fast paths |

Two structural rules: the AST is the IR (each pass rewrites and re-reads the same source of
truth, `Module::type_info()` gives structured type queries), and capability claims are derived
from build artifacts — `scripts/checks/backend_features.sh` fails CI when the declared
`FeatureSet` and reality disagree.

## Supported C subset

Default `-std=gnu23` (`D813`: parity with host gcc 15; the kernel build path passes
`-std=gnu11` explicitly). Full matrix: [`docs/reference/c_standard.md`](./docs/reference/c_standard.md).

| Standard | Covered |
|---|---|
| C89/C90 | including K&R definitions (auto-detected) |
| C99 | compound literals, designated initializers, VLA, `long long`, `_Bool`, `inline`, block-scoped declarations |
| C11 | `_Static_assert`, `_Atomic`, anonymous struct/union, `_Generic`, `_Thread_local`, `_Noreturn` |
| C17 | same path as C11 |
| C23 | `typeof`/`typeof_unqual`, `constexpr`, `bool`/`true`/`false` keywords, `nullptr`, `static_assert` without message, enum underlying type, `[[attributes]]`, `_BitInt(N)`, digit separators, `#embed`, `__has_embed`, `%b` |
| GNU | `__int128`, statement expressions, `__VA_ARGS__`/`__VA_OPT__`, nested functions, computed goto, `asm goto`, `&&label`, full `__attribute__` family, `__declspec` translation, `_Complex`/`_Decimal`/`_Fract`/`_Accum`, `__seg_fs`/`__seg_gs`, `__builtin_*` (~430 recognized; an unknown one is a hard `E0018` in x86-64 codegen) |
| Inline asm | AT&T constraints (`r m =r +m & i 0..9`, named operands), file-scope `asm`, `asm goto`; x86-64 up to AVX-512/AMX/APX, AArch64 NEON+SVE, RISC-V C/D/V/Zicsr |

C++ is a subset on purpose: classes, inheritance (incl. virtual), virtual functions + vtable and
RTTI, operators, exceptions, lambdas, templates with real monomorphization and partial
specialization, concepts/SFINAE, coroutines, modules with ODR checks, and 54 standard headers
(`src/cpp/stdlib/headers/`).
Both paths land in the same C back end — there is no separate C++ code generator. Details in
[`docs/reference/support_features.md`](./docs/reference/support_features.md).

## Known limitations

Authoritative lists: [`docs/reference/missing_features.md`](./docs/reference/missing_features.md) (with the evidence
behind each entry) and [`docs/reference/backend_feature_matrix.md`](./docs/reference/backend_feature_matrix.md).

- **Cross back ends are not x86-64.** AArch64/RISC-V/ARM/MIPS pass arithmetic, float, bitfields,
  varargs, DWARF and `.eh_frame` probes, but fail on cross-TU call symbols (`CoreCall`), TLS
  sections, `-flto` bitcode and `-fsanitize=*`; `-fstack-protector` errors out on AArch64/RISC-V.
- **`-S` is real GAS text wherever `GasTextOutput` is declared**: x86-64, plus AArch64,
  RISC-V 64, ARM and MIPS 32 (each verified by assembling the text with the host `*-as`). `mips64` does not declare it: no `mips64-*-as` exists on the host to accept the text,
  so the capability stays probe-only. Where it is absent, use `-c`, which encodes the
  instructions directly.
  `--asm-fallback=gas` covers unencodable *inline* asm, and `scripts/checks/asm_text_parity.sh`
  keeps the two emitters aligned.
- **TBAA is limited.** Strict aliasing currently enables scalar struct-member store forwarding
  across provably disjoint fields; there is no general type-based alias analysis.
- **`target_clones` variants are byte-identical** — there is no per-function ISA context yet.
- **Unsupported platforms fail in two different ways.** `riscv32-*` parses and then stops with
  `E0399` (no code generator); `powerpc*`, `loongarch64`, `wasm32`, `avr` and similar arch names
  are rejected during triple parsing (`unknown arch`). Darwin triples parse cleanly and currently
  produce an **ELF** object, because there is no Mach-O writer yet. No back end exists for
  wasm32, AVR/MSP430/Xtensa, PowerPC or LoongArch64.
- **Generic `-m32` has no code generator**: C input stops with `E0319` (assembly input still
  works via the host `as --32`); the kbuild wrapper adds a `DCC-GAP reason=m16/m32-no-c-backend`
  marker. `-m16` is the exception — it is served by `src/codegen/x86_16/`, which is what makes
  the all-dcc `bzImage` possible. That backend is object-only: `-m16 -S` and
  `-m16 --asm-fallback=gas` report `E0363`.
- **Windows**: COFF objects build fine and PE32+ executables link through the built-in linker
  (`-fbuiltin-linker`), but there is no DLL import table and no Windows CRT, so linking against
  real libraries is unverified locally.
- **`--output-format=binary|hex|ihex` is parsed, not wired**: the converters in
  `src/embedded/output_format.rs` have no link-step caller, so linked output is still ELF.
- **No `ld.so`** — dynamic loading is delegated to the host by design.
- Address-taking nested functions use a stack trampoline, which needs an executable stack.
- `mips64` ELF64 symtab misplaces the first null symbol by 25 bytes, so UND-based probes there
  are inconclusive, and no `mips64-*-as` is available in CI.

## Testing

```bash
cargo test --lib                      # 4071 unit tests (0 ignored)
cargo test --release                  # all top-level targets: integration 1882 (6 ignored),
                                      # errors 26, profile 53, reproducibility 8,
                                      # cpp ABI cross-check 9, …
make test                             # Tier-0: cargo build --tests, cargo test --release,
                                      # fixture gate + the gate's own self-test
make test-all                         # Tier-0 plus test_all.sh, -O equivalence, REX hygiene,
                                      # pipe structure, disasm coverage, cross golden files
```

GCC `gcc.c-torture`, measured 2026-12-03:

| Suite | Total | Pass | Fail | Skip | N/A | Rate |
|---|---|---|---|---|---|---|
| compile | 2016 | 2016 | 0 | 0 | 0 | 100 % |
| execute | 1701 | 1701 | 0 | 0 | 0 | 100 % |
| **all** | **3717** | **3717** | **0** | **0** | **0** | 100 % |

The skip list (`tests/skip/torture_skip.txt`) holds no entries (comments only), and so do
`tests/skip/torture_known_fail_{compile,execute}.txt`. No case is `N/A` anymore. Cases
whose `{ target ... }` names mips/aarch64/arm/riscv run on that backend instead of being
dropped (`cross=6`: `mipscop-1..4` on mips, `pr96998` on aarch64, `20111209-1` on arm).
The four cases that used to be dropped for naming a target without a backend are judged
by `dg_target_override` on the C they actually contain: `pr29201` (assemble-only, needs
`-Wno-implicit-*`), `pr44707` (`"nro"` constraints x86 also accepts) and `pr88347`
(powerpc scheduler knobs dcc ignores) are plain C and compile on the host, while
`20111209-1` needs a 32-bit pointer (`mode(SI)`) and runs on the arm backend. `920521-1`
is judged the way `dg-do compile` is (assembly generation, `-S` — gas rejects the
fictitious mnemonics on the gcc side too), and `asmgoto-5` passes under GCC's
local-register-variable semantics (an unobservable `register asm("rN")` binding is an
ordinary local).
Tests that `#include` siblings from `gcc.dg/` are skipped only
when that directory is unavailable: `scripts/upstream/setup_torture.sh`
auto-links `tests/gcc-dg` into the suite when present, so they
run and pass (which is why the execute skip count is 0).

No test in the suite fails, is skipped, or is `N/A`: every case runs, either on x86_64
or on the dcc cross backend its `{ target ... }` names. `scripts/upstream/torture_gate.sh`
compares against `tests/skip/torture_known_fail_*.txt` and only
allows that set to shrink.

| Gate | Command / CI job |
|---|---|
| GCC `gcc.dg` subset | `scripts/upstream/gcc_dg_test.sh` · `gcc-dg.yml` |
| Diagnostic snapshots | `cargo test --test errors` (`DCC_UPDATE_SNAPSHOTS=1` to refresh) |
| Back-end capability probe | `scripts/checks/backend_features.sh` · `consistency.yml` (matrix job) |
| `-c` vs `-S` byte parity | `scripts/checks/asm_text_parity.sh` · `consistency.yml` (parity job) |
| Disassembly + reproducibility | `tests/targets/disasm_snapshot.rs`, `tests/targets/reproducibility.rs` |
| Kernel build + QEMU boot | `scripts/kernel/pvh_verify.sh`, `scripts/kernel/full_check.sh`, `scripts/kernel/qemu_boot_matrix.sh` · `kernel-bench.yml` |
| Self-hosting | `make bootstrap` |

Feature → fixture → test index is generated into [`docs/reference/test_coverage.md`](./docs/reference/test_coverage.md);
contribution rules for tests live in [`tests/README.md`](./tests/README.md).

## Benchmark vs GCC

`make bench` compares gcc `-O0/-O2` with dcc `-O0/-O2` on a turing-machine simulator
(busy beaver 5, ~47 M steps, pointer-chasing heavy): runtime, compile time, `.text` size and
assembly size. `make bench-report` renders `docs/reports/dcc-gcc-bench-report.md` — bash and awk only, no
python, no jq.

```bash
make bench PIN_CPU=2          # turing machine workload (busy beaver 5)
make bench-sqlite PIN_CPU=2   # SQLite amalgamation: compile time + V2 SQL workload
make bench-report             # -> docs/reports/dcc-gcc-bench-report.md
```

Both compilers are invoked with no extra flags. (Historically dcc needed
`-Wno-incompatible-pointer-types` here: a call through a struct member returning a function
pointer was mistyped, so `sqlite3.c:27932` was rejected with E1207. The field-declarator parser
attached the outer `(params)` suffix to the wrong level, swapping the two signatures — fixed in
`parse_field_declarator`; the shell now builds clean and still prints byte-identical SQL output.)

Two measurement rules are baked in, both learned from getting wrong numbers first:

- **Interleaved, not sequential.** Every round runs all four configurations once, in a rotated
  order. A sequential timer (hyperfine-style) attributes host drift to whichever binary happened
  to run first; measured on this machine that was a 2x swing between runs of the *same* binary.
  Conclusions use medians over rounds.
- **No invented IPC.** `perf` counters are collected only when the PMU is actually readable;
  otherwise the report states that and falls back to wall/user CPU time plus static assembly size.

The test program is cloned once into `tests/bench/turing_machine/` (gitignored) by
`scripts/perf/bench_vs_gcc.sh`; `scripts/perf/bench_report.sh` is the bash report generator.

## Roadmap

Full milestone history: [`docs/reference/roadmap.md`](./docs/reference/roadmap.md). Done: C89–C23 + GNU, C++ subset
with modules/coroutines/ODR, six code-generating back ends, built-in ELF+PE linker, LTO,
sanitizers, DWARF/BTF/objtool support, the whole profiling stack, self-hosting, Linux 7.1
x86_64 full tree → vmlinux + QEMU + `/init` (PVH and all-dcc `bzImage`),
and GCC-tree subsets (libiberty, libcpp, generator programs).

**Now**

- Cross back ends: make extern declarations linkable (`CoreCall`), fix the IR shapes that still
  raise `E0312` (e.g. `for`-initializers on AArch64/RISC-V).
- AArch64/RISC-V: TLS sections, sanitizer instrumentation, `-flto` bitcode, stack protector.
- `mips64` ELF64 symtab defect; LTO Pass 7 (`no_semantic_interposition`) actually implemented.

**Next**

- Broader TBAA coverage beyond scalar struct-member store forwarding.
- Per-function ISA context so `target_clones` variants differ; PE import tables.
- Higher C++ native-path coverage (`--cxx-native=on` falling back rarely) and cc1/cc1plus convergence.
- Profile runtime helpers for AArch64/RISC-V.

**Later**

- Distribution binaries per architecture, byte-identical self-hosting pinned in CI, real GPU CI
  for the offload path.

## Contributing

Start with [`.github/CONTRIBUTING.md`](.github/CONTRIBUTING.md): the Tier-0 gate list, where
tests and fixtures go, the debugging switches, the commit-message convention, and the two rules
that shape the code — a capability may only be claimed if a probe can see it in the build
artifact, and nothing may fail silently.

See also [`.github/SECURITY.md`](.github/SECURITY.md) — a compiler crash or a miscompile is filed
as a normal bug, not reported privately — and
[`.github/CODE_OF_CONDUCT.md`](.github/CODE_OF_CONDUCT.md). Issues and patches are welcome;
responses may be slow.

## License

Apache-2.0 — see [`LICENSE`](./LICENSE).
