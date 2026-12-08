# dcc 架构

本文记 dcc 的分层结构，以及每条判据落在哪个文件。

| 问题 | 权威 |
|---|---|
| 某后端现在能做什么 | [`backend_feature_matrix.md`](backend_feature_matrix.md)（探针支撑） |
| 新增后端要改哪些点 | [`adding_new_isa.md`](adding_new_isa.md) |
| 缺什么、为什么缺 | [`missing_features.md`](missing_features.md) |
| 分层与共享契约 | 本文 |

后端清单、目录布局、共享层模块为 2026-12-02 快照；读数表各自标注测量日期，其余以代码为准。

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

取自 `src/cli.rs` 与 `src/codegen/shared/registry.rs`。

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

`home_support` 只有 `X86_64` 返回 `StackAndRegister`，其余全为 `StackOnly`。这条差异是
7.2 那个 `E1130` 缺陷的来源。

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
`src/ast_gvn.rs` 名字曾带 `ssa_` 前缀，但它在 AST 上做 GVN/CSE，从不碰 SSA IR。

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
阈值取自实测分布（`DCC_SSA_SHAPE=1`）：gcc-torture 7225 个函数语句数 p99.9 = 2085；
`sqlite3.c` 最大 4084（`sqlite3VdbeExec`）、最大 switch 臂数 349（`yy_reduce`）；
病理形状如 `limits-caselabels.c` 的 100002 语句 / 100000 臂。

### 5.3 pass 调度

`run_with_opts`，仅 `-O2+` 进入：

| # | pass | 产物 | 备注 |
|---|---|---|---|
| P2 | `strength_reduction` | 有 | 乘/除 2 幂 → 移位 |
| P3 | `ivop` | 有 | 归纳变量重写 |
| P10 | `tail_call_optimization` | 有 | 自递归尾调用 → `Jump(entry)` |
| P14 | `speculative_execution` | 有 | 分支条件依赖闭包上提，不按字典序重排 |
| P17 | `gvn` | 有 | 整型同形计算跳块归一；内存读与浮点仅块内复用 |
| P18 | `dead_store_elim` | 有 | volatile / 全局 / 取址逃逸的写一律保留 |
| P19 | `jump_threading` | 有 | 常量分支折叠、空跳板合并、不可达块剔除 |
| P1 | `dead_inst_elim` / `dead_bb_elim` | 有 | 不删具名变量的赋值 |
| P5 | `instruction_scheduling` | `-O3` | 块内 list scheduling |
| P12b | `ubsan_ir_instrument` | 部分 | guard 已插，重建未转 `__ubsan_handle_*` |
| P16 | `pipelining` | 有 | 管线最前，`DCC_SSA_OFF=pipe` 可关 |
| P4/P13 | `alias_analysis_*` / `alias_set` | 无 | 结果被丢弃，待接入 P18 |
| P6/P7 | `pgo` / `auto_parallelization` | 无 | `__dcc_*` hint，重建时丢弃 |

### 5.4 硬约束

1. **CFG 只能从终结符读。** `bb.preds` / `bb.succs` 是构造期缓存，改过 terminator 即脏；
   只许走 `term_succs` / `collect_all_preds`，并在 pass 末尾 `refresh_cfg_caches`。
2. **遍历序必须确定。** 块级循环走 `ordered_block_names` / RPO，不得用 `blocks.values()`
   ——HashMap 随机序会直接泄入产物字节。
3. **返回值必须是真事。** `-> bool` 表示 IR 真的改了，驱动定点迭代；只插元数据就返回
   `true` 会把调度器骗成无限循环。

诊断开关 `DCC_SSA_OFF=dse,gvn,jt,die,dbe` 逐个关 pass，只用于定位回归，不作长期规避。

### 5.5 已删除的伪实现

