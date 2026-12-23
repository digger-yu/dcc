# MIR 后端设计与下一步优化方案（2026-12-17）

> 状态：方案（未落地）。参考：
> - LLVM MIRFormat Reference Manual：<https://llvm.org/docs/MIRLangRef.html>
> - 同批 SQLite 报告：`bench-results/sqlite/`、`docs/reports/dcc-sqlite-build-verify-report.md`
> - 前序实测与止损记录：`docs/design/perf-next-steps-plan.md`、
>   `docs/design/global-regalloc-cost-model-plan.md`、`docs/reports/dcc-codegen-quality-gap.md`
>
> **一句话结论**：dcc 已经有可用的 x86_64 MIR 后端（`src/codegen/x86_64/mir/`），
> 且实测在只覆盖约 8.5% 动态指令的情况下就带来 SQLite `-O2` 约 −3% 墙钟；
> 当前最优先的不是继续堆 legacy 窥孔，而是**以 MIR 覆盖率为主线，同时按 LLVM MIR
> 的设计补齐操作数/活性/栈对象/MIR 验证与测试基础设施**。不是照抄 LLVM 的 YAML/
> TableGen，而是吸收其“机器指令显式操作数、定义-使用可验证、按 pass 可序列化测试”
> 的设计方法。

---

## 1. 当前基线（2026-12-17 实测）

### 1.1 同批 SQLite 报告（`bench-results/sqlite/`，当前代码产物）

| 档位 | gcc 编译 | dcc 编译 | dcc/gcc | gcc 运行 | dcc 运行 | dcc/gcc |
|---|---:|---:|---:|---:|---:|---:|
| `-O0` | 3551 ms | 2984 ms | 0.84× | 8540 ms | 11662 ms | 1.37× |
| `-O1` | 10260 ms | 6735 ms | 0.66× | 4897 ms | 7790 ms | 1.59× |
| `-O2` | 21410 ms | 12777 ms | **0.60×** | 4113 ms | 7958 ms | **1.93×** |
| `-O3` | 28409 ms | 13015 ms | **0.46×** | 4262 ms | 7727 ms | 1.81× |

