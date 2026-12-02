# DCC Compiler Architecture Design

**版本**: 4.0 - Advanced Modular Architecture (Design > Implementation)  
**日期**: 2026-12-02（初稿 2024-09-23）  
**项目**: DCC Multi-ISA Backend Extension  

> **本文是设计蓝图，不是现状清单。**「当前支持什么」以代码与
> [`backend_feature_matrix.md`](backend_feature_matrix.md) 为准；
> 「新增一个后端要动哪里」见 [`adding_new_isa.md`](adding_new_isa.md)。

**现状快照（2026-12-02，取自 `src/cli.rs` / `src/codegen/shared/registry.rs`）**

| 后端 | `Arch` | 状态 |
|---|---|---|
| x86-64 | `Arch::X86_64` | 主力后端，Tier-1；`-S` 走自研完整汇编器 |
| AArch64 | `Arch::AArch64` | Tier-1；NEON + SVE |
| RISC-V 64 | `Arch::RiscV64` | Tier-1；C/D/V/Zicsr |
| MIPS32 / MIPS64 | `Arch::Mips` / `Arch::Mips64` | Tier-1（`mips64` ELF64 symtab 有已知缺陷） |
| ARM / Thumb | `Arch::Arm` | Tier-2，已有后端 |
| x86-16（`.code16gcc`） | 不新增变体，`Target.code16` 路由到 `src/codegen/x86_16/` | 已落地，见 `x86-16-backend-plan.md` |
| RISC-V 32 | `Arch::RiscV32` | **仅解析 triple，无 codegen**，emit 报 `E0399` |

---

## 🎯 Core Philosophy

### Design Leads, Implementation Follows

**Key Principle:**  
The architecture design should be **ahead of implementation**, providing a complete blueprint for all backends regardless of their current completion status.

> "设计是设计，实现是实现，不完整的可以后期补齐，但设计要先进"

---

## 📊 Strategic Vision

### Universal Backend Pattern

```
┌─────────────────────────────────────────────────────────────────┐
│                     Unified Architecture Pattern                │
│                    (Applies to ALL Backends Equally)            │
└───────────────────────────┬─────────────────────────────────────┘
                            │
         ┌──────────────────┴──────────────────┐
         │                                     │
┌────────▼────────┐                   ┌───────▼────────┐
│ x86_64 Backend  │                   │ AArch64 Backend│
│ [Tier-1]        │                   │ [Tier-1]       │
│ Production      │                   │ Production     │
│ Ready           │                   │ Ready          │
└────────┬────────┘                   └───────┬────────┘
         │                                     │
         └──────────────┬──────────────────────┘
                        │
         ┌──────────────▼──────────────────────┐
         │           SHARED LAYER               │
         │   (codegen::shared/* modules)       │
         │   ────────────────────────────      │
         │   • Backend Trait Definition        │
         │   • Registry System                 │
         │   • Feature Set Management          │
         │   • ELF Object Generation           │
         │   • Cross-ISA Utilities             │
         └──────────────┬──────────────────────┘
                        │
         ┌──────────────┼──────────────────────┐
         │              │                      │
┌────────▼────┐ ┌──────▼──────┐    ┌─────────▼─────────┐
│RISC-V 64    │ │ MIPS/MIPS64 │    │     ARM / Thumb   │
│[Tier-1]     │ │[Tier-1]     │    │   [Tier-2]        │
│Production   │ │Production   │    │ Production        │
│Ready        │ │Ready        │    │ Ready             │
└─────────────┘ └─────────────┘    └───────────────────┘
```

`src/codegen/x86_16/` 是同一模式下的**第七个后端**，但它不占独立的 `Arch` 变体：
`-m16` 把 `Target.code16` 置位，`registry::backend_for` 据此在 `Arch::X86_64` 下分派。
`Arch::RiscV32` 只有 triple 解析，`backend_for` 返回 `None`（`E0399`）。