`function_attribute_propagation`、`register_allocation`、`software_pipelining`、
`loop_tiling`、`loop_interchange`，以及 AST 层只插空 asm 的
`loop_opt::software_pipeline_block`。它们曾报告 `changed = true` 却不影响机器码，其中两条
还会造成运行时错。理由逐条写在 `src/ssa/passes.rs`。

## 6. 寄存器分配与指令选择

2026-12 测量。只记能复跑的读数与判据所在。

### 6.1 三层

一个值放哪里由三个地方决定，三层共用同一批物理寄存器：

| 层 | 位置 | 粒度 |
|---|---|---|
| 变量家 | `src/ssa/regalloc.rs` | 用户变量基名（`VarInfo`）：进 `rbx/r12/r14/r15` 还是 spill 槽 |
| 表达式暂存 | `emit/expr/dispatch.rs` | 二元式左右操作数：暂存号（含 `r8/r9`）或 `[r13+temp_slot]` |
| 块内事实 | `codegen/x86_64/blockopt.rs` | 单条指令：地址 / 常量能否直接复用 |

### 6.2 开关

四个默认全关，逐个 A/B：

| 开关 | 落点 | 作用 |
|---|---|---|
| `DCC_LEA_MUL` | `emit_mul_const` | 乘常数三档：`2^k`→`shl`、`3/5/9`→`lea`、其余→`imul $imm` |
| `DCC_ALU_IDENT` | 同上 | `x+0` / `x-0` 不发 ALU |
| `DCC_LOOP_HOME` | `regalloc.rs::loop_weighted_accesses` | 候选按 `1 << min(depth,3)` 加权 |
| `DCC_LEAF_HOME` | `regalloc.rs::plan_pool` | 只有无调用函数把 `r8/r9` 纳入候选 |

`DCC_EXT_POOL=r8,r9` 是独立开关，理由与实测表在 `regalloc.rs::ext_pool_selection` 上方。

### 6.3 读数

微基准 `tests/bench/regpressure/p{k}.c`，循环体取最大回边区间，`-O2` 下 objdump 计数：

| k | gcc | dcc 默认 | dcc + `LEA_MUL`/`ALU_IDENT` |
|---|---|---|---|
| 4 | 11 条 / 访存 0 | 35 / 3 | 35 / 3 |
| 8 | 19 / 0 | 59 / 15 | 49 / 15 |
| 12 | 27 / 0 | 83 / 28 | 69 / 27 |

热点函数（指令数 / 帧访存）：

| 函数 | gcc | dcc 默认 | dcc 全开 |
|---|---|---|---|
| `move`（图灵机 bb5） | 48 / 12 | 145 / 37 | 145 / 37 |
| `search_card` | 11 / 2 | 41 / 14 | 41 / 14 |
| `sqlite3VdbeExec` | 9750 / 1677 | 14352 / 3053 | 14332 / 3053 |

墙钟（绑核 2）：图灵机 bb5 2717.5 → 2651.5 ms（−2.7%）；SQLite V2 494.3 → 491.5 ms
（噪声内）。同轮 `gcc -O2` 为 870.5 / 218.3 ms，3.11x / 2.26x 的结论未被动摇。

### 6.4 结论

- **指令选择**（`LEA_MUL` / `ALU_IDENT`）只在微基准上有效（p8 循环体 −17%）：图灵机那两个
  热点函数里没有乘常数，`add $0` 只出现在增量语句上。
- **`LOOP_HOME`** 单独用几乎无效。池只有四个号时最热的四个变量本来就拿得到号，卡住的是
  **池容量**而非排序。
- **`LEAF_HOME`** 是唯一能加号的路（p8 访存 15 → 12、p12 28 → 24），但 `move` /
  `search_card` 只有 2–3 个候选（`DCC_REGALLOC_DUMP=1` 可见），池扩不扩都轮不到它们，
  所以墙钟仅 −2.7%。
- **帧槽**没有明显浪费。`move` 的 18 个槽里 11 个只被碰一次，那是"写一次就不读"的死存储
  与临时槽，合并只减帧大小、不减指令。

