# 运行时性能路线图：SSA → AST → MIR（2026-12-26）

> 状态：P0 与 P1 的主要可落地项已实施并全门禁通过（2026-12-26），
> 实测结果见 §5。目标：SQLite / 图灵机等负载在 `-O0/-O1/-O2/-O3`
> 四档的**编译后运行性能全面快于 gcc**。**该目标尚未完全达成**：
> SQLite `-O0` 与图灵机 `-O0` 已明显快于 gcc，但 SQLite `-O1/-O2/-O3`
> 与图灵机 `-O1/-O2/-O3` 仍落后于 gcc（差距见 §5）。
> 口径：同机 8 线程 i5-12600KF；SQLite 3.54.1 为仓库 `bench_sqlite.sh`
> 3 轮编译 / 3 轮运行中位数；图灵机为 `bench_vs_gcc.sh` 3 轮（REPEAT=2）中位数。
> 动态指令来自本机当前 release 二进制的 callgrind `--dump-instr=yes` +
> `scripts/perf/ir_category.sh`（`speedtest1 --testset main --memdb :memory:`）。

## 0. 当前运行时基线（2026-12-26 重测）

SQLite speedtest1（`main,cte,orm,fp`，`--verify`，所有档位 Verification Hash 一致）：

| 档位 | dcc (ms) | gcc (ms) | dcc/gcc | 结论 |
|---|---:|---:|---:|---|
| `-O0` | 10597 | 8171 | **1.30×** | dcc 编译快但运行慢 30% |
| `-O1` | 5975 | 4541 | **1.32×** | 已默认 MIR，但仍落后 |
| `-O2` | 5767 | 3954 | **1.46×** | 主战场 |
| `-O3` | 5685 | 3974 | **1.43×** | 几乎不比 O2 快 |

图灵机 `bb5`（47M 步，指针追逐）：

| 档位 | dcc (ms) | gcc (ms) | dcc/gcc | 备注 |
|---|---:|---:|---:|---|
| `-O0` | 441 | 472 | **0.93×** | 已领先 |
| `-O1` | 286 | 199 | **1.44×** | |
| `-O2` | 277 | 184 | **1.51×** | |
| `-O3` | 456 | 179 | **2.55×** | **O3 严重回归** |

静态指令行数（图灵机）：dcc `O1/O2/O3 = 972/1034/1283`，
gcc `736/747/800`；O3 的 1819 行汇编主要是被 inline 撑大的代码。

**结论**：与上一版 Phase 5 方案（SQLite 1.79× → 1.44×）相比，低风险形态修复已经见效，
但剩下的差距不是单个窥孔，而是**动态栈/帧流量、地址计算、寄存器分配质量、内联代价模型、
O3 优化质量与 O0/O1 管线缺口**。必须按 SSA → AST → MIR 的层间契约继续做，而不是继续堆
MIR 单块规则。

## 1. 动态归因：SQLite O2 多出的 8.74G 指令在哪

当前 benchmark 二进制 `main` 测试集的 callgrind 结果：

- dcc-O2：**25,447,259,498 Ir**；gcc-O2：**16,711,704,832 Ir**；
  差额 **+8.74G（1.52×）**。
- 按函数归因，`sqlite3VdbeExec` 一个函数贡献 **+4.11G（41.8%）**；
  其后是 `sqlite3BtreeIndexMoveto` +547M、`sqlite3_str_vappendf` +300M、
  `balance_nonroot` +179M、`fetchPayload` +173M、`sqlite3BtreeTableMoveto` +166M，
  差值分布在几十个函数上，不是单点问题。

`ir_category.sh` 按指令形态分类（ref=gcc，cand=dcc）：

| 类别 | gcc Ir | dcc Ir | 差值 | 倍数 |
|---|---:|---:|---:|---:|
| FRAME_LOAD | 182M | 2,358M | **+2.18G** | 12.9× |
| FRAME_STORE | 83M | 2,076M | **+1.99G** | 25.1× |
| STACK_LOAD (gcc) | 549M | 0 | -549M | — |
| STACK_STORE (gcc) | 447M | 0 | -447M | — |
| EXT_FRAME | 121M | 263M | +142M | 2.18× |
| FIELD_LOAD | 894M | 1,533M | +639M | 1.72× |
| FIELD_STORE | 629M | 903M | +274M | 1.44× |
| EXT_FIELD | 1,129M | 1,557M | +428M | 1.38× |
| REG_COPY | 1,390M | 2,337M | **+947M** | 1.68× |
| EXTEND | 473M | 1,257M | **+784M** | 2.66× |
| ADDR_CALC (`lea`) | 940M | 3,281M | **+2.34G** | 3.49× |
| SETCC | 12M | 313M | **+301M** | 26.1× |
| BRANCH | 2,401M | 3,039M | +637M | 1.27× |
| CALL_RET | 409M | 675M | +265M | 1.65× |
| ALU | 2,282M | 1,485M | -797M | 0.65× |