### Important Note:
All six `Arch` backends plus the `code16` mode implement the same `shared::backend::Backend`
trait, so `registry` 只依赖 trait。差异在能力矩阵（见 `backend_feature_matrix.md`），
不在架构完整性上。

---

## 🏗️ Complete Backend Template (Design Target)

### Target structure

```
src/codegen/{backend}/
├── mod.rs                              # Module declaration & exports
│   ├── Backend trait implementation
│   ├── Public API exports
│   └── Integration with registry system
│
├── registers/                          # ⭐ Register Abstraction Layer
│   ├── mod.rs                          # Register definitions for THIS ISA
│   ├── constants.rs                    # Named register constants
│   ├── encoding.rs                     # Register encoding rules
│   └── allocator.rs                    # Register allocation helpers
│
├── abi/                                # ⭐ ABI/Calling Convention Layer
│   ├── mod.rs                          # Public ABI interface
│   ├── calling_convention.rs           # Parameter passing rules
│   ├── stack_layout.rs                 # Stack frame organization
│   ├── prologue_epilogue.rs            # Function entry/exit code
│   └── varargs.rs                      # Variadic argument handling
│
├── codegen/                            # ⭐ Core Code Generation
│   ├── mod.rs                          # Main codegen dispatcher
│   ├── compile.rs                      # Top-level compilation flow
│   ├── functions.rs                    # Function-level codegen
│   ├── globals.rs                      # Global variable emission
│   ├── control_flow.rs                 # Branches, loops, switches
│   └── blocks.rs                       # Basic block processing
│
├── emit/                               # ⭐ Statement/Expression Emission
│   ├── mod.rs                          # Emitter coordination
│   ├── stmt.rs                         # Statement-level emission
│   ├── expr/                           # Expression submodules
│   │   ├── binary.rs                   # Binary operations
│   │   ├── unary.rs                    # Unary operations
│   │   ├── call.rs                     # Function calls
│   │   ├── lvalue.rs                   # L-value address computation
│   │   ├── literal.rs                  # Literal value emission
│   │   ├── compound.rs                 # Compound assignments
│   │   ├── cast.rs                     # Type casting
│   │   ├── init.rs                     # Initialization expressions
│   │   ├── va_arg.rs                   # va_list access
│   │   └── inline_asm.rs               # Inline assembly handling
│   └── asm/                            # Assembly-specific code
│       ├── emitter.rs                  # Machine code emitter
│       ├── planner.rs                  # Instruction scheduling
│       └── expansion.rs                # Macro/template expansion
│
├── helpers/                            # ⭐ Utility Functions
│   ├── mod.rs                          # Utility exports
│   ├── encoding.rs                     # Instruction encoding utilities
│   ├── addressing_modes.rs             # Addressing mode helpers
│   └── label_generator.rs              # Unique label generation
│
└── special/                            # ⭐ Special Features Layer
    ├── mod.rs                          # Feature exports
    ├── tls.rs                          # Thread-local storage support
    ├── sanitizer/                      # Sanitizer runtime support
    │   ├── asan.rs                     # AddressSanitizer
    │   ├── hwasan.rs                   # Hardware ASAN
    │   ├── msan.rs                     # MemorySanitizer
    │   └── ubsan.rs                    # UndefinedBehaviorSanitizer
    ├── mte.rs                          # Memory Tagging Extension
    └── vector_extensions.rs            # SIMD/vector extensions
```

### What actually exists (2026-12)

The blueprint above is the *long-term* shape. The tree today is smaller and only the
directories that carry real logic exist — there is no `helpers/` layer, and no backend ships
its own `ARCHITECTURE.md` / `ABI.md` / `MODULES.md` / `REGISTER_SET.md` / `INSTRUCTION_TABLES.md`
(those live in `docs/` and in code comments instead).