**决定：四个开关保持默认关。** 读数不支持翻默认，而翻默认会让所有用户产物变字节。

### 6.5 表达式层

已修常量位移，形态锁在 `tests/disasm_snapshots_x86_64/const_disp_load/`：

| 阶段 | `a[3]` 的发射 | 指令数 |
|---|---|---|
| 修前 | `mov %rbx,%rax; add $0xc,%rax; movslq (%rax),%rax` | 3 |
| `DCC_CONST_DISP_LOAD=1` | `mov %rbx,%rax; movslq 0xc(%rax),%rax` | 2 |

构造点 `mem/access.rs::emit_address_descriptor` 在 `ByteOffset::Constant` 上不再发 `add`，
`materialize_address::LoadScalar` 改用 `emit_load_mem_typed_disp`。这里踩过一个真回归：
disp 版 load 漏了 `__int128` 的"先高后低"分支，`-O2` 返回 3（应为 0）；补上 size=16 的
双次 `mov_rm_mem` 后转绿。disp 上限也收到 `i32::MAX - 8`，给高半字的 `disp+8` 留空间。

`scripts/temp_access_buckets.sh` 把 `[r13+off]` 按偏移分桶：`move` 的 37 次帧访存是变量区
33 / 表达式深度槽 0 / 其它帧带 4，那 33 次落在 `_tcast_3`、`_tbin_4`、`_tcall_8` 这些编译器
临时变量上，所以"合并表达式临时槽"这条路找错了对象。`DCC_DEFASSIGN_HOME` 只收"所有出现
都在同一个块、第一次出现是定义"的局部，`move` 的两个 `temp` 分处不同块仍不进家——要收它
得把判据从"基名单块"改成"每个 SSA 版本各自单块"。

**决定：`DCC_CONST_DISP_LOAD` 等新开关同样默认关。** 单开对墙钟是噪声（−0.2%）。

复跑：

```bash
bash scripts/reg_quality_metrics.sh --cc dcc --opt -O2 --src tests/bench/regpressure/p8.c --fn run
DCC_LEA_MUL=1 DCC_ALU_IDENT=1 DCC_LOOP_HOME=1 DCC_LEAF_HOME=1 \
    bash scripts/reg_quality_metrics.sh --cc dcc --opt -O2 --src tests/bench/regpressure/p8.c --fn run
```

## 7. 优化档位

按 GCC `Optimize-Options` 对齐。判据三条：同档重复编译字节一致、四档与 gcc 对拍、绑核
配对计时。

### 7.1 变更与决定

peephole 与 blockopt 随档位派生：`O0→0`、`O1→1`、`O2→3`、`O3→3`（`peep_level_for` /
`level_for_opt`），每档一个 `OnceLock`，四档可同进程并行编译而不串味；
`DCC_PEEP` / `DCC_BLOCKOPT` 显式覆盖仍优先。

| 变更 | 读数 | 决定 |
|---|---|---|
| peephole / blockopt 随档位派生 | O2/O3 字节不变；O0 不再做帧槽往返删除，`g10_*.sha256` 基线重录 | 采用 |
| 便宜局部 pass 下沉到 O1 | 暴露并修掉 `prune_dead_locals` 的 `typedef` VLA 缺陷；`make opt-eq` 无新增 | 采用 |
| caller-saves 延伸池 O2/O3 默认开 | 开池/关池 median 1.0091，95% CI [1.0021, 1.0354]，慢约 0.9% | 回退，默认关 |
| O3 单轮 peel | 含 `if (i==0)` 的循环 +68.7% | 默认关，`DCC_LOOP_PEEL=1` 显式开 |
| 向量化成本模型 | `vectorize_block` 只做形态匹配，无 profitability 模型 | 不动，见 7.3 |

