# P2 立项调研：SSA 值级全局分配的 spill/版本/活性联合代价模型

> 状态：**2026-12-17：P2-0/P2-1 完成；严格路线按止损线关闭并由用户选定
> 转向（选项 1）——P2-2 正式转到 analysis-only 通道，模型校准与默认通道
> 正确性闭环完成（§5.22，P2-2 单点视为完成）；P2-3 推广/默认化已完成
> （§5.23：模型门控默认覆盖结构化函数，Lua 第二热函数复测并修复误罚）。** 本文回答三件事：值不值得做、模型长什么样、先在
> `sqlite3VdbeExec` 怎样证伪/证实。
> 事实来源：`docs/reports/dcc-codegen-quality-gap.md`（下称质量文档）、
> `docs/design/perf-next-steps-plan.md` §4、`docs/design/cross-block-regalloc-plan.md`（已结案 v2），
> 以及 2026-12-17 对当前工作树 `target/release/dcc` 的复测。
> 不碰的既有否决项见 `perf-next-steps-plan.md` §5，本文不重复立项。

---

## 阶段完成情况（2026-12-17）

| 阶段 | 状态 | 已完成内容与读数 | 未完成 / 结论 |
|---|---|---|---|
| **P2-0** 诊断预算覆盖与真实严格基线 | ✅ **完成** | `src/opt.rs` 加 `DCC_DISPATCH_STRICT_BLOCKS`；`DCC_DEFASSIGN_STRUCT` 诊断；测出严格 VdbeExec 初始 `insn=13933/frame_mem=4381/frame=7488`（默认 `10985/2230/864`） | 严格基线相对默认 **+26.8%**，触发 +5% 止损线；不能当验收基线沿用旧的 11 504/36.701 B 口径 |
| **P2-1** 影子代价模型 | ✅ **完成**（只诊断＋默认通道门控） | `src/ssa/home_cost.rs` + `DCC_HOME_COST_MODEL=shadow`；账本与排序共用 `value_cost`；已标定形态加权/调用比/temp 惩罚，三次临时值负收益与动态回归函数见 §5.22；只读验证产物逐字节不变 | 无 |
| **P2-2 前置** 严格重建临时槽收口 | ✅ **基础清理完成（未过门）** | 修复 inline 窗口自身 clobber；零使用副作用临时值不再落局部；地址临时值沿内存读链折叠；严格 `insn 13655/frame_mem 4085/frame 5904`（累计 −278/−296/−1584） | 仅靠重建清理仍比默认高 +24.3%；需要分配器/槽复用继续贡献，严格路径仍 opt-in |
| **P2-2** 单点模型驱动值级分配 | ✅ **完成（转 analysis-only；严格单点关闭）** | 用户按 §5.21 止损线选选项 1：模型排序/逐函数门默认用于 analysis-only 通道；标定后 SQLite main Ir **31.983→31.711 B（−0.85%）**，VdbeExec `10985→10918` / `frame_mem 2230→2131`，对象 `2,368,512→2,362,752 B`；三次临时值进家实验在模型里全为负分；已知动态回退函数消除（§5.22）；`make opt-eq` 0 OPT-DIFF、哈希不变 | 严格重建残差单独留作未来工作，不再阻塞 P2-2 |
| **P2-3** 推广/默认化 | ✅ **完成（默认化）** | 标定修复（加权 call 比、局部 call 收益折价、形参保留）+ 逐函数门绝对最小增益 1.0；结构化函数也默认走门控模型排序（`DCC_HOME_COST_STRUCT=0` 回退）；SQLite main Ir `31.983→31.701 B`（−0.88%），Lua bench_fib Ir `1.3167→1.2976 B`（−1.45%），`luaV_execute` 不再回退（与默认持平）；全量 `make opt-eq` 0 OPT-DIFF、fixtures/快照/哈希通过（详见 §5.23） | 严格重建残差仍为独立未来工作；`luaV_execute` 本体动态持平，收益来自同批其他函数 |

> 当前**默认路径**：analysis-only 通道默认启用标定后的模型门控排序
> （§5.17/§5.22/§5.23，默认覆盖 analysis-only 与结构化函数，可
> `DCC_HOME_COST_STRUCT=0` 只回退结构化或 `DCC_HOME_COST_DRIVE=0` 全回退）；
> 严格路径仍 opt-in 且按止损线关闭；P2-2/P2-3 均已完成。

**P2-2 正式启动口径（2026-12-17 用户选定选项 1 后更新）**：

严格路线已按 §5.21 止损线关闭（现有 4 家池 + strict rebuild 无法达到
`≤+5%` 静态且 `frame_mem` 追平默认），不再作为 P2-2 的前置目标；严格 opt-in
保留但仅作实验。P2-2 正式转为 analysis-only 通道，前置三件已在 §5.22 闭环：
标定后的影子模型复现三次临时值负收益实验、逐函数门消除已知动态回退函数、
默认路径 `make opt-eq`/fixtures/快照/哈希正确性通过。

**P2-3 正式启动前置条件（已按 §5.23 完成）**：标定模型默认覆盖结构化函数，
并在第二热函数 Lua（`luaV_execute`）复测回归；全量 `make opt-eq`/fixtures/
快照/哈希正确性通过后再保留默认。

**排期口径**：严格重建收口已按止损线关闭，不再投入零散小实验；P2-2 的
analysis-only 校准与正确性闭环已完成。P2-3 的默认化与第二热函数回归已落 §5.23；
后续只在需要时继续做更大范围的性能 A/B，不再改默认路径。

---

## 0. 结论摘要

**方向成立，但按现有文字直接开工会被两个前置事实挡住：**

1. **`DCC_DISPATCH_STRUCT=1` 现在根本不会作用于 `sqlite3VdbeExec`。**
   `MAX_DISPATCH_STRICT_IR_BLOCKS = 1024`（`src/opt.rs:28`），而 VdbeExec 的
   analysis IR 有 **2491 块**，`DCC_SSA_STRUCT_PROBE=1` 明确打印
   `family=dispatch-skip-budget blocks=2491 limit=1024`。复测：
   - 默认与 `DCC_DISPATCH_STRUCT=1` 两臂的 VdbeExec 统计完全一致
     （`chan=unstructured cands=290 bound=85 callee=85 spill_names=0`，
     `frame=864 var=688 spill_slots=0`）；
   - `reg_quality_metrics.sh` 对 VdbeExec：`insn=10985 frame_mem=2230
     loop_insn=10711 loop_mem=2187 frame_span=348`，两臂逐项相同。
   - 质量文档 §2.22 里「严格 opt-in VdbeExec 11 504 条 / 36.701 B / 9.59 s」
     实际是**预算门跳过严格构建后的默认路径读数**，不是严格重建的真实成本。
     不能把它当作 P2 严格路径的验收基线（这是本次调研最重要的口径修正）。
2. **严格派发重建本身此前仍比默认差 ~20% 静态码**（质量文档 §2.21：13 984 条、
   `main` Ir 38.818 B、编译 18.93 s），主因是 `if_cond_cfg` 展开出的条件 CFG 与
   剩余临时槽。P2 若以「严格重建 + 新分配模型」验收，必须先把严格重建压回默认
   基线附近，否则新模型的收益会被重建器的 +20% 静态膨胀吞掉——分不清是模型不行
   还是重建器不行。

**因此建议的立项形态是：**

- **P2-0（必须先做，1–2 人日）**：只加一个诊断级严格预算覆盖/探针（默认行为不变），
  给 VdbeExec 量出同日真实严格重建基线；同时把 P2 验收基线改成「同日默认路径
  逐项对照」，不再引用跳过严格构建得到的 11 504 / 36.701 / 9.59。
- **P2-1（模型先行，不撒候选）**：先落一个**不改变产物**的影子代价模型
  （`DCC_HOME_COST_MODEL=shadow` 形态），对 VdbeExec 列出每个 SSA 值的
  存取形态、循环权重、干涉度、跨 call、当前家、预测代价与机会成本；用既有三类
  失败的临时值实验反推系数，要求模型先能复现它们的「负收益」符号。
- **P2-2（单点验证）**：在严格重建的 VdbeExec 上，用模型驱动的确定性替换/逐出
  分配替换「按 accesses 排序后贪心取第一个空号」；过正确性、静态/Ir/帧访存、
  编译期三道门后再谈推广。
- **止损线**：如果 P2-0 后严格重建仍比默认高 >5% 静态指令，先修重建器（不在
  本模型范围内），**不要**把分配器修改直接接上去碰运气。

---

## 1. 为什么要联合建模（而不是继续调候选准入）

当前分配器的真实形状（`src/ssa/regalloc.rs`）：

| 现状 | 位置 | 对收益的结构性限制 |
|---|---|---|
| 默认分配单位是**基名**，不是 SSA 值 | `plan_for`、`version_home_enabled` 默认关 | 同基名版本共享一个家；基名区间取最早~最晚，跨分支/回边按最坏算 |
| 排序只看静态 `accesses`（`DCC_LOOP_HOME` 加权是 opt-in） | `Cand`、`regalloc.rs:1237` | 没有把「这次访问在发射层能否直接读写家/槽」折算成收益 |
| 选号是贪心「第一个不与 holders 干涉的自由号」 | `slot_holders` / `ranges_disjoint` | 不比较占号造成的外部性（挤占 RHS 暂存、push/pop、逐出代价） |
| 结构化池满才产 `Location::Spill(slot)`；非结构化池满直接退回普通栈槽 | `regalloc.rs:1505-1538` | 无 reload/writeback；非结构化通道没有 spill 带；Spill 与 Stack 的差异主要只是槽着色/帧字节 |
| 版本分裂已有机制但默认关且只收用户局部 | `DCC_VERSION_HOME`、`LocMap::compute_splits` | 分裂会新增 AST 局部、phi/入口复制；收益与复制成本没有同账结算 |
| 家最终要过重建后 AST 活性复核，冲撞会被撤号 | `revoke_ast_live_conflicts` | IR 侧干涉通过不代表重建后仍不撞号，模型必须把交付校验当硬约束 |
| 发射层仍以「求值寄存器搬运」为主，家只在部分窄形直接读写 | `dispatch.rs` 目标感知/RMW/`try_frame_rmw` | **寄存器家主要省内存操作，不一定省指令条数**；不能用「一次访问省一条 load」拍脑袋估价 |
| 非结构化通道不重建、不分裂，且 `has_unstructured_ir` 明令不参与版本挑号 | `regalloc.rs:1195-1199` | VdbeExec 今天的 85 个家是基名粒度；要值级模型必须走严格重建或另建通道 |