| Backend dir | Submodules present |
|---|---|
| `src/codegen/x86_64/` | `abi/`, `asm/`, `elf/`, `emit/`, `mem/`, `parallel/`, `special/`, `backend.rs`, `codegen.rs`, `insn.rs` |
| `src/codegen/aarch64/` | `codegen/`, `emit/`, `special/`, `backend.rs`, `insn.rs` |
| `src/codegen/riscv64/` | `codegen/`, `emit/`, `special/`, `backend.rs`, `insn.rs` |
| `src/codegen/arm/` | `codegen/`, `emit/`, `special/`, `backend.rs`, `insn.rs` |
| `src/codegen/mips/` | `abi/`, `codegen/`, `registers/`, `baseline_mips.rs`, `mips64.rs`, `insn.rs` |
| `src/codegen/x86_16/` | `backend.rs`, `codegen.rs`, `insn.rs`, `asm.rs`, `object.rs`, `inventory.rs` |

Every backend exposes `mod.rs` + `backend.rs` implementing `shared::backend::Backend`; that
trait (plus `registry::backend_for`) is the only cross-backend contract.

### Key Design Principles:

1. **Uniform Contract, Not Uniform Tree**  
   The stable part is the `Backend` trait and `CommonImage`; directory layouts differ where
   the ISA does (e.g. `mips/registers/`, `x86_64/asm/`).

2. **Interface Completeness**  
   Interfaces in `shared/` are defined upfront; per-backend helpers are added when needed.

3. **Progressive Implementation**  
   Start with a minimal viable backend, then enhance — `x86_16` is the smallest complete example.

4. **Layered Abstraction**  
   Clear separation between:
   - Register management
   - ABI/calling convention
   - Core codegen logic
   - Concrete expression/statement emission
   - Utility functions
   - Special features (TLS, sanitizers, etc.)

---

## 🔧 Shared Infrastructure (Universal Dependencies)

### All Backends Depend on These Common Modules:

```
src/codegen/shared/
├── mod.rs                    # Shared module exports
├── backend.rs                # Backend trait + CommonImage
├── registry.rs               # AnyBackend / backend_for / has_backend
├── features.rs               # FeatureSet capability system + probe-aligned ctors
├── types.rs                  # Shared type definitions
├── elf.rs                    # ELF object assembly/generation
├── pipeline.rs               # Shared lowering pipeline entry points
├── abi.rs                    # Calling-convention model shared by backends
├── homes.rs                  # Where params/returns live (regs vs stack)
├── asm_source.rs             # AsmIsa / DegradeGranularity / line classification
├── asm_engine.rs             # Inline-asm analysis + emission engine
├── asm_constraints.rs        # Cross-ISA inline-asm constraint parsing
├── asm_operand.rs            # Operand parsing for inline asm
├── mini_asm.rs               # Non-x86 inline-assembly encoding tables
├── control_flow.rs           # Generic control-flow helpers
├── expressions.rs            # Shared expression evaluation framework
└── expression_executor.rs    # Executes shared expression nodes
```

COFF/PE 走 `src/codegen/coff.rs`（与 `shared/` 平级）。没有独立的
`instruction_encoding.rs` / `register_allocator.rs` / `optimization_passes.rs`：
编码表在后端自己的 `insn.rs`，寄存器分配在 `src/ssa/regalloc.rs` 与各后端 `codegen/` 内。

---

## 🧠 SSA 优化管线 (src/ssa/ —— 目录 + mod.rs 双层结构)

入口 `opt.rs::run_ssa_passes`: 把结构化函数 `AST → SSA → pass → AST` 转一圈再回写
`f.body`。

### 模块布局（与 codegen 侧同一套双层结构规范）

`src/ssa/mod.rs` 只有声明、再导出与「地图注释」，实现一律在子文件里；外部调用方继续走
`crate::ssa::*`（由 `mod.rs` 的 `pub use` 维持），**不需要知道内容在哪个文件**。
分层大致是 `ir → cfg → structure → build/lower → loop_exit/inline_temps → rebuild/expr_rebuild`，
但**不是严格单向**，已知两条反向边：`ir::inst_unremovable`/`inst_written_bases` 调
`rebuild::inst_has_side_effect`，`loop_exit` 调 `rebuild::{is_pass_hint_inst, is_loop_exit_pure_return}`。
它们是为了「判据只有一份」而存在的共享，**不是层次倒置**，拆模块时不得当作可断开的边。