> 口径注意：`ir_category.sh` 把 `%r13/%rbp` 归 FRAME、`%rsp` 归 STACK；把
> FRAME+STACK+EXT_FRAME+EXT_STACK 合并看更公平。合并后 dcc 的局部/帧口令仍是
> gcc 的约 **3× 读 / 4× 写**。即使考虑该口径差异，差值仍高度集中在：
> **栈帧访存 +3.3G（38% 差值）、地址计算 +2.34G（27%）、拷贝 +0.95G（11%）、
> 扩展 +0.78G（9%）、分支/比较 +0.8G（9%）**。

关闭跨块 GVN 后的对照（`DCC_MIR_CROSS_GVN=0`，见 §2.1）：

| 指标 | 默认 | `DCC_MIR_CROSS_GVN=0` | 变化 |
|---|---:|---:|---:|
| 总动态 Ir | 25.45G | **22.20G** | **−3.25G（−12.8%）** |
| `FRAME_STORE` | 2.076G | 1.168G | −907M |
| `ADDR_CALC` | 3.281G | 1.899G | −1.38G |
| `.text` | 1,230,750 B | **1,201,502 B** | −29 KB |
| `speedtest1` 墙钟（同批 A/B） | 5.815 s | **5.458 s** | **−6.1%** |

这说明大量动态开销是**优化动作自己制造的**（提升地址计算→寄存器压力→溢出到帧），
并非源程序不可避免。

## 2. 按 SSA → AST → MIR 层的根因分析

### 2.1 P0 级根因：跨块 GVN 把地址计算提升进热循环

代码：`src/codegen/x86_64/mir/gvn.rs:3141-3160` 的 `cross_dom_numbering`。
注释明确允许 `Mov / Lea / Convert` 作为候选，并把相同表达式提升到最近公共支配点
（`:3279-3306` 接受 `Lea`）。在 `sqlite3VdbeExec` 上，它把 `p`/`db` 的十几个字段地址
`p+0x108`、`p+0xc4`、`p+0xa8`、`db+0x2f8` 等全部提升到 VM 主分派循环头，生成：

```asm
; 每个 VM opcode 分派都执行：
lea r11,[rax+1] ; 存回 pc
mov [r13-0x458],r11
mov r11,[r13-0x460]  ; 重新读 pOp
...
lea rdx,[rsi+0x108] ; 每次重新算/存 15 个字段地址
mov [r13-0x660],rdx
lea r14,[rsi+0x118]
...
jmp *%rcx
```

这些提升结果的活跃区间覆盖整个巨大 switch，RA 只能把它们溢出到帧槽；每个 opcode
都付出 `lea + store`，case 内再 `load`。这是 VdbeExec 动态 frame/store、lea 暴增的
直接原因。`DCC_MIR_CROSS_GVN=0` 后分派循环恢复为紧凑的 `movzx; cmp; jmp *table`，
SQLite 运行快 6%、总 Ir 少 12.8%、`.text` 小 29 KB（Hash 不变）。

**正确的修法**不是永久关闭跨块 GVN，而是：
- 地址形成（`Lea`/FrameAddr/Add 形成的地址）默认不跨块提升；单条 `lea` 在 case 内重算
  比跨整循环保活/溢出便宜；
- 若保留跨块 GVN，必须接入**压力/重物质化模型**：估计公共支配点的活跃寄存器数，
  结果若大概率被溢出，则禁止提升或允许在溢出后重算（remat），不能把地址当不可廉价
  重建的值；
- `Mov 0` 等常量也必须标成可重物质化，禁止占用 callee-saved 寄存器（图灵机 O3 中
  可看到 0 被放进 `r15` 的例子）。

### 2.2 寄存器分配与帧/栈流量（最大剩余项）

数据：SQLite O2 动态帧+栈读写比 gcc 多 ~3G Ir；`sqlite3VdbeExec` 单函数多出 4.1G Ir。
MIR RA 统计（`DCC_MIR_RA_STATS=1`，SQLite O2）：2400 个函数共 169,074 vregs，
spill 4,662、remat 541；VdbeExec 7,295 vregs / 117 spill / 89 spill slots / 419 calls。
数量看似不大，但**热循环内的值（`pOp`、pc、p、aMem 等）被放进帧槽，每次分派都
load/store**；静态帧引用 1,740 条（gcc rsp 1,484 条），动态却放大 10–25×，说明
spill 选择、call-cross liveness、热循环权重与重物质化策略没有把最热的值留在寄存器。