三次失败实验（质量文档 §2.23–§2.25）已经给出模型必须解释的观测：

1. 临时值朴素进家：静态 **+1 131**、`.text` +1 216 B；
2. 只复用用户已占号槽：静态 **+149**、Ir **+42 M**（`.text` 仅 −640 B）；
3. 再排除 Call/Invoke 实参与跨 call 基名：静态 +10、`.text` −912 B，但 Ir 仍 **+23 M**。

这三个结果共同说明：候选准入是**多变量相互挤占**问题。至少四笔账在同一处结算：

- **寄存器占用外部性**：一个家占住 callee-saved 或 `r8/r9`，会减少 `rhs_stage_candidates`
  的暂存号，二元式退回 `push/pop`（`ext_pool_selection` 注释里的 415 605 vs 421 925
  就是这个外部性）；
- **访问形态收益**：只有能被发射层折成「家/槽直接读改写/内存源 ALU」的访问才省指令；
  纯 `mov reg,dst` 与 `mov [r13+off],dst` 的 Ir 都是 1 条，差别只在访存；
- **spill/栈槽成本**：Spill 槽可着色共享（`SpillSlotAlloc` 的 ∀ 不相交判据），
  但槽本身仍是帧访存；版本级 spill 需要按 `(base, version)` 分配槽，否则互相覆盖；
- **版本分裂成本**：分裂能缩短活区间、换更多寄存器复用，但引入 phi 边复制、
  入口复制、新局部声明与可能的帧槽；VdbeExec 的派发环对逐边 phi 拷贝尤其敏感
  （严格路径历史膨胀的根因之一）。

---

## 2. 联合代价模型（建议稿）

### 2.1 决策变量

对函数内每个可分配的 SSA 值/版本 $v$（用户局部版本，及经准入的合成临时值）：

$$
l(v) \in \{\mathrm{Reg}(r), \mathrm{Spill}(s), \mathrm{Stack}\}
$$

并有一组分裂决策：把某个基名的版本链切成若干**分配单元** $u$（每个单元可独立
选位置），分裂边界只能落在重建器可承载的位置（phi dst 边、单前驱块首、或已有
`Splits::compute_splits` 产出的真局部）。寄存器集合 $R$ 今天为：
`POOL = {rbx,r12,r14,r15}`（callee-saved，函数级 save/restore），可选
`AUTO_EXT_POOL = {r8,r9}`（当前默认关；若开，需按 call 窗口真实成本计费）。
`r10/r11/rcx/rsi/rdi` 的否决理由保持不变。

### 2.2 目标函数

最小化加权代价：

$$
C = \underbrace{\sum_{u}\sum_{\text{access } a} w(a)\cdot
      \Delta c_{\text{access}}(u, l(u), a)}_{\text{访问形态代价}}
  + \underbrace{\sum_{u}\sum_{\text{call } c} w(c)\cdot
      c_{\text{call}}(u,l(u),c)}_{\text{调用窗口保存/恢复}}
  + \underbrace{\lambda_{\text{stage}}\sum_{u,l(u)=\mathrm{Reg}} w(u)\cdot
      c_{\text{pressure}}(l(u))}_{\text{挤占暂存/求值寄存器外部性}}
  + \underbrace{\lambda_{\text{frame}}\cdot \mathrm{slots}(S)}_{\text{帧字节}}
  + \underbrace{\lambda_{\text{split}}\cdot
      \sum_{\text{split edge } e} w(e)\cdot c_{\text{copy}}(e)}_{\text{版本分裂复制}}
  + \underbrace{\lambda_{\text{size}}\cdot \mathrm{codebytes}}_{\text{次要静态门}}
$$

硬约束（违反即不可行，不能拿代价换）：

1. 同时活着且 $l(u)=\mathrm{Reg}(r)$ 的单元不能共用同一个 $r$；共用号槽要求
   `ranges_disjoint` 的 ∀ 形态成立（全部版本两两不干涉），并最终通过重建后
   `ast_liveness::collides` 复核；
2. `Spill(slot)` 的槽着色同样要求所有占用者两两不干涉；版本级 spill 必须按版本
   分配槽（当前 `to_loc_map` 对同 base 所有版本写同一个 `Spill(slot)`，直接升版本
   粒度会静默覆盖）；
3. `bindable_ty`、取址逃逸、内联汇编、嵌套函数、volatile/atomic、遮蔽等准入条件不变；
4. 非结构化/派发函数是否进入版本分裂由重建能力决定，不能为了模型收益绕过
   `has_unstructured_ir` 的正确性闸门。

### 2.3 各项系数如何落地（关键：先实测形状，不拍脑袋）

| 项 | 最低成本的可行口径 | 不能犯的错 |
|---|---|---|
| `Δc_access` | 用发射层已有形态分类：直接家读写、`Mem` 源 ALU/cmp、`try_frame_rmw`/incdec 折叠、经求值寄存器搬运、push/pop 暂存；静态计数先按操作形状表，动态用 callgrind 校准 | 把 Stack 一律当「多一条 load/store」：目标感知路径下 `add [r13+off], dst` 与 `add reg,dst` 都是 1 条 Ir，收益在访存/延迟不在 Ir |
| `w(a)` | 块循环深度加权（`block_loop_depth` 已有；`DCC_LOOP_HOME` 的 $2^{depth}$ 是现成先例）+ 基本块静态权重；动态权重只用于校准/验收，不进默认决策 | 用运行时 profile 做默认分配会让产物不确定 |
| `c_call` | callee-saved 记函数级一次 save/restore（若函数用了该号）；`r8/r9` 记每个 call 的 persist/restore（当前实现按名字无条件发，见 `abi/call.rs`）；跨 call 的 SSA 值按 call 数计费 | 忽略 `r8/r9` 的每 call 窗口，或把「不跨 call」当唯一判据 |
| `c_pressure` | 用现有 `stage_free_after` / RHS 暂存候选数算「剩余暂存号」的边际损失；也可先作为 shadow price 由逐号 A/B 标定 | 把寄存器数当无成本资源（三次临时值实验的 +149/+1131 条就是这项没入账） |
| `slots(S)` | 按 `SpillSlotAlloc` 的槽着色结果取 `max(slot)+1`；考虑 `DCC_FRAME_SPILL_SKIP` 是否省掉原变量槽 | 把 Spill 当 Stack（不同通道：非结构化池满根本没有 spill 家） |
| `c_copy` | 分裂边界复制按块/边静态计数；派发多路分支的逐边 phi 复制按入边数计；VdbeExec 还要乘环权重 | 忽略分裂造出的新 AST 局部/声明与重建路径展开 N 份的尺寸成本 |
| `λ` | 先做**字典序**：正确性 > 动态 Ir > 静态指令/帧访存 > 代码体积 > 编译期；不要让一个魔法权重同时混合不同单位 | 没有量纲就拍一个大系数，导致模型只能复述结果 |

### 2.4 求解方式（不追求全局最优，追求可解释、可回退）

建议不要一上来写图着色/ILP，而是两步：

1. **影子评分器（先落）**：读取现有 IR、干涉表、候选表与发射形态统计，对当前家
   分配和「候选替换」逐值算边际收益；只输出 JSON/文本与预测总代价，不改变产物。
   先用它跑三类已否决的临时值实验，要求预测符号为负；再跑若干 `DCC_REGALLOC_ONLY`
   单值/小组 A/B，做秩相关与误差校准。
2. **确定性替换分配**：在现有贪心基础上加两项——
   - 候选按「加权边际收益」而不是裸 `accesses` 排序；
   - 池满时比较「当前持有者最低边际收益」与「新候选边际收益」，只有净增益 > 0
     才逐出；逐出者落 `Spill`（结构化）或保持 `Stack`（非结构化），并记录预测账；
   - 版本分裂只在模型预测「分裂节省的冲突/池满收益 > c_copy + 槽/声明成本」时触发，
     且只对 `base_is_safe_to_split` + 重建器可表达的形状开启。

这样每一步决策都能在 `DCC_REGALLOC_DUMP`/新影子账本里逐值对账，避免再次出现
「候选名单加名字」式黑盒。

---

## 3. `sqlite3VdbeExec` 单点验证方案

### 3.1 为什么仍选它

- 动态指令占 SQLite 总动态指令 **26.3%**（`perf-next-steps-plan.md` §1）；
- 局部槽差距占其自身总差 **51.6%**（质量文档 §2.7：0.802 G vs 3.153 G，Δ+2.351 G）；
- 当前 analysis-only 形态的候选/拒绑画像已经清晰：
  `cands=290, bound=85, callee=85, ext=0, poolfull_rej=205, reuse_ok=81`，
  帧 864 B、静态 `insn=10985`、`frame_mem=2230`（2026-12-17 复测）。
  85 个名字复用 4 个 callee-saved 号、205 个候选被拒，说明压力端与收益端都集中在
  一个函数内，适合作为模型的单一验证点。

### 3.2 阶段与门槛

**P2-0 去阻塞（先行，不改默认行为）**

- 给 `MAX_DISPATCH_STRICT_IR_BLOCKS` 加**诊断级**覆盖（仅环境变量/研究构建，默认
  仍跳过超预算函数），让 VdbeExec 真正走一次 `DCC_DISPATCH_STRUCT=1` 严格重建；
- 记录同日四臂：默认、严格+旧分配、严格+新模型、gcc；
- 先量严格重建相对默认的残差。若严格重建仍 > 默认 +5% 静态指令，先处理
  `if_cond_cfg`/临时槽/phi 复制（这是质量文档 §2.20–§2.21 的未清尾账），
  处理完再进 P2-1；否则模型收益无法隔离。

**P2-1 影子模型（不出产物变化）**

- 在 VdbeExec 上输出逐值账本：基名/版本、defs/uses、循环加权访问、干涉度、
  跨 call 次数、当前家（Reg/Stack/Spill）、各类发射形态计数、预测边际代价；
- 校准要求：能正确判断以下既有读数方向——朴素临时值家为负、复用号槽仍为负、
  排除 call 实参后 Ir 仍为负；并对至少 5 组单值/小组 home A/B 排序正确
  （阈值可先定：Spearman ≥ 0.7，符号全对；不达标先查模型缺失项，不调参凑数）。

**P2-2 单点模型决策（严格重建 VdbeExec）**