下沉到 O1 的是 `fold_nonnull_aggregate_conditions`、`prune_dead_stores`、
`prune_dead_locals`，`loop_opt` 只做 LICM 的门槛从 `level < 2` 降到 `level < 1`。O2 起
保留 `ipa_modref`、`ast_gvn`、`fold_aggregate_values_after_loops`、跨变量/跨函数 DCE 与
整条 SSA 往返。

peel 的 +68.7% 不是实现错，而是副作用：guard 插在 for 之前，归纳变量不再定义在 entry
block，`regalloc` 把它从 `%r12` 赶到栈（`skip i: not-defined-in-entry-block`）。按"退化即
回滚"默认关。

`prune_dead_locals` 的缺陷：它看不见 `typedef` 里的 VLA 维度名，
`typedef struct { char val[size]; } block;` 的 `size` 被当成零引用删掉，而嵌套函数仍要按它
算帧尺寸，报 `E1134: frame slot for 'size' was never planned`。gcc-torture
`compile/20010605-1.c` 在 `-O2/-O3` 本来就失败，旧 torture 只跑 `-O0` 所以从没量到；
修法是让 `collect_vla_dim_names_items` 也收 `Decl::Typedef` 与结构体字段类型。

### 7.2 跨后端缺陷

`-O2` 才有，均已修：

- **寄存器家跑到只有栈的后端。** `ssa_regalloc` 对所有目标都跑，而 `home_support` 只有
  x86_64 是 `StackAndRegister`，于是 `--target aarch64 -O2` 对任何拿到家的函数报
  `E1130`（mips / aarch64 / arm / riscv 全部复现）。修法是 `optimize_with_full_target`
  新增 `register_homes` 形参，为 false 时整条分配不跑。
- **`#pragma omp simd` 是未知助记符。** `parallelize_block` 插的
  `asm volatile("#pragma omp simd")` 只有 x86_64 汇编器当注释丢掉，其余报 `E0311`。
  不能直接删——实测删掉后 `ssa_pipe_reduction` 在 `-O3` 立刻错值，那条 volatile 一直掩着
  一个 SSA 误编译。改为按目标能力插，x86_64 产物逐字节不变。

### 7.3 向量化边界

`try_vectorize_for` / `try_vectorize_vnni` 都要求 `parse_counted_for(..., 4)`（常量上界
≤4）、body 单条赋值、`Type::Vector(elem, n)` 的 `count == n`；VNNI 侧 `lanes = vec_bits/16`
（AVX2 = 16、AVX-512 = 32）与"常量 n ≤ 4"在语义上并不自洽。这是模式标记而不是成本模型。
按仓内纪律（无依赖分析不得重排/替换），本轮不动它。

### 7.4 四档门禁读数

2026-12-08：gcc-torture `compile`（`LEVELS=0 1 2 3`）四档均 **2016/0**；
`cargo test --release` 6125 passed / 0 failed / 6 ignored；`make bootstrap` 8/0；
`make opt-eq` 既有 5 条；`make rex-hygiene` 既有 2 条；`make golden-cross` 6/0。

快速档图灵机 bb5 运行时中位数：dcc O0/O1/O2/O3 = 536/531/545/521 ms，同轮 gcc O1/O2/O3
在 261–287 ms（gcc-O0 为 690 ms）。编译期中位数 dcc 88/107/181/194 ms 对 gcc
26/49/70/75 ms——O1 只比 O0 贵 20%，O2 因整条 SSA 往返翻倍。四档产物 md5 互不相同。

本机沙箱有 10 条 sanitizer/gdb 用例不可运行（`RLIMIT_DATA` 容不下 ASan shadow，`ptrace` 被
seccomp 拒绝），宿主 gcc 构的程序同样失败，故 `tests/common/harness.rs` 探测后跳过；
其它失败原因照常报红。

## 8. SSA 往返的平方级坍塌

2026-12-08 修的五处坍塌（B = 块数；四处 Θ(B²)，一处无界准入），时间全在 pass 之外
的构建/重建/分配，与后端代码生成无关：

