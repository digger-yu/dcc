# 编译性能路线图：SSA → AST → MIR（2026-12-25）

> 状态：分析完成，方案待实施。目标：SQLite / GCC 各优化档的**编译期**全面快于 gcc
> （当前 `-O1` 是唯一显著落后档，`-O0/-O2/-O3` 已领先但优势还能扩大）。
> 观测口径：本机 8 线程 i5-12600KF / 16 GB，release 二进制 `dfc822ce` + 本工作树未提交改动；
> 单文件阶段耗时来自 `DCC_PHASE_TIMES=1`，MIR 细分来自
> `DCC_NO_PARALLEL=1 DCC_MIR_TIME=1 DCC_MIR_PASS_TIME=1`。

## 0. 现状结论（先看数字）

当前基准（`scripts/upstream/bench_sqlite.sh`，2 轮编译 / 3 轮运行，未绑核）与报告
`docs/reports/dcc-gcc-bench-report.md` §7 对比：

| 档位 | 本次 dcc 编译 (ms) | 本次 gcc 编译 (ms) | dcc/gcc | 报告 dcc/gcc | 备注 |
|---|---:|---:|---:|---:|---|
| `-O0` | 3101 | 3461 | 0.90× | 0.82× | 已领先，需防回退 |
| `-O1` | 14046 | 9910 | **1.42×** | 0.63× | **唯一落后档，MIR 串行发码** |
| `-O2` | 13458 | 20758 | 0.65× | 0.56× | 已领先，opt-passes 成主瓶颈 |
| `-O3` | 13743 | 27356 | 0.50× | 0.42× | 同上，`-O3` 代码生成收益已趋平 |

同一编译单元单测 `sqlite3.c -c` 的阶段墙钟（未绑核，ms）：

| 档位 | 总计 | 前端（preprocess+parse+lower） | opt-passes | resync/validate | codegen |
|---|---:|---:|---:|---:|---:|
| `-O0` | 2094 | 974 (46.5%) | 214 (10.2%) | 0 | 906 (43.3%) |
| `-O1` | 10450 | 986 (9.4%) | 2516 (24.1%) | 153 (1.5%) | **6796 (65.0%)** |
| `-O2` | 8549 | 966 (11.3%) | **5084 (59.5%)** | 166 (1.9%) | 2333 (27.3%) |
| `-O3` | 8476 | 944 (11.1%) | **5085 (60.0%)** | 164 (1.9%) | 2283 (26.9%) |

两个关键观察：

1. **`-O1` 的 codegen 是串行的**：`auto_mir_parallel` 只在 `opt_level >= 2` 打开
   （`src/codegen/x86_64/emit/functions.rs:148-157`），而 `-O1` 已经默认走 MIR。
   同一份 O2 产物在串行（`DCC_NO_PARALLEL=1`）下 codegen 7.63 s，默认并行 2.28 s，
   且两份 `.o` 经 `cmp` **逐字节相同**。O1 把 `run_ssa_passes` 也做了（虽然只跑 die/dbe），
   随后 MIR 又重建一遍 SSA，并串行跑完 6.8 s 的 MIR 管线。
2. **`-O2/-O3` 现在是“串行优化 + 并行发码”**：opt-passes 5.08 s 完全串行，已经超过
   并行后的 codegen 2.33 s；同时 shell.c（基准的第二源文件）占约 4.0 s，其中
   `do_meta_command` 单函数 MIR 就吃掉 1.0 s isel / 1.67 s 总时间。只盯 SQLite 大函数不够。

## 1. SSA → AST 路径热区

### 1.1 `run_ssa_passes`（串行 2.46 s，O2）

`DCC_PASS_STATS=1` 在 O2 的分段：