- 用 §2.4 的替换分配产出严格 VdbeExec 的新家方案；对比默认与严格旧分配；
- 验收门（按同日默认基线重定，不再用被预算门跳过的数字）：
  1. **正确性**：`speedtest1 --verify` 哈希仍为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`（若上游改动改变了
     基线则同日同源重录并说明）；`make opt-eq` 0 OPT-DIFF；`make test` 全绿；
     `check.sh`、REX 卫生无新增；
  2. **静态/帧**：VdbeExec 静态指令 ≤ 同日默认基线、`frame_mem` 明确下降
     （建议首轮目标 ≥10%，对应现在 2230 条里的可省访存），`.text` 不增；
  3. **动态**：callgrind `--testset main` 动态 Ir 低于同日默认基线（以 ≥1% 为
     有意义的初筛门；低于此视为噪声内，不宣称收益）；
  4. **编译期**：完整 `sqlite3.c -O2` 编译时间不得高于同日默认的约定倍数
     （建议 ≤1.5×；历史上严格重建为 18.93 s vs 默认 8.66 s，需先压重建器）；
  5. 单点过门后才复制到第二个热函数（`luaV_execute`）验证泛化；未过门不扩面。

### 3.3 风险清单（按可能吞掉收益的顺序）

1. **严格重建的残余膨胀**：条件 CFG/临时槽/派发逐边 phi 拷贝使静态码 +20% 量级；
   不先解决，模型收益不可见。
2. **发射模型与模型预期不一致**：寄存器家经求值寄存器搬运时不一定省 Ir；模型必须
   以发射形态表计费，而不是「访问次数 × 1 条」。
3. **暂存外部性**：家挤占 RHS 暂存号或求值寄存器，周围代码退回 `push/pop`
   （`stage_free_after`、`ext_pool_selection` 已有实证）；临时值短命区间最容易负和。
4. **调用窗口**：`r8/r9` 每 call 无条件 persist/restore；若模型只看「不跨 call」
   仍可能漏掉 call 实参暂存冲突（第三次实验的 +23 M Ir）。
5. **版本分裂引入复制**：VdbeExec 派发环 phi 边多，分裂/重建的复制成本可能大于
   省下的冲突；只允许在证明净收益的分裂点切分。
6. **AST 活性复核撤销家**：重建会把读推迟到使用点，IR 干涉通过仍可能被
   `revoke_ast_live_conflicts` 撤号；模型需把 AST 复核纳入闭环（最终方案必须复核
   通过，且预测账要扣掉被撤的收益）。
7. **Spill 槽按版本隔离**：当前 `to_loc_map` 同基名单槽，版本级 spill 必须改成
   按 `(base,version,unit)` 分槽，并保留 `validate_spill_slots` 的 fail-closed 校验。
8. **编译期/确定性**：VdbeExec 2 491 块、约 7 398 条指令（analysis IR 探针）；
   模型计算必须确定性、避免每对候选 O(N²) 字符串/全表扫描进入默认路径。

### 3.4 明确不做（沿用质量文档否决与 P2 边界）

- 不重试扩寄存器池调参、形参寄存器家、memset 内联、裸放开内联预算、通用
  push/pop 窥孔、`if_cond_cfg` IF_COND gate 转正（均有实测否决）；
- 不碰 epilogue callee-saved 恢复/ABI 义务、`stack_shift` 账本、call 处 rsp 对齐；
- 不在非结构化通道上绕过重建正确性偷偷做版本分裂；
- 不把诊断环境变量/研究 override 变成默认行为，不把预算门调高来「让门变绿」；
- 不用单一函数收益直接宣称全局收益，单点过门后必须先过第二个热函数与全套门禁。

---

## 4. 复现命令与本次读数

```bash
S=/root/sqlite-src-3540100
DEFS="-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1"

# 当前默认（analysis-only VdbeExec）
cd $S && DCC_REGALLOC_STATS=1 /root/dcc/target/release/dcc -O2 $DEFS -I. \
    -c sqlite3.c -o /tmp/p2-base.o 2>/tmp/p2-base.log
grep 'func=sqlite3VdbeExec' /tmp/p2-base.log

# 检查严格派发是否真的作用于 VdbeExec（当前会看到 dispatch-skip-budget）
cd $S && DCC_SSA_STRUCT_PROBE=1 DCC_DISPATCH_STRUCT=1 \
    DCC_REGALLOC_STATS=1 /root/dcc/target/release/dcc -O2 $DEFS -I. \
    -c sqlite3.c -o /tmp/p2-strict.o 2>/tmp/p2-strict.log
grep -E 'sqlite3VdbeExec.*(dispatch-skip-budget|dispatch-struct)|func=sqlite3VdbeExec' \
    /tmp/p2-strict.log

# 静态/帧指标
bash /root/dcc/scripts/opt/reg_quality_metrics.sh --cc dcc --obj /tmp/p2-base.o \
    --fn sqlite3VdbeExec --label base
bash /root/dcc/scripts/opt/reg_quality_metrics.sh --cc dcc --obj /tmp/p2-strict.o \
    --fn sqlite3VdbeExec --label strict
```

2026-12-17 复测（当前工作树 `target/release/dcc`）：

```
[regalloc-stats] func=sqlite3VdbeExec chan=unstructured cands=290 bound=85
  callee=85 ext=0 spill_names=0 spill_slots=0 poolfull=0 poolfull_rej=205
  poolfull_nocall=0 poolfull_needssave=0 reuse_att=1147 reuse_ok=81
  reuse_rej=1066 ast_conflict=0
  rejected={address-escaped=32,not-defined-in-entry-block=1,pool-full=205,
            shadowed-with-different-type=11,
            static/tls/extern/volatile/atomic/cleanup/asm-label=1,
            type-not-bindable=21,write-only=11}
[regalloc-frame] func=sqlite3VdbeExec frame=864 var=688 spill_slots=0
  temps=8 late=0 hdr=112

base   dcc -O2 sqlite3VdbeExec insn=10985 frame_mem=2230 loop_insn=10711
       loop_mem=2187 frame_span=348
strict dcc -O2 sqlite3VdbeExec insn=10985 frame_mem=2230 loop_insn=10711
       loop_mem=2187 frame_span=348
