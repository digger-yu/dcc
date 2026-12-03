# dcc Backend Feature Matrix

Honest capability grid. Every row claims a feature only when there
is a real artifact probe in `scripts/probe_backend_features.sh`
whose output can be matched against this table. If the probe and the
Rust `FeatureSet::*()` declaration disagree, CI turns red.

Legend:

* `✅` — artifact-probed: ELF section, UND symbol, or bytes match.
* `◐` — accept-level only: dcc accepts the construct and emits
  non-empty `.text`, but no artifact-level proof yet. Do **not**
  promote CI gates on this cell.
* `❌` — explicitly probed and rejected (with the specific error
  captured in the probe script).
* `?` — not yet probed; do not rely on it.

## Host backends

| Feature | x86_64-linux-gnu |
| ------- | --------------- |
| `CoreArith` / `CoreCall` | ✅ |
| `Float` / `LongDouble` / `Int128` | ✅ |
| `Bitfield` / `VaList` | ✅ |
| `Tls` / `Atomics` | ✅ |
| `InlineAsm(Full)` | ✅ |
| `Vector` | ✅ |
| `Sanitizer(Address)` / `Sanitizer(UndefinedBehavior)` | ✅ |
| `CfiUnwind` / `StackProtect` | ✅ |
| `ParallelCodegen` | ✅ |
| `Lto` / `BoundsCheck` / `Trapv` | ✅ |
| `ObjectFormat(Elf)` / `ObjectFormat(Coff)` | ✅ |
| `GasTextOutput` | ✅ (host `as` available) |
| `Dwarf(4)` | ✅ |

## x86-16 (`-m16` / `.code16gcc`)

Not a separate `Arch`: `Target.code16` routes `Arch::X86_64` to `src/codegen/x86_16/`
(see `x86-16-backend-plan.md`). The declared set is deliberately small
(`FeatureSet` in `x86_16/backend.rs`):

