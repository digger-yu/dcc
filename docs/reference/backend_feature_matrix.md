# dcc Backend Feature Matrix

Honest capability grid. Every row claims a feature only when there
is a real artifact probe in `scripts/checks/backend_features.sh`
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

代码质量相关的开关（默认全关，读数见 `docs/design/arch-perf-refactor-plan.md` §10.1）：
`DCC_CONST_DISP_LOAD`、`DCC_DEST_LOAD`、`DCC_DEST_BASE`、`DCC_DEST_STORE`、
`DCC_POSTINC_FOLD`、`DCC_DEAD_CONST_STMT` 六个是例外，2026-12-11 起默认开
（合成读数见 §10.5 / §10.6，`=0` 逐个退回）。

| 开关 | 生效后端 | 作用 |
| --- | --- | --- |
| `DCC_LEA_MUL` | x86_64 | 乘常数三档表（`shl` / `lea` / `imul $imm`），不再先物化常量 |
| `DCC_ALU_IDENT` | x86_64 | `x ± 0` 不发射恒等 ALU |
| `DCC_LOOP_HOME` | x86_64 | 寄存器家候选按块循环深度加权排序 |
| `DCC_LEAF_HOME` | x86_64 | 无调用函数的家候选池扩到 `r8/r9` |
| `DCC_CONST_DISP_LOAD` | x86_64 | 常量下标偏移折进 typed load 的 disp，省掉 `add $imm`（默认开） |
| `DCC_DEST_LOAD` | x86_64 | 地址已在目的号时直接 `mov dst,[dst+disp]`，省掉经 `%rax` 的往返（默认开） |
| `DCC_DEST_BASE` | x86_64 | 基址是寄存器家时 `mov dst,[home+disp]`，连搬进 `%rax` 都省（默认开） |
| `DCC_DEST_STORE` | x86_64 | `p[i]=v` / `p->f=v` 的基址是 callee-saved 家时直接 `mov [home+disp],src`，省掉地址物化与 `%rcx` 中转（默认开） |
| `DCC_POSTINC_FOLD` | x86_64 | `i++` 的旧值与紧随其后的读合并（默认开） |
| `DCC_DEAD_CONST_STMT` | x86_64 | 纯常量表达式语句不发字节（默认开） |
| `DCC_RHS_CONST_CNT` | x86_64 | 移位计数/乘法一侧允许可常量求值但非字面量的表达式（内联副本里的常量 `Binop`、`(int)7.9`），计数须在 `0..=63`；`=0` 逐字节回滚（默认开，§10.7） |
| `DCC_MEM_TRUTH` | x86_64 | 帧驻留标量的真值测试直接 `cmp $0,disp(%r13)`+jcc，不再 load 到 `%rax` 再 `test`（默认开，`=0` 回滚，§10.8） |
| `DCC_RHS_SHAPES` | x86_64 | 右值白名单收「无发射的 `(void)常量,expr`」与 ≤8 字节 union 成员（默认开，`=0` 回滚，§10.8） |
| `DCC_DEST_DEREF` | x86_64 | 解引用按调用方要求的号直接装载（`dst` 可为 `%rax`），不再固定经 `%rax`；默认开后修复全局/捕获名的误帧槽登记与 `%gs:` 段前缀遗漏（§10.8） |
| `DCC_LABEL_PHI_STRICT` | x86_64 | label 汇合点的 phi 用严格口径：判据看所有前驱（沿支配链回溯补全入边）、版本号取全局最大 +1、改名按支配关系逐 label BB 进行（作用域 = 它支配的块）；`=0` 逐字节回滚（默认开，§10.9.2） |
| `DCC_LABEL_PHI_STATS` | x86_64 | 打印每个函数的 label BB 数、建了 phi 的 label 数与改名表规模（诊断窗口，不参与判据） |
| `DCC_REGALLOC_VERSION_CENSUS` | x86_64 | 打印「同基名多版本」与「可分号版本对」的读数（版本级寄存器分配的收益上界；诊断窗口，§10.9.3） |
| `DCC_TEMP_BUCKET_DUMP` | x86_64 | 打印表达式临时槽的精确偏移，供帧访存分桶 |
| `DCC_DEFASSIGN_HOME` | x86_64 | 单块内先定义后用的局部变量可进寄存器家；跨块条件初始化仍拒 |
| `DCC_LOOP_PEEL` | x86_64 | `=1` 时在 `-O3` 剥出 `for (i=0;i<bound;i++)` 首轮（默认关，`+68.7%` 回归见 `docs/design/arch-perf-refactor-plan.md` §10.2） |

档位相关的派生（不新增开关，按 `-O` 自动生效）：

| 机制 | 生效范围 | 映射 |
| --- | --- | --- |
| peephole 等级（`instructions.rs::peep_level_for`） | 全后端 x86_64 | `O0→0 / O1→1 / O2→3 / O3→3`，`DCC_PEEP` 覆盖优先 |
| blockopt 等级与规则位图（`blockopt.rs::level_for_opt` / `rules_for_opt`） | 全后端 x86_64 | 同上，`DCC_BLOCKOPT` / `DCC_BLOCKOPT_RULES` 覆盖优先 |
| 便宜局部 pass（`fold_nonnull_aggregate_conditions` / `prune_dead_stores` / `prune_dead_locals`） | AST 优化层 | `-O1` 起 |
| LICM（`loop_opt` 只做不变式外提） | AST 优化层 | `-O1` 起；O3 的展开/分块仍只在 `-O3` |
| caller-saves 延伸池 `r8/r9` | `ssa::regalloc` | `Ctx.opt_level` 已接通但默认仍空池（A/B +0.9% 回归），用 `DCC_EXT_POOL=r8,r9` 显式开 |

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

* `scripts/checks/backend_features.sh` reads every `✅` cell above and
  fails CI when an artifact does not match the declared feature.
* `scripts/checks/asm_text_parity.sh` verifies `-c` vs.
  `-S --asm-fallback=gas` produces matching `.text` bytes.


> The two tables below are **generated** output from an old run of
> `scripts/checks/backend_features.sh` and can lag the hand-written tables above
> (e.g. they still show `CoreCall ✅` for aarch64/riscv64, while `tier1_cross()` does not
> declare it). Do not edit them by hand — re-run the script; when they disagree with the
> tables above and `features.rs`, the hand-written tables win.

<!-- BEGIN GENERATED BY scripts/checks/backend_features.sh -->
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
<!-- END GENERATED BY scripts/checks/backend_features.sh -->