```

（`DCC_DISPATCH_STRUCT=1` 时整个 `sqlite3.o` 对象字节会因其它小派发函数变化而不同，
但 VdbeExec 两臂指标逐项相同，证明该函数被 `dispatch-skip-budget` 挡住，未进入
严格路径。）

---

## 5. 2026-12-17 推进记录（按 §3.2 顺序）

### 5.1 P2-0：诊断 override 与真实严格基线

- `src/opt.rs` 新增 `DCC_DISPATCH_STRICT_BLOCKS=N`（诊断覆盖块数上限，默认仍
  `MAX_DISPATCH_STRICT_IR_BLOCKS = 1024`，不改变产品路径）。
- `DCC_DISPATCH_STRUCT=1 DCC_DISPATCH_STRICT_BLOCKS=10000` 复测 `sqlite3VdbeExec`：
  - probe：`family=dispatch-struct blocks=2818`（严格重建后块数；analysis IR 为 2491）；
  - `[regalloc-stats]`：`chan=structured cands=12 bound=4 spill_names=8 spill_slots=8
    poolfull=8 rejected not-defined-in-entry-block=278`
    （278 个用户局部被 `entry_def` 代理判据拒掉；这是严格派发循环块里局部首次定义
    不在 entry 导致的假墙，不是真的未赋值）；
  - `[regalloc-frame]`：`frame=7488 var=7280 spill_slots=8`；
  - `reg_quality_metrics.sh`：`insn=13933 frame_mem=4381 loop_insn=13505 loop_mem=4240`；
  - 完整 `sqlite3.c -O2` 编译约 **20.9 s**（默认约 9 s）。
- `src/ssa/regalloc.rs` 加诊断开关 `DCC_DEFASSIGN_STRUCT=1`（结构化通道也接受
  `definitely_assigned` 的 must 数据流证据；默认关）。同参数复测：
  - `cands=237 bound=4 spill_names=233 spill_slots=17`，
    `not-defined-in-entry-block` 从 278 降到 53；
  - `frame=5888 var=5608`、`insn=13884 frame_mem=4378`：拒绑只是表因，**大头是
    严格重建把大量合成临时值落成真实局部**（`DCC_VAR_DUMP=1` 实测 1696 条局部，
    其中 `_tcall` 284、`_tidxaddr` 156、`_tmem` 116、`_tsubaddr` 64、`_tbin` 28、
    `_tcast` 12、`_tpost` 10…；848 个不同栈偏移），它们天然不在 `original_locals`
    里，当前分配器也看不到。
- **止损线结论**：严格重建相对默认仍 `10985 → 13933`（**+26.8%** 静态指令，
  `frame_mem 2230 → 4381`），超过 §3.2 的 +5% 门槛；按计划先不动生产分配，
  P2-2 暂缓。下一步应先处理严格重建的临时槽膨胀（如让这些合成值在重建/分配
  前端有可复用槽或直接被内联），再回到 P2-2。

### 5.2 P2-1：影子代价模型（只诊断，产物逐字节不变）

- 新增 `src/ssa/home_cost.rs`，开关 `DCC_HOME_COST_MODEL=shadow`
  （另可设 `DCC_HOME_COST_TOP=N` 截断逐值输出）。它读取 IR、循环深度、干涉表、
  当前家、以及重建器同一份内联计划，输出：
  - `[home-cost-summary]`：函数级候选/用户/合成/当前家/调用点加权/预测总净收益；
  - `[home-cost-value]`：逐值 `class/versions/size/bindable/access/w_access/` 访问
    分类（`phi/call/mem/alu/term/...`）、`cross_call/conflicts/cur` 与
    `gain/pressure/split/ext_call/net`。
- 口径：净收益先按 callee-saved 池估计（`net = gain - pressure - split`），
  延伸池每 call 存取单列为 `ext_call`；系数是可校准的首版，不是最终产品权重。
- **只读验证**：默认与 shadow 两臂编译 `sqlite3.c -O2` 产物字节逐字节相同
  （`cmp` 通过）；新增集成用例 `home_cost_shadow_is_read_only_and_emits_ledger`。
- 当前 VdbeExec 默认路径读数：`values=701 user=329 synth=371 reg=85 spill=0
  stack=616 call_sites_w=928 total_net=9289.00`；净收益最高的未绑用户局部包括
  `pIn1`（w_access=402, call=65, mem=220）、`pRec`（w_access=214, call=8, mem=168）、
  `zHdr`（w_access=118）、`pDest`（w_access=114）等；合成值头部是 `_tidx_1359`、
  `_tpost_1365`、`_tpost_1383` 等。
- 旁证（不改变默认）：对 VdbeExec 仅开 `DCC_LOOP_HOME=1` 已见
  `bound 85→96`、`frame 864→848`、`frame_mem 2230→2117`、`insn 10985→10922`
  —— 说明循环权重方向本身有真实信号，但只是排序键，仍缺 spill/版本/外部性同账。

### 5.3 下一步建议

1. 先做严格重建的临时槽收口（目标是 VdbeExec 严格路径回到默认 ±5% 内），再谈
   P2-2；不把新分配器直接接到 +26% 的重建基线上。
2. 利用影子账本做校准：对影子模型排名靠前的未绑值/合成值做 `DCC_REGALLOC_ONLY`
   或小规模单点 A/B，把 `pressure/split` 系数拟合到真实读数；并让模型先复现
   §2.23–§2.25 三次负收益的方向。
3. 严格重建过门槛后，按 §3.2 的 P2-2 单点门禁执行；未过门不扩面。

### 5.4 2026-12-17 二次深入分析：inline 窗口自身 clobber 与剩余临时槽画像

**已定位并修复一处内联窗口 bug（`src/ssa/inline_temps.rs`）**：

- `inline_window_safe` 在操作数链已内联时把 `min_idx` 提前到操作数定义处，窗口
  `insts.take(u_pos).skip(min_idx + 1)` 会把**当前正在内联的指令自身**也扫进去。
  对 `_tcall = Call; term: Branch(cond=_tcall)`，Call 既 `has_side_effect` 又
  `reads_memory`（callee 是 `SymAddr`），于是被自己判成 clobber，`_tcall_*` 全部
  落成真实局部。给 `ExpandedTemp` 增加 `moved: Vec<usize>` 并在窗口扫描里跳过
  展开链自身的指令（`inline_window_safe` 与 `addr_temp_folds_at_mem_uses` 同步），
  增加回归用例 `inlined_call_result_is_not_rejected_by_its_own_side_effect`（5/5 通过）。
- 严格 VdbeExec 实测收益：
  - `insn 13933 → 13784`（−149）、`frame_mem 4381 → 4217`（−164）；
  - `frame 7488 → 6784`（−704 B）、`var 7280 → 6576`；
  - 默认路径 VdbeExec 指标不变（`insn=10985 frame_mem=2230`），整对象字节
    `2,371,328 → 2,370,816`（−512 B）。
  - 这说明「临时槽膨胀」的相当一部分是**重建内联判据的假拒**，不是分配器缺号。

**修复后严格 VdbeExec 剩余局部画像**（`DCC_VAR_DUMP=1`，760 个唯一栈局部）：

| 类别 | 数量（唯一局部） | 说明 |
|---|---:|---|
| user/other | 322 | 用户局部及非 `_t`/影子名 |
| inlined/shadow | 177 | `__dcc_shadow` / `__inl` 等真局部 |
| `_tidxaddr` | 78 | IR 中 98 个定义，90 个单用同块 |
| `_tmem` | 58 | IR 中 1026 个定义，984 个同块、54 个多用 |
| `_tcall` | 54 | IR 中 215 个定义：45 个零用、4 个多用、166 个单用同块 |
| `_tsubaddr` | 32 | IR 中 739 个定义：435 个多用、304 个单用 |
| `_tbin` / `_tcast` / `_tpost` / 其他 | ~53 | — |

按 IR 侧归因：

1. **零使用但有副作用的合成临时值**（`_tcall` 45 例）：目前因
   `side_effect_unused` 被塞进 `kept_temp_bases`，重建发成
   `_tcall = Call();` 的真实局部赋值，白付一个栈槽和一次 store。下一步应给
   `InlinePlan` 一个「结果丢弃」集合，重建成 `Stmt::Expr(Call())`（不声明局部），
   这是最低风险的一刀。
2. **地址临时值链被内存读操作数挡住**：`_tidxaddr` 的 `arr` 常是 `_tmem`/`_tnload`
   这类已内联的 `reads_mem` 临时值；`addr_temp_folds_at_mem_uses` 见到
   `inner.reads_mem` 就整条拒绝，导致 `_tidxaddr` 只能落槽。可把 `inner.reads_mem`
   纳入与 `inline_window_safe` 同一套「窗口内无内存 clobber」判据，放行安全链。
3. **多用地址/临时值（`_tsubaddr` 435、`_tmem` 54 等）不能靠内联消灭**：这些正是
   SSA 值级代价模型该管的真实分配对象；但先把前两类假拒清掉，严格基线才能接近默认。
4. **默认路径旁路机会**：`DCC_LOOP_HOME=1` 在默认 VdbeExec 已有
   `insn 10985→10922`、`frame_mem 2230→2117`、`bound 85→96`；若全量 A/B 与
   `make opt-eq` 过门，可作为不依赖严格重建的独立低风险收益项。

### 5.5 2026-12-17 续推进：零使用副作用临时值 + 地址链内存读折叠

按 §5.4 的 1/2 两项继续落地：

- **零使用副作用临时值**（`src/ssa/inline_temps.rs::InlinePlan::discard_result`）：
  `use_count == 0 && inst_unremovable` 的合成 Call/易失 Load/IndexLoad/MemberLoad
  标记为结果丢弃，重建发 `Stmt::Expr(rhs)`，不声明局部、不写帧槽；`rebuild.rs`
  的结构化/平面/循环头三条发射路径共用该集合。新增单测
  `unused_call_result_is_discarded_without_keeping_temp`。
- **地址临时值链的内存读折叠**（`addr_temp_folds_at_mem_uses`）：允许操作数为
  已内联的内存读临时值（`inner.reads_mem`），但要求：
  1. 不携带副作用/不可丢弃链（`has_side_effect || unremovable` 仍拒绝）；
  2. 含内存读的地址表达式只允许**单使用点**（避免把一次 load 复制到多个使用点）；
  3. 窗口内任何 `inst_clobbers_memory` 都拒绝（与 `inline_window_safe` 同口径）。
- **实测读数**（严格 VdbeExec，同上参数）：
  - `insn 13784 → 13655`（累计相对初始 13933 **−278**）；
  - `frame_mem 4217 → 4085`（初始 4381，**−296**）；
  - `frame 6784 → 5904 B`（初始 7488，**−1584 B**）、`var 6576 → 5696`；
  - 唯一栈局部 **760 → 650**：`_tcall 54 → 6`、`_tidxaddr 78 → 18`；
    剩余主要是 `user/other=322`、`inlined/shadow=177`、`_tmem=58`、`_tsubaddr=31`。
- **默认路径验证**：`sqlite3.c -O2` 重新编译后 VdbeExec 指标仍为
  `insn=10985 frame_mem=2230`；链接 driver 跑 `--verify --testset main,cte,orm,fp
  --memdb :memory:` 哈希仍为
  `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
  `sqlite3.o` 相对本轮初始 `2,371,328 → 2,368,512`（−2,816 B）。
  `inline_temps` 单测 6/6 通过。
- **仍未过门**：严格 VdbeExec 仍比默认 `10985` 高 `+24.3%`，超过 −5% 止损线；
  P2-2 保持暂停。剩余临时值已经是多用/跨块/真局部，需在重建层继续做槽复用或直接
  进入影子模型驱动的分配验证。

### 5.6 2026-12-17 续推进：影子模型排序 + 严格通道真局部（合成临时值）准入

按 §5.5 的方向转向「真局部槽复用 / 影子模型驱动的值级分配」，落两个**默认关**的
实验开关（不改变默认产物）：

1. **`DCC_HOME_COST_DRIVE=1`**（`src/ssa/regalloc.rs` + `home_cost::candidate_score_map`）：
   候选排序改用影子模型 `net = w_access − 0.5·w_call − split_cost`，与账本
   `[home-cost-value]` 同口径。
   - 默认 VdbeExec：`insn 10985 → 10922`、`frame_mem 2230 → 2117`、`bound 85 → 96`，
     与 `DCC_LOOP_HOME=1` 同幅（排序主要吃到的仍是循环权重；call 压力项影响较小）。
   - 全 `sqlite3.o` 集成时该排序并非全局正向：与 `DCC_SYNTH_HOME=1` 合开出现
     +845 静态指令行（`sqlite3_db_status64 +264`、`selectInnerLoop +94` 等），
     同时也有 `sqlite3WindowCodeStep −167`。因此仍保持 opt-in，不能直接转默认；
     需要按函数做代价门（模型预测净增益 >0 才替当前排序）或把 call/暂存外部性
     系数校准到真实读数。
2. **`DCC_SYNTH_HOME=1`**（`regalloc.rs`）：严格结构化通道把重建后仍会落成真实局部
   的合成临时值（`inline_temps::kept_temp_bases`，如 `_tmem`/`_tsubaddr`）作为
   候选，类型从 IR 首个定义取、`bindable_ty` 与 volatile 闸门照旧；与
   `DCC_DEFASSIGN_STRUCT=1`、`DCC_HOME_COST_DRIVE=1` 合开做严格 VdbeExec 单点：
   - `cands=388 bound=4 spill_names=384 spill_slots=20`（384 个溢出家经
     `SpillSlotAlloc` 活区间着色压到 **20 格**；寄存器槽 `reuse_ok=0`，因为 4 个
     长寿命持有者与后续候选全干涉——这正是「有槽复用、缺逐出/替换」的现状）；
   - `frame 5904 → 3152 B`（−2752）、`var 5696 → 2840`、`frame_span 1698 → 998`；
   - `insn 13655 → 13377`、`frame_mem 4085 → 3831`；
   - 链接 driver 跑 `--verify --testset main,cte,orm,fp --memdb :memory:` 哈希仍为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
   - 严格路径相对默认仍 `+21.8%` 静态，未过 −5% 门；但已证明真局部（合成临时值）
     可以通过**影子模型选候选 + spill 槽着色**实质压缩帧与访存。
3. **下一步**：
   - 给严格/结构化通道加「按模型净增益决定是否替换低收益持有者」的逐出，使
     `bound` 不再固定在 4；先把 `spill_slots`/帧收益扩到寄存器收益；
   - 为非结构化 analysis-only 通道复用同一套 Spill 槽着色（当前 `pool-full` 205
     个候选直接落普通栈槽且无着色，且 `compute_bases` 的关键是基名，需把
     `SpillSlotAlloc`/`validate_spill_slots` 的版本集按 `base_liveness` 分支修正，
     不能直接放行）；
   - 对 `DCC_HOME_COST_DRIVE` 做逐函数代价门与 `make opt-eq` 全量 A/B（当前未跑全量）。

