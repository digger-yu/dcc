# dcc 架构

本文记 dcc 的分层结构，以及每条判据落在哪个文件。

| 问题 | 权威 |
|---|---|
| 某后端现在能做什么 | [`backend_feature_matrix.md`](../reference/backend_feature_matrix.md)（探针支撑） |
| 新增后端要改哪些点 | [`adding_new_isa.md`](adding_new_isa.md) |
| 缺什么、为什么缺 | [`missing_features.md`](../reference/missing_features.md) |
| 性能读数、开关 A/B、优化档位、复杂度坍塌 | [`arch-perf-refactor-plan.md`](../design/arch-perf-refactor-plan.md) §10 |
| 分层与共享契约 | 本文 |

后端清单、目录布局、共享层模块为 2026-12-02 快照；其余以代码为准，性能读数见
[`arch-perf-refactor-plan.md`](../design/arch-perf-refactor-plan.md) §10。

## 1. 分层

七个后端同层，彼此不依赖，只向下依赖 `src/codegen/shared/`。

```
                ┌───────────────────────────────────────────────────────────────────┐
                │                    Unified Architecture Pattern                   │
                │                 (Applies to ALL Backends Equally)                 │
                │          each box = one Backend impl in shared::registry          │
                └─────────────────────────────────┬─────────────────────────────────┘
                                                  │
                                                  │
       ┌────────────────┬────────────────┬────────┴───────┬────────────────┬────────────────┬────────────────┐
       │                │                │                │                │                │                │
┌──────┴──────┐  ┌──────┴──────┐  ┌──────┴──────┐  ┌──────┴──────┐  ┌──────┴──────┐  ┌──────┴──────┐  ┌──────┴──────┐
│    x86-64   │  │    x86-16   │  │   AArch64   │  │  RISC-V 64  │  │    MIPS32   │  │    MIPS64   │  │  ARM/Thumb  │
│    Tier-1   │  │  .code16gcc │  │    Tier-1   │  │    Tier-1   │  │    Tier-1   │  │    Tier-1   │  │    Tier-2   │
└──────┬──────┘  └──────┬──────┘  └──────┬──────┘  └──────┬──────┘  └──────┬──────┘  └──────┬──────┘  └──────┬──────┘
       │                │                │                │                │                │                │
       │                │                │                │                │                │                │
       └────────────────┴────────────────┴────────┬───────┴────────────────┴────────────────┴────────────────┘
                                                  │
                                                  │
                            ┌─────────────────────┬─────────────────────┐
                            │                SHARED LAYER               │
                            │             codegen::shared/*             │
                            │          ────────────────────────         │
                            │         • Backend Trait Definition        │
                            │             • Registry System             │
                            │          • Feature Set Management         │
                            │             • ELF Object Generation       │
                            │           • Cross-ISA Utilities           │
                            └───────────────────────────────────────────┘
```

唯一的跨后端契约是 `shared::backend::Backend`（`arch` / `features` / `compile` /
`render_asm` / `build_object` 五个方法）与 `shared::registry::backend_for`。
`registry::has_backend` 委托给 `Arch::has_backend`，不维护第二份清单。

## 2. 后端清单

取自 `src/session/cli/` 与 `src/codegen/shared/registry.rs`。

| 后端 | `Arch` | 状态 |
|---|---|---|
| x86-64 | `X86_64` | 主力后端，Tier-1；`-S` 走自研完整汇编器 |
| AArch64 | `AArch64` | Tier-1；NEON + SVE |
| RISC-V 64 | `RiscV64` | Tier-1；C/D/V/Zicsr |
| MIPS32 | `Mips` | Tier-1 |
| MIPS64 | `Mips64` | Tier-1；ELF64 symtab 有已知缺陷 |
| ARM / Thumb | `Arm` | Tier-2 |
| x86-16 | 无独立变体 | `Target.code16` 在 `X86_64` 下分派，见 `x86-16-backend-plan.md` |
| RISC-V 32 | `RiscV32` | 仅解析 triple；`backend_for` 返回 `None`，emit 报 `E0399` |

## 3. 后端目录

布局随 ISA 而异——稳定的是 trait，不是树形结构。