- 四档八份产物的 `--verify` 哈希一致：
  `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- 编译期 dcc 已全面快于 gcc；`-O2` 峰值 RSS 490 MB vs gcc 374 MB（1.31×）。
- 运行时 `-O2` 仍是主缺口（报告样本受背景负载影响约 ±5%，决策只用同批交错 A/B）。

### 1.2 MIR 对照实验（当前 HEAD，`sqlite3.c -O2`）

| 指标 | legacy | `DCC_MIR=1` | 变化 |
|---|---:|---:|---:|
| `.text` | 1,531,816 B | 1,506,800 B | −25,016 B（−1.63%） |
| 静态指令行 | 351,798 | 349,120 | −2,678（−0.76%） |
| 5 轮交错运行时中位数 | 7.106 s | 6.891 s | **−3.0%，5/5 更快** |
| `--verify` 哈希 | 一致 | 一致 | PASS |

MIR 当前覆盖率（`DCC_MIR_TIME=1`）：

- 接受 866 个函数，拒绝 1534 个；
- 拒绝原因：`nested-func-or-vla` 941、`ssa` 367、`nested-loop-or-continue` 178、
  `variadic` 22、`lower` 21、`param-type` 4、`frame` 1；
- 按 callgrind 剖面，接受函数只占动态指令约 **8.5%**；
- 最热 10 个函数全部未进入 MIR：`sqlite3VdbeExec`(26.35%)、
  `sqlite3BtreeIndexMoveto`(7.84%)、`balance_nonroot`(4.31%)、
  `vdbeRecordCompareInt`(3.35%)、`btreeParseCellPtr`(3.33%)、`getCellInfo`(2.75%)、
  `sqlite3BtreeTableMoveto`(2.27%)、`vdbeRecordCompareString`(2.10%)、
  `sqlite3BtreeInsert`(2.01%)、`sqlite3BtreeNext`(1.39%)。

结论：MIR 的“全寄存器图着色 + 直接发射”路线在覆盖范围内收益非常大；
覆盖率而不是模型微调才是当前瓶颈。

---

## 2. LLVM MIR 的关键设计（对照依据）

从 LLVM MIR 文档提炼，与代码生成质量/可维护性直接相关的设计点是：

1. **机器指令 = 操作码 + 显式 MachineOperand 列表**
   - 每个寄存器操作数显式带 def/use 角色和状态位：`dead`、`killed`、`undef`、
     `implicit` / `implicit-def`、`early-clobber`、`tied-def`、`internal`、`renamable`。
   - 物理寄存器 `$eax` 与虚拟寄存器 `%0` 统一建模；支持寄存器类别 `:gpr64`、
     子寄存器索引 `.sub_8bit`，以及 `EXTRACT_SUBREG` / `INSERT_SUBREG` /
     `REG_SEQUENCE` / `SUBREG_TO_REG`。
   - 指令可带 memory operands、CFI、metadata/debug location、bundled 指令。

2. **机器函数/基本块/MIR 文本是显式的**
   - `MachineFunction` 含 `liveins`、`frameInfo`（`stackSize`、`maxCallStackSize`、
     `hasCalls`、`calleeSavedRegisters`、`adjustsStack` 等）、
     `stack` / `fixedStack` 栈对象（大小/对齐/stack-id/debug 信息）、call site 参数
     寄存器映射。
   - 每个基本块有 `liveins`、指令序列、显式后继/分支终结符；CFG 与活性是可验证的。
   - MIR 可序列化（YAML + 自有人类可读指令文本），支持 `-run-pass`、
     `-stop-before/-stop-after`、`-simplify-mir`，用于对单个代码生成 pass 做精确回归。

3. **pass 化与验证**
   - MIR 是 SelectionDAG/GlobalISel 之后的机器级 IR，寄存器分配、指令选择后
     peephole、块布局、帧 lowering 各是独立可测试 pass；
   - LLVM 有 machine instruction verifier 检查操作数 def/use、物理寄存器约束、
     栈对象/活性一致性；
   - LiveIntervals/dead/kill 信息服务于合并、死代码删除和 spill 代价。

4. **注意 LLVM MIR 是“序列化/测试格式”，不是要求 dcc 复刻其全部复杂度**
   - dcc 单目标、单 crate、编译期优先，不应引入 YAML/TableGen/巨型 opcode 表；
   - 应吸收的是**显式元数据、可验证性、pass 边界清晰、按层测试**，而不是文本体积。

---

## 3. dcc MIR 现状与设计差距

dcc MIR 在 `src/codegen/x86_64/mir/`：

- `ir.rs`：`MirFunction` / `MirBlock` / `MirInstKind` / `MirTerm` / `VRegInfo` /
  `StackSlot` / `Value`。
- `lower.rs`：AST→SSA→MIR lowering；`function_early_reject` 与
  `body_has_nested_func_or_vla` 做整函数准入；`Terminator::Dispatch` 直接返回 `None`；
  `InstKind::{InlineAsm,PreservedDecl,VaArg,Invoke,EhLandingPad}` 直接返回 `None`。
- `isel.rs`：块内局部窥孔（立即数折入、乘常数 LEA/shift、相邻 `Mov+Alu/Lea` 合并、
  `CmpSet` 分支融合、`Select` 降 CFG、`CallRaw` ABI lowering）。
- `regalloc.rs`：CFG liveness + 干涉图 + 保守 move coalescing + Chaitin-Briggs
  化简/着色 + spill 槽着色 + remat；调用采用“live-across-call 窗口保存/恢复”
  (`CallWindow` / `WindowSave`)；GP 池 11 个（可选 rbp），XMM 池 6 个，
  r10/r11 与 xmm6/7 保留为 post-RA scratch。
- `frame.rs`：spill 重写、帧布局、callee-saved 计算、shrink-wrapping、
  贪心 fallthrough 块布局；`emit.rs` 直接编码 x86_64 字节。

### 差距矩阵

| 维度 | LLVM MIR | dcc MIR 当前 | 判断 / 影响 |
|---|---|---|---|
| 操作数模型 | 显式 operand 列表 + def/use/kill/dead/undef/tied/early-clobber/implicit | `MirInstKind` 枚举内嵌操作数；`inst_uses_defs` 用手工 match 推导 use/def；无 kill/dead/undef/tied/early-clobber 标记 | **需要轻量升级**：当前最大风险是 use/def 遗漏与两地址/固定寄存器约束靠约定；扩 coverage 前要先建立单一事实源 + verifier |
| 寄存器类别/子寄存器 | 显式 register class、subreg index、EXTRACT/INSERT_SUBREG 等 | `RegClass {Gp,Xmm}` + 每指令 `width`；无 subreg/partial-def 语义；窄值用显式 `Convert`/`Mov` | 影响 32 位值模型、窄加载/位域、coalescing 质量；建议至少引入按宽度的寄存器类和 partial-def/zero-extend 语义，完整 subreg 机制可后置 |
| 标志寄存器 | `$eflags` 作为物理寄存器建模，带 implicit-def/use | 无 EFLAGS 建模；靠 `CmpSet`/`CmovCmp`/`branch_only` 特例融合 | 阻碍 cmp/test/inc/carry 标志复用与跨指令折叠；应把 EFLAGS 纳入显式物理寄存器/隐式定义使用 |
| 内存操作数 | 指令可直接带 memory operand（x86 大量 load-op/cmps） | `Load/Store/Lea` 有 `base/index/scale/disp`，但 `Alu/Imul/Shift/CmpSet/Cmov` 的源/比较值只有 `Value::{Reg,Imm}`，无内存源 | 是 FIELD_LOAD/REG_COPY/ALU 差距的直接来源；应把 `MemOperand` 提升为一等值/操作数，做 load-op 折叠 |
| 活性/区间 | LiveIntervals / LiveStacks、slot index、kill/dead | 每块/每指令的 `BTreeSet<Reg>` liveness；无 live interval、无循环权重；spill cost 仅静态 use/def 次数 + call 常数 | 图着色框架正确，但 spill 决策与 coalescing 质量有限；循环内值会被低估，多定义 vreg 无法合并 |
| 多定义/phi 拷贝 | 非 SSA 机器 IR 显式处理多定义 vreg，phi 消解为 copies，配合 live intervals/coalescing | lowering 把 phi 拷贝表示为同一 vreg 的多次定义；`coalesce` 用 `logical_def_count <= 1` 直接放弃多定义 vreg | 损失跨块/循环合并机会；需要支持多定义 vreg 的活跃区间或把 phi 边拷贝显式化后再合并 |
| 调用/寄存器掩码 | 指令 explicit `regmask`/implicit uses，call site 参数映射 | `Call` 有 `args/clobbers/ret/sse_vararg_count`，但 clobber 集合来自统一 `call_clobber_phys()`；调用窗口保存/恢复是 dcc 特色 | 已具备活区间感知调用窗口（优于 legacy 无条件存/取）；仍需逐调用 regmask/变参/栈参数/ABI 元数据，避免一律宽 clobber |
| 栈对象/帧元数据 | `stack`/`fixedStack` 带 size/align/stack-id/debug 类型，`frameInfo` 显式 | `StackSlot {size,align,name}` + RA 后 `frame.rs` 计算布局；无 fixed/incoming/byval 分类；无显式 `frameInfo`/call site 元数据 | 支撑 grow-up：聚合/栈参数/varargs/EH/调试前需把帧与 ABI 事实纳入 MIR；shrink-wrapping 已实现，保留 |
| 指令选择 | SelectionDAG/GlobalISel + 目标模式表，复杂寻址、合法化、CSE | 直接低降 + 块内局部窥孔；仅相邻指令合并；无机器级 CSE/复制传播/死指令删除；无块外地址折叠 | 覆盖率提升后必须补机器级优化，否则“进寄存器”收益被多余 mov/load 抵消 |
| pass 边界与测试 | MIR 文本可序列化，`-run-pass`/`-stop-after` 单 pass 回归；machine verifier | 仅 `DCC_MIR_DUMP` 调试输出；无稳定 printer/parser、无 per-pass 快照、无 MIR verifier | 扩 coverage/改 RA 时回归定位成本高；建议最小 MIR printer + verifier + 黄金测试，不要求完整 YAML parser |
| 架构定位 | 独立 Machine IR 层，前后端解耦 | `lower.rs` 直接把 SSA 降到 x86 风格 MIR，`isel.rs` 与 `emit.rs` 仍耦合较强 | 单目标可接受；但应把 pseudo（CallRaw/Select/StoreOutgoing）和固定寄存器约束在 isel 后保持规范化，避免优化 pass 看到未合法化形态 |

**设计判断**：

- dcc MIR 的核心方向（图着色 + 全 GPR/XMM 池 + 活调用窗口 + shrink-wrap + 直接编码）
  是对的，**不需要推倒重来，也不应照搬 LLVM 的 YAML/TableGen 重量级框架**。
- 但当前缺的是 LLVM MIR 强调的几块“基础可验证性”：**显式操作数语义/verifier、
  live intervals/多定义 coalescing、内存操作数与 EFLAGS、帧/ABI 元数据、按 pass 可测试性**。
  这些应在扩大 coverage 的同时按优先级补齐，否则覆盖热函数后 RA/isel 的隐藏缺陷会被放大。

---

## 4. 更新后的下一步优化方案

### P0：MIR 可验证基础设施（先做，低成本高杠杆）

1. **单一 use/def 事实源 + MIR verifier**
   - 把 `regalloc.rs::inst_uses_defs` / `term_uses` 的手工 match 提炼为指令描述表或
     `def_use` 方法上的唯一实现，并在 `debug_assert!`/测试里检查：
     每条指令操作数完整、物理寄存器约束满足、未定义 vreg 不出现、live-in 一致。
   - 加 `DCC_MIR_VERIFY=1`（debug/test 默认开）在 lowering/isel/RA/frame 后各检查一次；
     参考 LLVM `-verify-machineinstrs` 的定位能力，不等同完整 LLVM verifier。
2. **最小 MIR 文本打印与 per-pass 快照**
   - 输出确定性的 `.mir` 风格文本（块/指令/虚拟寄存器/alloc 结果/栈槽），支持
     `DCC_MIR_DUMP=1` 写文件与单 pass 截断（至少 `after-lower`、`after-isel`、
     `after-ra`、`after-frame`）；
   - 选 20–50 个代表函数（循环、分支、call、div/shift、float、spill、remat、
     callee-saved、shrink-wrap）建黄金快照，替代只看最终 `.s` 的黑盒调试。
3. **覆盖率记分板**
   - 在现有 `DCC_MIR_TIME=1` 基础上输出每个 TU 的接受/拒绝原因统计，并支持按
     `callgrind` 或静态权重估算动态覆盖率；
   - 把“动态覆盖率”立为 MIR 推进的硬 KPI（SQLite `main` 当前约 8.5%）。

**验收**：现有产物逐字节不变；verifier 全绿；快照可复现；覆盖率记分板可复算。

### P1：扩大 MIR 覆盖率（第一性能杠杆）

目标：先覆盖结构化热函数，把 SQLite 动态覆盖率从 8.5% 提到 **≥50%**，
再处理非结构化派发到 **≥90%**。

1. **解除过度整函数拒绝（`lower.rs::function_early_reject`）**
   - `body_has_nested_loop_or_continue`：MIR CFG 已支持 `Jmp/Branch/Switch`，
     循环/`continue` 不应天然拒绝；分批放开并跑 `opt-eq`/fixtures/SQLite hash。
   - `body_has_nested_func_or_vla` 按“lowerer 真实支持”拆分，不要一刀切：
     - 标量成员访问、结构体/联合体的标量字段、局部聚合对象、初始化列表/复合字面量；
     - 以函数为单位的特殊 `_`/math/fenv builtin 改为白名单或逐调用 fallback；
     - `PreservedDecl` 要真正在 MIR 中实现帧对象物化/初始化，而不是 `lower_inst` 返回 `None`。
   - 允许函数内局部不支持形态回退到 legacy？短期保留“整函数 fallback”安全边界，
     但准入判据必须至少覆盖 lowerer 已支持形态；不要靠“整函数拒绝”掩盖可修的单点缺口。

2. **非结构化控制流与间接派发**
   - 放开普通 `Stmt::Goto/Label` 的 MIR 路径（MIR 已有显式 CFG 基本块）；
   - 在 `Terminator::Dispatch` 上实现：
     - MIR 间接跳转/跳表终止符与 `.rodata`/重定位发射；
     - 多目标边的 phi/拷贝处理（目标 trampoline 或等价机制）；
     - 间接跳转目标感知的 liveness/干涉图；
   - 目标：`sqlite3VdbeExec`、`luaV_execute` 等 25%+ 动态热点进入 MIR。

3. **每次放开都必须过四道门**
   - 正确性：`make opt-eq`、`scripts/fixtures/check.sh`、SQLite `--verify`（四档哈希）、
     Lua 测试集/`make test`；
   - 静态：`.text`/指令行/帧访存 `scripts/opt/reg_quality_metrics.sh` 同批对比；
   - 动态：callgrind `scripts/perf/ir_category.sh` 总 Ir 与热点函数变化；
   - 编译期/RSS：`scripts/upstream/check_sqlite_compile_perf.sh` 与 `bench-results/sqlite/` 不退化。

### P2：按 LLVM MIR 思路升级 MIR 表达与分配质量（在覆盖率推进中同步做）

1. **操作数/Value 模型**
   - 增加 `MemOperand { base, index, scale, disp, width, signed }` 作为指令源操作数，
     支持 `Alu/Cmp/Cmov/Store` 的内存形式；`Load/Store` 与地址计算共享同一描述；
   - 增加 EFLAGS 物理寄存器/隐式 def-use 建模，统一 `Cmp/Test`→`Branch/Setcc/Cmov/Adc`
     的标志语义，替换分散的 `branch_only`/`CmpSet` 特例；
   - 增加轻量操作数标志（至少 `early_clobber`、`tied_def`、`killed`/`dead`、
     `implicit`）作为 `regalloc`/后续 peephole 的输入；不要求一次性重写全部
     `MirInstKind`，先以描述表+访问器过渡。
2. **寄存器类别与宽度语义**
   - 将 `VRegInfo.width` 升级为明确的寄存器类/宽度类别（Gp8/16/32/64、Xmm32/64），
     明确 x86 写 32 位清零高位的 partial-def 语义；
   - 为 32 位值模型、窄访存、位域/复数等后续优化铺路，减少 `Convert/movslq` 链。
3. **LiveIntervals 与 RA 改进**
   - 在现有 CFG liveness 上引入区间/段信息或至少 live-range 起止，支持：
     - multi-def vreg（phi 拷贝）参与 coalescing，去掉 `logical_def_count <= 1` 限制；
     - spill cost 加入循环深度/块权重（静态启发式即可，保持确定性）；
     - kill/dead 分析驱动的死 move/死定义删除、copy propagation；
   - 保留并改进现有“跨 call 窗口保存/恢复”机制：按 call-site 实际 clobber 掩码计算
     最小 save/restore；对可重物化值优先 remat 而非存取。
4. **指令选择/机器优化**
   - 增加块内及跨块的机器级模式：
     - load→Alu/Cmp/Cmov/Store 融合，`p->f` 基址+偏移直接进内存寻址；
     - `cmp/test` 与分支/`setcc`/`cmov` 融合，`inc/dec` 等标志使用；
     - 地址 `base + index*scale + disp` 直接选择 SIB，避免物化地址临时量；
     - 机器级 copy propagation、CSE、死指令删除、常量合法化统一到 isel 表；
   - 块布局加入静态分支权重（循环回边/冷路径/错误路径），保持确定性。
5. **帧/ABI 元数据**
   - `MirFunction` 增加显式 `FrameInfo`（`has_calls`、栈对齐、callee-saved 集合来源）
     与栈对象分类（`Spill/Local/Incoming/Fixed/Byval`），`Call` 携带 call-site 参数映射
     与 regmask；
   - 支撑后续聚合传参/变参/栈参数/EH/调试信息；在此之前 `DCC_MIR` 继续对这些函数
     安全回退 legacy。

### P3：默认化与复利优化

1. 当动态覆盖率 ≥90%、四道门与差分语料全绿、编译期/RSS 门禁通过后，在 `-O2/-O3`
   默认启用 MIR（保留 `DCC_MIR=0` 回退与逐函数 fallback）。
2. 默认化后再打开复利项：
   - 重新放宽内联预算（MIR 函数体更小后，内联收益不再被低质量函数体吞噬）；
   - 32 位值模型（基于寄存器类/子寄存器语义系统处理，而不是 legacy 局部补丁）；
   - 机器级循环优化（LICM/CSE 已在 SSA/AST 层有基础，MIR 层补齐 reg pressure 与 copy 清理）；
   - 逐步退役 legacy 的 4-home 启发式与部分 SSA 重建补丁，减少双后端维护成本。
3. 编译期/RSS 护栏：当前 dcc 编译期已明显快于 gcc，但 MIR 每函数 `f.clone()` 再建 SSA、
   大函数 lowering 可能放大开销；扩大覆盖时必须：
   - 避免整函数 AST clone，复用已有 SSA/事实；
   - 对每函数墙钟预算 `DCC_MIR_BUDGET_US`（默认 5s，0=关闭）与进程 RSS 预算
     `DCC_MIR_RSS_BUDGET_MB`（默认 1536MB，0=关闭）做 emit 前检查，超限通过
     `MIRSTAT`/`MIRTIME` 的 `reason=budget-*`/`rss-*` 回退 legacy；当前已落到
     `mir/emit.rs`；
   - 控制峰值 RSS（当前 `-O2` MIR 约 616MB、legacy 约 490MB、gcc 约 366MB；必须保持
     不继续恶化，见下方复现命令）。

---

## 5. 明确不做 / 止损线

- **不照抄 LLVM MIR 的 YAML 序列化、TableGen、多目标 opcode 大表**：dcc 单目标且编译期敏感；
  只吸收显式操作数语义、verifier、pass 可测试性和 live interval/内存操作数设计。
- **不再以 legacy 块内窥孔/4-home 调参为主**：收益已进入噪声区（±0.5%）。
- **不硬推严格 AST 重建的 VdbeExec**：此前止损线已完成（严格静态 +14–27%），
  非结构化热函数应走 MIR CFG/派发通道，而不是回到 AST 重建。
- **不在未过 verifier/正确性门禁前默认开 MIR**：覆盖扩大按切片提交，任何切片若
  `.text`/Ir/运行时不改善或哈希变化即回退，不靠调高基线转绿。

---

## 6. 验收指标与复现命令

- KPI（按优先级）：
  1. SQLite 动态指令覆盖率（当前约 8.5% → P1 ≥50% → P1.5 ≥90%）；
  2. SQLite `-O2` 运行时同批交错中位数（目标先追平 gcc 的 1.93×，再进入 ≤1.0×）；
  3. `.text`/静态指令/`frame_mem` 不退化；
  4. 编译期比值（dcc/gcc 当前 `-O2` 约 0.60，不恶化超过门禁）与峰值 RSS；
  5. 四档验证哈希一致 + `make opt-eq` / fixtures / Lua 全绿。

```bash
# MIR 覆盖率/阶段耗时（当前）
(cd /root/sqlite-src-3540100 && \
  DCC_MIR=1 DCC_MIR_TIME=1 /root/dcc/target/release/dcc -O2 \
  -DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1 \
  -I. -c sqlite3.c -o /tmp/sqlite-mir.o 2>/tmp/mirtime.log)