### 5.7 2026-12-17 续推进：逐出实验 + analysis-only Spill 槽着色

1. **模型逐出 `DCC_HOME_EVICT=1`**（`regalloc.rs`）：池满时在单持有者号槽上比较
   候选与持有者的影子净分，候选严格更高才撤下持有者并落 Spill。
   - 实测在严格 VdbeExec（无论是否同时开 `DCC_HOME_COST_DRIVE`）**未触发逐出**：
     候选按净分降序后，后面候选不可能比已占号的持有者更值钱；不排序时也未见更高。
   - 结论：一换一的「总访问分」逐出在长寿命持有者场景收益不足；真正需要的是
     **按活区间/多候选累计收益**的替换或 reload/spill 选择，暂不把它升级为默认。
2. **analysis-only 通道 Spill 槽着色 `DCC_UNSTRUCT_SPILL=1`**：
   - 修正 `iv_versions(func, name, base_liveness)`：非结构化基名活性表（`compute_bases`）
     的键是基名，不能拿 SSA 版本名去查（否则命中 UNKNOWN_ID 假不相交，静默错值）；
     `validate_spill_slots` / `spill_pairs_shareable` 同步按通道选版本集。
   - 允许 `pool-full` 候选落 `Location::Spill(slot)`，走同一套 `SpillSlotAlloc` 活区间
     着色与 fail-closed 校验。
   - 默认 VdbeExec：`spill_names=205 spill_slots=14`、`frame 864 → 816 B`
     （`var 688 → 528`）、`frame_span 348 → 318`、`insn 10985 → 10956`、
     `frame_mem 2230 → 2227`；验证哈希仍为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
   - 与 `DCC_HOME_COST_DRIVE=1` 合开：`bound 96`、`spill_names=194`
     `spill_slots=14`、`insn 10894`、`frame_mem 2116`、`frame 816`，哈希同上。
   - 全 `sqlite3.o` 集成存在副作用：`DCC_UNSTRUCT_SPILL` 单开对象体积
     `+7 168 B`，合开 cost-drive 静态指令行相对默认 `+650`（各函数有增有减），
     所以两个开关继续保持 opt-in，下一步需要按函数代价门（预测帧收益 > 代码代价才开）。
3. **当前默认门禁状态**：`cargo test --release --lib ssa::` 237 passed；默认路径
   （不开新开关）仍保持既有产物行为与哈希。严格路径仍未过 −5% 门，但真局部
   （合成临时值）经 Spill 着色已把帧从 5904 压到 3152（`DCC_SYNTH_HOME` 组合）。

### 5.8 2026-12-17 续推进：按函数代价门

1. **`DCC_UNSTRUCT_SPILL` 改为循环后按函数代价门**：分配循环仍按旧行为记
   `pool-full`，循环结束统计该函数 pool-full 候选数；达到阈值
   `DCC_UNSTRUCT_SPILL_MIN`（默认 32）才整批转 Spill 家并做基名活力着色。
   - 默认 SQLite 上 `DCC_UNSTRUCT_SPILL=1` 从命中 194 个函数收敛到 25 个函数；
   - 全对象静态指令行由 +168 变为 **−8**，对象体积增量由 +7 168 B 降到
     **+2 304 B**；
   - VdbeExec 读数保持 `spill_names=205 spill_slots=14`、`frame=816`、
     `insn=10956`、`frame_mem=2227`，验证哈希不变；仍保持 opt-in。
2. **`DCC_HOME_COST_DRIVE` 限定通道**：排序门只在 analysis-only 通道（或显式
   `DCC_SYNTH_HOME=1` 的严格实验）生效，避免默认结构化函数被整体重排。
   - 但默认 SQLite 上仍有 +547 静态指令行（`sqlite3_db_status64 +264`、
     `sqlite3Select +85`，同时 `sqlite3VdbeExec −63`、`sqlite3WindowCodeStep
     −167`），说明问题不只是通道，而是影子模型的 `w_access` 还没有区分真实发射
     形态/暂存外部性；继续保持 opt-in，下一步应先校准系数而不是继续加候选。
3. **逐出 `DCC_HOME_EVICT`** 已落地但 VdbeExec 未触发，原因与 §5.7 一致；下步需要
   按活区间收益（同一持有者阻挡的多个短命候选累计收益）而非一换一总分。

### 5.9 2026-12-17 续推进：Spill 槽的 AST 活性安全门 + `__dcc_sc` 真局部准入

1. **修正共享 Spill 槽的 fail-closed 复核**（`ast_live_conflict_bases` /
   `revoke_ast_live_conflicts`）：此前 AST 活性复核只检查 `Location::Reg`，把
   Spill 槽当「纯内存无冲突」；但 Spill 槽着色同样允许多个局部共用一格，重建后
   AST 把读推迟时同样可能互相覆盖。现在把 `Location::Spill(slot)` 也纳入追踪并按
   槽分组做 `collect_live`/`collides`，冲突时撤掉更冷的基名并同步从
   `plan.loc` / `plan.bindings` / `plan.spilled` 移除，退回普通栈槽。
2. **`DCC_SYNTH_HOME` 补收 SSA 构建期具名真局部**：除 `kept_temp_bases` 的
   `_t*` 外，`func.original_locals` 里在重建前 AST 扫描中看不到的局部（如
   `__dcc_sc*`）也补成候选。首次盲加复现了 SQLite 验证哈希错值
   （`malformed database schema`），根因正是 Spill 槽的 AST 活性复核缺位；补上
   AST 复核后 `ast_conflict=51` 被安全撤回，哈希恢复正确。
3. **严格 VdbeExec 实测**（`DCC_DISPATCH_STRUCT=1 DCC_DISPATCH_STRICT_BLOCKS=10000
   DCC_SYNTH_HOME=1 DCC_HOME_COST_DRIVE=1 DCC_DEFASSIGN_STRUCT=1`）：
   - `cands=533 bound=4 spill_names=478 spill_slots=20`、`ast_conflict=51`；
   - `frame 3152 → 2432 B`（`var 2840 → 2128`）、`frame_span 998 → 968`；
   - `insn 13371`（较上一轮 13377 −6）、`frame_mem 3831` 不变；
   - driver `--verify main,cte,orm,fp --memdb :memory:` 哈希恢复为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
4. **默认路径复核**：默认 `sqlite3.c -O2` 产物字节与加入 Spill AST 复核前一致
   （`2,368,512 B`），哈希不变；`cargo test --release --lib ssa::` 237 passed。

### 5.10 2026-12-17 续推进：严格短路重试只对不纯右值降 CFG

**大项：减少 `if_cond_cfg` 重试档的盲目展开**（`src/ssa/build.rs` +
`src/ssa/inline_temps.rs`）：

- 原逻辑在 `if_cond_cfg` 重试档把**所有** `&&`/`||`/`?:` 都降成显式 CFG +
  `__dcc_sc*` 结果局部；实测严格 VdbeExec 相比默认多出约 1417 条 `mov`、177 条
  `movzx`、115+ 条 `setcc`、500+ 条分支/比较，根因是纯条件也被展开成 `setcc/movzx`
  与结果局部读写。
- 新增 `Builder::expr_is_pure_for_cfg`（保守 AST 纯度预判，对齐 `inst_is_pure`：
  只放行常量/SSA 局部标量/纯算术比较/纯转换，拒绝内存读、除余、调用、赋值、
  成员/下标/解引用）。`&&`/`||` 仅当右值不纯才走 `lower_short_circuit_cfg`；
  `?:` 仅当三支不全纯才走 `lower_cond_cfg`，否则保留原 `Bin`/`Select` 表达式。
- 同步修正 `lazy_operand_landed`：在 `cond_retry` 严格重试通道里，纯合成临时值
  落地不改变可观察行为；具名局部读取若只是守卫前已有定义也可放行。普通通道
  保持原拦截（避免 46 个 SQLite 函数重新进入 SSA 后整体变大）。
- **实测**（严格 VdbeExec，`DCC_DISPATCH_STRUCT=1 DCC_DISPATCH_STRICT_BLOCKS=10000
  DCC_SYNTH_HOME=1 DCC_HOME_COST_DRIVE=1 DCC_DEFASSIGN_STRUCT=1`）：
  - `insn 13371 → 13235`、`frame_mem 3831 → 3789`、`frame_span 968 → 958`；
  - `cands 533 → 512`、`spill_names 478 → 459`、`ast_conflict 51 → 49`；
  - driver 验证哈希仍为
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
  - 默认路径 `sqlite3.c -O2` 产物字节与修改前逐字节相同（`2,368,512 B`），
    VdbeExec `10985/2230` 不变；`cargo test --release --lib ssa::` 237 passed。

### 5.11 2026-12-17 续推进：短路右值已是 0/1 时不再补 `!= 0`

- `Builder::operand_is_known_bool01`：识别比较/逻辑运算结果与 0/1 常量
  （`Lt/Gt/Le/Ge/EqEq/Ne/AndAnd/OrOr`、`!`）。`lower_short_circuit_cfg` 仅在不保证
  0/1 时才发 `scbool = Ne ro, 0`，避免 `if (x && a > b)` 这类常见形多出
  setne/movzx 与临时量。