相关代码：
- `src/codegen/x86_64/mir/regalloc.rs:898` `compute_block_weights`（循环/热度权重）；
  `:1416` `spill_score` 只用 `rep_cost / degree * hotness_factor`；
  `:744` `Graph::coalesce`、`:1319` gp pool、`:1573` cross_call 选色；
  当前是整 vreg 图着色，无 live-range split；spill 预算不区分 call 窗口内外的
  load/store 次数；常量/LEA/load 只在少数情况下 remat。
- `src/codegen/x86_64/mir/ir.rs:1140` `gp_alloc_pool`：默认 `%r13` 固定当帧基址，
  `%r10` 保留为 scratch；即使 `-fomit-frame-pointer` 也少了一个可分配 callee-saved。
- `src/codegen/x86_64/mir/frame.rs:4801`、`:4765`：`rsp_frame_enabled` 默认关。
  实测强开 `DCC_MIR_RSP_FRAME=1`（同批 A/B）：SQLite O2 **5.815 → 5.620 s（−3.4%）**，
  代价是 `.text` +16 KB（`rsp` 基址需要 SIB 字节）；说明释放 `%r13` 的收益真实存在。
- `frame.rs` 的 post-RA pass（`copy_propagate_post_ra`、`forward_frame_store_loads`、
  `fuse_spill_loads` 等）能消一部分，但不能替代 RA 本身的质量。

**优化方向**：
1. RA 代价模型升级为**动态执行次数估算**：循环深度/PGO 热度 × call 频率 × spill
   槽读写宽度；对跨 call 的值明确比较“callee-saved 一次保存”vs“每 call 窗口
   save/restore”vs“每次使用 spill/reload”的真实代价。
2. Live-range splitting + 局部重着色/溢出（尤其大 switch 的每个 case 是一段热路径时，
   不应让全函数一个 live range 决定溢出）；支持 spill slot 复用、spill load 折叠进
   ALU/cmp/mov 内存操作数、load-load forwarding。
3. 重物质化：常量、`Lea` 地址、简单 `Convert`、单次定义寄存器拷贝不占 spill slot；
   跨块 GVN/LICM 提升前先按压力估计决定是否值得。
4. 帧模型：把 `%rsp`-relative 编码成本纳入代价模型后默认释放 `%r13`，或采用
   shrink-wrapping/按需帧基址；减少每次帧访问的 SIB/lea 开销。
5. 目标量化：VdbeExec 动态 `FRAME+STACK` 读写从约 3.3G 降到 ≤1.2G（接近 gcc 合并口径
   的 2.5× 以内，最好 1.5×），整体运行时先降 10–15%。

### 2.3 地址计算与寻址模式（ADDR_CALC 差值 +2.34G，占差值 27%）

即使关闭跨块 GVN，`ADDR_CALC` 仍比 gcc 多约 0.96G。原因：
- 地址表达式拆成多条 `lea`/`mov`（`lower.rs:3174 lower_bin` 的指针加法、
  `add_reg_values`、`mem_index_from_value` 只在部分形状融进 `Lea`）；
- 帧槽/聚合体地址常先 `lea` 到寄存器再访问，未下沉到内存操作数；
- `p->field`、`a[i].x` 的 base+index*scale+disp 在多个 pass 间丢失形状，
  `fuse_address_ops`/`fuse_lea_chains` 只覆盖窄形态；
- 结构体局部变量/大对象 SROA 缺失，访问通过帧地址链。

### 2.4 比较、SETCC、扩展、拷贝与分支

- `SETCC` 9–26×：`lower_bin` 对所有比较都发 `CmpSet`（`lower.rs:3195-3222`），
  `condition_reg` 再把布尔值 `CmpSet(..., Ne 0)`（`:2852-2866`）后用于分支；
  `mark_branch_only_cmps`（`isel.rs:2580-2627`）只认“CmpSet 是块最后一条且单使用”，
  一旦中间插入 phi copy/cleanup/other inst 就失效，导致 `setcc + movzx + test + jcc`
  的多指令序列。应把比较作为**第一等标志产生器**，在 branch/select/cmov 处直接消费
  flags，且做 `cmp/test + jcc` 融合、消除布尔物化。
- `EXTEND` 2.2–2.7×：32 位有符号 load/运算/索引仍产生大量 `movsxd`/`movzx`；需在
  MIR 跟踪位宽/符号事实（known bits + `vreg_width/signedness`），让 32 位运算保持
  32 位，仅在宽使用或显式 `Convert` 时扩展；Phase 5 P0-4/P1-1 只是第一步。