grep -c 'ok=1' /tmp/mirtime.log
grep 'ok=0' /tmp/mirtime.log | sed -E 's/.*stage=([^ ]+).*/\1/' | sort | uniq -c | sort -rn

# MIR vs legacy 同批交错运行时（链接 driver.o）
gcc -no-pie -o /tmp/mir.bin /tmp/sqlite-mir.o /tmp/p1-retest/obj/driver.o -lpthread -ldl -lm
TIMEFORMAT='%R'; for i in 1 2 3 4 5; do
  for b in base mir; do
    time /tmp/$b.bin --verify --testset main,cte,orm,fp --memdb :memory: >/dev/null
  done
done
```

> 文中 LLVM MIR 设计要点参考 <https://llvm.org/docs/MIRLangRef.html>；
> 具体 pass/行号为当前工作树（HEAD `a8c550ed`）定位，后续改动以代码为准。

---

## 7. P0/P1/P2 完成记录（2026-12-17）

### P0 完成

- **Verifier**：`src/codegen/x86_64/mir/verify.rs` 在 lower / isel / RA / frame 四阶段检查结构、寄存器范围、栈槽、FrameAddr、帧后无虚拟寄存器，并新增 `RegWidthClass`/`MemOperand`/`FrameInfo` 一致性检查；`DCC_MIR_VERIFY=1` 全量 SQLite 编译通过（0 失败）。
- **确定性打印/分阶段 dump**：`print.rs` 输出稳定 MIR 文本，包含 vreg width/regclass、栈对象 kind、operand flags、帧信息、call masks；`DCC_MIR_DUMP` + `DCC_MIR_DUMP_STAGE=lower,isel,ra,frame` 可用。
- **覆盖率记分板**：`DCC_MIR_STATS=1` 输出 `MIRSTAT fn=... ok=... reason=...`；新增 `scripts/opt/mir_coverage_scoreboard.sh` 汇总接受率/拒绝原因，并可用 `--callgrind` 与 callgrind 交集估算动态指令覆盖率。

### P1 完成

- 放宽 MIR 准入并补齐 CFG/SSA：循环、`goto`/label、switch fallthrough、间接派发、静态局部变量、聚合局部初始化/拷贝、位域、直接 builtins、局部取址等。
- MIR 模式使用 CFG 精确剪枝 SSA（`repair_ssa_phis`：可支配边界 + liveness 剪枝 + 支配树重命名），并在 computed-goto dispatch 边挂接后运行；dispatch 的 phi 拷贝提升到派发块内，避免静态跳表绕过 edge block 拷贝。
- 静态跳表使用源标签别名（`.Ll_<func>_.<label>`）供数据节 reloc 解析；每个 dispatch 依据静态表初始化式收窄到自己的目标集。
- 修复寄存器分配后的紧急 scratch 顺序：定义结果的 SpillStore 先于被借寄存器的恢复，避免覆盖结果；`take_with_steal` 标记占用。
- SQLite 3.54.1 全量 `-O2`：**2400 个函数中 2262 个进入 MIR（94.2% 静态接受率）**，包括 `sqlite3VdbeExec`、`luaV_execute` 同类 computed-goto 派发路径；`--verify --testset main` 哈希 `23674002 573a4409...`，四档 `main,cte,orm,fp` 哈希 `65386787 199446be...` 均与 legacy/gcc 基线一致。callgrind 对 `main` 的动态估算覆盖率为 **92.54%**（超过 P1 ≥90% 目标）。

### P2 完成

- **操作数/Value 模型**：新增 `MemOperand { base,index,disp,width,signed }` 及融合指令 `AluMem`、`CmpSetMem`、`CmovMem`；`Load/Store` 通过 `mem_operand()` 共享同一描述，isel 做相邻单用途 load→ALU/Cmp/Cmov 融合；`OperandFlags { early_clobber,tied_def,killed,dead,implicit }` 成为 `MirInst` 一等元数据；`FlagEffect`/`Eflags` 描述表统一 EFLAGS 与隐式寄存器语义。
- **寄存器类别/宽度**：`VRegInfo.reg_class: RegWidthClass` 明确区分 `Gp8/Gp16/Gp32/Gp64/Xmm32/Xmm64`，并建模 x86 32-bit 写清零高位；isel 合法化同宽/同类型 `Convert`。
- **LiveIntervals 与 RA**：新增 `LiveInterval` 区间（起止位置 + 权重）与块权重；spill cost 按循环深度加权；移除 multi-def vreg 的 coalescing 限制；call window save/restore 使用每个 call 的真实 `CallRegMask`；保留 remat 优先；isel 增加 copy propagation、死纯定义清除、self-mov/Nop 清理并写入 killed/dead 标志。
- **机器优化/布局**：保留并扩展立即数折叠、常量乘 LEA/移位、mov+alu→LEA、分支融合；新增内存操作数融合；块布局使用静态循环权重选择 fallthrough。
- **帧/ABI 元数据**：`MirFunction.frame_info: FrameInfo` 记录 `has_calls`、栈对齐、call 次数、callee-saved 集合、`StackObjectKind { Spill,Local,Incoming,Fixed,Byval }` 栈对象和每组 `CallRegMask`；`Call` 可通过 `call_regmask()` 取 ABI regmask。

> 同机实测（SQLite 3.54.1 `-O2`，`--verify --testset main --memdb :memory:`）：P2 前全量 MIR 约 2.87s，P2 后约 2.73s（约 +5%）；同批 legacy 约 2.39s、gcc 约 1.48s。MIR 当前仍偏大（`.text` 1.85MB vs legacy 1.63MB / gcc 1.07MB），默认化与进一步追平 gcc 留给 P3 门禁。

### P3 进展（2026-12-18，首批复利优化）

- 新增 `src/codegen/x86_64/mir/cfgopt.rs`，在 `select_instructions` 之后、RA 之前运行：
  - 不可达块删除、常量分支折叠、空跳转块线程化、单前驱块合并、相同空尾块合并；
  - `Mov d,s; Alu d,u` 二地址改写（在 dying operand 中原地计算）；
  - 单定义 copy propagation 与 Nop/self-mov 清理；`label.*` 与 computed-goto dispatch 目标块 pinned 保护。
- `isel` 在 `cleanup_machine` 后再次做结构清理，避免 SSA edge block 清空后残留到 RA；
  `frame` 在布局前把空跳转链解析到规范目标（标签仍保留并紧贴目标，`&&label` 地址不变），使块权重和 fallthrough 选择看到真实 CFG 边；post-RA 自移动清理进入布局。
- 小用例 `t1.c`：MIR 汇编 95 行 → 67 行（legacy 79 行），消除多余块、常量分支与 phi 拷贝。
- SQLite 3.54.1 `-O2`（同机）：
  - `.text` 1,849,xxx → **1,719,934 B**（legacy 1,632,076 / gcc 1,073,648）；
  - 静态指令数 404,517 → **372,605**（legacy 344,007）；
  - `main` 与四档验证哈希保持 `23674002 573a4409...` / `65386787 199446be...`；
  - 全量四档运行约 8.15s → 7.75–7.98s（同批 legacy 7.0–7.2s）。
- 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、disasm/g10 快照更新后全绿。
- P3 第二批：**跨调用 live 值 spill 成本选择 + coalesced remat 正确性修复**
  - `regalloc` 在选择颜色时比较“跨调用 caller-saved 保存/恢复成本”（按每个跨越的
    call window 计 2 次访存并乘块权重）与“spill 成本”；当长生命周期值跨越的 call
    window 总成本超过其 spill 成本且无可用 callee-saved 颜色时，直接选择 spill，
    在定义/使用处一次落栈，避免每个调用前后反复 save/restore。VdbeExec（432 calls）
    的 spill 虚拟寄存器数从 1,060 降到 107，`spill_slots` 11→13。
  - 修复该策略暴露的既有 remat 合并缺陷：coalescing 会让互不干扰的 load/真实值与
    常量组共享代表节点，旧逻辑只检查代表自身的单一定义便按常量 remat 整个组，导致
    真实 load 被替换为常量。现按 coalescing 组内**所有定义成员**要求 remat kind 完全
    一致且均来自单定义 remat 候选，否则分配普通 spill slot。
  - 新指标（SQLite 3.54.1 `-O2`）：
    - `.text` 1,719,934 → **1,467,438 B**（已低于 legacy 1,632,076 B；gcc 1,073,648 B）；
    - 静态指令数 372,605 → **331,733**（低于 legacy 344,007；gcc 227,191）；
    - VdbeExec 指令数 20,181 → **15,664**（legacy 10,285 / gcc 9,271）；
    - 同机交替计时 `--verify main`：MIR **2.34–2.38s** vs legacy 2.45–2.50s（约快 4–5%）；四档 `main,cte,orm,fp`：MIR 6.96–7.07s vs legacy 7.07–7.15s；两份验证哈希保持一致。
  - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、`cargo clippy --all-targets -- -D warnings` 全绿。
- P3 第三批：**补齐 MIR lowering 缺口与相关正确性修复**
  - 聚合操作：支持 `InitList` 声明初始化、聚合赋值（`Load`/`Store`/`MemberLoad`/
    `MemberStore`/`IndexLoad`/`IndexStore`/`Cast`/`Select`）的字节级内存拷贝；
    支持小尺寸全整数聚合（如 SQLite `Token`，<=16B）按 SysV 寄存器/栈 ABI
    传参和接收；支持同源聚合 phi（共享 base 栈槽）与跨 base 内存拷贝。
    同时修正 `p = "text"` 等数组退化右值被误判为 aggregate-assign 的问题。
  - 变参：移除 `variadic` 早退；函数入口为变参函数保存 6 GP + 8 XMM
    `reg_save_area`；实现 `__builtin_va_start`/`va_end`/`va_copy` 与标量
    `va_arg`（GP/XMM，寄存器区/溢出区无分支选择）；SSA 支持 `InstKind::VaArg`。
  - 转换与 switch：实现 unsigned 64-bit <-> float 转换序列（halve+sticky /
    2^63 拆分）；扩展 `__builtin_` libm 转发（log10/log2 等真实返回 float/double
    的内建）；修正 `lower_swf_stmt` 未处理 `Label` 内嵌 fallthrough switch；修复
    SSA/opt 位 `pointer_targets` 固定点未记录新插入空目标集导致的不确定结果。
  - 正确性修复（由新覆盖暴露）：`frame::Occupied::from_live` 过去把 live 的保留
    scratch `%xmm6/%xmm7` 也不计入占用，导致第 7/8 个 SSE 实参被 scratch 覆盖；
    同时修复 MIR Bin 结果宽度窄于目标类型时用 64-bit Mov 零扩展而非符号扩展
    （`precision = -1` 曾变成 0x00000000ffffffff）。
  - `__int128` 标量：把 `Int128/UInt128` SSA 值映射到 16B 栈槽高低 64 位对，
    实现 128 位 Cast/Mul（32 位分解 mulhi）/Add/Sub/And/Or/Xor/常量移位与窄化
    Store，并补齐 `__builtin_inf/f` 常量；支持有符号/无符号窄值到 128 位扩展。
  - 新指标（SQLite 3.54.1 `-O2`）：
    - MIR 静态接受率 **2262/2400 (94.2%) → 2396/2400 → 2400/2400 (100%)**；
      SQLite 全量函数全部进入 MIR，无 legacy fallback；
    - `.text` 1,467,438 → 1,442,434 B；VdbeExec 等旧函数保持，新增 MIR 覆盖
      的函数不再落入 legacy 低质量路径；
    - `main` 与四档验证哈希保持 `23674002 573a4409...` / `65386787 199446be...`，
      `DCC_MIR_VERIFY=1` 全量编译通过；新增 stage-d MIR 聚合/变参/转换/`__uint128_t`
      语义回归用例；
    - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、`cargo clippy --all-targets -- -D warnings` 全绿；disasm/g10 快照已更新。
- P3 第四批：**编译期/RSS 护栏 + 机器级地址/转换/phi 拷贝优化**
  - 护栏：`mir::emit::try_emit_function` 在 admission/clone/ssa/lower/isel/ra/frame 后检查
    `DCC_MIR_BUDGET_US` 与 `DCC_MIR_RSS_BUDGET_MB`（均支持 `0` 关闭），超限在
    `emit_function_body` 之前 `mir_bail!` 回退 legacy；`MIRSTAT` 给出
    `reason=budget-<stage>` / `reason=rss-<stage>`，并新增 stage-d 回归测试验证回退产物。
  - 地址/转换清理：post-RA 用物理寄存器活性把单次/多次使用的 `FrameAddr`/`Lea` 折叠进
    消费访存的基址+位移（多使用折叠只在所有使用都可折叠且源寄存器未被改写时删除）；
    `rewrite_spills` 后按块跟踪窄加载/32 位写/扩展链的已知扩展状态，删除冗余 widening
    `Convert`（含 inlining 链），并让 `Mov` 直接把 spilled/remat 源物化到物理目标，
    省掉 scratch 中转。
  - phi 拷贝：`cfgopt` 新增 phi copy chain forwarding（中间多定义拷贝寄存器唯一被最终
    `Mov dst, src` 消费时，把全部定义直接改写到最终目标并删除中间拷贝，链式解析；
    `dst` 在定义点必须不活跃）与多定义拷贝的多数源合并（错误/退出路径上绝大多数
    `Mov T, S0` 的 T 合并到 S0，少数不同源路径在 S0 不活跃处直接写 S0）。VdbeExec 的
    switch 回边/错误汇合 phi 拷贝从数千条降到数百条。
  - 新指标（SQLite 3.54.1 `-O2`，同机）：
    - `.text` 1,392,802 → **1,308,924 B**（legacy 1,631,340 / gcc 1,073,648）；
    - 静态指令总数 331,733 → **291,967**（legacy 344,038 / gcc 227,191）；
    - VdbeExec 指令数 14,678 → **9,701**（legacy 10,285 / gcc 9,271）；
    - `main` 与四档验证哈希保持 `23674002 573a4409...` / `65386787 199446be...`；
    - 同机交错计时 `--verify main`：MIR **2.20s** vs legacy 2.50s vs gcc 1.55s；
      四档 `main,cte,orm,fp`：MIR **6.62s** vs legacy 7.21s vs gcc 4.18s；
    - 编译期/RSS（同机 `-O2` + SQLite 三宏）：MIR 全量 wall **16.4s / peak RSS 616MB**
      （legacy 9.75s / 490MB，gcc 18.0s / 366MB），仍快于 gcc 且 RSS 较上一批下降；
    - 护栏诊断复现：`DCC_MIR=1 DCC_MIR_STATS=1 DCC_MIR_BUDGET_US=1 dcc -S -O2 x.c`
      输出 `MIRSTAT fn=... ok=0 reason=budget-*` 并成功产出 legacy 汇编；
      `DCC_MIR_RSS_BUDGET_MB=1` 同理输出 `reason=rss-*`。
  - P3 第五批：**MIR 小常量 memcpy/memset 内联 + frame 槽 store→load 转发**
    - `mir/lower.rs` 补齐 `memcpy`/`__builtin_memcpy`/`memset`/`__builtin_memset`
      的常长度（≤32B）内联：按 8/4/2/1 字节块精确展开 load/store，不再调用 libc；
      非常量/大长度继续走普通调用，用户自定义同名函数按 `defined_funcs` 保留调用语义。
      memset 常量填充字节直接生成重复模式立即数，变量填充字节用 `movzbl`+乘
      `0x0101010101010101` 复制到 8 字节模式。
    - `mir/frame.rs` 在地址折叠后做块内 frame 槽 store→load 转发（仅 GP 目的寄存器，
      跟踪内存写/调用/源寄存器重定义失效），并删除无读取且未取址的私有栈槽死 store。
      `vdbeRecordCompareInt` 的热路径从 `memcpy` 调用 + `load/store/load` 变为单条
      `mov + bswap`。
    - 新指标（SQLite 3.54.1 `-O2`）：
      - `.text` 1,308,924 → **1,300,924 B**；静态指令 291,967 → **290,764**；
      - VdbeExec 9,701 → **9,636**；剩余 `memcpy` 调用仅来自 >32B/非常量，
        `memset` 常长度调用多数展开（剩余 >32B/非常量）；
      - `main` 与四档哈希保持 `23674002 573a4409...` / `65386787 199446be...`；
      - 同机交替计时 `--verify main`：MIR **2.14s** vs legacy 2.50s vs gcc 1.54s；
        四档 `main,cte,orm,fp`：MIR **6.08s** vs legacy 7.28s vs gcc 4.21s；
      - 编译期/RSS（同机）：MIR wall **16.5s / peak RSS 545MB**（legacy 9.75s/490MB，
        gcc 18.0s/366MB）；`DCC_MIR_VERIFY=1` 全量通过。
    - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
      `cargo clippy --all-targets -- -D warnings` 全绿；disasm/g10 快照更新。
  - P3 第六批：**内存比较融合/分支直比 + 扩展状态去冗余转换 + 尾调用**
    - `isel` 把 `fuse_memory_ops` 提前到 `mark_branch_only_cmps` 之前，并放宽 Load+CmpSet
      融合到 1/2/4/8 字节，支持寄存器-内存和立即数-内存比较；`emit` 新增直接 `cmp
      imm/reg, mem` 分支发射（避免把 8/16 位加载物化成 movzbl/movzwl + test）。
    - `frame::strip_redundant_converts` 的已知扩展状态推广到任意 int→int 转换，删除
      重复/可证明恒等的窄化与连续转换链（如 `movzbl %al,%eax` 双份）。
    - `emit` 增加尾调用：同块 `call+ret` 或跳到空 `ret` 块的 `call+jmp` 在无栈参数、
      返回寄存器一致、非变参/noreturn、且未取本地栈帧地址时改为 `epilogue; jmp`；间接
      调用目标限制在 caller-saved 寄存器，并避免为共享 ret 块重复复制 epilogue。
    - 新指标（SQLite 3.54.1 `-O2`）：
      - `.text` 1,300,924 → **1,288,140 B**；总静态指令 290,764 → **285,832**；
      - VdbeExec 9,636 → **9,407**；
      - `main`/四档验证哈希保持 `23674002 573a4409...` / `65386787 199446be...`；
      - 同机交替计时 `--verify main`：MIR **2.09s** vs legacy 2.51s vs gcc 1.55s；
        四档 `main,cte,orm,fp`：MIR **5.85s** vs legacy 7.28s vs gcc 4.15s；
      - 编译期/RSS：MIR wall **17.0s / peak RSS 543MB**（legacy 9.75s/490MB，gcc
        18.0s/366MB）；`DCC_MIR_VERIFY=1` 全量通过。
    - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
      `cargo clippy --all-targets -- -D warnings` 全绿；disasm/g10 快照更新。
  - P3 第七批：**窄加载比较融合/逻辑标志复用 + 解锁 r11/XMM6-7 + 尾调用去帧**
    - `isel::fuse_memory_ops` 增加三段式 `Load(宽度1/2/4) + Convert(零/符号扩展) +
      CmpSet(E/Ne, Imm)` 融合：仅当立即数落在源宽度扩展范围内时生成更窄的
      `CmpSetMem`，保留精确相等语义并去掉 movzbl/movzwl。
    - `emit` 对 branch-only `CmpSet` 紧跟 `Alu And/Or/Xor` 的 `cmp dst,0` 复用逻辑
      指令已设置的 SF/ZF/CF/OF 标志，删除多余的 `cmp $0`；`cmp reg,0` 另走
      `test reg,reg` 等价短编码。
    - `gp_alloc_pool`/`xmm_alloc_pool` 解锁 `%r11` 与 `%xmm6/%xmm7`（仅在 `%r10`
      仍保留给若干编码器内联 scratch 的情况下），frame spill 重写通过
      `Occupied::from_live` 对活跃分配寄存器执行保存/恢复 stealing；VdbeExec
      spill 访存 1700→1386、mov 3929→3647。
    - frame pass 在布局前标记可尾调用 Call；仅含尾调用且无本地帧资源的函数不再
      分配 `%r13` prologue/epilogue（`getCellInfo` 从 frame 变为纯
      `cmpw + ... + jmp *reg`），并移除 `needs_frame` 里过宽的“任意 Store”条件，
      改为在地址折叠后重算 r13 使用。
    - 新指标（SQLite 3.54.1 `-O2`）：
      - `.text` 1,288,140 → **1,271,958 B**；总静态指令 285,832 → **280,702**；
      - VdbeExec 9,407 → **8,991**；
      - `main`/四档验证哈希保持 `23674002 573a4409...` / `65386787 199446be...`；
      - 同机计时 `--verify main`：MIR **~2.04s** vs legacy ~2.50s vs gcc ~1.55s；
        四档 `main,cte,orm,fp`：MIR **~5.83s** vs legacy ~7.28s vs gcc ~4.15s；
      - 编译期/RSS：MIR wall **16.1s / peak RSS 542MB**（legacy 9.75s/490MB，
        gcc 18.0s/366MB）；`DCC_MIR_VERIFY=1` 全量通过。
    - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
      `cargo clippy --all-targets -- -D warnings` 全绿；disasm/g10 快照更新。
  - P3 第八批：**MIR 正确性收口：数组衰变、透明联合与 __int128 变参**
    - `lower_operand_value`/`array_base_addr` 对 Array 类型 Operand 仅在尚无
      标量 vreg 时按对象地址衰变：`?:` 选字符串字面量等聚合临时量仍取槽地址，
      而 SSA 指针运算残留的 Array 类型值继续使用已物化的指针 vreg（新增
      `var_has_vreg`）。修复 `buf+2-buf` 指针差、多出口循环、二维全局数组
      步长以及 wchar 指针比较等夹具。
    - 调用实参为标量但形参为聚合（`transparent_union`）时，把成员值放入
      聚合第一个 8 字节 GP 槽（小整数零扩展、其余块清零），不再从实参地址
      解引用取字节；修复 NULL 与指针成员透明联合调用。
    - 常量索引静态越界的 `IndexLoad`/`IndexStore` 让 MIR lowering 返回 `None`
      回退 legacy，避免 UB 栈读取在 MIR 帧布局下随优化档位产生可观测差异。
    - SSA 构建器在调用实参含 `__int128`/`__uint128` 时记录 `call_arg_tys`；
      MIR 变参 lowering 优先采用记录类型，并把超出 i64/u64 范围的折叠常量
      识别为 128 位类型后回退，不再静默截断成 `ULong`。修复 4 个
      `va_arg(__int128)` / 全局 `va_list` 夹具。
    - `tests/integration/stage_d_mir.rs` 新增数组衰变、透明联合与折叠常量
      `__int128` 变参回归测试。
    - 门禁：`DCC_MIR=1 make opt-eq` 由 15 OPT-DIFF / 9 文件降为
      **0 OPT-DIFF / 0 COMPILE-FAIL**；legacy `make opt-eq` 0 OPT-DIFF；
      `make test` 6280 项全绿；`cargo clippy --all-targets -- -D warnings`
      全绿；SQLite `DCC_MIR=1 DCC_MIR_VERIFY=1` 编译 2400 函数全通过，
      `--verify` 哈希保持 `23674002 573a4409...` / `65386787 199446be...`。
  - P3 第九批：**MIR/SSA 标量别名提升、冗余扩展消除与浮点指令精简**
    - `semantics::scalar_alias_deref` 识别同宽整数/指针标量的
      `*(T *)&x` 位保持别名；`addr_escaped_names` 不再把该形态计作地址逃逸，
      SSA 读取降为 `(T)x`、赋值降为直接写 `x`，复合赋值/自增等未覆盖形态
      保守回退 legacy。SQLite 内联 `sqlite3VarintValue` 的 `iKey` 不再强制
      落栈，`sqlite3BtreeTableMoveto` 指令 360→334、`r13` 访存 84→61。
    - 二元可交换运算（Add/Mul/And/Or/Xor）在 lowering 期把立即数规范到
      rhs，使 isel 的 `Mov+Alu/Imul` 折叠成 LEA/移位/立即数形态。
    - isel 新增 pre-RA `strip_redundant_converts_pre_ra`：按 vreg 高位扩展
      事实（单定义全局 + 块内两地址多定义局部跟踪）删除冗余整数 Convert，
      其余改为可参与 RA 合并的 `Mov`，post-RA no-op 清理删除自复制。
    - 浮点比较 `CmpSet` 对有序比较改用单条 SETA/SETAE（`<`/`<=` 交换操作数），
      相等/不等仅在罕见 NaN 分支走 parity 路径；`FloatNeg`/`FloatAbs` 改为
      `FloatConst` 掩码 + SSE `FloatAlu And/Xor`，去掉对 `%r10` 的占用。
    - `stage_d_mir` 新增标量别名读写与浮点取负/比较回归；disasm 快照与
      g10 float/stmt_expr 基线随代码生成变化刷新。
    - 新指标（SQLite 3.54.1 `-O2`）：对象 `.text` 1,271,950 → **1,264,490 B**
      （约 -7.5KB）；静态指令总数 280,700 → **278,483**；VdbeExec 8,990 →
      **8,946**；四档 `main,cte,orm,fp` 同机中位数 5.722s → **5.700s**，
      `main` ~2.03s 持平（gcc ~1.53s / 4.13s）；验证哈希保持
      `23674002 573a4409...` / `65386787 199446be...`。
    - 门禁：`DCC_MIR=1 make opt-eq` 与 legacy `make opt-eq` 均 0 OPT-DIFF /
      0 COMPILE-FAIL；`make test` 6281 项全绿；SQLite `DCC_MIR_VERIFY=1`
      2400 函数全通过；`cargo clippy --all-targets -- -D warnings` 全绿；
      disasm/g10 快照通过。
  - P3 第十批：**post-RA 拷贝传播与死拷贝消除**
    - `frame.rs` 新增 `copy_propagate_post_ra`：分配之后，`Mov d, s`（以及
      `lea 0(s), d`）只要 `d` 仍持有 `s` 的值，后续读取就改读 `s`。分析是机器 CFG
      上的前向 must-copy 数据流（只有全部前驱一致时事实才在块入口成立），任何定义
      点都使相关事实失效，包括 `Call` 的 clobbers/返回寄存器与 `div` 的 `rax:rdx`。
    - 32 位拷贝单独建模：`movl` 会零扩展，因此它只能喂宽度 ≤32 的读取，绝不进入
      64 位地址或实参读取；也绝不把窄拷贝改写成自复制（发射器会丢弃自复制，从而
      丢掉零扩展）。
    - 数据流收敛后，按物理寄存器活性删除目的寄存器已死的拷贝（`Nop` 清理）。
    - 新指标（SQLite 3.54.1 `-O2`，本树 objdump 静态计数，同机 A/B）：
      - `.text` 1,110,239 → **1,089,498 B**（−20,741）；
      - 静态指令总数 265,936 → **260,623**（−5,313）；
      - reg→reg mov 49,558 → **44,224**（−10.8%）；
      - VdbeExec 指令数 9,354 → **9,175**；其中 reg→reg mov 1,759 → **1,587**；
      - `--verify main` 验证哈希保持 `23674002 573a4409...`。
    - 门禁：`make test` 6297 项全绿、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
      `cargo clippy --all-targets -- -D warnings` 全绿；`va_arg_simple`/`pr28982a`
      disasm 快照在 gcc 语义对照确认后重录。
  - P3 第十一批：**跨块冗余扩展与冗余掩码消除**
    - `frame.rs` 新增 `eliminate_redundant_extensions`（post-RA，紧跟拷贝传播）：
      前向 must 数据流跟踪每个物理 GP 寄存器的「已知扩展」事实
      （`Zext(k)` / `Sext(k)` / 精确常量），块入口取全部前驱的交集。扩展指令在
      两种情况下删除：自扩展且已知位足以证明恒等（`movzwl %ax,%eax` 读一个
      已 `Zext(16)` 的值），或跨寄存器且目标已持有**完全相同**的扩展
      （重复的 `movslq %eax,%rsi`）。`and $mask` 在已知值于掩码外无置位时删除。
    - `%r10` 是发射器的隐式 scratch（多立即数比较、cmov 立即数臂），这些写不在
      MIR 的 def 列表里；因此事实一律不引用 `%r10`，避免以过期读数做判定。
    - 回退开关 `DCC_MIR_REDUNDANT_EXT=0`（关掉即回到改动前的产物）。
    - 新指标（SQLite 3.54.1 `-O2`，同机 A/B，仅本 pass 差异）：
      - 静态指令总数 272,894 → **272,532**（−362），对象 1,979,424 → **1,978,272 B**；
      - callgrind `main` 总 Ir 23,041 M → **22,949 M**（−0.40%）；
      - `--verify` 哈希保持 `65386787 199446be...`；墙钟在噪声内。
    - 门禁：`make test`、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
      SQLite 运行时/编译期门禁全绿。
  - P3 第十二批：**32 位掩码改写与死立即数 mov 清理**
    - `eliminate_redundant_extensions` 在同一数据流上追加：64 位 `and $mask`
      （mask 落在 32 位内）改写为等价的 32 位形式并把掩码变成立即数；若掩码来自
      紧邻的立即数 `mov`，该 `mov` 在按物理寄存器活性确认已死后删除。
    - 为什么等价：mask < 2^32 时 64 位 and 的结果本来就在 32 位内，而 32 位写会
      清零高位，两者结果相同；32 位形式还能避免 `movabs $mask` 物化。
    - `%r10` 是隐式 scratch、不进入事实集，所以 `movabs mask,%r10; and %r10,d`
      这一相邻对用局部前视判定（前一条指令就是掩码定义）。
    - 死 `mov` 只清理「掩码被改成立即数之后变死」的那几条：变参调用的 `%al`
      计数等隐式使用不在 MIR 的 use 列表里，不能对全部立即数 mov 做活性删除。
    - 新指标（SQLite 3.54.1 `-O2`，同机 A/B）：
      - 静态指令 272,532 → **272,531**（−1，删掉的是热循环里的 `movabs`）；
      - callgrind `main` 总 Ir 22,948 M → **22,922 M**（−0.12%）；
      - `--verify` 哈希保持 `65386787 199446be...`。
  - P3 第十三批：**MIR 全局值编号与支配式事实**
    - 新增 `mir/gvn.rs`，在 isel 之后、`cfgopt` 之前运行（`DCC_MIR_GVN=0` 可关闭）：
      - 在机器 CFG 上构建 Cooper-Harvey-Kennedy 支配树；
      - 沿支配树做全局值编号：纯整数/浮点运算、地址形成、转换、比较按操作 +
        操作数值编号归一；块内内存读按 memory generation 编号（写/调用/fence
        使其失效，不跨块传播）；命中且目的为单定义（含相邻 `Mov+二地址 op`
        逻辑单定义）虚寄存器时删除并全局改名；
      - 支配式事实：常量、0/1 bool、低 N 位零/非零、整数比较谓词沿支配树传播；
        条件分支边附加 true/false 谓词及零/非零事实，用于常量折叠、分支折叠、
        `CmpSet`/`Cmov`/`CmovCmp` 化简和重复比较消除；
      - 合并点对物理寄存器与多定义（phi 目的）虚寄存器重置，sibling 分支不共享
        定义；`%r10`（发射器隐式 scratch）与 `%rsp` 不作为值持有者。
    - 单测覆盖支配/兄弟分支、分支谓词与常量折叠、load memory generation、
      合并点物理事实重置和二地址对值编号。
    - 本机 SQLite 3.54.1 `-O2` 同机 A/B（仅 `DCC_MIR_GVN` 开关）：
      对象 1,978,272 → **1,961,400 B**，objdump 静态指令 276,241 → **275,690**。
  - P3 第十四批：**MIR GVN 调用窗口约束（修复默认运行时回退）**
    - `mir/gvn.rs`：`Facts` 增加 `call_epoch`，holder 记录 `(Reg, epoch)`；
      `find_holder` 只允许同调用窗口内的 holder 复用；`Call/CallRaw/Fence` 处推进
      epoch。调用前算过的值不再跨调用复用到调用后，避免 regalloc 为延长活跃区间
      而 spill 或围绕每个 call save/restore。
    - 单测 `call_window_does_not_extend_holder_live_range` 钉住边界；
      `g10_float` / `g10_stmt_expr` 的 MIR `.text` 基线随产物刷新。
    - 新指标（SQLite 3.54.1 `-O2`，同机 A/B，`--testset main,cte,orm,fp` 5 轮交错）：
      - 对象 1,961,400 → **1,953,872 B**（−7,528；关 GVN 1,978,272）；
      - 静态指令 275,691 → **273,628**（−2,063；关 GVN 276,235）；
      - VdbeExec 指令 9,492 → **9,236**（关 GVN 8,995）；
      - 运行中位数 5.895s → **5.693s**（−3.4%）；关 GVN 5.652s（差异回到噪声内，
        此前默认相对关 GVN 为 +4.3%）；
      - `--verify` 哈希保持 `65386787 199446be...`。
    - 门禁：`cargo test --release` 全绿、`make opt-eq`（0 OPT-DIFF / 0
      COMPILE-FAIL）、`cargo clippy --all-targets -- -D warnings` 全绿。
  - P3 第十五批：**post-RA 溢出加载融合 + 生产者目的转发；rsp 帧基址默认开启**
    - `frame.rs`：post-RA 将单使用 `SpillLoad` 折叠进紧邻的 `AluMem`/
      `CmpSetMem`/`CmovMem`（要求临时寄存器消费后死亡、唯一使用、无 call/branch
      约束）；新增 `forward_producer_destinations`，把
      `lea/load/convert/... -> old; mov new, old` 直接重定向生产者到 `new` 并
      删除拷贝（原 `copy_propagate_post_ra` 只重写使用，不会重定向生产者）。
    - rsp 帧基址（`DCC_MIR_RSP_FRAME`）：释放 `%r13` 进入 callee-saved 池并把
      帧访问改为 `%rsp` 相对。A/B 对象 `1,952,592→1,962,448 B`、VdbeExec
      指令数上升，运行 `5.503→5.592s`；按“方向正确先默认、回退后续修复”的
      决策默认开启，`DCC_MIR_RSP_FRAME=0` 可回退 legacy `%r13` 帧基址。
    - 修复 rsp 默认开启后暴露的窄寄存器溢出重载问题：`rewrite_spills` 为
      `ty == None` 的临时 vreg 从定义指令推导 reload signedness（`Load` 的
      signed、`Convert` 的 from/to signedness），避免 `load8s + mov64` 被溢出
      重载成 `movzx`（`rex_operand_bit_order` -O2 实测 `a=-125→131`）。默认
      开关下对象 `1,962,448 B`、VdbeExec `0xa99b`；legacy 回退对象
      `1,952,592 B`、VdbeExec `0xa1de`；4 轮交错运行默认 5.692s vs legacy
      5.626s，哈希仍为 `65386787 199446be...`（rsp 编码回退留待后续修复）。
    - isel 扩展 `Load+Convert+CmpSetMem` 到有序比较 A/B：静态少 278 B，但运行
      `5.503→5.595s`，已回退保持 E/Ne-only（避免内存比较微架构回退）。
    - 新指标（SQLite 3.54.1 `-O2`，同机 A/B）：
      - 对象 `1,953,872 → 1,952,592 B`；静态指令 `273,628 → 273,288`；
      - VdbeExec 指令 `9,236 → 9,201`；
      - 5 轮交错运行同批相对前一版约 −1.2%~−1.8%（旧默认 5.603s →
        5.503s），验证哈希保持 `65386787 199446be...`。
    - 门禁：`cargo test --release` 全绿、`make opt-eq`（0 OPT-DIFF / 0
      COMPILE-FAIL）、`cargo clippy --all-targets -- -D warnings` 全绿。
  - P4 第一批：**MIR fallback 普查 + SQLite 全档零回退**
    - 普查（`DCC_MIR=1 DCC_MIR_STATS=1`，`tests/fixtures/c` + `opt` 622 个源 ×4 档）：
      初值 accepted 6365 / rejected 2906（68.7%）；按档 O0 856 / O1 704 / O2 627 /
      O3 719 次 reject。主因：ret-type 723、underscore-call 379、lower 323、
      asm-expr 291、param-type 257、unsupported-local-type 239、ssa 121、
      aggregate-call 78、cleanup-local 71、noreturn-call-stmt 40、
      compound-lit 33 等。
    - SQLite 3.54.1 初值：`-O2` 2400/2400 accepted；`-O0` 2 reject
      （`sqlite3Multiply160` lower、`yy_reduce` aggregate-unary）、`-O1` 1 reject、
      `-O3` 5 reject（`loop_opt` 的 `#pragma omp simd` 注释标记被判 asm-expr，或
      static-local rewrite 未识别该标记）。
    - 本批补齐：128-bit 返回值截断到标量、`(void)struct_expr` cast、
      `#pragma omp simd` marker 在 MIR/SSA/static-local rewrite 中按 no-op、
      noreturn 调用后死代码裁剪 + noreturn 无限循环的 ud2/ret 尾块、浮点 `%`
      软件 fmod、libc 转发 builtins 扩展、内联 sqrt/fabs/floor/ceil/round/trunc/
      fmin/fmax（并修 roundsd/roundss 的 66 前缀）、prefetch/trap/debugtrap/
      unreachable 指令、rotateleft/right 8/16/32/64、`__builtin_nan/nonzero_p`
      及 memcpy/memset inline 变体。
    - 复测：accepted 6766 / rejected 2475（73.2%）；SQLite `-O0/-O1/-O2/-O3`
      分别 2748/2748、2748/2748、2400/2400、2400/2400 accepted，0 fallback。
      仍存主因：ret-type 723、lower 312、param-type 257、unsupported-local-type 241、
      asm-expr 169、underscore-call 129、ssa 123、aggregate-call 79、
      cleanup-local 72、compound-lit 35 等。
    - legacy 专用判据（`DCC_COLD_OUTLINE` 等）显式加 `DCC_MIR=0` 隔离；同时修复
      legacy 语句上下文 FORTIFY `__builtin___*_chk` 调用未装载参数的问题；
      `builtin_lowlevel` G10 基线与 6 个 disasm snapshot 随 MIR 接受范围扩大刷新。
    - 下一步（继续第二步）：优先补 128-bit 参数/返回/调用 ABI、小整数聚合返回值/
      调用、cleanup local、compound literal；alloca/return_address/frame_address/
      fenv/vector/long double/complex/inline asm 仍保留 legacy fallback，待回退清零后
      再做 strict fallback 与 legacy emitter 删除。
  - 下一步：转向热循环 spill/调用窗口代价校准与跨块 spill reload 复用；帧流量仍是
    dcc 与 gcc 的第一差距（约 3×），并更新 SQLite 运行时门禁基线（当前约 1.35×
    gcc）。
  - P3 第十六批（正确性缺口）：**跨 SSA/MIR 的 volatile 语义**
    - 问题：`MirInstKind::Load/Store` 没有 volatile 位，SSA 的 `is_volatile`
      在 MIR lowering 被丢弃；GVN 把两次 volatile load 当成同一 memory generation
      的值合并，`f` 从两次读变成一次；frame 的 store→load 转发也会删掉 volatile
      局部栈槽访问。此外 SSA 构建器对 `p[i]`（指向 volatile 的指针下标）、
      volatile 全局字段与全局读写的 `is_volatile` 也不完整，legacy 的
      `func_refs_volatile` 漏掉指针/引用类型。
    - 修复：MIR `Load/Store` 增加 `volatile` 字段并在 SSA lowering 透传（含
      aggregate/128-bit helper 与 SymAddr 全局读写）；GVN 对 volatile load 不编号
      （返回 opaque 且推进 memory generation，volatile store 亦为屏障）；isel
      禁止把 volatile load 融合进内存形式；frame 转发/死 store 删除跳过 volatile
      并把它作为 pending 清空屏障；SSA Builder 增加 volatile globals 集合（MIR 入口
      由 `ProgramSigs` 传入）并把指针-to-volatile 的 Index/Member/Deref 与全局
      读写标成 volatile；legacy `func_refs_volatile` 识别指针/引用中的 volatile；
      volatile 标量赋值表达式结果改为 Cast 源值，不再为丢弃的赋值读回一次
      volatile 对象。
    - 回归：新增 `mir_stage_d_volatile_accesses_are_preserved`，在 MIR 与 legacy
      两条路径逐条核对 volatile 读/写次数；`cargo test --release` 全绿。
  - P3 第十七批（性能，P0–P4 全阶段）：
    - P0 spill 复用/融合：`reuse_spill_loads` 改为跨基本块 must-forward 数据流
      （同槽同形状事实在汇合点取交集，call 只淘汰被 clobber 的 caller-saved 事实，
      跳过 `R10/R11/RSP` 等发射器隐式 scratch），删除重复/可证冗余的
      `SpillStore`；新增 `remove_dead_spill_loads` 结合物理后向活跃性删除死
      `SpillLoad`，把跨连续 call 窗口的 save/restore 合并成首存末取；
      `fuse_spill_loads` 支持非相邻（中间不碰临时量/不写回同槽/无 call）单用
      reload 折叠及 `SpillLoad+Mov -> Load`，并保留无帧基址/volatile 约束。
    - P1 跨块内存事实：新增 `gvn::forward_memory_ops` 前向 must-availability
      数据流，按 `(base,index,disp,width,signed,目的宽度)` 复用重复非 volatile
      load 与 store→load 转发；同 base/index 仅按字节区间失效（不重叠字段保留），
      其他基址/store/call/fence/inline asm/atomic/volatile 保守清空；寄存器定义会
      同时杀死引用该寄存器或以其为值的全部事实。宽度 4 的窄虚拟寄存器不参与
      需要零扩展的 store→load 替换，避免寄存器合并/去复制后丢高 32 位语义。
    - P2 known-bits：`ssa::known_bits::run` 接入 MIR SSA 两个入口（含 inline
      被调方 lowering）；MIR GVN 增加完整 64-bit `known_zero/known_one/sext_width`
      事实，覆盖常量/Mov/Lea/Load/Alu/Unary/Shift/Convert/CmpSet/Cmov，用于
      恒等掩码与零/全一化简、冗余移位消除，以及 Eq/Ne 位冲突和无符号范围比较
      折叠；宽度 4 恒等操作不做自搬移消除，保住 x86 32 位写零扩展语义。
    - P3 地址融合：isel 新增 `fuse_address_ops`，在 RA 前把单 def 单 use 的
      `Lea`（`base+index*scale+disp`）折入相邻 `Load/Store/Lea/AluMem/CmpSetMem/
      CmovMem` 内存操作数；post-RA 的 `FrameAddr/Lea` 折叠保留，volatile load
      仍禁止任何内存形式融合。
    - P4 inline 复评：`DCC_MIR_INLINE=1` 在 SQLite main 测集 callgrind 总 Ir
      22.522B vs 22.590B（-0.30%），编译 9.61s vs 9.11s（+5.6%），峰值 RSS
      678MB vs 516MB（+31%），收益仍不足以默认开启，保持 opt-in 并记录基线；
      后续需降低被调方缓存/克隆开销后再评估。
    - 复测：callgrind main 总 Ir 23.147B → 22.590B（-2.41%）；FIELD_LOAD
      -342M（-18.18%）、ADDR_CALC -151.6M（-7.07%）、FRAME_LOAD -11.25%、
      FRAME_STORE -3.83%、REG_COPY -2.46%。新增 gvn 跨块内存/known-bits 单测、
      isel 地址融合单测、frame spill 转发与死 spill load 单测；SQLite 运行时
      哈希与 `make opt-eq` 均通过。
  - P3 第十八批（性能/正确性，P0–P4 第二轮）：
    - P0 寄存器约定与 spill：
      - 修复 width-4 语义契约：`emit_mov_rr` 保留并发射 32 位自搬移（清零高
        32 位），`strip_post_ra_noops`/post-RA copy propagation 不再删除活
        width-4 自搬移；`eliminate_redundant_extensions` 修正 signed
        width-4 `Load/SpillLoad` 为 `Sext(32)` 并仅在已知零扩展时删除
        32 位自搬移。
      - 修复前置 copy propagation：`isel::cleanup_machine` 与
        `cfgopt::copy_propagate` 按使用宽度传播窄拷贝，支持零扩展源/两地址
        链的安全全局合并，并移除已证明冗余的 width-4 自搬移以恢复空边块合并。
      - 新增 `promote_block_spill_slots`：在基本块内把重复只读 64-bit GP
        spill slot 提升到该块空闲物理寄存器（块内 live-range split），
        入口一次 reload，其余 SpillLoad 转寄存器；`reuse_spill_loads` 扩展
        XMM 4/8 字节 spill 复用；保留调用窗口 save/restore 合并与死 reload
        删除。
    - P1 内存目的 RMW：`MirInstKind` 新增 `MemAlu`（`[mem] = [mem] op src`），
      补齐 regalloc/GVN/alias/frame/isel/verify/print/emit 的 uses/defs、
      内存代际、栈槽逃逸与 RSP frame shift 处理；isel 将
      `Load + Mov/Lea/Alu 链 + Store`（同址、同宽、非 volatile、私有临时量）
      与可交换 `AluMem + Store` 融成 `MemAlu`，并新增 x86 `alu r/m, r/imm`
      编码（8/16/32/64 位 imm8/imm32 与 reg 形式）。
    - P2 地址：`fuse_address_ops` 从单使用扩展为块内单 def 多使用 `Lea` 折叠
      （要求全部使用在块内、base/index 不被中途 clobber），并让 RMW 融合后的
      `MemAlu` 参与地址折叠；post-RA `FrameAddr/Lea` 折叠继续覆盖帧槽地址。
    - P3 known-bits：`ssa::known_bits` 增加 Div/Mod 已知位建模（常量除数、
      2 的幂移位/掩码、无符号上界与有符号非负场景），并将无同名入边的 phi
      目的解锁为可传播事实；MIR GVN 在 width-4 契约修复后安全启用
      `Convert` 扩展/窄化的 known-bits 化简及 width-4 store→load 转发。
    - P4 inline 收尾：`selectively_inline` 跳过 `noinline`、在 lowering 前用
      AST 规模预筛大函数，只缓存通过 candidate 上限的被调方（避免缓存被拒
      大函数造成 RSS 峰值）；复测 `DCC_MIR_INLINE=1` 编译 9.89s vs 9.35s
      (+5.8%)、RSS 643MB vs 556MB (+15.6%，相比上一轮 +31% 明显收窄)、
      callgrind total Ir 21.818B vs 21.867B (-0.315%)，仍保持 opt-in。
    - 复测：callgrind main 总 Ir 22.590B → 21.867B（-3.20%）；STACK_LOAD
      -391.7M（-17.8%）、FIELD_LOAD -164.7M（-10.7%）、ADDR_CALC -139.5M
      （-7.0%）、EXTEND -107.0M（-9.9%）、FIELD_STORE -70.1M、
      STACK_STORE -46.7M、EXT_STACK -35.3M；新增 MemAlu 融合产生
      FIELD_RMW/STACK_RMW/FRAME_RMW 约 92M（替代 load+ALU+store）。SQLite
      验证 hash 不变。