| 子阶段 | ms | 说明 |
|---|---:|---|
| `run_ssa_passes` 总计 | 2461.5 | 单线程逐函数 |
| `#build` | 882.5 | AST → SSA 构建 |
| `#inner_passes` | 751.8 | 每函数 SSA pass 管线（1370 调用） |
| `#build_lower` | 578.1 | builder 内 AST 降级/表达式转换（2423 调用） |
| `#build_post` | 311.9 | builder 后处理 |
| `#build_phi_loop` | 190.2 | phi 汇合 |
| `#rebuild` | 130.9 | SSA → AST（上一轮已优化，不再是主项） |
| 其余 setup/gates | ~200 | materialize/return ranges/no-write 等 |

- `#build*` 合计约 1.9 s，说明热点已经从“重建”转移到 **SSA 构建器**。
- 代码证据：`src/ssa/build.rs:182-222` 的 `Builder` 仍用
  `HashMap<String, SsaVar>`、`HashMap<String, HashMap<String, SsaVar>>`、
  `edge_state: HashMap<String, HashMap<String, HashMap<String, SsaVar>>>`；
  `merge_at_edges` / `merge_join`（`src/ssa/build.rs:1367-1470`）每次汇合都
  clone `pre` 整表、clone/sort 全部基名、为每条入边构造 `HashMap` 快照。
  上一轮把 **重建器** 的 env/subst/use_sites 换成了 `SsaMap` + scope undo，但
  **构建器** 尚未迁移，仍存在大量 String 键哈希、整表 clone 与排序。
- O1 下 `run_ssa_passes` 只跑 `dead_inst_elim` / `dead_bb_elim` 就返回
  （`src/ssa/passes.rs:49-91`），但 MIR 会在 `try_emit_function` 里再次执行
  `build_from_func_mir_with_tables`（`src/codegen/x86_64/mir/emit.rs:4401`）——
  **同一函数 SSA 构建两次**。

### 1.2 SSA inner passes（751.8 ms，O2）

`src/ssa/passes.rs:120-270` 默认两轮（O3 三轮），第一轮 ~15 个 pass，第二轮只跑
`simp/kb/sccp/gvn/die/dbe`。耗时靠前：`ssa.vrp` 181.8 ms、`ssa.gvn` 93.1 ms、
`ssa.lcse` 63.2 ms、`ssa.kb` 52.3 ms、`ssa.msf` 52.0 ms、`ssa.licm` 40.2 ms、
`ssa.jt` 39.0 ms。多数 pass 每次都全函数重扫 CFG/use-def；可做：
- 把“是否改过”作为下一 pass 的跳过条件（已有部分 `changed` 但每轮仍全量重跑）；
- 合并单向扫描类 pass（simp/kb/dse 等）或共享 dominator/CFG/use-def 缓存；
- 大函数（`sqlite3VdbeExec`、`yy_reduce`、`do_meta_command`）做稀疏/增量扫描。

### 1.3 AST 级优化 pass（非 SSA 约 2.06 s，O2）

O2 总 opt-passes 5.08 s = `run_ssa_passes` 2.46 s + 其余 AST pass 约 2.62 s。
其余耗时靠前（含重复调用）：

| pass | ms | calls/hits |
|---|---:|---|
| `propagate_const_stores_forward` | 315.1 | 2 / 1 |
| `forward_memory_values` | 200.9 | 2 / 1 |
| `fold_constant_branches` | 182.6 | 3 / 3 |
| `fold_unused_pure_calls` | 137.0 | 1 / 1 |
| `ast_gvn` | 98.7 | 1 / 1 |
| `propagate_const_locals_in_conditions` | 98.3 | 2 / 1 |
| `cross_function_dce` | 77.1 | 1 / 1 |
| `fold_nonnull_aggregate_conditions` | 74.1 | 1 / 0 |
| `fold_aggregate_values_after_loops` | 72.6 | 1 / 0 |
| `fold_aggregate_value_conditions` | 66.3 | 1 / 0 |
| `fold_constants` | 52.8 | 1 / 1 |
| `fold_pointer_origin_comparisons` | 51.5 | 2 / 0 |