- `REG_COPY` 1.64–1.68×：SSA phi 边拷贝、调用参数/返回搬运、低效 coalescing、
  two-address lowering 后未消的 `Mov`；需扩展到 post-RA copy propagation、phi
  copy 合并、call argument hint（把值直接分配到 `%rdi/%rsi/...` 或 `%rax`）。
- `BRANCH` 1.27×：额外回边跳转/空跳板、热基本块 fallthrough 布局、switch 分派
  两跳 vs gcc 紧致跳转。Turing 每次循环 dcc 多一条无条件 `jmp`；`frame` 的
  回边旋转只处理了部分 latch 形态，需要通用 loop rotation/backedge fallthrough。

### 2.5 内联与 O3 回归（图灵机 O3 2.55× 的主因）

- 图灵机 `-O2` dcc 没有把热辅助函数 `search_card` 内联，GCC 内联了它；
  `-O3` dcc 内联了 `search_card`，但寄存器压力/溢出让热循环反而变慢：
  同一配置下 `DCC_OPT_SKIP=function_inline` 把 O3 从约 226 ms 降到约 142 ms
  （图灵机 O3 直接回到 O2 水平）。
- 代码：`src/optimize/opt/inline.rs` / `inline_more.rs` /
  `src/optimize/opt/forward.rs:2654 function_inline`。当前内联存在多层形状门
  （`inline_shape_enabled`、`DCC_INLINE_WALK`、`DCC_INLINE_SHAPE`、`arm_budget`、
  `try_static_inline_general` 的 `is_static`/`is_always_inline` 分支），
  且成本估算只看 AST 节点数/实参，不考虑：
  - call-site 是否在热循环（需要 PGO/静态循环深度）；
  - 内联后 caller 的活跃寄存器压力（inlining 产生的局部临时会推高 RA spill）；
  - callee 是否有循环/复杂 CFG（内联进热分派循环代价高）；
  - 单调用点 vs 多调用点、函数大小对 I-cache 的影响。
- MIR 侧 `src/codegen/x86_64/mir/inline.rs` 仅 `DCC_MIR_INLINE=1` opt-in，且与 AST
  内联两套策略；SQLite 上 `DCC_OPT_SKIP=function_inline` 反而慢约 2.6%（说明 O2
  已有收益），但图灵机 O3 被错误内联伤得很大，必须统一为**一个压力感知的内联
  代价模型**，并保证 `O3 runtime ≤ O2` 对所有基准成立。

### 2.6 SSA / AST 层的未完成项

- **`ssa::passes::ivop` 仍是空壳**（`src/ssa/passes.rs:799-824`）：只把 `changed=true`
  设置给 Mul 归纳变量但不做任何改写。结果是：归纳变量强度削减/指针递增没有发生，
  循环仍带 `i*C`、`movsxd`、额外 `lea`，同时编译期白付一遍扫描。应实现真正的
  loop induction variable / strength reduction，或直接移除并以 MIR 版本替代。
- **循环与内存**：
  - `lmem`（SSA 循环不变量 load 提升）缺少压力/别名模型；
  - 缺 SROA（栈上结构体/数组字段标量化）、字段级 store-to-load/DSE；
  - `loop_opt` / `ast_gvn` 多依赖形状门，O2/O3 没有 loop unroll/peeling/vectorize；
  - 别名事实 `strict_aliasing`/`restrict` 未充分贯穿 AST→SSA→MIR 的 load/store
    转发。
- **O1/O0 管线缺口**：
  - `mir::emit::optimize_mir_ssa` 仅在 `opt_level >= 2` 跑 SSA inner passes
    （`src/codegen/x86_64/mir/emit.rs:4258`）；O1 只跑 MIR isel/RA/frame 与
    `known_bits`，SQLite O1 1.32×、图灵机 O1 1.44×。
  - O0 默认走 legacy AST emitter（`mir::emit::is_enabled_at` 默认 `opt>=1`），
    且 `optimize_with_full_target` 在 `level==0` 提前返回，几乎不做 AST 优化；
    SQLite O0 1.30×。仅用 `DCC_MIR=1 -O0` 实测 `.text` 从 1.52MB 降到 1.14MB，
    但运行仍 10.7s（因为 AST 优化被跳过）——说明 O0 需要“MIR + 最小运行期
    优化集”，而不能只切后端。