- 严格 VdbeExec 读数：`insn 13235 → 13067`（−168），`frame_mem 3789` 不变、
  `frame 2416` 不变；验证哈希仍为
  `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- 该路径仅在 `if_cond_cfg` 重试档生效，默认产物不变；`cargo test --release --lib ssa::`
  237 passed。

### 5.12 2026-12-17 续推进：`if (l && r)` / `if (l || r)` 直接降为分支

- `src/ssa/build.rs` 的 `Stmt::If` 在严格条件重试档新增分支直降：
  当条件是 `&&`/`||` 且右值**不含本地 SSA 赋值**（允许 call、内存读、算术/比较等
  任意副作用表达式）时，直接生成
  `cond.rhs` 块与两条 `Branch`（`l` 短路到 `then`/`else`，右值块求值后分支到
  `then`/`else`），不再生成 `__dcc_sc` 结果局部、布尔物化与 join phi。
  - 右值里若含 call/内存读，仍只在短路后执行，语义保持；
  - 右值含本地赋值/自增/复合赋值时退回原 `lower_short_circuit_cfg` 路径。
- 同时补上前一条布尔归一化：`operand_is_known_bool01` 识别比较/逻辑结果，
  右值已保证 0/1 时不再发 `scbool = Ne ro, 0`。
- **实测**（严格 VdbeExec，组合开关同上）：
  - `insn 13235 → 12613`（本轮 −622；累计初始 13933 → 12613，**−9.5%**）
  - `frame_mem 3789 → 3673`、`frame 2416 → 2368 B`、`frame_span 958 → 928`
  - `cands 512 → 459`、`spill_names 459 → 412`、`ast_conflict 49 → 43`
  - 严格路径相对默认静态差从 +20.5% 收窄到 **+14.8%**，尚未过 −5% 门；
    driver 验证哈希仍为
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
  - 默认路径产物字节与修改前一致（`2,368,512 B`），`cargo test --release --lib ssa::`
    237 passed。

### 5.13 2026-12-17 续推进：循环条件分支直降 + 派发版本分裂入口

- **循环条件直降**（`Builder::lower_loop_cond_branch`）：`while` / `do` / `for`
  的 `&&`/`||` 条件在右值不含本地 SSA 赋值时也走与 `Stmt::If` 相同的双分支
  直降（`cond.rhs` 块 + 两个 Branch），不再为循环条件生成 `__dcc_sc*` 结果局部；
  `for` 的顶部与 step 两处条件都接入。
  - 实测严格 VdbeExec：`insn 12613 → 12565`（−48）、`frame_mem 3673 → 3661`；
    `frame 2368 → 2576 B`（`ast_conflict 43 → 67`，为共享 Spill 槽的 AST
    活性复核撤回的栈槽，属保守安全方向）；验证哈希保持
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- **派发版本分裂入口**：`DCC_DISPATCH_VERSION=1` 允许严格 `Dispatch` 函数在
  `DCC_VERSION_HOME=1` 时进入版本级候选（此前被 `has_unstructured_ir` 挡在
  外面）。严格 VdbeExec 实测候选/绑定数与 `DCC_DISPATCH_VERSION` 关臂相同
  （`cands=455 bound=4`，无版本被 `base_is_safe_to_split` 拆开），因此本轮无
  产物收益；保留为后续给 `Dispatch` 补闭合 SSA 的入口，不默认开。
- 默认路径（不开实验开关）产物字节仍与前轮一致；`cargo test --release --lib ssa::`
  237 passed。

### 5.14 2026-12-17 续推进：按活区间密度排序，打破 `bound=4` 僵局

- 新增 `DCC_HOME_DENSITY=1`：候选排序键改为
  `影子净分 / (last - first + 1)`（驻留密度），让占用整段函数的长寿命变量与
  一串互不重叠的短命候选按同一时间机会成本比较。
- **严格 VdbeExec 实测**（组合开关同上 + `DCC_HOME_DENSITY=1`）：
  - `cands=455 bound=4 → 371`、`spill_names=412 → 30`、`spill_slots=20`；
  - `frame_mem 3661 → 3233`（累计初始 4381 → 3233，**−26.2%**）、
    `frame 2576 → 2464 B`、`frame_span 998 → 988`；
  - `insn 12565 → 12648`（+83 静态代价，换回 428 条动态帧访存/静态帧访存）；
  - 验证哈希保持
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
  - 注意 `ast_conflict=54`（共享号/槽的 AST 活性复核仍 fail-closed）。
- **默认 VdbeExec 对照**（`DCC_HOME_DENSITY=1`，不启严格路径）：
  `bound 85 → 253` 但 `insn 10985 → 12008`、`frame_mem 2230 → 2919`，明显变差；
  说明非结构化基名家与严格值级候选的寄存器占用外部性不同，密度排序只在严格
  合成/真局部值级分配中有效，保持 opt-in，未改默认。

### 5.15 2026-12-17 续推进：三元纯臂不降 CFG + 默认路径模型排序动态验证

1. **三元表达式只按「两臂」判纯**（`src/ssa/build.rs`）：
   - 修正 `Expr::Cond` 的 `if_cond_cfg` 准入：条件表达式本身无论走 CFG 还是
     `Select` 都先求值；只有 `then_` / `else_` 含内存读/副作用/可陷获时才必须
     走显式分支保护。
   - 严格 VdbeExec（密度组合）：`insn 12648 → 12635`、`bound 371 → 365`、
     `frame_mem 3233`/`frame 2464` 不变；验证哈希仍为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
2. **`DCC_HOME_COST_DRIVE` 默认路径动态验证**（`--testset main` callgrind）：
   - 默认 `sqlite3.c -O2` 31.983 B Ir → 模型排序 31.805 B Ir（**−178.9 M，−0.56%**），
     对象体积同时 −1 024 B；分函数：`sqlite3BtreeIndexMoveto −225 M`、
     `sqlite3VdbeExec −15.25 M`，回退集中在 `sqlite3BtreeInsert +32 M`、
     `sqlite3BtreeTableMoveto +11.6 M`、`getPageNormal +11.1 M`。
   - 静态全对象仍 +547 指令行（+0.15%），所以暂不默认化；下一步应先做逐函数
     代价门（拒绝像 BtreeInsert 那样让 bound 数明显下降的排序），再用全量
     `make opt-eq` 背书。默认路径产物仍未改变。

### 5.16 2026-12-17 续推进：逐函数模型总收益门

- 新增 `DCC_HOME_COST_GATE=1`：用与主循环同一套贪心规则模拟「模型排序」与
  「默认排序」的最终绑定集合，各自累加影子模型净分；模型排序不更优就退回默认
  排序（`simulate_reg_bound_score`）。
- 效果：
  - 门正确拒绝了 `sqlite3BtreeInsert`（cost 排序曾把 bound 13→7，动态 +32 M），
    保持默认排序 bound=13；保留 `sqlite3BtreeIndexMoveto`（bound 12，动态
    −225 M）与 `sqlite3VdbeExec`（bound 96，动态 −15.25 M）；
  - 默认 SQLite 对象体积 `2,367,360 B`（比默认 `2,368,512` 小 1 152 B，比无门
    cost 排序再小 128 B）；
  - callgrind `--testset main` 总 Ir：默认 `31.983 B` → 门控后 `31.771 B`
    （**−211.9 M，−0.66%**），优于无门 cost 排序的 `31.805 B`；
  - VdbeExec 默认路径（门控开）：`insn 10985 → 10922`、`frame_mem 2230 → 2117`；
    验证哈希保持 `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- **2026-12-17 后续落地（见 §5.17）**：已完成全量 `make opt-eq` 与 fixture 门禁，
  该门已转为 analysis-only 通道默认策略（`DCC_HOME_COST_DRIVE=0` 是可回退臂）。

### 5.17 2026-12-17 续推进：模型门控排序默认启用（analysis-only）

- `home_cost_drive_enabled` / `home_cost_gate_enabled` 改为环境变量未设置时默认
  `true`；`use_cost_order` 仍只在 `ctx.unstructured || synth_home_enabled()` 生效，
  所以**默认结构化函数与严格路径产物不变**，只有 analysis-only（goto/label/
  dispatch/switch）函数走门控模型排序。回退：`DCC_HOME_COST_DRIVE=0`。
- 实测与门禁：
  - 默认 `sqlite3.c -O2` 对象 `2,368,512 → 2,367,360 B`（−1 152 B）；
  - VdbeExec `insn 10985 → 10922`、`frame_mem 2230 → 2117`、`frame 864 → 848`；
  - callgrind `--testset main` 总 Ir `31.983 B → 31.771 B`（−211.9 M，−0.66%）；
    验证哈希 `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
  - `make opt-eq`（`JOBS=8`，622 夹具）：**0 OPT-DIFF**、`COMPILE-FAIL` 103（存量：
    NOMAIN 72 / CROSS-TU 25 / SRC-REJECT 6）、exit 0；
  - `scripts/fixtures/check.sh`：全过；`cargo test --release --lib ssa::` 237 passed；
  - 反汇编快照：仅 `cmpsf-1` 变化（帧 `0xe0→0xb0`、循环不再展开成重复栈访存），
    已按 `DCC_UPDATE_DISASM_SNAPSHOTS` 重录并复核。
  - 集成测试 1934 passed / 1 failed（`compound_assignment_evaluates_rhs_before_lhs_value_like_gcc`
    的 `c04_local_ref_plus`，用 `DCC_HOME_COST_DRIVE=0` 回退臂同样失败，属既有问题）。

### 5.18 2026-12-17 续推进：结构化通道也开门控模型排序的对照实验

- 新增 `DCC_HOME_COST_STRUCT=1`（默认关），让 `use_cost_order` 也覆盖默认结构化
  函数；其余门控逻辑不变（`DCC_HOME_COST_DRIVE`/`GATE` 默认 true）。
- 默认 SQLite 对照（门控模型排序默认开启为基线）：
  - 对象 `2,367,360 → 2,367,232 B`（−128 B），静态指令行 `352 645 → 352 655`
    （+10，噪声级）；
  - callgrind `--testset main` 总 Ir `31.771 B → 31.773 B`（+1.6 M，略变差）；
  - VdbeExec 不变（`10922 / 2117`）、验证哈希不变
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- 结论：结构化函数上模型门控排序没有稳定收益，保持 `DCC_HOME_COST_STRUCT`
  默认关；默认只对 analysis-only 通道启用门控排序（§5.17）。

### 5.19 2026-12-17 续推进：三元赋值直写目标 + unstructured spill 组合测量

1. **赋值目标已知的三元直降**（`Builder::lower_cond_cfg_into_target`）：
   - 当 `Expr::Cond` 的赋值目标 `target` 已知时，两臂分别写目标 base 的新版本，
     在 `cond.join` 处把 phi dest 改成调用方预发的 target 版本，省去 `__dcc_sc`
     结果局部与回写；仅严格 `if_cond_cfg` 重试档生效。
   - 严格 VdbeExec（密度组合）：`insn 12648 → 12624`、`bound 365 → 362`、
     `spill_names 30 → 29`，`frame/frame_mem` 不变；验证哈希仍为
     `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
2. **`DCC_UNSTRUCT_SPILL=1` 与默认门控模型排序组合**：
   - 默认对象 `2,367,360 → 2,368,896 B`（+1 536 B），静态指令行
     `352 645 → 352 612`（−33）；
   - VdbeExec `insn 10922 → 10894`、`frame_mem 2117 → 2116`、`frame 848 → 816`；
   - callgrind `main` 总 Ir `31.771 → 31.764 B`（−7.36 M，−0.023%）；
   - 反汇编快照全过、哈希不变；收益太小且对象增大，保持 opt-in。