| 形状 | 改动前 | 改动后 |
|---|---|---|
| 400 级 if 链（1202 块），`-O2` 整次 | 52.4 s | 1.28 s |
| 600 级 if 链（1802 块），`-O2` 整次 | 196 s | 3.3 s |
| `limits-caselabels.c` O0/O2/O3 | O2/O3 栈溢出 | 862/909/904 ms |
| `pr34093.c` O0/O2/O3 | O2/O3 挂起 >90 s | 40/830/801 ms |
| `20001226-1.c` O0/O2/O3 | O2/O3 OOM（28–31 s） | 417/519/553 ms |

五处根因：

1. **支配集是块集。** `cfg::compute_dominators` 原返回 `HashMap<String, HashSet<String>>`
   并以 `all.clone()` 作种子，空间 O(B²)。改为 `Dominators`（CHK 求 idom + 迭代 DFS 的
   `tin/tout` 区间编号，O(B) 内存），`is_back_edge` 改走区间包含判定。旧集合算法留作 oracle
   用例逐块对钉。
2. **`compute_ipdoms` 在每个分支发射点重算。** `rebuild.rs` 的 `Branch` 与 `SwitchTable`
   两条路径各 O(B·E)，乘 O(B) 个发射点。改为 `rebuild_block` 算一次，经
   `RebuildCtx::ipdom` 传给 `branch_join`。
3. **建 IR 时的 `preds.dedup()`。** 8192 条 goto 指向同一标签时是 O(G²) 字符串比较。
   删掉全部去重调用，改在 `insert_label_phis` 之前用 `refresh_cfg` 规范化一次。
4. **活性分析是轮询不动点。** `liveness::compute` 每轮全块重算、整集比较，最坏 O(B) 轮。
   改为标准工作队列（块的 live_out 变化才把其前驱入队），不动点与轮询法逐元素相同。
   这是最大的一处：1202 块 if 链单项 50.9 s → 0.35 s。
5. **无界准入。** `ssa/structure.rs` 新增 `MAX_SSA_STATEMENTS = 8192`、
   `MAX_IFCHAIN_ARMS = 1024`、`MAX_SSA_BLOCKS = 2048`，用非递归的 `ssa_shape()` 在
   `lower_switches_in_func` **之前**拒收（trace `ssa-shape-budget`），构建后再精确核对
   块数（`ssa-block-budget`）。阈值来自实测分布（`DCC_SSA_SHAPE=1`）：torture 7225 个
   函数语句数 p99=60 / p99.9=2085、臂数 p99.9=35 / 真实最大 100；`sqlite3.c` 2388 个
   函数最大 4084 语句（`sqlite3VdbeExec`）、最大 349 臂（`yy_reduce`）、块预算 0 命中。
   超限 ⇒ 函数保持 AST 原形（correct-by-bail，与 `has_multi_exit_cycle` 同一退路），
   不做 SSA 优化但产物仍正确。

语义不变的证据：`sqlite3.c -O2` 产物与改动前逐字节相同（2509624 B）；`cargo test
--release` **6129 passed / 0 failed / 6 ignored**（lib 4112，含支配树 oracle、深链活性
传播，以及准入预算两侧用例）；`disasm_snapshot` 与 `g10_snapshot_baseline` 基线未动。
新增诊断窗口 `DCC_SSA_SHAPE=1`（逐函数形状）与 `DCC_RTIME=1`（扫描/活性/分配分段
耗时），两者只读、不进任何判据。

## 9. 门禁

```bash
make test            # Tier 0
make test-all        # + smoke
make opt-eq          # 档位行为等价
make bootstrap       # dcc0 -> dcc1 -> dcc2 逐字节
make rex-hygiene     # x86_64 REX 卫生
make golden-cross    # arm/mips 字节基线
```

门禁只认红/绿，不加 `|| true`，不调高基线换绿。