- **测量环境不一致**：`scripts/upstream/bench_sqlite.sh` 与
  `scripts/perf/bench_vs_gcc.sh` 顶部 `export DCC_MIR_FALLBACK=1`；当前
  `session/driver/pipeline.rs` 的 `mir_owns_ra` `diag_env` 把任意 `DCC_MIR*`
  视为 A/B 环境，导致 benchmark 默认编译实际走的是**非统一 SSA 旧路径**
  （`sqlite3.o` 1,236,204 B vs 统一路径 1,230,750 B）。后续 runtime A/B 必须
  先统一口径：要么让 `DCC_MIR_FALLBACK` 不关闭统一 SSA，要么修正脚本。

## 3. 优化路线（按依赖与收益排序）

### P0：先拿确定性收益，并修正会制造回退的优化（1–2 周）

1. **修跨块 GVN 的地址提升（立即 −5–6% SQLite runtime / −29 KB）**
   - 在 `gvn.rs::cross_dom_numbering` 排除 `Lea`（以及任何非廉价地址形成），
     或仅允许 `Mov/Convert` 且结果不被跨循环保活；保留块内 GVN。
   - 加压力门：NCD 是循环头/高扇出块时，仅当候选数少且估计寄存器压力低才提升；
     常量/地址结果支持 spill 后 remat。
   - 验收：`DCC_MIR_CROSS_GVN=0` 的已知收益转正；SQLite `--verify` Hash 不变；
     callgrind `FRAME_STORE/ADDR_CALC` 明显下降；`.text` 不增。
2. **帧基址与寄存器池（立即 −3% 左右）**
   - 评估并默认启用 `rsp_frame`（或等价释放 `%r13` 的方案）；
     优化 `rsp` 相对寻址编码（合并 SIB/短偏移、减少多余帧 `lea`）。
   - 验收：SQLite/Turing 配对 A/B 正收益、文本增长在预算内、全门禁通过。
3. **O3 内联代价模型止损 + O2 小函数内联增益**
   - 先保证 `O3 ≤ O2`（禁止把循环较大/被多调用点/高压力 callee 内联进大
     caller 热循环；把“O3 内联形状”收紧到有收益的 hot/tiny 场景）；
   - 用 PGO/静态循环权重 + caller 压力估计扩展 O2 对单调用点小 helper 的内联
     （图灵机 `search_card` 类候选），以 callgrind 动态 Ir 和运行时中位数验证。
   - 验收：图灵机 O3 从 456ms 回到 ≤ O2；SQLite O2 不回退；Hash 一致。
4. **比较/分支/扩展/拷贝的第一轮融合**
   - `mark_branch_only_cmps` 支持“定义 CmpSet 到分支间经过任意可移动指令”，
     或将 CmpSet 消费下沉到分支/选择，直接发 `cmp; jcc`；消除 `setcc + test`；
   - 利用 MIR 宽度/符号事实消除冗余 `movsxd/movzx`；
   - post-RA 消除更多可合并 `Mov`、call arg/return 搬移；目标先降
     `SETCC/EXTEND/REG_COPY` 各 20–40%。
   - 验收：新增强制 `cmp+je`/无 `setcc` 探针；callgrind 类别下降；全门禁。
5. **O0/O1 管线补齐（分两步，避免编译期回退）**
   - O1 在 `optimize_mir_ssa` 打开 SSA passes（先 `die/dbe` + 小规模 `sbcp/gvn`
     子集，按 A/B 增加；目标 O1 ≈ O2 运行代码，再靠 P0/P1 后端改进超过 gcc O1）。
   - O0 切 MIR + 只保留最便宜的 runtime AST passes（constant fold/cprop/DSE/
     dead store；不启用高成本 loop_opt/内联），用编译时间预算门控制；
     目标是 O0 运行时先进入 ≤ gcc O0，同时不显著拖慢 O0 编译。
   - 验收：四档编译期不得回到落后 gcc（当前 dcc 编译全面领先），运行 Hash
     一致，O0/O1 配对运行中位数改善。

### P1：核心中端与 RA 质量（4–8 周，决定能否从 1.3–1.45× 压到 ~1.0×）

6. **寄存器分配与 spill/帧流量重构**（对应 §2.2，预计贡献最大）
   - 动态权重（cycle/PGO/调用频率）驱动的 spill 代价；按基本块/循环做 live-range
     splitting，允许热块内重着色；
   - spill load 融合进 ALU/cmp/mov 内存源；spill store/load 窗口内转发、死 reload
     删除；call-window save/restore 与 callee-saved 的真实成本比较；
   - 常量/地址/`Convert`/单定义拷贝 remat；降低帧/栈动态读写从 3.3G 向 gcc 合并
     口径的 ≤1.5–2× 收敛。
   - 验收：VdbeExec 动态 `FRAME+STACK` 下降 ≥50%，SQLite O2 目标 ≤4.8s。