### P5 执行记录（四批基础设施与性能收口）

- **第一批：语义与验证基线**
  - `ir.rs` 扩充 `FlagEffect` 为统一 EFLAGS + 内存效果描述（`reads_memory` /
    `writes_memory` / `memory_barrier`），并集中定义发射器 scratch
    `ENCODER_SCRATCH_GP` / `is_encoder_scratch_phys`；GVN、frame 与 emit 不再
    散落硬编码寄存器号。
  - `regalloc.rs` 提供固定容量、无堆分配的 `visit_inst_uses` /
    `visit_inst_defs` / `visit_inst_uses_defs` 描述访问器，原有 Vec 接口改为
    薄包装，保持单一 use/def 事实源。
  - `verify.rs` 新增虚拟寄存器支配定义检查（must-defined 数据流，兼容 merge
    多定义与循环）、栈槽尺寸/对齐检查、post-RA SIB index 禁止 `%rsp`，并补
    use-before-def、汇合点定义与内存效果的单元测试。
- **第二批：编译期与 pass 基础设施**
  - isel 与 frame 增加 `DCC_MIR_PASS_TIME` 子 pass 计时（`MIRPASS fn=...
    phase=... pass=... us=...`），定位到 `cfgopt` / `gvn` / `rewrite_spills`
    为 SQLite 编译热点。
  - `cfgopt.rs` 的 `fold_two_address` 不再构造未使用的 use-site 表；`def_sites`
    仅收集定义；`compute_live_after` 删除逐指令 `Vec<(Vec,Vec)>` 缓存改为
    无分配描述遍历，减少重复分析分配。
  - `gvn.rs` 构造 use/def 计数改用描述访问器；`opaque` / `mem_step` 改用
    `visit_inst_uses_defs`。
  - `regalloc.rs` 删除逐指令 `inst_uses` 堆表，在活跃性、call-window 与区间
    统计阶段复用固定容量描述；frame 的 `collect_phys_used`、
    `promote_block_spill_slots` 改为无分配访问器。