```
src/ssa/
├── mod.rs              103 行：13 条 pub mod + 14 条 pub use 再导出 + 地图注释
│                       （不放实现；`pub use` 只列**目录外真有消费者**的名字，
│                       其余项降为 `pub(super)` + 仅 `ssa` 内部可见的再导出）
├── ir.rs               IR 数据形态与属性判据：SsaVar / Operand / InstKind / Inst /
│                       Terminator / BasicBlock / Phi / OrderedNameSet / Function /
│                       collect_uses_* / rename_*
├── cfg.rs              CFG 与支配：term_succs / collect_all_preds / compute_dominators /
│                       compute_ipdoms / is_back_edge / reverse_postorder / refresh_cfg /
│                       find_loop_body{,_multi} / ordered_block_names / dangling_refs
├── structure.rs        进 SSA **之前**的 AST 侧政策：is_structured* 准入判据 +
│                       lower_switches*（switch → if-chain）
├── build.rs            AST → SSA 唯一入口：Builder + build_from_func / build_ssa
├── lower.rs            Builder 调用的降级辅助：lower_lvalue / collect_local_decls* /
│                       insert_loop_phis / insert_label_phis
├── loop_exit.rs        多出口循环的出口归属 —— 判据(has_multi_exit_cycle) 与发射器同源
├── inline_temps.rs     合成临时值的内联窗口：plan_inlined_temps / inline_window_safe
├── rebuild.rs          SSA → AST 的**控制流**重建：rebuild_block / RebuildCtx / rebuild_bb /
│                       rebuild_cycle / emit_rebuild_inst / walk_to_join / branch_join
├── expr_rebuild.rs     SSA → AST 的**表达式**重建与类型推导：inst_to_expr{,_resolved} /
│                       operand_to_expr / infer_binop_type / store_pointee_ty / addr_of_ty
├── dump.rs             dump_function —— `DCC_SSA_IR_DUMP` / `DCC_DUMP_CPP_AST` / `DCC_PIPE_DUMP`
│                       三条通道共用的 IR 读数（只读不写，不进产物字节）
├── defassign.rs        「必定已赋值」数据流（非结构化函数的 SSA 准入判据）
├── liveness.rs         逐点活性与干涉表（regalloc / p12 的输入）
├── location.rs         SSA 值的「家」：名字 → 物理位置（寄存器/栈）表
├── passes.rs           M16 优化 pass 集合（原 src/ssa_passes.rs）
├── pipelining.rs       P16 软件流水（原 src/ssa_pipelining.rs）
├── regalloc.rs         P12 SSA 层寄存器分配（原 src/ssa_regalloc.rs）
├── tests.rs            跨切用例（构造 → 跑 pass → 重建查产物形态），不拆散
└── unary_rebuild_ty_tests.rs  一元指令重建的类型回归
```

**单一真源的落点**（改判据前先确认只有一处）：SSA 化准入与降级政策只在 `structure.rs` /
`build.rs`；出口边归属只在 `loop_exit.rs`（实测 `rebuild.rs` 共 7 个调用点：5 处 `loop_exit_owner` + 2 处 `loop_exit_plan`，均必须指向
`loop_exit.rs` 的唯一实现）；表达式类型推导只在 `expr_rebuild.rs`；诊断文案在 `dump.rs` /
`pipelining.rs::dump_plan`。

与 SSA 无关、但名字曾带 `ssa_` 前缀的一个模块已正名为 **`src/ast_gvn.rs`**（它在 AST 上
做 GVN/CSE/拷贝传播，从不碰 SSA IR；SSA 上的值编号在 `src/ssa/passes.rs::gvn`）。