7. **真正的归纳变量/循环强度削减 + 循环规范化**
   - 实现 `ssa::passes::ivop`（或等价 SSA/MIR 实现）：pointer induction、
     `i*C`/`i+C` 强度削减、消除 signed index 扩展、循环前导数/不变式外提；
   - 与 `loop_rotate`/通用 backedge fallthrough 结合，消除 Turing 每次循环多出的
     `jmp`、减少分支；
   - `lmem`/AST `loop_opt` 引入寄存器压力/别名成本门，禁止把大量地址提升到热
     循环头制造 spill。
   - 验收：图灵机每轮指令数与 gcc 差 ≤1–2 条；SQLite 循环热点 `ADDR_CALC/BRANCH`
     明显下降；O3 开启受控 unroll 后 runtime > O2。
8. **统一内联器 + PGO/热点驱动决策**
   - 汇总 AST `function_inline`/`inline_more` 与 MIR `inline.rs` 为共享代价模型；
     输入：call-site 权重、caller/callee 大小、循环深度、估计的 caller live
     pressure、调用点数量、PGO hot/cold；输出：inline / noinline 或限制形状；
   - O3 的激进内联必须经过压力/收益门，避免把 helper 循环展开到热 dispatch 中。
   - 验收：SQLite/Turing O2/O3 均正收益，代码体积增长受预算。
9. **内存优化与数据流补齐**
   - SROA：非逃逸栈结构体/数组字段标量化，消除帧地址链；
   - alias/restrict/strict-aliasing 贯穿 load-store forwarding、字段级 DSE、
     跨块 load CSE（带压力门）；
   - 完善 memcpy/memset/小循环识别；`lmem` 用 alias/逃逸事实避免重复读；
   - 目标 `FIELD_LOAD/STORE` 与 `EXTEND` 差值各降 ≥40%。

### P2：中端算法与代码生成上限（8 周以上，跨过 gcc 线）

10. **O3 向量化、展开与 PGO 优化组**
    - 为可证明 unit-stride/无别名整数/浮点循环增加 SSE/AVX 向量化（按 target
      特性，保守 legality/alias）；受控 loop unrolling/peeling/软件流水；
    - 用 PGO `is_hot/is_cold` 驱动块布局、对齐、分支预测、函数冷热拆分与
      内联/展开阈值；消除 O3 代码膨胀与 I-cache 回退。
11. **MIR 表达力与机器层质量**
    - 扩展 MIR 显式事实：flags 消费、寄存器压力/remat 标记、内存寻址模式
      直接构造（base+index*scale+disp）、三操作数 `imul`/`lea` 成本模型；
    - 指令选择从“规则堆叠”转为局部成本模型（Lea vs add/shl vs mov，cmov vs
      分支、short encoding、mem operand）；peephole/布局/对齐/shrink-wrap 统一
      到 MIR 层，减少 `REG_COPY` 与多余分支。
12. **全档位运行目标与护栏**
    - 里程碑目标（编译后运行时，中位数）：
      - P0 后：SQLite O2 ≤1.30×（当前 1.46×），O3 ≤1.25×；图灵机 O3 回到 ≤1.5×；
      - P1 后：SQLite O2 ≤1.05×，O1 ≤1.05×，图灵机 O1/O2 ≤1.1×，O3 ≤1.0×；
      - P2 后：SQLite/图灵机 **O0–O3 全部 <1.0×**（目标 0.85–0.95×），
        同时保持当前编译期全面领先 gcc、RSS 不失控。
    - 每步跑 `make test`、`make opt-eq`、`make rex-hygiene`、`make clippy`、
      `make bootstrap`；运行时同批轮转 A/B（SQLite speedtest1、Turing，
      必须同 Hash）；callgrind 总 Ir 与 `FRAME/STACK/ADDR_CALC/EXTEND/REG_COPY/
      SETCC/BRANCH` 分类作为归因门禁；`.text` 与峰值 RSS 作副作用护栏。

## 4. 建议的第一步实验清单（可直接开工）

1. `gvn.rs` 中把 `CrossKey::Lea` 排除/加压力门；跑 SQLite 3 轮交替 A/B + callgrind。
2. 用 `DCC_MIR_RSP_FRAME=1` + 新的 GVN 做组合 A/B，确认 3–5% 叠加收益；
   检查 `.text` 与编译期。
3. 图灵机 O3 逐步关 `function_inline` / 调整 O3 inline 门，先锁定“O3 ≤ O2”；
   再评估 O2 对单调用点小 helper 的安全内联。
4. 在 `optimize_mir_ssa` 增加 O1 SSA pass 开关，先 A/B SQLite/Turing O1；
   同时评估 O0 最小 MIR+pass 集的编译/运行折中。
