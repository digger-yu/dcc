# Adding a New ISA Backend to dcc

Onboarding checklist for a new codegen backend on top of `src/codegen/shared/`.
Read `architecture.md` and `backend_feature_matrix.md` first.

## 0. "New ISA" is not the same as "new architecture"

Three distinct cases; only the first one runs this checklist end to end.

| Case | Example | What it needs |
|------|---------|---------------|
| New instruction set / encoder | `src/codegen/<arch>/` with its own `AsmIsa` | everything below |
| New width/variant of an existing ISA family | `Arch::RiscV32` alongside `RiscV64` | a new `Arch` variant + backend, no new ISA concept |
| New *mode* under an existing `Arch` | `src/codegen/x86_16/` reached via `Target.code16` | a new backend + branch in `backend_for`, **no** new `Arch` variant |

`Arch` is the routing key, `AsmIsa` is the assembly-syntax identity, `Os`/`Abi` are the
other half of the target tuple. Changing ABI or bitness mode alone is not a new ISA.

## 1. Registration points (nothing warns you if you miss one)

| Location | Action | If missed |
|----------|--------|-----------|
| `crate::cli::Arch` (`src/session/cli/`) | add the variant | — |
| `Arch::ALL` (`src/session/cli/`) | append it | `registry_backend_list_is_consistent` fails |
| `Arch::has_backend()` (`src/session/cli/`) | return `true` for it | backend silently unreachable |
| `crate::cli::Os` / `Abi` | only if the triple needs a new combination | triple parse rejects the target |
| `crate::codegen::shared::asm_source::AsmIsa` | add variant + fill every `match` arm (line-comment tokens, immediate prefixes, `mini_asm_key`, `uses_mini_asm`, and the `Arch -> AsmIsa` mapping) | compile error (exhaustive match) |
| `AsmIsa::degrade_granularity()` | pick a granularity (§3) | wrong PC offsets, not a compile error |
| `crate::codegen::shared::registry::AnyBackend` | add a variant + arm | — |
| `registry::backend_for()` | add the dispatch branch | `has_backend` says yes but `emit` panics |
| `Target.code16` routing | only for a new *mode* (§0) | `-m16`-style targets hit the wrong backend |

`Backend` is defined in `src/codegen/shared/backend.rs`; `backend_for(arch, target,
relocatable)` is the only entry point. `registry::has_backend()` delegates to
`Arch::has_backend()` — do not add a third hand-written list.

## 2. Implement the backend

Create `src/codegen/<arch>/backend.rs`:

* `fn arch(&self) -> Arch`
* `fn features(&self) -> FeatureSet` — declare honestly (§4), never `FeatureSet::full()`.
* the usual `compile` / `emit_*` / `build_object` methods producing a `CommonImage`
  (the shared ELF assembler consumes this type).

## 3. Pick a `DegradeGranularity`

* `PerStatement` — fixed-width ISAs (aarch64, arm, mips32/64): a known line emits bytes,
  an unknown line is passed through on its own.
* `WholeTu` — variable-width ISAs (riscv64/32 with 16/32-bit compressed encodings), where
  per-statement degrade would corrupt stream boundaries and desync PC offsets.
  **x86_64 also returns `WholeTu`**, because its `-S` path goes through the in-tree
  assembler and never degrades — the value only makes "render the whole TU" explicit.

## 4. Declaring features

The source of truth is `FeatureSet` in `src/codegen/shared/features.rs`. Every item must be
backed by a real artifact probe in `scripts/checks/backend_features.sh`; the mapping lives in
`backend_feature_matrix.md`.

* Reuse `tier1_cross()` / `riscv64_cross()` / `tier2_cross()` only when the new backend's
  measured capability matches that ctor's current list.
* Declare `Feature::GasTextOutput` only when `<triple>-as` exists and accepts the `-S`
  output. Without it, `--asm-fallback=gas` must fail as `E0312` at first degrade.

## 5. Inline asm pipeline

```
split_source_lines -> classify_line -> analyze / analyze_with
                   -> record_asm_stmt -> CommonImage.asm_passthrough
```

Never encode an unknown instruction as a NOP. If a template line is not encodable,
`record_asm_stmt` marks it passthrough; `codegen::emit()` then decides, via
`--asm-fallback`, between a hard `E0311` and degrading the whole TU to GAS text.

| Code | Meaning |
|------|---------|
| `E0311` | inline asm template cannot be encoded (default: hard error) |
| `E0312` | `--asm-fallback=gas` requested without `GasTextOutput`, or `<triple>-as` missing |
| `E0101` / `E0102` | IO / assembler failure during the as-wiring step |

## 6. Verify

* `registry_backend_list_is_consistent` must stay green (it is the guard for §1).
* Add encoder unit tests under `src/codegen/<arch>/` freezing expected bytes — copy the
  shape of `tests/fixtures/asm/mini_asm_encode_freeze.txt`.
* Add integration coverage in `tests/integration/c_asm.rs`: statement-position inline asm,
  cross objdump read-back, and the `--asm-fallback=gas` degrade path. Gate anything that
  needs `<triple>-as` behind a `which` probe and print `ASM-FALLBACK-SKIP: ...` on a miss —
  never pass silently.
* Extend `scripts/checks/backend_features.sh` (CI matrix) and add the target to
  `scripts/checks/asm_text_parity.sh` (G5: `-c` `.o` vs `-S --asm-fallback=gas` `.o`).

The smallest complete reference implementation is `src/codegen/x86_16/`; copy its layout
before inventing a new one.