`fold_constant_branches`、`propagate_const_locals_in_conditions`、`fold_constants`、
`forward_memory_values` 在 `src/optimize/opt/pipeline.rs:359-742` 被多轮重复调用；
许多 pass 在 `hits=0` 时仍完整扫描全模块。`ModuleFacts` 已有 `ShapeFlags` 和 dirty 机制
（`src/optimize/facts.rs`），但绝大多数 pass 没有按“形状位 / 上次以来是否改过”跳过
未受影响函数。可引入：
- 模块级 shape 计数：has_aggregate / has_switch / has_float / has_asm / has_pointer_cmp；
- 逐函数 dirty 位：上一 pass 没改过的函数，下一同族 pass 跳过；
- 多轮 fixpoint 改成“有改动才重扫受影响函数”，而不是全模块重来。

## 2. MIR 路径热区（O2 串行，CPU 口径 7.52 s）

`DCC_NO_PARALLEL=1 DCC_MIR_TIME=1` 汇总（2400 函数）：

| 阶段 | ms | 占比 |
|---|---:|---:|
| `ssa`（含 `known_bits::run`） | 1615.3 | 21.5% |
| `lower` | 320.1 | 4.3% |
| `isel` | **2422.7** | **32.2%** |
| `ra` | **1801.0** | **24.0%** |
| `frame` | 822.4 | 10.9% |
| `emit` | 200.6 | 2.7% |
| `clone` + `pre` | 51.1 | 0.7% |

### 2.1 isel 2.42 s 的主体不是选择指令，而是后置机优化

`src/codegen/x86_64/mir/isel.rs:42-79` 依次跑 19 个 pass。`DCC_MIR_PASS_TIME=1` 串行汇总：

| 子 pass | ms | 备注 |
|---|---:|---|
| `isel:cfgopt` | **1069.1** | 占 isel 44% |
| `isel:gvn` | **427.8** | 占 18% |
| `cleanup_pre/post/post_cfgopt` | 94.7 + 77.3 + 49.8 | 三次全函数清理 |
| `select_instructions` | 95.8 | 真正的选择只占 4% |
| `licm` | 80.7 | |
| `strip_converts` / `finalize_flags` / 各 fuse | ~250 | 多个小 pass 各扫一遍 |

`cfgopt` 热点在 `src/codegen/x86_64/mir/cfgopt.rs:35-98`：
`optimize` 里 `cfg_fixpoint`（每轮依次全函数跑 5 个 pass，最多 8 轮），外层又最多
4 次 `compute_live_and_defs` + `fold_two_address`/`copy_propagate` + 再次
`cfg_fixpoint`。这些函数内部反复构造 `predecessors`/`reachable`/`HashMap<Reg, usize>`
（`cfgopt.rs:1008/1209/1527`），大函数上形成多趟全函数重扫的乘法。
`gvn`（`src/codegen/x86_64/mir/gvn.rs:2482`）同样全函数建
`use_sites: HashMap<Reg, Vec<(u32, usize)>>` 与 `HashMap<ExprKey, Vid>`
（`ExprKey` 里含 `String`/`Vec<u8>` 键，`gvn.rs:65-213`）。

建议方向：
1. cfgopt 改为**单次 CFG/活跃性/定义计数分析 + dirty block 增量重算**；
   `cfg_fixpoint` 每轮只重跑被改块及其前驱/后继，不做 5 个 pass 各自全扫。
2. 用稠密 `Vec` 按 vreg id / block id 索引替代 `HashMap<Reg, _>`；`Graph`/活跃表同理。
3. GVN 对 symbol/string 地址做 interning，`ExprKey` 不持有 `String`/`Vec<u8>`；
   `use_sites` 改 dense Vec 或按需一次构建后复用给 cfgopt/RA。