5. 按 `ir_category.sh` 给 `VdbeExec` 建 3 个固定验收探针：动态 `FRAME/STACK`
   操作数、`lea` 数、`setcc` 数，绑定到具体 IR/MIR pass，防止回退。


## 5. 实施结果（2026-12-26）

### 5.1 已落地实现

- **管线统一（O0/O1/O2/O3）**：x86_64 默认全档走 MIR；O0 在 MIR 路径运行最小、线性时间
  的 AST 清理集（`fold_constants` / `propagate_const_locals_in_conditions` /
  `fold_constant_branches` / `eliminate_unreachable`）后再跑 MIR；O1 在 MIR 路径运行
  完整 SSA pass（跳过 `vrp`/`jt`）。`DCC_MIR_FALLBACK` 不再关闭统一 SSA/MIR 路径，
  `scripts/upstream/bench_sqlite.sh` 与 `scripts/perf/bench_vs_gcc.sh` 移除了
  `DCC_MIR_FALLBACK=1` 默认导出，避免基准测到旧 AST 路径。
- **GVN / 重物质化 / 压力控制**：`mir/gvn.rs` 把 `Lea`/`Mov Imm` 等廉价可重物质化值
  限制为不跨块/不跨多路分支长期保活；`cross_dom_numbering` 不再把循环内地址提升到
  支配点，并按 NCD 限制廉价提升数量；主 GVN 结果跨多个后继块时保守放弃，减少大
  switch 热路径的帧溢出。
- **帧模型**：`rsp` 相对帧默认开启，释放 `%r13` 作为通用 callee-saved 分配池。
- **内联策略**：O3 限制不内联含循环的大函数（`body_cost <= 60`、loop-free）；
  O2/O3 允许满足 `inline_clone_body_ok` 的小 helper（`body_cost <= 30`、
  `call_sites <= 4`）内联，覆盖图灵机 `search_card` 类热 helper，同时避免把
  loop-free 小函数过早内联而破坏 nonnull/static-zero 折叠顺序。
- **MIR SROA / 栈局部量提升**：`mir/isel.rs::promote_stack_locals` 支持非逃逸单字段、
  多字段/结构体字段级标量提升；对地址逃逸到 call group 的槽位做调用边界内存同步，
  快速路径保持寄存器；`InlineAsm`/`Atomic` 直接引用的 slot 标记为不可提升。
- **Inline asm**：精确建模每条 asm 的 clobber 集合（不再把单条 asm 扩大为全部
  GP/XMM clobber），SQLite 热循环中 `pOp`/`pc` 可留在寄存器；补齐 MIR 路径
  `E0321` 输出存储冲突诊断，`mir::lower` 的诊断统一回传 codegen 诊断流。
- **寄存器分配**：callee-saved 优先级预着色、biased move hints（偏置消融决策）、
  XMM 跨 call spill/remat 代价决策，消除 SQLite 中约 854M 条 call-window
  `movsd` 保存恢复；保留 `DCC_MIR_RA_PRECOLOR` / `DCC_MIR_MOVE_HINT` /
  `DCC_MIR_XMM_SPILL` 等 A/B 开关。
- **Post-RA / 帧优化**：跨 CFG 冗余 `SpillLoad` 转发、branch-only `CmpSet` 融合为
  `CmpSetMem`、窄操作事实传播、冗余 widening `Convert` 降为 `Mov`、`Bswap16`
  利用 `narrow_upper_zero` 省 `movzwl`，以及 copy propagation。
- **内存 / 比较 / 分支融合**：lookahead 把单次 `Load` 融合进 ALU/Cmp/Cmov（含内存
  operand），修复链式比较 truth 折叠、分支下沉到 `cmp; jcc` 并消去布尔物化；
  `dse2` 不再把 `MemberStore/IndexStore` 当作整对象覆盖写，`slice_is_movable`
  把 `AddrOf` 基名纳入依赖屏障，修复统一路径的 DSE/移动正确性。
- **只读调用事实**：`MirFunction.no_write_calls` + 共享 `ProgramSigs`，让 MIR GVN 与
  内存转发在只读直接调用边界保留 load-CSE 事实。
- **SSA IVOP**：`ssa::passes::ivop` 实现乘常量强度削减（2 的幂→`Shl`；
  `2^a ± 2^b`→临时 `Shl` + `Add/Sub`，保持单定义 SSA）。
- **MIR 路径收口**：MIR 路径禁用 software pipelining；O1 跳过 `vrp`/`jt`；
  修复 `render_one.rs::decode_two_byte` 在无 REX 分支误把 ModRM 字节（如 `0x4c`）
  当 REX 解析导致 `-S` 输出 `movzwq (%rax,%rdx,1), %r12d` 的问题。