| 目录 | 主要子模块 |
|---|---|
| `src/codegen/x86_64/` | `abi/` `asm/` `elf/` `emit/` `mem/` `parallel/` `special/` `backend.rs` `codegen.rs` `insn.rs` |
| `src/codegen/aarch64/` | `codegen/` `emit/` `special/` `backend.rs` `insn.rs` |
| `src/codegen/riscv64/` | `codegen/` `emit/` `special/` `backend.rs` `insn.rs` `elf_attributes.rs` |
| `src/codegen/arm/` | `codegen/` `emit/` `special/` `backend.rs` `insn.rs` `elf_attributes.rs` |
| `src/codegen/mips/` | `abi/` `codegen/` `registers/` `baseline_mips.rs` `mips64.rs` `insn.rs` |
| `src/codegen/x86_16/` | `backend.rs` `codegen.rs` `insn.rs` `asm.rs` `object.rs` `inventory.rs` |

## 4. 共享层

`src/codegen/shared/`：

| 模块 | 职责 |
|---|---|
| `backend.rs` `registry.rs` | `Backend` trait 与 `CommonImage`；`AnyBackend` / `backend_for` |
| `features.rs` `types.rs` `pipeline.rs` | `FeatureSet` 与探针口径；共享类型；公共 lowering 入口 |
| `elf.rs` | ELF 目标文件装配 |
| `abi.rs` `homes.rs` | 调用约定；参数与返回值落寄存器还是栈（`home_support`） |
| `asm_source.rs` `asm_engine.rs` | 汇编语法标识与降级粒度；内联汇编分析与发射 |
| `asm_constraints.rs` `asm_operand.rs` `mini_asm.rs` | 约束解析、操作数解析、非 x86 编码表 |
| `control_flow.rs` `expressions.rs` `expression_executor.rs` | 通用控制流与共享表达式求值 |

COFF/PE 在平级的 `src/codegen/coff.rs`。没有 `instruction_encoding.rs` /
`register_allocator.rs` / `optimization_passes.rs` 这类"全集"文件：编码表在各后端
`insn.rs`，寄存器分配在 `src/ssa/regalloc.rs` 与各后端 `codegen/` 内。

`home_support` 只有 `X86_64` 返回 `StackAndRegister`，其余全为 `StackOnly`。

## 5. SSA 管线

入口 `opt.rs::run_ssa_passes`：结构化 AST → SSA → pass → AST，回写 `f.body`。
`src/ssa/mod.rs` 只放声明、再导出和地图注释，外部调用仍走 `crate::ssa::*`。

### 5.1 文件职责

| 文件 | 职责 |
|---|---|
| `ir.rs` `cfg.rs` | IR 数据形态与属性判据；前驱、支配树、回边、循环体、RPO |
| `structure.rs` `build.rs` `lower.rs` | 准入判据 + switch → if 链；AST → SSA 唯一入口；降级辅助 |
| `loop_exit.rs` `inline_temps.rs` | 多出口循环的归属；合成临时值的内联窗口 |
| `rebuild.rs` `expr_rebuild.rs` | 控制流重建；表达式重建与类型推导 |
| `defassign.rs` `liveness.rs` `location.rs` | 必定已赋值；活性与干涉表；名字 → 物理位置 |
| `passes.rs` `pipelining.rs` `regalloc.rs` `dump.rs` | pass 集合；P16；P12；三条只读 dump 通道 |

单一真源：准入与降级政策只在 `structure.rs` / `build.rs`；出口边归属只在 `loop_exit.rs`
（`rebuild.rs` 有 7 个调用点）；表达式类型推导只在 `expr_rebuild.rs`。
`src/optimize/ast_gvn.rs` 名字曾带 `ssa_` 前缀，但它在 AST 上做 GVN/CSE，从不碰 SSA IR。

已知两条反向边：`ir::inst_unremovable` / `inst_written_bases` 调
`rebuild::inst_has_side_effect`，`loop_exit` 调 `rebuild::{is_pass_hint_inst,
is_loop_exit_pure_return}`。这是"判据只有一份"的共享，不是层次倒置，拆模块时不得当作
可断开的边。

### 5.2 准入

三条闸门缺一不可，全部在 `structure.rs`：

| 闸门 | 拒绝什么 |
|---|---|
| `is_structured(body)` | goto / label / switch / asm goto 等非结构化控制流 |
| `func_has_loop(f)` | 含 while/for/do 的函数（`rebuild_cycle` 尚未正确） |
| `func_has_unsafe_ssa_pattern` / volatile | static 局部、带初值数组、引用 volatile 全局的函数 |

`func_has_loop` 必须穷举所有可含语句的形态，包括 `Stmt::Switch` 的 case 体、`Stmt::Label`、
语句表达式 `({...})` 和嵌套函数体——`lower_switches_in_func` 在闸门之后才展开 switch，
漏一个形态就等于让循环带着走进 SSA。