4. 合并三次 `cleanup_machine` 与若干小 fuse pass；给 `select_instructions` 收集
   “本函数出现过哪些指令形态”标志，按需跳过无可改写目标的小 pass。

### 2.2 RA 1.80 s、frame 0.82 s

- `regalloc::allocate`（`src/codegen/x86_64/mir/regalloc.rs:965`）已经用
  `LiveSet` 位集与固定 `RegBuf`，但：
  - 每 block 4 份 `LiveSet` 各自堆分配 `Vec<u64>`（`LiveSet` 在 `:95`），大函数
    产生大量分配；可改为连续 flat bit-matrix + 复用缓冲。
  - 活跃性定点迭代每轮全 block 扫，可改 worklist（只重算前驱）。
  - 干涉图 `Graph`（`:635`）是 `HashMap<Reg, HashSet<Reg>>`，构图时对每个 def
    与 live-after 每个寄存器做两次 hash + set 插入；coalesce 还每次分配临时
    `HashSet`。大函数上可改稠密 id、`Vec<Vec<u32>>` / bitset 邻接 + mark 数组。
- `frame::prepare`（`src/codegen/x86_64/mir/frame.rs:4765`）串起 17 个全函数 pass；
  子项 `eliminate_redundant_extensions` 119 ms、`rewrite_spills` 115 ms、
  `reuse_spill_loads` 93 ms、`copy_propagate_post_ra` 56 ms。它们多为独立遍历，
  可合并为 2–3 趟，并用上一步的变更标志跳过无需运行的 pass；`rewrite_spills`
  可顺带收集 `eliminate_redundant_extensions` 所需宽度信息。

### 2.3 大函数主导并行后的临界路径

O2 串行 MIR 最重的 20 个函数合 2.70 s（总 7.52 s）：

| 函数 | 总 ms | 其中 ssa | isel | ra | frame |
|---|---:|---:|---:|---:|---:|
| `sqlite3VdbeExec` | 1076.3 | 405.5 | 243.7 | 313.2 | 55.2 |
| `yy_reduce` | 314.4 | 194.4 | 51.1 | 26.2 | 17.8 |
| `sqlite3Pragma` | 219.0 | 43.1 | 65.5 | 69.7 | 22.2 |
| `sqlite3_str_vappendf` | 135.0 | 16.1 | 37.6 | 59.9 | 12.3 |

shell.c 同样有一个大头：`do_meta_command` 单函数 MIR 总 ~1.67 s，其中 isel ~1.01 s
（远高于 sqlite3 的 `sqlite3VdbeExec` isel 0.24 s，说明其巨大 switch/CFG 正踩在
cfgopt/gvn 的多趟扫描上）。因此**只做并行不够**：最大函数决定 8 线程发码的墙钟下界
（sqlite3.c 并行 codegen 2.28 s，其中 `sqlite3VdbeExec` 单独 1.08 s；shell.c 并行
codegen 2.07 s，其中 `do_meta_command` 1.67 s）。大函数上的 O(n²)/多趟重扫必须优先削掉。

### 2.4 重复的 SSA 构建（架构级最大浪费）

当前 x86_64 `-O1+` 一条函数链：
1. `run_ssa_passes`：AST → `ssa::Function`（`src/optimize/opt/pipeline.rs:1386`），
   跑 SSA pass，再 `rebuild_block` 回 AST（`:1720`）；
2. `try_emit_function`：AST clone → 再 `build_from_func_mir_with_tables`
   （`src/codegen/x86_64/mir/emit.rs:4401`，`known_bits` 在 `:4429`）→ lower → isel → ra → frame → emit。

O2 串行 MIR `ssa` 阶段 1.615 s，再加上 `run_ssa_passes` 的 build 1.9 s，
**构建/重建 SSA 合计约 3.4 s**（另加 O1 重复一遍）。`lower_function` 同时接收
`&FuncDecl` 和 `&SsaFunction`（`mir/lower.rs:19298`），说明 MIR 已经具备直接消费
SSA 的接口，这是后续融合的入口。