3. **门禁**：`cargo test --release --lib ssa::` 237 passed；默认路径（不开新开关）
   产物行为不变。

### 5.20 2026-12-17 续推进：`&&`/`||` 赋值目标直降 + 发射形态加权的模型实验

1. **`&&`/`||` 赋值目标直降**（`Builder::lower_short_circuit_cfg_into_target`）：
   - 当带副作用的短路表达式给已知局部赋值时，短路臂写 0/1、右值臂写
     `r != 0`（已保证 0/1 则不补比较），join phi 落回 target；严格 VdbeExec
     读数持平（`12624` 指令 / `3234` frame_mem / `2464` frame），无回退，
     哈希不变。
2. **发射形态加权模型**（`DCC_HOME_COST_SHAPE=1` 首轮实验，默认关；
   后续于 §5.22 标定后改为默认开）：
   - `candidate_score_map` 在基线分上增加 `+0.5·w_mem_uses − 0.25·w_alu_uses`
     （地址基址访问在寄存器家下可省装载/寻址；普通 ALU 右值在 Stack 下已有
     内存源折叠）。
   - 默认 SQLite 对照：对象 `2,367,360 → 2,363,648 B`（−3 712 B）、静态指令行
     `352 645 → 351 849`（−796），但 VdbeExec `10922 → 10924`、`frame_mem
     2117 → 2136`，callgrind `main` 总 Ir `31.771 → 31.772 B`（+0.9 M，略差）；
     分函数 `getPageNormal −38.5 M`、`BtreeTableMoveto −11.7 M`、
     `BtreeTransferRow −4.9 M` 改善，但 `vdbeRecordCompareString +57.6 M` 回退。
   - 结论（首轮）：该组系数尚不能稳定改善动态 Ir，首轮保持默认关；§5.22
     加入调用比压力与 temp 惩罚后重新标定并改为默认开。
3. **门禁**：`cargo test --release --lib ssa::` 237 passed。

### 5.21 2026-12-17 止损线复核：严格 VdbeExec 无法达到 +5% / 追平 frame_mem

按 §5.20 之后的要求对严格 VdbeExec 做了密度指数扫描与分配源诊断：

- 新增 `DCC_HOME_DENSITY_ALPHA`（默认 1.0）：扫描结果均未接近门限：
  | alpha | bound | spill_names | insn | frame_mem |
  |---:|---:|---:|---:|---:|
  | 0.15 | 4 | 381 | 12544 | 3647 |
  | 0.35 | 196 | 191 | 12518 | 3290 |
  | 0.55 | 343 | 46 | 12608 | 3214 |
  | 0.75 | 344 | 46 | 12640 | 3258 |
  | 1.0 | 362 | 29 | 12624 | 3234 |
  默认门控路径为 `10922 insn / 2117 frame_mem`；最好严格臂仍是 **+14.6% 静态 /
  +51.8% frame_mem**，离“≤+5% 且 frame_mem 追平”差约 1,050 条指令和 1,097 条
  帧访问。
- 根因读数：严格 VdbeExec 的 `r13` 帧访问按来源拆分显示 **1023 条落在
  spill 槽**（默认路径为 123 条），大量来自长寿命热指针 `p`/`db` 被密度排序
  挤出 callee-saved 池；若改回优先保热变量（`bound=4` 形态）则 `frame_mem`
  又升到 3647+；strict rebuild（flat dispatch + phi/条件 CFG + 临时局部）本身
  比原 AST 多出约 1.6k–1.9k 条静态代码与约 1.1k 条帧访存。4 个 callee-saved
  号无法同时保住长寿命热指针和大量短命临时值，且 `DCC_EXT_POOL` 的每 call
  persist/restore 反而把 static/frame 推到 13505/4074。**在只有 4 个可用家且
  不重写重建器的前提下，严格臂无法压到门限内。**
- 结论：按计划止损线，**严格路线对 VdbeExec 关闭**（严格 opt-in 不应作为 P2-2
  的前置目标）。要把严格臂压进门内，必须先做独立的“严格重建减重”大工作
  （消除 flat dispatch 临时槽/条件 CFG/copy，目标至少 1.6k 静态 +1.1k 帧访问）；
  否则 P2-2 应转向 analysis-only 通道（该通道已默认门控模型排序，SQLite main
  Ir −0.66%）。P2-2 正式、P2-3 均未启动；步骤 2 的模型校准可在当前默认路径上
  继续，但步骤 1 的严格指标在现有止损内不成立。


### 5.22 2026-12-17 用户选定选项 1：严格路线关闭，P2-2 转 analysis-only 并完成校准

按 §5.21 止损线复核后由用户选择 **选项 1**：关闭严格路线，P2-2 正式转向
analysis-only 通道并完成步骤 2/3（严格路径已不再是验收前置）。

1. **模型口径统一与标定**（`src/ssa/home_cost.rs`）：
   - `candidate_score_map` 与影子账本统一用 `value_cost`，默认系数：
     `mem_w=+0.5`、`alu_penalty=0.25`、`call_w=0.5`、`call_ratio_w=1.5`、
     `temp_scale=0`、`temp_ext=1.0`；`DCC_HOME_COST_SHAPE` 改为默认开。
     各项仍可用 `DCC_HOME_MEM_W` / `DCC_HOME_ALU_W` / `DCC_HOME_CALL_W` /
     `DCC_HOME_CALL_RATIO_W` / `DCC_HOME_TEMP_SCALE` / `DCC_HOME_TEMP_EXT`
     覆盖实验，`DCC_HOME_COST_DRIVE=0` 是完整回退臂。
   - **复现三次临时值负收益实验**（质量文档 §2.23–§2.25）：合成临时值直接
     收益折 0、占用外部性 −1；VdbeExec 账本 162/162、TransferRow 7/7、
     getPageNormal 6/6、sqlite3Step 7/7 个 synth 值全部 `net=-1.00`（非负 0）。
     新增单测 `model_reproduces_three_negative_temp_home_experiments`（朴素准入/
     复用槽/排除 call 三口径均为负）与集成用例
     `home_cost_model_marks_synthetic_temps_negative`。
   - **消除已知动态回退**：新增 `call_ratio_w`（call 用/静态访问 > 0.5 时追加
     压力）把 `sqlite3BtreeTransferRow` 的 `aIn`（call 9/access 11）压到 `pBt`
     之下，同时不触碰 getPageNormal 的 `pgno`（call 6/access 12，ratio 恰为
     0.5）和 BtreeIndexMoveto 的 `idx`（call 0）。单测
     `call_ratio_penalty_reorders_transfer_row_without_hurting_pgno` 钉住该靶点。
2. **SQLite 动态 A/B（`--testset main`，对比 `DCC_HOME_COST_DRIVE=0`）**：
   - callgrind 总 Ir **31.982 B → 31.711 B（−271.9 M，−0.85%）**；
   - 已知函数：`sqlite3BtreeInsert` 0（门拒绝，保默认）、
     `sqlite3BtreeTableMoveto` 0（门拒绝，保默认）、
     `getPageNormal` **−27.49 M（−6.39%）**、
     `sqlite3BtreeTransferRow` **−2.1 M（原形态加权臂 +1.4 M，已转正）**、
     `vdbeRecordCompareString` 0（门拒绝，保默认）、
     `sqlite3Step` 0（无回退）、`sqlite3BtreeIndexMoveto` **−225.0 M**、
     `sqlite3VdbeExec` **−17.37 M**；剩余最大正差仅 `editPage +0.12 M` /
     `pcache1FetchStage2 +0.12 M`（<0.001% 总量）。
   - 静态：SQLite 对象 `2,368,512 → 2,362,752 B`（−5 760 B），静态指令行
     `352 149 → 351 574`（−575）；VdbeExec `insn 10985→10918`、
     `frame_mem 2230→2131`、`loop_insn 10645`、`loop_mem 2088`。
3. **正确性/门禁闭环（analysis-only 默认路径）**：
   - 验证哈希 `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`
     （`--verify main,cte,orm,fp --memdb :memory:`）；
   - `make opt-eq`：622 夹具 **0 OPT-DIFF、0 COMPILE-FAIL**（原 103 条按
     harness 语义分离为 97 COMPILE-ONLY + 6 SOURCE-REJECT，见 §5.24）、exit 0；
   - `scripts/fixtures/check.sh`：全过（scanned=181）；
   - `cargo test --release --lib ssa::`：**239 passed**；
   - `cargo test --release --test integration home_cost`：2 passed；
   - 反汇编快照 `disasm_snapshot`：passed。


### 5.23 2026-12-17 P2-3 推广/默认化：结构化通道默认化 + Lua `luaV_execute` 回归修复

在 §5.22 的 analysis-only 默认模型基础上推进 P2-3：

1. **模型口径修复（避免第二热函数误伤）**：
   - `call_ratio_w=1.5` 的分母从 `raw_accesses` 改为同一加权口径的
     `w_access`。旧口径把加权 `w_call` 除以未加权 raw，`luaV_execute` 的
     循环加权让 `rc/result/t` 的比值失真（>0.5 甚至 >1），模型误把它们换下
     并让 `flip/hres/u/x_` 进家，`bench2` 上 `luaV_execute` Ir 回退 +0.37%。
     修正后不再误换，`luaV_execute` 与默认路径逐指令持平。
   - `call_gain_w=0`（`DCC_HOME_CALL_GAIN_W`）：局部变量的 call 实参使用不计
     入家收益；形参保留 call 收益（`getPageNormal` 的 `pgno` 仍是热家，
     SQLite 动态改善 −27.49 M 保住）。这同时把 `sqlite3BtreeTransferRow` 的
     `aIn` 压到 `pBt` 之下，TransferRow 保持 −2.1 M。
   - 逐函数门增加绝对最小增益 `DCC_HOME_GATE_MIN_DELTA=1.0`（原仅 2%+0.5）：
     拒绝 `setResultStrOrError` 的 +0.86 分微弱“改善”（否则动态 +176.9 k，
     +11.9%），保留 `statInit` / `sqlite3RefillIndex` / `luaH_resize`。
   - 新增诊断 `DCC_HOME_COST_SCORE_FN=<fn>` 可直接打印逐候选模型分与形态输入，
     不再依赖会在大函数上输出海量冲突日志的 `DCC_REGALLOC_DUMP`。