- **第三批：运行时与帧优化**
  - `frame.rs` 按实际 `SpillLoad/SpillStore` 宽度与对齐打包 spill slot（不再
    一律 8 字节），同步更新 `FrameInfo.stack_objects` 与 shrink-wrap 后偏移
    扩展，减小栈帧规模；`pr28982a` disasm 快照按新偏移重录。
  - `lower.rs` 对 2 倍缩放索引改用单条 `Lea`（避免 `Mov + Shl` 两指令），
    并让 `add_reg_values` 对 0 偏移直接复用基址寄存器，减少冗余地址临时量。
- **第四批：覆盖与门禁**
  - 现有严格 fallback、opt-eq 与 SQLite 全函数接受路径保持不变；新增统一
    描述/verifier/内存效果测试，disasm 快照与 g10 门禁同步。
  - 门禁：`make test` 全绿、`make opt-eq`（0 OPT-DIFF / 0 COMPILE-FAIL）、
    `cargo clippy --all-targets -- -D warnings` 全绿；SQLite 3.54.1 `-O2`
    `DCC_MIR_STATS=1` 2400/2400 函数接受。

### 复现命令

```bash
# MIR 编译期/RSS 护栏（预算超限回退 legacy，仍产出汇编）
DCC_MIR=1 DCC_MIR_STATS=1 DCC_MIR_BUDGET_US=1 dcc -S -O2 -o /tmp/probe.s x.c 2>&1 | grep MIRSTAT
DCC_MIR=1 DCC_MIR_STATS=1 DCC_MIR_RSS_BUDGET_MB=1 dcc -S -O2 -o /tmp/probe.s x.c 2>&1 | grep MIRSTAT

# 同机 wall/RSS 测量（一次一子进程，ru_maxrss 为该子进程峰值）
python3 - <<'PY_MEASURE'
import os, subprocess, time
base = ["-O2", "-DSQLITE_ENABLE_MATH_FUNCTIONS", "-DSQLITE_ENABLE_RTREE",
        "-DSQLITE_THREADSAFE=1", "-I.", "-c", "sqlite3.c"]
for name, cmd, envx in [
    ("mir", ["/root/dcc/target/release/dcc"] + base + ["-o", "/tmp/mir.o"], {"DCC_MIR": "1"}),
    ("legacy", ["/root/dcc/target/release/dcc"] + base + ["-o", "/tmp/legacy.o"], {}),
    ("gcc", ["gcc"] + base + ["-o", "/tmp/gcc.o"], {}),
]:
    ../t0 = time.monotonic()
    p = subprocess.Popen(cmd, env={**os.environ, **envx},
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    _, st, ru = os.wait4(p.pid, 0)
    print(name, "rc", os.waitstatus_to_exitcode(st),
          "wall", round(time.monotonic() - t0, 2), "rss_mb", round(ru.ru_maxrss / 1024, 1))
PY_MEASURE

# 静态/动态覆盖率记分板
(cd /root/sqlite-src-3540100 && DCC_MIR=1 DCC_MIR_STATS=1 /root/dcc/target/release/dcc -O2 \
  -DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1 \
  -I. -c sqlite3.c -o /tmp/sqlite-mir.o 2>/tmp/mirstat.log)
bash scripts/opt/mir_coverage_scoreboard.sh /tmp/mirstat.log
# verifier
(cd /root/sqlite-src-3540100 && DCC_MIR=1 DCC_MIR_VERIFY=1 ... -c sqlite3.c -o /tmp/sqlite-v.o)
# MIR 四阶段 dump（单函数）
DCC_MIR=1 DCC_MIR_ONLY=sqlite3VdbeExec DCC_MIR_DUMP=sqlite3VdbeExec \
  DCC_MIR_DUMP_STAGE=lower,isel,ra,frame ...
```