## 3. 并行与内存

- MIR 函数级并行结果与串行**逐字节一致**（已用 SQLite O2 `cmp` 验证），但
  `auto_mir_parallel` 门槛是 `opt_level >= 2`；O1 因此完全串行（6.8 s）。
- 并行 codegen 每函数在 `emit_func_chunk` 里 `template.clone()`
  （`src/codegen/x86_64/parallel/orchestration.rs:187-205`），且 worker 上下文含多张
  `HashMap`（`parallel_emit_ctx`，`:53-100`）；固定 `template` 改为 `Arc` 共享
  或 worker 内复用 `Codegen`，可降 CPU 与 RSS。
- RSS：O2 报告 ~482 MB / 当前 ~500-510 MB，O3 ~536-562 MB，gcc ~366-374 MB。
  并行度提升时要配内存预算（现有 `DCC_CODEGEN_THREADS` 可复用/自动按内存压）。
- 基准命令是 `sqlite3.c + shell.c` 链接模式（多输入编译后链接），两文件当前基本
  串行求和；若以后开文件级并行，必须把 inner codegen 线程数也按外层 worker 数压低
  （避免 `N文件 × 8` 线程和 RSS 叠加）。

## 4. 建议实施顺序（每阶段独立可验证）

### P0：先把“全面超越 gcc”的硬缺口堵上（低风险，预计 1–2 天）

1. **O1 打开 MIR 函数级并行**
   - 改 `src/codegen/x86_64/emit/functions.rs:148` 的 `self.opt_level >= 2` 为 `>= 1`
     （沿用 `DCC_NO_PARALLEL` 否决、`DCC_CODEGEN_THREADS` 上限与内存门）。
   - 验收：O1 并行与 `DCC_NO_PARALLEL=1` 产物 `cmp` 相同；重跑 `make test` /
     `make opt-eq`；`sqlite3.c` O1 codegen 6.8 s → 预计 1.5–2 s，整文件 ~10.4 s →
     ~4.5–5.5 s；基准 O1 预计从 1.42× 降到 0.5–0.6× gcc（最大单点收益）。
2. **O1 跳过“只跑 die/dbe”的重复 SSA 往返**（在 MIR 接管该函数的 x86_64 路径上）
   - `src/ssa/passes.rs:49-91` 的 O1 分支只做本地死代码清理，而 MIR 会重建 SSA；
     可在 MIR 可接管条件下跳过 `run_ssa_passes` 的 AST 往返，保留 legacy fallback。
   - 需要 A/B 产物与 runtime 门禁（可能改变字节，必须 `make opt-eq` + 快照审查）；
     预计再省 O1 0.6–1.0 s（sqlite3.c）/ 0.2–0.3 s（shell.c）。
3. **多轮 AST pass 的 gate / 去重**
   - 给 `ModuleFacts` 增加 shape 计数（aggregate/switch/float/asm/pointer-cmp）与
     “距上次 dirty”判断，先接 `hits=0` 的 aggregate/pointer/multi-value 类 pass；
     把 `fold_constant_branches`/`propagate_const_locals_in_conditions`/`fold_constants`
     等 3 次调用收成“有改动才重扫受影响函数”的循环。
   - 预计省 O2 opt-passes 0.5–1.0 s，且 O1/O3 同样受益。
4. **并行与内存的基础设施**
   - 把 `emit_func_chunk` 的 per-function `template.clone()` 改为 Arc 共享模板 /
     worker 复用 Codegen；确认多文件路径的线程预算协调。

### P1：削热路径常数与大函数长尾（预计 1–2 周）