规模预算同样先于 switch 展开判定（`ssa-shape-budget`）。超限的函数保持 AST 原形，产物仍然
正确：`MAX_SSA_STATEMENTS = 8192`、`MAX_IFCHAIN_ARMS = 1024`、`MAX_SSA_BLOCKS = 2048`。
阈值来源与病理形状见
[`arch-perf-refactor-plan.md`](../design/arch-perf-refactor-plan.md) §10.3。

### 5.3 pass 调度

`run_with_opts`，仅 `-O2+` 进入。下表按**实际执行顺序**排列（`src/ssa/passes.rs::run_with_opts_inner`）：

| 执行序 | pass | 产物 | 备注 |
|---|---|---|---|
| 0 | P16 `pipelining` | 有 | 必须最先：后续 pass 会改掉循环形状；`DCC_SSA_OFF=pipe` 可关 |
| 1 | P2 `strength_reduction` | 有 | 乘/除 2 幂 → 移位 |
| 2 | P3 `ivop` | 有 | 归纳变量重写 |
| 3 | P10 `tail_call_optimization` | 有 | 自递归尾调用 → `Jump(entry)` |
| 4 | P14 `speculative_execution` | 有 | 分支条件依赖闭包上提，不按字典序重排 |
| 5 | P18 `dead_store_elim` | 有 | volatile / 全局 / 取址逃逸的写一律保留 |
| 6 | P15 `sccp` | 有 | 稀疏条件常量传播，先把可折的常量折到位 |
| 7 | P15a `member_store_forward` | 有 | 跨块结构体标量字段的拷贝传播；必须在 VRP 之前 |
| 8 | P15b `vrp` | 有 | 区间事实沿边传播，只改 Branch 条件操作数 |
| 9 | P17 `gvn` | 有 | 整型同形计算跳块归一；内存读与浮点仅块内复用 |
| 10 | P19 `jump_threading` | 有 | 常量分支折叠、空跳板合并、不可达块剔除 |
| 11 | P1 `dead_inst_elim` / `dead_bb_elim` | 有 | 不删具名变量的赋值 |
| 12 | P5 `instruction_scheduling` | `-O3` | 块内 list scheduling |
| 13 | P12b `ubsan_ir_instrument` | `-O3` 部分 | guard 已插，重建未转 `__ubsan_handle_*` |

已删 pass（P4/P13 别名、P6/P7 pgo 与自动并行化、P8/P9 分块与交换、P11 属性传播、P12 寄存器分配）不在管线里，名单与删除理由见 `src/ssa/passes.rs` 头部注释。

### 5.4 硬约束

1. **CFG 只能从终结符读。** `bb.preds` / `bb.succs` 是构造期缓存，改过 terminator 即脏；
   只许走 `term_succs` / `collect_all_preds`，并在 pass 末尾 `refresh_cfg_caches`。
2. **遍历序必须确定。** 块级循环走 `ordered_block_names` / RPO，不得用 `blocks.values()`
   ——HashMap 随机序会直接泄入产物字节。
3. **返回值必须是真事。** `-> bool` 表示 IR 真的改了，驱动定点迭代；只插元数据就返回
   `true` 会把调度器骗成无限循环。

诊断开关 `DCC_SSA_OFF=dse,gvn,jt,die,dbe` 逐个关 pass，只用于定位回归，不作长期规避。

## 6. 寄存器分配与指令选择

一个值放哪里由三个地方决定，三层共用同一批物理寄存器：

| 层 | 位置 | 粒度 |
|---|---|---|
| 变量家 | `src/ssa/regalloc.rs` | 用户变量基名（`VarInfo`）：进 `rbx/r12/r14/r15` 还是 spill 槽 |
| 表达式暂存 | `emit/expr/dispatch.rs` | 二元式左右操作数：暂存号（含 `r8/r9`）或 `[r13+temp_slot]` |
| 块内事实 | `codegen/x86_64/blockopt.rs` | 单条指令：地址 / 常量能否直接复用 |

四组开关（`DCC_LEA_MUL` / `DCC_ALU_IDENT` / `DCC_LOOP_HOME` / `DCC_LEAF_HOME`）、
微基准与热点函数读数、以及"默认关"的决定，见
[`arch-perf-refactor-plan.md`](../design/arch-perf-refactor-plan.md) §10.1。

## 7. 门禁

```bash
make test            # Tier 0
make test-all        # + smoke
make opt-eq          # 档位行为等价
make bootstrap       # dcc0 -> dcc1 -> dcc2 逐字节
make rex-hygiene     # x86_64 REX 卫生
make golden-cross    # arm/mips 字节基线
```

门禁只认红/绿，不加 `|| true`，不调高基线换绿。