- **快照**：因统一 MIR 代码生成质量变化，更新 17 个
  `tests/disasm_snapshots_x86_64/*/expected.s` 与 5 个 `tests/fixtures/g10_*.sha256`
  （`g10_struct/float/builtin_lowlevel/string_const/stmt_expr`）；错误快照保持
  legacy 诊断格式，`e0321_asm_output_conflict.stderr.snap` 未变。

### 5.2 最终基准（同机实测）

SQLite 3.54.1（官方 `scripts/upstream/bench_sqlite.sh`，`COMPILE_ROUNDS=3`、
`RUN_ROUNDS=3`，`speedtest1 --verify --testset main,cte,orm,fp --memdb :memory:`，
中位数）：

| 档位 | dcc 编译 (ms) | gcc 编译 (ms) | dcc 运行 (ms) | gcc 运行 (ms) | dcc/gcc 运行 |
|---|---:|---:|---:|---:|---:|
| `-O0` | 9522 | 3598 | 5773 | 8371 | **0.690×** |
| `-O1` | 6555 | 10313 | 5671 | 4730 | **1.199×** |
| `-O2` | 9591 | 21365 | 5471 | 4032 | **1.357×** |
| `-O3` | 8768 | 28391 | 5472 | 4079 | **1.342×** |

8 个配置（gcc/dcc × O0–O3）全部通过 `Verification Hash` 一致性校验，哈希均为：

```
65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39
```

图灵机（官方 `scripts/perf/bench_vs_gcc.sh`，`REPEAT=2 ROUNDS=3`，单样本为 2 次
`bb5` 运行；四个正确性用例 `bb3/bb4/unary_add/bb5` 输出与 gcc-O0 完全一致）：

| 档位 | dcc 运行样本 (ms) | gcc 运行样本 (ms) | dcc/gcc | 单次约 (dcc/gcc, ms) |
|---|---:|---:|---:|---:|
| `-O0` | 250 | 471 | **0.531×** | 125 / 236 |
| `-O1` | 252 | 200 | **1.260×** | 126 / 100 |
| `-O2` | 221 | 177 | **1.249×** | 111 / 89 |
| `-O3` | 256 | 174 | **1.471×** | 128 / 87 |

Callgrind（SQLite O2，`speedtest1 --testset main --memdb :memory:`）：dcc 总 Ir
**20,281,928,274**（gcc **16,711,704,832**，1.214×），其中 `sqlite3VdbeExec`
**6,042,179,001**（gcc **5,352,615,233**）；相比本方案基线 dcc 25,447,259,498 Ir
下降约 20.3%。

### 5.3 门禁结果与残留差距

已通过：

- `make test`：6341 passed / 0 failed（含 `src/lib.rs` 4252、`integration` 1972、
  `errors` 26、`disasm_snapshot` 1、`g10_snapshot_baseline` 1、fixtures check/selftest）。
- `make opt-eq`：`0 OPT-DIFF / 0 COMPILE-FAIL`（compile-only=99 source-reject=6）。
- `make rex-hygiene`：1172 个夹具×档位组合全通过，零违规。
- `cargo clippy --all-targets -- -D warnings`：通过。
- `make bootstrap`：8 passed / 0 failed（字节级与语义级确定性均通过）。

未达成的目标（如实记录）：

1. **SQLite `-O1/-O2/-O3` 仍慢于 gcc**：现状分别约 1.20× / 1.36× / 1.34×；
   距“四档全面快于 gcc”仍差 20–36%。`-O0` 已快约 31%。
2. **图灵机 `-O1/-O2/-O3` 仍慢于 gcc**：现状 1.26× / 1.25× / 1.47×；`-O0` 快约 47%。
   O3 相比基线 2.55× 已大幅收敛，但仍高于 O2 约 16%，尚未满足 `O3 ≤ O2`。
3. **编译期口径**：SQLite `-O1/-O2/-O3` dcc 编译仍明显快于 gcc，但 `-O0` 因默认
   MIR + 最小清理集，编译 9522ms 慢于 gcc `-O0` 的 3598ms（运行期换取了
   O0 从 1.30× 降到 0.69×）。
4. **P1/P2 未完成项**：跨块 GVN/RA 的 live-range splitting、更激进 spill 重用、
   PGO/压力感知的统一内联器、循环规范化/backedge fallthrough、O3 受控
   unroll/peeling、SSE/AVX 向量化与机器层成本模型尚未全部落地；这正是剩余
   1.2–1.5× 差距的主要来源。