5. **SSA 构建器稠密化**（同时影响 `run_ssa_passes#build*` ~1.9 s 与 MIR `ssa` 1.62 s）
   - base 名 intern 成 u32；`current/versions` 改 dense Vec / `SsaMap`；
   - `edge_state` 由三层 `HashMap<String,..>` 改成按 block id 的 arena/undo log，
     `merge_at_edges`/`merge_join` 不再 clone `pre`、不再排序基名；
   - `inst_marks` 等临时 `HashMap<String, usize>` 改按 block id 的 Vec。
6. **MIR isel：cfgopt / gvn / cleanup 合并**
   - cfgopt 单次分析 + dirty-block 增量；`HashMap<Reg,..>` → 稠密 Vec；去掉
     `optimize` 外层重复 `compute_live_and_defs` 和重复 `cfg_fixpoint`。
   - gvn interning 键、复用 use_sites、dense vreg 表；三次 cleanup 合并。
   - 目标：isel 2.42 s 串行 CPU 降 30–50%（约 0.8–1.2 s），`do_meta_command`
     与 `sqlite3VdbeExec` 降幅更明显，同时压低并行临界路径。
7. **MIR RA / frame 稠密化与 pass 合并**
   - flat bitset 活期矩阵 + worklist；稠密邻接图/alias 数组 + mark 数组；
     coalesce 去临时 HashSet；frame 17 趟合成 2–3 趟并加变更门。
   - 目标：ra+frame 2.62 s 串行 CPU 降 25–35%，缩短 `sqlite3VdbeExec`（ra 313 ms）
     和 `yy_reduce` 等长尾。
8. **逐函数优化并行化（SSA + 纯函数 AST pass）**
   - 在 `run_ssa_passes` 的逐函数循环、以及 `propagate_const_stores_forward` /
     `forward_memory_values` / `fold_unused_pure_calls` 等纯函数 pass 上做
     `par_for_funcs`：按 slot 回收、确定性合并，facts dirty 按索引顺序回写；
     线程数受 `DCC_CODEGEN_THREADS`/内存门约束。
   - 预计 O2 opt-passes 5.08 s 串行 → 1.5–2.0 s 墙钟（大函数已由 #5–#7 降下来后
     并行收益更均匀）。

### P2：SSA 管线与 MIR 融合（架构级，预计 2–4 周）

9. **一条函数只构建一次 SSA**
   - 方向 A（推荐）：把 `run_ssa_passes` 的 SSA 构建 + inner passes 移入 MIR
     per-function 管线（在 `try_emit_function` 里完成 build → optimize → lower），
     跳过 AST 往返与 MIR 再建；跨函数只读表（return ranges / no-write / IPA 摘要）
     在 TU 级预计算后随并行上下文下发；MIR 拒收时再回退 legacy SSA 往返。
   - 方向 B（低风险过渡）：在 `run_ssa_passes` 成功且 AST 后续未变时，把
     `ssa::Function` 缓存给 MIR（需控制内存生命周期，或把 MIR 尝试前移到重建处）。
   - 收益：去掉约 1.6–2.5 s 重复 SSA 构建与串行 opt 段中的 SSA 部分；
     与 P0 并行、P1 大函数优化叠加后，O2/O3 编译墙钟目标 ~4–5 s（约 gcc 的 0.2–0.25×）。
   - 风险：SSA pass 产出的 IR 形态需全部被 MIR lower 接受；先用
     `DCC_SSA_OFF=...` 子集逐 pass 开关做等价/回退门禁，再全量。

### 验收门禁（每步都跑）

- 正确性：`make test`（当前 6341 pass）、`make opt-eq`、`cargo clippy --all-targets -- -D warnings`。
- 产物：并行 vs `DCC_NO_PARALLEL=1` 对同一输入的 `.o` `cmp` 相同（除非有意改动，
  需审查快照/G10）；SQLite speedtest1 Verification Hash 八档同号。