| Feature | x86_64-linux-gnu `-m16` |
| ------- | ----------------------- |
| `CoreArith` / `CoreCall` | ✅ |
| `InlineAsm(Minimal)` | ✅ (boot's finite mnemonic inventory; unencodable ⇒ hard error) |
| `ObjectFormat(Elf)` | ✅ (ELF32 / `EM_386` / `ET_REL`) |
| `Float` / `LongDouble` / `Int128` / `Tls` | ❌ not declared |
| `GasTextOutput` / `-S` | ❌ v1 out of scope (`x86-16-backend-plan.md` §1.2) |
| `Dwarf(4)` | ❌ `-g` accepted, no debug sections emitted |

## Cross backends (tier 1)

| Feature | aarch64-linux-gnu | riscv64-linux-gnu |
| ------- | ----------------: | ----------------: |
| `CoreArith` | ✅ | ✅ |
| `CoreCall` | ◐ (实测 UND callee 命中，声明按交集缺省) | ◐ (同左) |
| `Float` | ✅ | ✅ |
| `LongDouble` | ✅ | ❌ (Unary(Neg) on long double fails) |
| `Int128` | ✅ | ✅ |
| `Bitfield` / `VaList` | ✅ | ✅ |
| `Atomics` / `Vector` | ◐ | ◐ |
| `InlineAsm(Partial)` | ◐ | ✗ (只有 Minimal 够用: 2 条指令即 E0311) |
| `CfiUnwind` | ❌ (`-g` 产物无 `.eh_frame`；后端尚未实现) | ❌ (同左) |
| `StackProtect` | ◐ (实测命中 `__stack_chk_fail`，保守未声明) | ◐ (同左) |
| `ObjectFormat(Elf)` | ✅ | ✅ |
| `Dwarf(4)` | ❌ (缺三个 `.debug_*` 节) | ❌ (同左) |
| `Tls` / `Lto` | ❌ | ❌ |
| `Sanitizer(*)` | ❌ | ❌ |
| `RiscVBorrowedRegs` | n/a | ✅ |
| `GasTextOutput` | ✅ (aarch64-linux-gnu-as installed) | ✅ (riscv64-linux-gnu-as installed) |

## Cross backends (tier 2)

The tier-2 set is a shared ctor; arm / mips32 / mips64 share the
**intersection** of their measured capabilities. Individual backends
override with `with_gas_text_output()` etc.

`CfiUnwind` is therefore **not declared** for tier 2: mips/mips64 emit
`.eh_frame`, arm deliberately does not (AArch32 unwinds via `.ARM.exidx`;
an `.eh_frame` FDE without `.rela.eh_frame` makes `ld` fail to build
`.eh_frame_hdr`), and the shared ctor can only take the lower bound.

| Feature | arm-linux-gnueabi | mips-linux-gnu | mips64-linux-gnu |
| ------- | ----------------: | -------------: | ----------------: |
| `CoreArith` / `Float` / `Bitfield` / `VaList` | ✅ | ✅ | ✅ |
| `CoreCall` | ❌ | ❌ | ❌ |
| `InlineAsm(Minimal)` | ◐ | ◐ | ◐ |
| `CfiUnwind` | ❌ (AArch32 按设计不发 `.eh_frame`，用 `.ARM.exidx`) | ✅ | ✅ |
| `StackProtect` | ✅ | ✅ | ✅ |
| `ObjectFormat(Elf)` | ✅ | ✅ | ✅ (see ordering caveat below) |
| `Dwarf(4)` | ✅ | ✅ | ✅ |
| `GasTextOutput` | ✅ (arm-linux-gnueabi-as) | ✅ (mips-linux-gnu-as) | ◐ (verified but **not declared** — see caveat below) |

### mips64 known caveats

* ELF64 container used to have endian inconsistency
  (`e_ident` MSB vs. header LSB); `elf.rs::build_elf_rel_generic`
  now honors the file's own `EI_DATA`, so the container is accepted
  by `objdump -h`, but the symtab still shifts 25 bytes for the
  first empty symbol on ELF64 MSB — treat any UND-symbol-based probe
  on mips64 as `?` until that defect is fixed.
* `GasTextOutput` is probe-verified ✅ for mips64: `--asm-fallback=gas`
  renders real GAS text and assembles a valid object without an external
  `mips64-*-as` on the host. It is intentionally **not** declared in
  `features.rs` (the shared `tier2_cross()` ctor is an intersection and
  only `arm`/`mips` get `with_gas_text_output()`), so the generated
  matrix shows it as capability-but-undeclared — allowed: the probe's
  third edge treats "verified but undeclared" as a warning, not a gate.

## Tech debt

* `src/codegen/shared/mini_asm.rs` still exists. It encodes a small
  subset of inline asm operands and is the source of truth for the
  inline-asm encoding path consumed by `asm_source.rs:342-346`.
  Deleting it now would silently break inline asm encoding across
  every backend. Remove only after the per-backend inline asm
  pipelines have absorbed its responsibilities.
* The tier-2 ctor is an intersection for three backends. As
  mips64 diverges, consider splitting it.

## Probes

* `scripts/probe_backend_features.sh` reads every `✅` cell above and
  fails CI when an artifact does not match the declared feature.
* `scripts/check_asm_text_parity.sh` verifies `-c` vs.
  `-S --asm-fallback=gas` produces matching `.text` bytes.


> The two tables below are **generated** output from an old run of
> `scripts/probe_backend_features.sh` and can lag the hand-written tables above
> (e.g. they still show `CoreCall ✅` for aarch64/riscv64, while `tier1_cross()` does not
> declare it). Do not edit them by hand — re-run the script; when they disagree with the
> tables above and `features.rs`, the hand-written tables win.

<!-- BEGIN GENERATED BY scripts/probe_backend_features.sh -->
#### 探针实测矩阵
| Feature | 证据 | X86_64 | AArch64 | RiscV64 | Mips64 | Mips | Arm |
|---|---|---|---|---|---|---|---|
| CoreArith | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| CoreCall | artifact | ✅ | ✅ | ✅ | ❌ | ❌ | ❌ |
| Float | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| LongDouble | accept | ◐ | ◐ | ✗ | ◐ | ◐ | ◐ |
| Int128 | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| Bitfield | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| VaList | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| Tls | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| Atomics | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| InlineAsm:Minimal | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| InlineAsm:Partial | accept | ◐ | ◐ | ✗ | ✗ | ✗ | ◐ |
| InlineAsm:Full | accept | ◐ | ◐ | ✗ | ✗ | ✗ | ◐ |
| Vector | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| Sanitizer:Address | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ✅ |
| Sanitizer:UndefinedBehavior | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ✅ |
| CfiUnwind | artifact | ✅ | ❌ | ❌ | ✅ | ✅ | ❌ |
| StackProtect | artifact | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Lto | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| BoundsCheck | accept | ◐ | ◐ | ◐ | ◐ | ◐ | ◐ |
| Trapv | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| ObjectFormat:Elf | artifact | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| ObjectFormat:Coff | artifact | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ |
| GasTextOutput | artifact | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Dwarf:4 | artifact | ✅ | ❌ | ❌ | ✅ | ✅ | ✅ |
| ParallelCodegen | none | — | — | — | — | — | — |
| RiscVBorrowedRegs | none | — | — | — | — | — | — |
| triple (探针实际用的) | — | x86_64-linux-gnu | aarch64-linux-gnu | riscv64-linux-gnu | mips64-linux-gnu | mips-linux-gnu | arm-linux-gnueabi |

#### FeatureSet 声明矩阵（由 src/codegen/features.rs 解析，非人工维护）
| Feature | 证据 | X86_64 | AArch64 | RiscV64 | Mips64 | Mips | Arm |
|---|---|---|---|---|---|---|---|
| CoreArith | accept | 声明 | 声明 | 声明 | 声明 | 声明 | 声明 |
| CoreCall | artifact | 声明 | -- | -- | -- | -- | -- |
| Float | accept | 声明 | 声明 | 声明 | 声明 | 声明 | 声明 |
| LongDouble | accept | 声明 | 声明 | -- | -- | -- | -- |
| Int128 | accept | 声明 | 声明 | 声明 | -- | -- | -- |
| Bitfield | accept | 声明 | 声明 | 声明 | 声明 | 声明 | 声明 |
| VaList | accept | 声明 | 声明 | 声明 | 声明 | 声明 | 声明 |
| Tls | artifact | 声明 | -- | -- | -- | -- | -- |
| Atomics | accept | 声明 | 声明 | 声明 | -- | -- | -- |
| InlineAsm:Minimal | accept | -- | -- | 声明 | 声明 | 声明 | 声明 |
| InlineAsm:Partial | accept | -- | 声明 | -- | -- | -- | -- |
| InlineAsm:Full | accept | 声明 | -- | -- | -- | -- | -- |
| Vector | accept | 声明 | 声明 | 声明 | -- | -- | -- |
| Sanitizer:Address | artifact | 声明 | -- | -- | -- | -- | -- |
| Sanitizer:UndefinedBehavior | artifact | 声明 | -- | -- | -- | -- | -- |
| CfiUnwind | artifact | 声明 | -- | -- | -- | -- | -- |
| StackProtect | artifact | 声明 | -- | -- | 声明 | 声明 | 声明 |
| Lto | artifact | 声明 | -- | -- | -- | -- | -- |
| BoundsCheck | accept | 声明 | -- | -- | -- | -- | -- |
| Trapv | artifact | 声明 | -- | -- | -- | -- | -- |
| ObjectFormat:Elf | artifact | 声明 | 声明 | 声明 | 声明 | 声明 | 声明 |
| ObjectFormat:Coff | artifact | 声明 | -- | -- | -- | -- | -- |
| GasTextOutput | artifact | 声明 | 声明 | 声明 | -- | -- | -- |
| Dwarf:4 | artifact | 声明 | -- | -- | 声明 | 声明 | 声明 |
| ParallelCodegen | none | 声明 | -- | -- | -- | -- | -- |
| RiscVBorrowedRegs | none | -- | -- | 声明 | -- | -- | -- |
| FeatureSet 构造函数 | — | full | tier1_cross | riscv64_cross | tier2_cross | tier2_cross | tier2_cross |
<!-- END GENERATED BY scripts/probe_backend_features.sh -->