**准入闸门**（三条，缺一不可）：

| 闸门 | 作用 |
|---|---|
| `is_structured(body)` | 拒 goto / label / switch / asm goto 等非结构化控制流 |
| `func_has_loop(f)` | 含 while/for/do 的函数不进 SSA —— `rebuild_cycle` 尚未正确（且该判据必须**穷举**所有可含语句的形态，包括 `Stmt::Switch` 的 case 体、`Stmt::Label`、语句表达式 `({...})`、嵌套函数体；`lower_switches_in_func` 在闸门**之后**才展开 switch，漏一个形态就等于让循环带着走进 SSA） |
| `func_has_unsafe_ssa_pattern` / volatile 全局 | static 局部、带初值的数组、引用 volatile 全局的函数 |

### 当前 pass 调度 (`run_with_opts`, 仅 -O2+ 进入)

| # | pass | 对产物的影响 | 备注 |
|---|---|---|---|
| P2 | `strength_reduction` | 有 | 乘/除 2 幂 → 移位（按 dest 宽度与符号定宽） |
| P3 | `ivop` | 有 | 归纳变量重写 |
| P10 | `tail_call_optimization` | 有 | 自递归尾调用 → Jump(entry) |
| P14 | `speculative_execution` | 有 | 分支条件的**依赖闭包**上提（不得按字典序重排） |
| P17 | `gvn` | 有 | 全局值编号：整型同形计算跳块归一（`in[BB] = ⋂ out[pred]`）；内存读与浮点运算只块内复用；phi 退化与同块合并 |
| P18 | `dead_store_elim` | 有 | 死存储消除：局部覆盖 + 单入链全局；volatile / 全局 / 被取址且逃逸的写一律保留 |
| P19 | `jump_threading` | 有 | 常量分支折叠 + 空跳板链合并 + 不可达块剔除 + **CFG 缓存与 phi 行修补** |
| P1 | `dead_inst_elim` / `dead_bb_elim` | 有 | GVN/穿线后的清理；**不得删具名变量的赋值**（重建后那个栈槽就永不写） |
| P5 | `instruction_scheduling` | 有 (-O3) | 块内 list scheduling，依赖图驱动 |
| P12b | `ubsan_ir_instrument` | 部分 | guard 已插；“重建时转 `__ubsan_handle_*`” 的说法开之前并不存在 |
| P4/P13 | `alias_analysis_*` / `alias_set` | 无 | 结果被丢弃，仍待接入 P18/P20 |
| P6/P7 | `pgo` / `auto_parallelization` | 无 | 以 `__dcc_*` hint 形式实现，重建时被丢弃（hint 本身在 AST 层由 `parallelize_block` 打标） |
| P16 | 软件流水 | 默认已接入产物 | [src/ssa/pipelining.rs](file:///root/dcc/src/ssa/pipelining.rs)：循环识别（单 latch + 直线链区域 + 常量 trip）、依赖图（带距离/延迟，含内存定序与基名塌缩序边）、RecMII/ResMII、epi-cyclic 模调度、`prologue/kernel/epilogue` 三段切分（`InstancePlan::verify` 逐元素比对绝对时间序）、单一闸门 + `rejections` 诊断。落地在 [src/ssa/passes.rs](file:///root/dcc/src/ssa/passes.rs) 的 `run_pipelining`（管线最前，`DCC_SSA_OFF=pipe` 可关）；产物级判据见 `scripts/check_pipe_structure.sh` |

**已删除的伪实现**（它们当时都报告 `changed = true` 却对机器码零影响，其中两条还会造成运行时错）：
`function_attribute_propagation`（假 hint 造成 SEGV）、`register_allocation`（全局栈槽模型下不属本层）、
`software_pipelining`（空函数体）、`loop_tiling` / `loop_interchange`（把一条指令原样复制一遍，破坏单赋值）。
AST 层的同名伪流水 `loop_opt::software_pipeline_block` 也已删除：它只往循环前插一条
`#pragma GCC pipelined` 的空 asm（后端当注释，实测 -O3 汇编 0 次出现），不产生任何流水变换。
理由逐条写在 `src/ssa/passes.rs` 对应小节。

### 本层三条硬约束

1. **CFG 只能从终结符读**：`bb.preds` / `bb.succs` 是构造期缓存，改过 terminator 即脏；
   只允许 `term_succs` / `collect_all_preds`，并在 pass 末尾 `refresh_cfg_caches`。
2. **遍历序必须确定**：所有块级循环走 `ordered_block_names` / RPO，不得用 `blocks.values()`
   （HashMap 随机序会直接泄入产物字节，破坏可复现性）。
3. **返回值必须是真事**：`-> bool` 意味着“IR 真的改了”，驱动定点迭代；只插元数据就返回
   true 会把调度器骗成无限循环。

### Pass 级开关（风险兜底）

`DCC_SSA_OFF=dse,gvn,jt,die,dbe` 可逐个关掉本轮新增的 pass，用于定位回归而不必重新编译。
默认全部开启；该开关只用于诊断，**不得作为错漏的长期规避手段**。

## 📋 Implementation Phases with Design-First Approach

### Phase 1: Foundation (Weeks 1-2) - ✅ Done

**Focus: Shared infrastructure only**
- ✅ Create `shared/` module structure
- ✅ Define unified `Backend` trait
- ✅ Implement registry system
- ✅ Add feature capability system

**Deliverable:** Working shared layer that ANY backend can implement

---

### Phase 2: Backend Skeletons - ✅ Done (actual shape differs from the sketch below)

**Focus: a compilable backend per ISA**
- ✅ Every `Arch` except `RiscV32` has `mod.rs` + `backend.rs` implementing `Backend`
- ✅ All backends are wired through `registry::backend_for`
- ✅ `registry_backend_list_is_consistent` pins the list against `Arch::has_backend()`

**Note:** layouts are per-ISA, not the uniform skeleton this section originally sketched.
`arm/` shows the typical split:

```rust
// src/codegen/arm/mod.rs
mod backend;            // Backend trait implementation / entry wiring
mod codegen;            // state struct, compile pipeline, function generation
mod emit;               // emit/block.rs + emit/expression.rs
mod elf_attributes;     // .ARM.attributes + EF_ARM_EABI_VER5 e_flags
mod special;            // special/inline_asm.rs
```

---

### Phase 3: Progressive Enhancement - ✅ Done (ongoing by capability)

**Focus: Fill in implementations gradually**

#### Subphase 3a: Priority Backends
- x86_64 → complete ✅
- AArch64 → complete ✅
- RISC-V 64 → complete ✅
- MIPS/MIPS64 → complete ✅
- ARM/Thumb → complete ✅ (`Tier-2`)
- x86-16 (`code16`) → complete ✅

#### Subphase 3b: Per-backend gaps are now tracked by capability
Rather than week-by-week milestones, remaining gaps are recorded as measurable rows in
[`backend_feature_matrix.md`](backend_feature_matrix.md) (probe-backed) and
[`missing_features.md`](missing_features.md). Cross backends still lack `CoreCall`
cross-TU symbols, TLS, `-flto` bitcode and sanitizers (see `README.md`).

---

### Phase 4: Refactoring & Duplication Elimination (Weeks 9-10)

**Focus: Apply data-driven refactoring across ALL backends**
- Identify common patterns
- Extract shared logic to `shared/` modules
- Replace hard-coded logic with data-driven configurations
- Achieve 60%+ code reduction target

---

### Phase 5: Optimization & Polish (Weeks 11-12)

**Focus: Performance tuning and final polish**
- Profile all backends
- Optimize hot paths
- Enhance error messages
- Document best practices

---

## 💡 Design Philosophy Highlights

### 1. Complete Blueprint First

**Before any implementation:**
- All module boundaries defined
- All interfaces specified
- All public APIs documented
- Directory structure created for EVERY backend

**After specification:**
- Some backends may have minimal implementations
- Some may have partial implementations
- Some may be fully implemented
- But **ALL have complete design**

### 2. Consistent Interface Contract

Every backend implements the SAME `Backend` trait:
```rust
pub trait Backend {
    fn arch(&self) -> Arch;
    fn features(&self) -> FeatureSet;
    fn compile(&mut self, input: &CompileInput<'_>) -> Result<CommonImage, Vec<Diagnostic>>;
    fn render_asm(&mut self, input: &CompileInput<'_>) -> Result<Vec<u8>, Vec<Diagnostic>>;
    fn build_object(&mut self) -> Result<Vec<u8>, Vec<Diagnostic>>;
}
```

This contract exists **regardless of implementation quality**.

### 3. Progression Path

```
┌─────────────────────────────────────────┐
│ Stage 1: Design Complete                │
│ All modules exist as empty/fill-in shells │
└─────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────┐
│ Stage 2: Minimal Viable Implementation  │
│ Functional but basic per-module         │
└─────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────┐
│ Stage 3: Enhanced Implementation        │
│ Full feature set, optimized             │
└─────────────────────────────────────────┘
                    ↓
┌─────────────────────────────────────────┐
│ Stage 4: Refactored & Optimized         │
│ Data-driven, deduplicated, polished     │
└─────────────────────────────────────────┘
```

---

## 🎯 Success Metrics

| Metric | Target | Where it is measured today |
|--------|--------|---------------------------|
| Design completeness | 100% | this file + `adding_new_isa.md` |
| Backend coverage of `Arch::ALL` | 6/7 (`RiscV32` excluded) | `Arch::has_backend()` + `registry_backend_list_is_consistent` |
| Capability claims backed by probes | 100% | `scripts/probe_backend_features.sh` → `backend_feature_matrix.md` |
| New-ISA integration time | < 2 weeks | unmeasured; `x86_16` is the smallest reference |
| No silent failure | 1.0 | `tests/`, `scripts/check_asm_text_parity.sh` |

---

## 📝 Documentation Strategy

There is **no** per-backend `ARCHITECTURE.md` / `MODULES.md` / `ABI.md` /
`REGISTER_SET.md` / `INSTRUCTION_TABLES.md` in this repo, and adding them is not planned
(the earlier blueprint required them; the tree never grew them). Authoritative sources:

| Question | Authoritative document |
|---|---|
| What a backend can actually do | `docs/backend_feature_matrix.md` (+ probes) |
| How to add a backend | `docs/adding_new_isa.md` |
| What is missing and why | `docs/missing_features.md` |
| Architecture / shared layer | this file |
| Per-ISA design detail | backend `mod.rs` header comments, `docs/*-plan.md` |

---

### 退役计划文档的引用归口

本仓早期的「修复过程记录」类文档已分批删除（`git log --diff-filter=D` 可逐个确认：
`docs/wp_ifunc_real_fix.md` 出自 `9542fa59`，其余出自 `6e051b07` / `f0f184a2` 的合并提交）。
代码与夹具注释里仍按 `§x.y` 编号引用它们，这些编号
**继续有效**（它们是历史取证编号，不是待打开的链接），现存引用如下：

| 已退役文档 | 仍引用它的位置 | 现在的权威 |
|---|---|---|
| `docs/ssa-pass-upgrade-plan.md` | `tests/fixtures/c/subobject_addr.c`、`c/decl_param_decay.c`、`opt/ssa_pipe_{chain,nested,rotation}.c`、`opt/ssa_regalloc_locals.c`、`tests/fixtures/c_xfail/README.md` 的 `§` 编号 | `docs/p12-physreg-spill-design.md`（其文档头已声明同一件事）+ 代码注释 |
| `docs/backend_refactor_plan.md` | `src/codegen/shared/mini_asm.rs`（`§3.1`「行为 diff = 失败」） | 该处注释自身的判据，仍由 `make rex-hygiene` 守 |
| `docs/longdouble_80bit_migration.md` | `tests/fixtures/c/va_arg_mix/ld80_namedparam_callee.c`、`tests/fixtures/c_xfail/README.md` | 结论已被 x87 80-bit 的 gcc 实测推翻，以夹具内实测读数为准 |
| `docs/wp_ifunc_real_fix.md` | 无（2026-12-02 已把 `src/semantics.rs` 里 4 处「取数过程记在…」改指右列权威；本行原先登记的 `tests/integration/c_attr_builtin.rs`、`c_link_debug.rs`、`attr_target_clones_selected.c`、`src/codegen/x86_64/ifunc.rs` 实测并无该路径引用） | `docs/missing_features.md` 的 IFUNC 行（该行自陈「历史与实测边界本行为准」） |
| `docs/cpp_test_naming_unification_plan.md` | `tests/fixtures/README.md` | 本文与 `docs/test_coverage.md` 索引 |
| `docs/gcc_build_guide.md` | 无（2026-12-02 已把 `src/cpp/{mod,sema}.rs`、`src/cpp/stdlib/headers/{cstring,expected}`、`scripts/build_gcc_with_dcc.sh` 改指右列权威） | `docs/dcc_build_gcc_verify_report.md`（GCC 15.3 构建验证）+ `docs/cpp_native_gcc_ledger_local.md` |
| `docs/gcc_build_progress.md` | 无（2026-12-02 已把台账、`src/cpp/{sema,lower_ir}.rs`、`src/books/cpp_lower_ir.rs`、3 个夹具注释改指右列权威） | `docs/cpp_native_gcc_ledger_local.md`（同一套 `D###` 编号）+ `docs/dcc_build_gcc_verify_report.md` |
| `docs/cpp_native_gcc_convergence_plan.md` | 无（2026-12-02 已把 `src/driver.rs`、`src/cpp/legacy/mod.rs`、`scripts/cpp_native_feature_gap_report.sh` 改指右列权威） | `docs/cpp_native_gcc_ledger_local.md` 的 `D1` + 代码注释 |

新增注释**不得**再指向这些文件；要引结论就引上表「现在的权威」那一列。

## 🚀 Migration Strategy

### Step-by-Step Process:

1. **Define Design** ← Start here!
   - Specify all modules
   - Define all interfaces
   - Document all behaviors
   - Create templates

2. **Create Skeletons**
   - Empty directories
   - Stub implementations
   - Compile-only code

3. **Implement Layer by Layer**
   - Registers first
   - Then ABI
   - Then core codegen
   - Then emitters
   - Finally helpers/special

4. **Enhance Gradually**
   - From stubs to functional
   - From functional to complete
   - From complete to optimized

---

## 🎓 Lessons from Design-First Approach

### What Works Well:
- ✅ Clear expectations from day one
- ✅ Parallel development possible
- ✅ No surprises during implementation
- ✅ Easy to identify gaps
- ✅ Consistent quality across ISAs

### Challenges:
- ⚠️ Requires upfront thinking
- ⚠️ More initial documentation effort
- ⚠️ Need discipline to follow design
- ⚠️ May require rethinking designs

### Best Practices:
- Use RFC process for major design changes
- Keep design documents versioned
- Automate consistency validation
- Regular design reviews

---

## 📌 Key Takeaway

> **"The architecture design exists independently of implementation progress."**

Whether a backend is:
- Production-ready (x86_64, AArch64)
- Nearly complete (RISC-V, MIPS)
- Still developing (ARM)

**They all share the same complete design blueprint.** The difference is purely in implementation maturity, not architectural vision.

This ensures:
- Future backends can be added easily
- Current backends evolve consistently
- No technical debt from compromises
- Long-term maintainability guaranteed

---

*Document Version: 3.0 (Design-First Approach)*
*Last Updated: 2024-09-23*
*Status: Active Development - Following Design-First Philosophy*