- 性能：`DCC_PHASE_TIMES=1` 看四档各阶段；`DCC_NO_PARALLEL=1 DCC_MIR_TIME=1
  DCC_MIR_PASS_TIME=1` 看 MIR 串行 CPU 与逐函数长尾；`DCC_PASS_STATS=1` 看
  `run_ssa_passes` 与 AST pass；`scripts/upstream/bench_sqlite.sh` 用
  `COMPILE_ROUNDS=3 RUN_ROUNDS=5` 正式复测编译中位数/峰值 RSS/运行哈希。

### 目标基线（预算，不是承诺）

| 里程碑 | O0 | O1 | O2 | O3 | 关键结构变化 |
|---|---:|---:|---:|---:|---|
| 当前（dcc/gcc） | 0.90× | 1.42× | 0.65× | 0.50× | O1 串行 MIR；O2 opt 串行 |
| P0 后 | ~0.85× | **≤0.6×** | ≤0.50× | ≤0.40× | O1 并行、pass gate、模板共享 |
| P1 后 | ≤0.80× | ≤0.45× | ≤0.35× | ≤0.28× | 稠密数据结构、大函数降长尾、opt 并行 |
| P2 后 | ≤0.75× | ≤0.35× | **≤0.25×** | ≤0.20× | SSA→MIR 单次构建融合 |

注：当前 `-O0` 已领先，但基准 2 轮采样有 ±0.1× 波动；正式验收必须固定核/多轮复测。

## 5. 实施记录（2026-12-25，全部 P0/P1/P2 落地）

- **P0**：`auto_mir_parallel` 下放到 `-O1+`（并行/串行 `.o` 逐字节一致）；MIR 接管路径跳过
  O1/O2+ 的 AST 往返 SSA（统一到 MIR）；新增 `fold_asm_immediate_consts` /
  `narrow_switch_by_excluded_guard` 模块级门；并行路径去掉每函数 `template.clone()`。
- **P1**：`SsaMap` 与热路径表改用 deterministic FNV FastMap/FastSet；SSA builder 变量环境/
  边快照/取值表 FastMap 化并减少 merge clone/sort；MIR `cfgopt` dense def-count + 变更
  标志跳过清理，GVN/isel/RA/frame/SSA 热表 FastMap 化；RA 活跃性改 worklist；frame 无
  spill 时跳过 4 个 spill pass；新增 `optimize::par` 并行执行逐函数 AST pass 与
  `run_ssa_passes`（`DCC_NO_PARALLEL=1` 可强制串行做确定性 A/B）。
- **P2**：`run_ssa_passes` 在 x86_64 MIR 接管路径不再建立/重建 AST，改由 `Module.ssa_pass_funcs`
  把准入集合交给 `ProgramSigs`；`mir::emit::optimize_mir_ssa` 在 MIR 构建的同一份 SSA 上跑
  inner passes 后直接 lower（`DCC_UNIFIED_SSA=0` 保留旧路径做 A/B；O3 伪 `ubsan` 插桩在
  MIR 侧跳过，因其只有 AST 重建会丢弃）。SSA passes/构建/分析/重建的哈希表改为确定性
  快速哈希，保证多线程/串行产物逐字节一致。
- **验收**：`make test` 6341/6341；`make opt-eq` 0 OPT-DIFF；`clippy -D warnings` 通过；
  `make bootstrap` 8/8；SQLite speedtest1 八档 Verification Hash 一致；默认与
  `DCC_NO_PARALLEL=1` 的 `sqlite3.o` 逐字节相同。
- **最终基准**（2 轮编译/3 轮运行，未绑核）：编译中位数 dcc/gcc：
  `-O0 3060/3460 = 0.88×`，`-O1 6748/10058 = 0.67×`，`-O2 9878/20912 = 0.47×`，
  `-O3 10020/27730 = 0.36×`；运行时 dcc/gcc：`-O2 5633/3918 = 1.44×`、`-O3 5737/3893 = 1.47×`
  （无回退）。单文件 `sqlite3.c -c` 总耗时 O1 4.35 s、O2 5.76 s、O3 6.09 s。