2. **默认化**：`home_cost_struct_enabled` 默认改为 `true`——结构化函数也走
   同一套标定模型排序；回退：`DCC_HOME_COST_STRUCT=0` 只关结构化，
   `DCC_HOME_COST_DRIVE=0` 全关。
3. **SQLite 最终 A/B（`sqlite3.c -O2`，相对 `DCC_HOME_COST_DRIVE=0`）**：
   - callgrind `--testset main`：**31.9826 B → 31.7006 B（−282.0 M，−0.88%）**；
     结构化默认相对结构化回退再 **−0.52 M**（`31.7011→31.7006 B`）；
   - 已知回退函数：`BtreeInsert` 0、`BtreeTableMoveto` 0、
     `getPageNormal` **−27.49 M**、`BtreeTransferRow` **−2.1 M**、
     `vdbeRecordCompareString` 0、`sqlite3Step` 0、
     `BtreeIndexMoveto` **−225.0 M**、`VdbeExec` **−24.64 M**；剩余最大正差
     `__memcmp_avx2_movbe +0.36 M`（布局）/`pcache1FetchStage2 +0.14 M`/
     `editPage +0.12 M`；
   - 静态：对象 `2,368,512 → 2,360,704 B`（−7 808 B），静态指令行
     `352,149 → 351,204`（−945）；VdbeExec `insn 10985→10905`、
     `frame_mem 2230→2124`；
   - 验证哈希仍为 `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`
     （与 §5.22 相同）。
4. **第二热函数 Lua 5.5.1（`-O2 -DLUA_USE_LINUX`，全 34 TU）**：
   - 对象体积 `1,078,456 → 1,070,344 B`（−8 112 B）、静态指令
     `148,874 → 147,374`（−1 500）；
   - `bench_fib.lua` total Ir `1.3167 B → 1.2976 B`（**−19.07 M，−1.45%**）；
     `bench2` total Ir `180.73 M → 180.17 M`（−0.564 M，−0.31%）；
   - `luaV_execute` 动态 Ir 两臂均为 `956,611,020`（fib）/`76,407,080`
     （bench2）：修正后**不再回退**，整体 Lua 收益来自同批
     `luaD_precall`/内联小函数等；结构化默认相对 analysis-only 回退在 Lua 上
     动态差 +0.4 k/+0.65 k（噪声级），静态指令 −22、对象 +152 B。
5. **门禁**：
   - `make opt-eq`：622 夹具 **0 OPT-DIFF、0 COMPILE-FAIL**（97 COMPILE-ONLY /
     6 SOURCE-REJECT，见 §5.24）、exit 0；
   - `scripts/fixtures/check.sh`：全过；`cargo test --release --lib ssa::`：
     239 passed；`cargo test --release --test integration home_cost`：2 passed；
   - `disasm_snapshot`：passed；验证哈希与 §5.22 一致；
   - 全量 `cargo test --release --test integration`：修完 §5.24 的 C++ 复合赋值
     求值顺序后 **1936 passed / 0 failed / 6 ignored**；
   - 编译期：`sqlite3.c -O2` 默认 `10.33 s` vs `DCC_HOME_COST_DRIVE=0`
     `9.88 s`（+4.6%，远低于 1.5× 门限）；Lua 全 34 TU `9.60 s`；
   - 回退臂验证：`DCC_HOME_COST_STRUCT=0` 的 SQLite/Lua 对象与结构化关闭前
     逐字节一致；`DCC_HOME_COST_DRIVE=0` 对象与 P2-1 基线逐字节一致。


### 5.24 2026-12-17 收口修复：C++ 复合赋值求值顺序 + `opt-eq` 失败分类

1. **修复既有唯一集成失败**
   `compound_assignment_evaluates_rhs_before_lhs_value_like_gcc` 的
   `c04_local_ref_plus`（`int w = 3; w += gs(w);`，gcc=12 / dcc 原=10）：
   - 根因：`src/cpp/lower_ir.rs::lower_compound_assign` 的 D563 后置 volatile
     Load 只对静态局部量/全局对象启用；自动局部变量仍走普通 `lower_value`，
     被 SSA→AST 重建折回调用前，于是保存了 `gs(w)` 改写前的旧值 3，得
     `w=3+7=10`，而 gcc 读改写后的 5 得 `w=5+7=12`。
   - 修复：命名标量局部/全局统一走 E2 之后的 `Load`；局部引用（`int& x`）
     先经 `named_ref_slot_addr` 取所指地址、按 referent 类型发后置 Load，
     再走既有 `lower_assign` 写穿引用，避免把引用槽自身当对象踩坏。修复后
     `c04` 返回 12，`gs(x)` 仍正确执行 `x += 2`。
   - 全量 `cargo test --release --test integration`：**1936 passed / 0 failed /
     6 ignored**。
2. **修复 `make opt-eq` 的 COMPILE-FAIL 假债（原 103 条）**
   - `scripts/checks/opt_equivalence.sh` 原先直接用源编译+链接可执行文件，
     把「无 main / 依赖另一 TU 的链接失败」与「语料要求特殊 flags 的预期拒绝」
     全部记成 `COMPILE-FAIL`，造成 72 NOMAIN + 25 CROSS-TU + 6 SRC-REJECT。
   - 现改为：先看链接失败是否只含 `undefined reference`/缺 `_start`，若是则
     用 `-c` 在 -O0..-O3 四档验证对象真实可产出，记 `COMPILE-ONLY`（97 条）；
     若 full 编译失败且同 flags 下 gcc `-fsyntax-only` 也拒绝，记
     `SOURCE-REJECT`（6 条：freestanding/constexpr-error/trigraph/CUDA/
     stmt-call/subscript-type-errors）；只有 dcc 真编译失败才记 `COMPILE-FAIL`
     **并直接置红**。
   - 复核：逐条用 dcc `-O2 -c` 编译原 97 条非运行夹具，97/97 成功产出对象；
     6 条预期拒绝夹具均由 gcc 同 flags 拒绝，不是编译器债。
   - 全量 `make opt-eq` 最终输出：
     `OPT-DIFF: 0 COMPILE-FAIL: 0 COMPILE-ONLY: 97 SOURCE-REJECT: 6`，
     622 夹具、exit 0；`check.sh`、`disasm_snapshot`、`ssa::` 门禁均过。


### 5.25 2026-12-17 恢复 6 条 ignored 集成测试，全部转绿

原 `cargo test --release --test integration` 的 6 条 ignored 项逐一恢复为默认测试（去掉 `#[ignore]`），不再留“已知失败/仅明细”跳过项：

| 测试 | 处理与原因 |
|---|---|
| `cpp_flat_map` | 原本已能通过，直接恢复默认运行 |
| `cpp_multi_declarator_member` | 原本已能通过，直接恢复默认运行 |
| `dump_correspondence_report` | 原本为诊断明细打印，直接恢复默认运行 |
| `eh_landing_pad_functions_are_never_auto_bound` | 原本已能通过，直接恢复默认运行 |
| `types_compatible_p_known_gaps` | 修复括号声明符通路丢失 base cv：`parse_func_ptr_inner` 把 `spec_quals` 经 `apply_base_quals_on_leaf` 写到基类型叶子 QualType，并同步 `locals/globals` 登记；形状 17/31 现与 gcc 一致 |
| `register_home_and_cleanup_survive_every_declaration_path` | 修复三处：① `compute_callee_plan`/`plan_auto_homes`/`func_canary_needed` 改用 `collect_frame_var_decls`，收全语句表达式内的 `register asm` 声明（避免 E1137）；② `StmtExpr` 的 sret 静态扫描补 8B cleanup 护送槽（避免 E1128）；③ 不可观察的带初值绑定保留可保存 callee-saved 家（rbx/r12/r14/r15），仍降级 caller-saved/保留号以满足 asmgoto-5 满图；测试断言同步接受直接 RMW `addq $1,%rbx` 并检查 r12 读写/cleanup |

最终回归：
- `cargo test --release --test integration`：**1942 passed / 0 failed / 0 ignored**；
- `cargo test --release --lib ssa::`：239 passed / 0 ignored；
- `cargo test --release --test disasm_snapshot`：1 passed；
- `make opt-eq`：`OPT-DIFF: 0 COMPILE-FAIL: 0 COMPILE-ONLY: 97 SOURCE-REJECT: 6`，exit 0；
- `scripts/fixtures/check.sh`：全过；
- 验证哈希保持 `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。


### 5.26 2026-12-17 修复 SQLite 测试套件回归

当前工作树相对 2026-12-16 报告基线跑 SQLite quick 测试出现 16 个失败文件（`where7/mmap*/json*/vtab1/rowvalue2/sortfault` 等）。根因定位：

- `src/codegen/x86_64/emit/expr/utils.rs::store_scalar_home_disp` 在
  `dst == EVAL_BASE` 时误把「赋值结果没人要」当成无条件事实，走
  `mov src_home, [base_home+disp]` 直接存后 `return`，既不写 `%rax` 也跳过
  左值宽度归约；嵌套赋值 `pTail = pTail->pRight = pA` 的内层赋值同样以
  `EVAL_BASE` 调用，外层写回却需要内层结果 ⇒ 用条件比较残值覆盖 `pTail`
  （SQLite `sqlite3RowSetTest` 的 `pTail = pTail->pRight = pA` 编成
  `mov [rbx+8],r14; mov rbx,rax`，rax 是 `pA->v`，触发 SIGSEGV/错误结果）。
- 修复：移除该「按 dst==EVAL_BASE 直接存源家」的早返捷径并统一按
  `gen_expr → convert_assign_rhs_in_reg → mov_rm_mem → deliver_scalar_assign_value`
  发射，保证嵌套赋值也把结果交付到 `%rax/dst`。
- 复测：
  - `check_sqlite_suite.sh` 构建的当前 dcc `testfixture -O2` 按 per-file 模式跑
    quick 全量 1432 文件夹：**600731 tests / 0 errors / 7 skipped**（与 gcc 基线
    计数一致），先前失败的 16 个文件全部通过；
  - `speedtest1 --verify` 哈希保持
    `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
  - `make opt-eq`：**0 OPT-DIFF / 0 COMPILE-FAIL**；`cargo test --release --test
    integration`：1942 passed / 0 failed / 0 ignored；`ssa::` 239 passed；
    `disasm_snapshot` 1 passed；`check.sh` 全过。
