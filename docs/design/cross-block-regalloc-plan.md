# 跨块寄存器分配器（方案 v2）

> 状态：v2（2026-12-01）；**已结案（2026-12-03）**——交付终点是 M1，R3/R4/R5/R6 归档，
> 依据见 §11.8，归档后仍跟踪的债务见 §12。**v1 的核心前提被源码否定**，v2 重写了动机、收益来源与阶段划分：
> ① `DCC_EXT_POOL=r8,r9` 的 "OPT-DIFF 177" 注释已被作者标注作废（177 是 REX.B 编码缺陷，
> 修复后延伸池默认开启、364 语料四档全绿）；② 跨 call 的延伸池家**已有** persist/restore
> 窗口。详见 §1.4。
> 需求来源：`docs/reports/dcc-kernel-build-verify-report.md` §8.23.7 把 "a cross-block register
> allocator" 列为遗留工作。姊妹文档：`docs/design/alloc-arena-interning-plan.md`（v2）。

---

## 0. 摘要

今天的分配器是**"每基名一个家，全函数一个区间"**：池是 4 个 callee-saved
（`rbx/r12/r14/r15`）+ 延伸池 `r8/r9`。干涉分析已经是 CFG 级的，但**分配粒度不是**。

v2 的三条结论：

1. **真正的瓶颈不是 caller-saved 用不了，而是"池满之后没有别的出路"**
   （`poolfull_no_call`：连不跨 call 的变量都拿不到号）。v1 用 OPT-DIFF 177 论证
   "r8/r9 不能跨 call"，这个论证不成立——延伸池家在 call 前后有
   persist/restore（`abi/call.rs:16-36,54-117`），跨 call 是支持的。
2. **最窄的有效起点是 M1**：把 `spans_call` 从"基名区间内是否含 call"改成
   **"最后一次使用点是否在 call 之后"的点位判定**（1.5 人日、零命名改动、不碰 `Splits`），
   先跑 `poolfull_no_call` 量化。收益不够就**不启动 R3/R4**（合计 14 人日）。
3. **段分裂（R3）不是"接上现成管道"那么简单**：`Splits.by_ssa` 是 SSA名→名 的 1:1 映射，
   重建点只传 `SsaVar` 不传 `(block,pos)`；段名进入 AST 后会被 liveness 按**基名**查表
   （返回空集 → `ranges_disjoint` 空真 → 静默错码）；结构化/非结构化两条重建路径行为不同，
   非结构化通道**根本不重建**。这些都必须先解决。

---

## 1. 现状

### 1.1 分配流程

```
ssa/regalloc.rs::analyze
  ├─ 候选：按**基名**聚合 spans {first,last,defs,uses}（不是按 SSA 值）
  ├─ 排序：cands.sort_by(accesses desc, first asc, name)      ← 无循环权重
  ├─ 干涉：liveness::Interference（CFG 级，含 phi 边，liveness.rs:34-35）
  │        ranges_disjoint(a,b) 逐对判（HashMap<String, BTreeSet<String>>，liveness.rs:65）
  ├─ 选号：POOL(4, callee-saved, regalloc.rs:73) + AUTO_EXT_POOL(r8,r9, :120)
  ├─ 溢出：Location::Spill(off) 静态 8 B 槽（to_loc_map :937-947；稠密编号 :968-996；
  │        validate_spill_slots :1073）
  └─ 输出：RegPlan { homes, spill_off, splits, rejected, stats }
```

### 1.2 池、配额与 call 窗口

| 事实 | 位置 | 说明 |
|---|---|---|
| `POOL` 只有 callee-saved | `regalloc.rs:73` | 注释：调试时能 `print v` 看到活临时量 |
| `AUTO_EXT_POOL = [r8, r9]` | `:120` | `DCC_EXT_POOL` 可逐号裁剪；**默认开启** |
| **177 注释已作废** | `:107-119` | 作者原话：177 是 REX.B 编码缺陷（`movb`/`setcc` 未映射 `%r8b/%r9b`），修复后 364 语料四档全绿，"不要把它当成 r8/r9 不安全" |
| 延伸池跨 call 有 save/restore | `abi/call.rs:16-36`（声明）、`:54-117`（实现） | 所以"caller-saved 不能跨 call"是错的 |
| `r10/r11` 已被逐号否决 | `regalloc.rs:784-797` | r10 = 静态链/对齐 scratch；r11 = trampoline/间接 call 目的/聚合传参暂存（`call.rs:273,536-575,854`） |
| 池满统计与判定 | `:264-269`（`pool_full_rejects` / `poolfull_no_call`；文档早先写作 `poolexh_*`，代码里已无此名）、`:1031-1036` | **这是真实的收益来源** |
| scratch 让位在分配期 | `:850-859,869-871`（闭包）、`regbank.rs:59-68` | v1 提的"新增静态配额"是重复建设 |

### 1.3 与后端衔接的五个事实（v1 说错了三个）

1. **`homes` 里的家是"全函数 pinned"**：`emit/functions.rs:787-807`、`func_setup.rs:1190-1210`、
   `regbank.rs:79-84,331-337` 在函数级固定寄存器绑定。**每多一个"段号"，就少一个 scratch
   候选**——这是段方案最硬的成本，v1 完全没提。
2. **`plan_auto_homes` 默认关闭**（`DCC_AUTO_HOME` 默认 0，`emit/functions.rs:358,367-374`），
   且只认硬编码 `[3,12,14,15]`，作者自述"零和，默认不改变发射结果"。
   **v1 的"让它认延伸池"是错方向**——它本来就不该开。
3. **`home_overrides` 是名字键，不是程序点键**（`codegen/x86_64/codegen.rs:319`），
   只为 call 窗口存在（`persist_sysv_call`/`restore` 前后切换）。
4. **非结构化通道根本不重建**：`structure.rs:4-6`、`ssa/mod.rs:23-24`、`opt.rs:1093-1117`、
   `regalloc.rs:932-934`——该通道只算家、函数体原封不动，`Location` 是"提示"。
   v1 的"要么支持 Spill 段"是伪选项：那个通道没有重建面。
5. **spill 槽是 base → 单槽、8 B、稠密编号**，且 `bindable_ty`（`:1168-1200`）把
   struct/union/数组/浮点/char16/`_Bool`/`Atomic` 全部拒掉。所以"段分裂"的适用面
   只有**标量整型/指针**。

6. **家是写进 AST 字段的，不是只回填一张表**：`VarDecl.home` / `Param.home`
   （`ast.rs:77,273`，类型 `Option<Location>`）是唯一交付通道；`apply_bindings`
   （`regalloc.rs:1627,1654`）是唯一写入点，由 `deliver`（`:383-392`，注释原文
   "交付阶段（重建之后）"）在**重建之后**调用。后端到处直接读它
   （`codegen.rs:2353`、`func_setup.rs:104,153,173,1412,1607`）。
   **两个直接后果**：① 一个 `VarDecl` 只能有一个家，段必须靠"新增局部声明"承载；
   ② 段名必须出现在 `plan.homes` 里，否则 `apply_bindings` 不认它，段声明
   `home=None` 会被当普通帧变量处理。

### 1.4 v1 的四处错误（本次修订记录）

| # | v1 的说法 | 源码事实 | v2 的改法 |
|---|---|---|---|
| 1 | `DCC_EXT_POOL=r8,r9` ⇒ OPT-DIFF 177，证明 caller-saved 不能跨 call | 177 是 REX.B 编码缺陷，注释已作废（`:107-119`）；延伸池默认开、364 语料全绿；跨 call 有 save/restore（`abi/call.rs:54-117`） | 删除 G3；收益来源改为 `poolfull_no_call` |
| 2 | `Splits`/`ast_name` 已全链路接线，只差触发条件 | `Splits.by_ssa` 是 SSA名→名 1:1（`location.rs:315-330`）；`split_loc` **不存在**，发射期查 `home_for`；重建点只传 `SsaVar`（`rebuild.rs:449,486,1930,2322`），无 `(block,pos)` | R3 前置：扩键 + `ast_name(v, point)` |
| 3 | 分配期新增"静态配额（\|POOL\|+\|EXT\|−1）" | 让位已在分配期（`:850-871`、`regbank.rs:59-68`），口径不是该公式 | 删该规则，引用现有机制；改提"段号数 ≤ 池号数" |
| 4 | `-O0` 语义等价可作为不变量 | `-O0` 不跑 regalloc（`opt.rs:254-257`） | 删除；改为"五档等价" |
| 5 | 与后端的衔接只提了 `homes` 表与 `home_overrides` | 真正通道是 `VarDecl.home`/`Param.home`（`ast.rs:77,273`）：`apply_bindings`（`regalloc.rs:1627,1654`）写、`deliver`（`:383-392`）在重建后调，后端直接读 `v.home` | §1.3 新增第 6 条；R3 加前置 i |

---

## 2. 到底缺什么（修订后）

| 缺口 | 是否成立 | 说明 |
|---|---|---|
| **G1 粒度**：基名一个家、全函数一个区间 | ✅ | `spans{first,last}` 按基名聚合 |
| **G2 无 reload**：spill 变量每次访问都是内存 | ✅ 但范围受限 | `bindable_ty` 只允许标量（§1.3 第 5 条） |
| **G3 caller-saved 不可表达** | ❌ **撤销** | 见 §1.4 第 1 条 |
| **G4 干涉表按名字** | ✅ | `HashMap<String, BTreeSet<String>>`，O(N²) 字符串比较 |
| **G5 无循环权重** | ✅ | 排序只看 `accesses` |
| **G6 池满后的 fallback 只有二选一** | ✅ **新增，且是主因** | 要么静态 spill（无 reload），要么不入家（交后端 scratch）；`poolfull_no_call` 记录的就是"连不跨 call 的变量都拿不到号" |

**收益必须先量化再动手**：R0 的读数（`poolfull_no_call` 次数、每函数候选/入家/被拒、
spill 槽数）决定后面做什么。

---

## 3. 目标与非目标

**目标**

- M1：让"不跨 call 的变量"能拿到号（点位化判定），零命名改动。
- R3（条件）：一个基名可有多个段、多个家；段内跨 call ⇒ callee-saved 或 Spill。
- R4（条件）：池满时，热点块内的 Spill 段可升级为寄存器段（reload/write-back）。
- 不新增后端指令、不改"名字 → 一个家"的查询模型。

**非目标**

- 不做图着色；不做寄存器压力的全局最优。
- **不为非结构化通道做段分裂**（该通道无重建面，§1.3 第 4 条）。
- 不改 calling convention、不动 `abi/`。
- 不扩池到 `r10/r11`（已被逐号否决，§1.2）。

**不变量**

1. `homes` 里每个名字一个 `Location`；段通过**不同名字**表达。
2. 复制语句只出现在**必经点**（phi 的 dst 边、单前驱块首），且必须插在 `Stmt::Label` 之后。
3. 任何一段的读写必须落在同一家上，除非边界处有显式复制。
4. 段号数 ≤ 池可用号数（每多一个段号就少一个 scratch 候选，§1.3 第 1 条）。
5. **不变量 1–4 在结构化通道成立即可**；非结构化通道保持今天的行为（不分裂）。

---

## 4. 设计

### 4.1 线性化：RPO + 循环深度

```rust
pub struct LinearOrder {
    pub block_rank: FastHashMap<BlockId, u32>,    // cfg::reverse_postorder
    pub depth: FastHashMap<BlockId, u16>,         // 回边 + 循环体
    pub point: FastHashMap<(BlockId, u32), u32>,  // (块, 指令序号) → 全局点号
}
```

线性化用 RPO（前进边顺序），不按内存顺序：循环体在 RPO 上是连续片，分裂点才有意义。
深度只用于**权重** `weight(seg) = Σ (defs+uses 的点) 2^depth`，不用于正确性。

### 4.2 段：分配单位与键

```rust
pub struct Segment {
    pub base: Sym,           // 原基名
    pub version: u32,        // SSA 版本
    pub seg: u16,            // 同版本的段序号（0 起）
    pub start: u32, pub end: u32,
    pub cross_call: bool,    // 点位化判定（见 M1）
    pub depth: u16,
    pub uses: u32, pub defs: u32,
    pub home: Location,
}
```

**硬约束：段在分配器内部一律用 `(base, version, seg)` 三元键，绝不把段名写回 AST 后再用
liveness 查询。** 原因：`versions_of_base` / `spans_call` / `base_spans` 全部按**基名**查表
（`liveness.rs:65-67,364-372`；`regalloc.rs:1084-1087,1859-1879`），一个不在表里的名字会拿到
**空集**，而 `ranges_disjoint(∅, x) == true`（空真）——这会让"两个段同时活"被判成不冲突，
是**静默错码**的第一来源。段名只在 AST 落地时生成，且带断言：查询未知名即
`debug_assert!(false)`。

### 4.3 干涉：位集 + 段级

- 复用 `liveness` 的不动点结果（`liveness.rs:34-35` 的 `Interference`），把"名字集合"
  换成"段索引集合"，按块存 live 窗口。
- 冲突额外加一条：**call 之后仍活跃的段，与所有 caller-saved 号冲突**——这条替代今天
  `spans_call` 的基名级布尔。
- 规模保护：超过 4096 段回退稀疏集合，不改正确性。

### 4.4 分裂点：只有 phi 的 dst 边与单前驱块首

**关键修正**：v1 写"`emit_phi_copies` 已发 `dst = src`，所以 phi 边天然是分裂点"——
只对 **dst** 成立。phi 的 **src** 侧没有任何保证：`emit_phi_copies` 逐条按 incoming 顺序发
`dst = src`（`rebuild.rs:1918-1936`），**没有暂存**，src 还可能被 `subst` 成表达式。
所以：

| 分裂点 | 是否必经 | 复制如何插入 | 前置条件 |
|---|---|---|---|
| **phi 的 dst 边** | ✅ dst 在块首唯一定义 | 复用现有 `dst = src`；把 `dst` 换成段名 | 目标∩来源非空时必须加暂存（v1 说"已有暂存"是错的） |
| **单前驱块首** | ✅ | 插 `seg_new = seg_old` | 必须插在 `Stmt::Label` **之后**（flat 模式 Label 是块首第一条，`rebuild.rs:1903-1907`） |
| 多前驱块首 | ❌ | 需 critical edge splitting | 不做（§10） |
| 块中间 | ❌ | 破坏求值顺序 | 不做 |
| **函数入口 `entry`** | ❌ **例外** | — | 自递归尾调用会被改写成"参数赋值 + `Jump entry`"（`passes.rs:936-938`）⇒ entry 多出回边且无 phi，**不再是单前驱**；含 TCO 的函数禁分裂 entry |

**`R3` 的本质不是"在段边界插复制"，而是"按 SSA 值发家"**：一个基名的不同版本本来就各有
局部名（`ast_name(v)`），只要让"同名不同版本可以进不同家"成立，phi 处的 `dst = src`
就是天然的搬运点。这一点必须在实现时讲清，否则会去造一套并不需要的"边界复制"机制。

### 4.5 分配：线性扫描 + 段号配额

```
1. 按 start 排序段，active 列表按 end 升序
2. 每点 t：过期段归还号；对 def 段：
   - cross_call ⇒ 只取 callee-saved ∪ {Spill}
   - 否则       ⇒ 优先 r8/r9，其次 callee-saved，再 Spill
   - free 为空 ⇒ 逐出代价最小的 active 段；本段落 Spill 并登记"可块内升级"
3. 段号数约束：Σ(段号) ≤ |POOL|+|EXT| —— 每多一个 pinned 家，scratch 候选少一个
   （§1.3 第 1 条）。超限时优先把"低权重短段"降为 Spill，而不是继续增号。
```

**`stage_free_after` 不需要重写**：让位已在分配期（`regalloc.rs:850-859,869-871` 的闭包与
`regbank.rs:59-68`），且 `available_for_stage` 按操作数类型与重数计算候选数。v1 的
"静态配额 `|POOL|+|EXT|−1`"是重复建设且公式错，已删。

### 4.6 Spill 段与块级 reload（R4，条件）

前提（v1 未写）：**今天的 spill 槽是 `base → 单槽`**（`to_loc_map:937-947` 对同 base 的
所有版本写同一个 `Spill(slot)`），稠密编号 `max(slot)+1`（`:968-996`）、8 B 定长、
`validate_spill_slots`（`:1073`）校验越界与使用；`bindable_ty`（`:1168-1200`）只放行
标量整型/指针。所以 R4 必须：

1. **槽按段分配**（`(base,version,seg)` → slot），否则两个 spill 段互相覆盖；
2. 只对 `bindable_ty` 放行的类型做；
3. 块内访问 ≥2、块内无 call、且该块有可用号（或可逐出低权重段）时，
   块首 reload、块尾 write-back；
4. 每函数设上限，避免代码膨胀。

代价模型：`启用 iff (1 load + 1 store) < 块内访问次数`。

### 4.7 与后端衔接

| 衔接点 | 改动 |
|---|---|
| `RegPlan.homes` | 段名是普通标识符，后端一视同仁；但每个段名都是一条 **pinned** 绑定（§1.3 第 1 条） |
| `callee_plan` | 不变（按 homes 位图，段复用同号不增加保存） |
| `plan_auto_homes` | **不动**（默认关闭且零和，§1.3 第 2 条）；v1 的"让它认延伸池"删除 |
| DWARF | 段名是新增局部声明 ⇒ 额外 `DW_TAG_variable`；loclist 目前只有 call 窗口一个生产者（`abi/call.rs:68-73`、`func_setup.rs:4044-4048`）⇒ **段名标 synthetic，不入 DWARF**，否则调试体验回归 |
| 重建两态 | 结构化 `rebuild_bb` 按路径**重复展开**（`rebuild.rs:938-943,1743-1750`）⇒ 块首复制会被复制 N 份，尺寸代价 ×N；flat 模式每块一次、Label 在块首 |

### 4.8 接口

```rust
pub struct RegPlan {
    pub homes: FastHashMap<Sym, Location>,
    pub spill_off: FastHashMap<Sym, u32>,
    pub segs: Vec<Segment>,                       // 新增
    pub entry_copies: Vec<EntryCopy>,             // 新增
    pub rejected: Vec<(Sym, &'static str)>,
    pub stats: SegStats,
}
pub struct EntryCopy { pub block: BlockId, pub dst: Sym, pub src: Sym }

fn allocate_segments(f: &Function, live: &LiveSets, ord: &LinearOrder) -> Vec<Segment>;
fn split_at_safe_points(f: &Function, segs: &mut Vec<Segment>) -> Vec<EntryCopy>;
fn spill_reload_plan(f: &Function, segs: &mut Vec<Segment>) -> Vec<EntryCopy>;
```

`Splits`（`location.rs:316`）**必须扩键**：今天 `by_ssa` 是 `SsaVar → Sym` 的 1:1
（`:315-330`），`ast_name(v)` 只吃版本；重建期 4 个传参点（`rebuild.rs:449,486,1930,2322`）
都只有 `SsaVar`。所以：

- `by_ssa: HashMap<SsaVar, Vec<Sym>>` + `ast_name(v, point) -> Sym`，
  `point` 由重建器在展开时提供（结构化展开时每份 copy 用同一映射）；
- `new_locals()`（`:333`）产出"段声明 + 入口复制"，入口复制插位见 §4.4。

---

## 5. 阶段

**开关**：已存在 `DCC_REGALLOC_DUMP`、`DCC_REGALLOC_ONLY`、`DCC_EXT_POOL`、`DCC_AUTO_HOME`、
`DCC_SPILL_COLOR`、`DCC_FACTS_STRICT`。本方案新增只有 `DCC_REGALLOC_STATS`；
**不新增 `DCC_REGALLOC_CHECK`**（复用 `validate_spill_slots`@`regalloc.rs:1073` 与
`DCC_FACTS_STRICT`）。

### R0 度量（0.5 人日）—— **已落地**（`DCC_REGALLOC_STATS=1`，见 §11）

`DCC_REGALLOC_STATS=1` 输出：每函数候选数 / 入家数（`callee`+`ext`）/ `poolfull` /
`poolfull_no_call` / `poolfull_needssave` / spill 带槽数 / frame 字节 / 被拒原因直方图。
（早期草稿里的 `poolexh_*` 在代码里没有对应字段，现名是 `pool_full_rejects`；落地口径见 §11.1。）
**这是决定后面做不做的唯一依据。**

### R1 干涉位集化（2 人日，产物不变）—— **已存在**（`liveness::Interference` 已是密集 id + 位集，无待办）

`Interference` 的 `HashMap<String,BTreeSet<String>>` → 按 SSA 值编号的 `Vec<BitSet>`，
名字侧 `Vec<Sym>`。`ranges_disjoint` 的逐对字符串比较变位测试。
判据：四档产物字节一致；`DCC_REGALLOC_DUMP` 内容一致；编译时间 ≥2%。

### M1 = R2 `spans_call` 点位化（1.5 人日，**首选交付**）—— **已落地**，决策门判「停止」，见 §11

**做法**：今天 `spans_call` 判的是"基名区间 `[first,last]` 内是否含 Call"
（`liveness.rs:408`）。改成点位判定：

```
cross_call(base) = ∃ use 点 u，使 last_call_before(u) > last_def_before(u)
```

即"存在一次使用，它依赖的是某次 call 之前定义的值"。这是充分必要的跨 call 条件，
比区间判定严格更精确（只会把"跨 call"改判为"不跨"）。判定用 `Interference` 已收集的
call 点序列，O(uses·log calls)。

**为什么这是首选**：

- 零命名改动，不碰 `Splits`/重建/后端，产物变化**只可能**是"更多基名进 r8/r9"；
- 直接对应 `poolfull_no_call` 这个真实统计项（`regalloc.rs:264-269,1031-1036`）；
- 1.5 人日，且能立刻回答"段方案值不值得做"。

**诚实说明收益上限**：跨 call 的 caller-saved 家本来就有 persist/restore（`abi/call.rs`），
所以 M1 的收益不是"避免错误"，而是**少一次 save/restore、少一个 spill**。
每次 call 省 1–2 条 `push/pop`，量级有限——**必须由 R0 读数决定是否继续**。

### R3 段分裂（8 人日，**条件启动**）—— 决策门未过 ⇒ **未启动**

前置条件（v1 全部漏了，缺一即错码或膨胀）：

| # | 前置 | 依据 |
|---|---|---|
| a | `Splits` 扩键为 `(SsaVar, point)`，重建期 4 处传参点补 `point` | `location.rs:315-330`；`rebuild.rs:449,486,1930,2322` |
| b | 段名不进 liveness 查询；未知名 `debug_assert` | §4.2（空集空真） |
| c | φ 复制加暂存：目标∩来源非空时先存临时 | `rebuild.rs:1918-1936` 无暂存 |
| d | 入口复制插在 `Stmt::Label` 之后 | `rebuild.rs:1903-1907` |
| e | 含 TCO 的函数排除 entry 分裂 | `passes.rs:936-938` |
| f | 只在结构化通道启用（非结构化通道无重建面） | `structure.rs:4-6`、`opt.rs:1093-1117` |
| g | 段号总数 ≤ 池号总数 | §1.3 第 1 条（pinned） |
| h | 段名标 synthetic，不入 DWARF | `abi/call.rs:68-73` |
| i | **段名必须进 `plan.homes`**（`apply_bindings` 只按 homes 与 `local_splits` 写 `home`），否则段声明 `home=None` 会被当普通帧变量 | `ast.rs:77,273`、`regalloc.rs:1627,1654`、`deliver:383-392` |

判据：四档逐字节一致（分裂不改语义，字节变了说明插位错）；`spill` **带槽数**下降、
frame 字节不增；结构化展开的尺寸膨胀 ≤1%（因 `rebuild_bb` 重复展开，§4.4）。

### R4 块级 reload（6 人日，条件启动，依赖 R3）—— 决策门未过 ⇒ **未启动**

前置：**spill 槽按段分配**（今天是 `base → 单槽`）、只对 `bindable_ty` 放行的标量、
块内访问 ≥2 且块内无 call、每函数上限。
判据：`fs/open.i -O2` 时间 ≥2%；代码尺寸 ≤1%；四档等价。

### R5 代价模型（3 人日）

逐出代价 = `uses+defs` 加权 + 深度 + 段长，替换"按 accesses 排序"。

### R6 其他后端（各 8 人日，按需）

分配器架构中立（只产 `Location`），但 aarch64/arm/riscv64/mips/x86_16 的 physreg 家
要各自接入 `homes`/`callee_plan`，且各有自己的隐式寄存器约束。

---

## 6. 判据

| 维度 | 命令 | 阈值 |
|---|---|---|
| 等价性（硬） | `scripts/checks/opt_equivalence.sh`（O0/O1/O2/Os 逐字节） | 0 差异（R3/R4 也要求） |
| torture | GCC torture 60 个单元（`scripts/upstream/torture_ratio.sh`，基线 `scripts/baselines/torture60.txt`；语料在 `tests/gcc-torture/`） | 全绿，比率不低于基线 |
| REX 卫生 | `scripts/checks/rex_hygiene.sh` | 0 违规（177 类缺陷的回归门） |
| 分配自检 | `validate_spill_slots` + `DCC_FACTS_STRICT` | 0 越界；新增段断言只在 `debug_assert` |
| 自举 | `dcc1` vs `dcc2` | 字节差 0 |
| 时间 | `scripts/kernel/perf_baseline.sh --check` | 目标 ≤×0.98，硬线 ×1.00 |
| 规模 | `scripts/kernel/frame_baseline.sh`、`frame_hist.sh` | p95 与总和只降不升 |
| 统计 | `DCC_REGALLOC_STATS=1`（新增） | `poolfull_no_call`、spill 带槽数、段数可对比 |
| 段不交叠 | 段级 `debug_assert`（仅在 `DCC_FACTS_STRICT` 下开启） | 同号任意点不双活 |
| 段家落地 | `DCC_REGALLOC_STATS=1` 统计"`home=None` 的段声明数" | 必须 0（否则 R3 前置 i 失效） |

**两条必须新增的读数**：`spill_slots_in_band`（不是"带槽数下降"这种模糊口径）与
`reload_eliminated`（R4 消掉的 load/store 条数）。前者已由 `[regalloc-frame]` 的
`spill_slots` 提供（帧上真实付出的槽数，见 §11.1）；后者随 R4 才产出。

---

## 7. 失败形态清单

| 失败形态 | 机制 | 防线 |
|---|---|---|
| **段名进 liveness 查表 → 空集空真** | 未知名返回 ∅，`ranges_disjoint(∅,x)==true` | §4.2 硬约束 + 未知名 `debug_assert` |
| **φ 目标∩来源非空无暂存** | `x,y = y,x` 逐条覆盖 | R3 前置 c |
| **entry 有 TCO 回边** | entry 不再单前驱，入口复制丢失 | R3 前置 e |
| **结构化路径展开 ×N** | `rebuild_bb` 按路径重复展开，块首复制复制 N 份 | 尺寸判据 + 只对"展开倍数 ≤2 的块"分裂 |
| **复制插在 Label 前** | 跳转绕过初始化 | R3 前置 d |
| **spill 槽 base→单槽** | 两个 spill 段互相覆盖 | R4 前置：槽按段分配 |
| **段号占满 scratch** | 每多 pinned 家少一个 scratch 候选 | R3 前置 g；超限优先降段而非增号 |
| 位操作 REX.B 漏映射 | `movb`/`setcc` 未映射 `%r8b/%r9b` | 池仍不含 r10/r11；`rex_hygiene.sh` |
| 隐式寄存器指令 | `rep movsq`(rsi/rdi/rcx)、`rotate`(cl)、`r10` 静态链、`r11` trampoline | 池集合与这些寄存器不相交（§1.2） |
| 参数区家固定 | 参数在 ABI 指定的寄存器/栈位 | 参数区禁分裂（`abi/` 不动） |
| DWARF 多出变量 | 段名是新增局部声明 | 标 synthetic，不入 DWARF |
| 非结构化通道 | 无重建面，`Location` 只是提示 | 不在该通道启用段分裂 |
| **段声明 `home=None`** | 段名不在 `plan.homes` ⇒ `apply_bindings` 跳过 ⇒ 段声明落普通帧槽，段语义失效且帧变大 | R3 前置 i + 判据统计 `home=None` 段数 = 0 |
| 内联函数体分裂 | `__inlN$rv` 等合成名（`opt.rs:223-252,860-869`）在 `-O0` 也存在 | 合成名不分裂；补 `-O0` 内联用例 |

---

## 8. 工作量与决策门

| 阶段 | 人日 | 依赖 | 交付 |
|---|---|---|---|
| R0 | 0.5 | — | 统计可读（决策依据） |
| R1 | 2 | R0 | 产物不变 + 时间 ≥2% |
| **M1(R2)** | 1.5 | R1 | 点位化判定；`poolfull_no_call` 前后对比 |
| **决策门** | — | M1 | 若 `poolfull_no_call` 占比 <2% 或时间收益 <1% ⇒ **停止，不做 R3/R4** |
| R3 | 8 | 门通过 | 段分裂（9 项前置） |
| R4 | 6 | R3 | 块级 reload |
| R5 | 3 | R3 | 代价模型 |
| R6 | 8/后端 | R5 | 各后端 |

**总投入对比**：v1 承诺 19 人日到 R4；v2 是 **4 人日到 M1 + 决策门**，
门后 17 人日到 R4/R5。v1 低估了 R3（6→8，因扩键/两态/TCO/φ 暂存）与 R4（5→6，因槽按段）。

---

## 9. 与其他文档的关系

- `docs/design/alloc-arena-interning-plan.md` §4 P4：`Interference` 位集化与 `Sym` 化键两文档共用；
  本方案 §4.8 要求段名不用 `format!`，与该文 P2 第 6 条是同一规则。
- `docs/architecture/p12-physreg-spill-design.md`：spill 槽布局、`LocMap` 所有权、call 窗口边界由该文定义；
  本方案只改"槽按段分配"这一条，且需该文作者确认 `LocMap` 的持有者同步改。
- `docs/reference/performance.md`：R1–R4 的时间/规模读数回填。
- `docs/reports/dcc-kernel-build-verify-report.md`：`POOL` 只有 callee-saved、延伸池逐号定案、
  177 是 REX.B 缺陷 —— 均来自该报告与 `regalloc.rs:107-119` 的作者注释。

---

## 10. 已否决与不做（避免重复提案）

| 提案 | 结论 | 理由 |
|---|---|---|
| 扩池到 `r10/r11` | **已否决**（作者逐号论证） | r10 = 静态链/对齐 scratch；r11 = trampoline/间接 call 目的/聚合传参暂存（`regalloc.rs:784-797`、`call.rs:273,536-575,854`） |
| 让 `plan_auto_homes` 认延伸池 | **否决** | 该机制默认关闭且自述零和（`emit/functions.rs:358,367-374`）；方向错 |
| 非结构化通道也做段分裂 | **否决** | 该通道不重建函数体（`structure.rs:4-6`），没有落地位置 |
| critical edge splitting | **不做** | 需引入"边对象"，改 CFG 表示与重建器；phi 已覆盖合并点 |
| 图着色 | **不做** | 线性扫描 + 分裂对 C 的控制流足够；着色会放大 §7 的每一类风险 |
| caller-saved 跨 call 需要特殊处理 | **不成立** | 已有 persist/restore 窗口（`abi/call.rs:54-117`）；v1 据此立论是错的 |

---

## 11. 执行记录（2026-12-03）：R0 + M1 落地，决策门判「停止」

### 11.1 落地内容

| 阶段 | 落地物 | 位置 |
|---|---|---|
| R0 | `DCC_REGALLOC_STATS=1` 逐函数一行 `[regalloc-stats]`：`cands` / `bound`（`callee`+`ext`）/ `spill_names` / `spill_slots` / `poolfull` / `poolfull_nocall` / `poolfull_needssave` / `reuse_*` / `rejected={原因=次数,...}` | `ssa/regalloc.rs::plan_for`、`deliver` |
| R0 | 帧侧一行 `[regalloc-frame]`：`frame` / `var` / `spill_slots` / `temps` / `late` / `hdr`。**`spill_slots` 就是 §6 要的 `spill_slots_in_band`**（帧上真实付出的 spill 带槽数，不是分配器里的名字数）；与 `DCC_FRAME_DUMP` 共用同一次 `LayoutMap::resolve` | `emit/func_setup.rs::frame_dump` |
| R1 | 无需改动：`Interference` 已是「密集 id + 位集」（`liveness.rs:38-117`） | — |
| M1 | `spans_call` 改为点位化：存在某个使用点 `u`，使它读的版本的定义点 `d` 与 `u` 之间存在 call（`d < c < u`，严格两侧）；phi incoming 的读按**前驱出口**定位；`PreservedDecl` 的基名读保守报跨；回边/乱序保守报跨 | `ssa/liveness.rs::spans_call`、`cross_call_bases` |
| M1 | 发号顺序接入判据：不跨 call ⇒ 先延伸池、后 callee-saved；跨 call ⇒ 反之。号槽编号仍按 `auto_pool()` 的**规范下标**（顺序可变、下标不可变） | `ssa/regalloc.rs::plan_for` 的 `order` |

`reload_eliminated`（§6 要求的第二条读数）**本轮不产出**：它是 R4 的读数，R4 未启动。

### 11.2 读数（610 夹具语料，`-O2`，全部成功编译的函数）

| 读数 | 基线（改动前） | M1（改动后） |
|---|---|---|
| 函数数 / 帧数 | 1581 / 2066 | 1581 / 2066 |
| 候选数 | 1634 | 1634 |
| 入家数（callee / ext） | 961（900 / 61） | 961（588 / 373） |
| **`poolfull_no_call`** | 13（区间口径） | **15**（点位口径）≈ 候选的 **0.9%** |
| spill 名字数 / 帧上 spill 带槽 | 15 / 15 | 15 / 15 |
| 帧字节总和 | 178 928 B | 179 648 B（+720 B，+0.4%；42 个函数变，最大 +80 B） |
| 代码字节总和 | 5 381 016 B | 5 377 968 B（**−0.06%**） |
| 指令条数（`objdump -d`） | 283 738 | 283 273（**−465，−0.16%**） |
| callee-saved save / restore | 758 / 1154 | 459 / 802（**合计 −651**） |

**决策门（§8）：`poolfull_no_call` 占候选 0.9% < 2%，且运行时收益（以指令数 −0.16% 为上界）< 1% ⇒ 停止，不启动 R3/R4/R5。**

### 11.3 实现时对方案的四处修正（都有实测支撑）

1. **「不跨 call 就换延伸池」不自动是收益**。窗口是**按名字、在每个 call 上无条件执行**的（`abi/call.rs::persist_ext_homes` 不认识活区间），所以延伸池家的代价是 `2 × calls`，callee-saved 家只是函数级一次 save/restore。无代价门实测字节 **+0.07%**（每个 call 多一对存取）。落地形态：`calls ≤ 1` 才让位（`liveness::call_site_count` 上记了口径）。
2. **逐个候选问一次 `spans_call` 会让编译时间退化**：内核 6 TU 上 **+1.7%**（`net/core/dev.i` 最重）。改为整函数一次扫描的 `cross_call_bases`（同一套规则、批量形态）后回到 +0.4%（配对 A/B 的噪声内）。
3. **延伸池家无条件占一个 8B 保存槽**（`insert_home` 里按 `is_auto_ext_reg` 登记 `<名#save>`），所以换号必然带来少量帧增长（上表的 +720 B）。0-call 函数里那个槽是纯浪费，但 `ext_home_saves` 同时是内联 asm 的 clobber 守护来源（`asm/emit.rs`），删它要连带一条正确性通道 —— 风险高于 0.4% 收益，本轮不动。
4. **判据本身对度量的影响很小**：漏报只会少付一次存取（延伸池号恒有窗口保护），所以点位化只把 `poolfull_no_call` 从 13 改到 15 —— 结论不依赖这一点精度。

### 11.4 门禁

| 门 | 结果 |
|---|---|
| 四档等价（`scripts/checks/opt_equivalence.sh`，610 夹具） | 汇总与基线**逐字节一致**（5 条 OPT-DIFF / 103 条 COMPILE-FAIL 均为存量，两个二进制同一份） |
| 扩展语料四档等价（`asm`/`ssa`/`smoke`/`corpus` 共 130 夹具） | 与基线**逐字节一致** |
| `cargo test --no-fail-fast` | 全绿（6084 个用例：4075 lib + 2009 集成） |
| `cargo clippy --all-targets -- -D warnings` | 零告警 |
| `scripts/checks/rex_hygiene.sh` | 2 条违规，与基线**同一条**（`d795_tls_local_exec.c` 的多余 REX，存量） |
| 反汇编快照 | 8 个用例因「家从 callee-saved 换到 r8/r9」而重录；逐条 review 过：只有寄存器改名、序言 save/restore 消失与随之的槽位平移，无语义变化 |
| 编译时间（6 内核 TU，配对 A/B） | 1.004（噪声内）；批量扫描**前**是 1.017。注：`scripts/kernel/perf_baseline.sh --check` 本轮**不可用** —— 同机有并发重负载，连不经本次改动的 `-O0` 都报 ×1.23…×2.5，只能以配对 A/B 为准 |

### 11.5 结论

M1 的真实收益是「少 651 条 save/restore、代码小 0.06%」，代价是帧 +0.4% —— 与方案 §5 预告的「量级有限」一致。段分裂（R3，8 人日）要解决的问题（`poolfull_no_call`）在 364/610 语料上只值 0.9% 的候选，**不值得启动**；要再做，触发条件应当是「出现 `poolfull_no_call` 占比 ≥2% 的真实负载」（内核/解释器类 TU 的单函数读数先用 `DCC_REGALLOC_STATS=1` 排序）。**该触发条件已于 2026-12-03 在内核 6 TU 上补测并判否**：结构化通道的池满出现 0 次，R3/R4/R5 归档，见 §11.8。

### 11.6 补跑的门禁（同日续跑，回填 §6 欠的四行）

| 门 | 结果 |
|---|---|
| 规模／帧门 A/B（**本改动的判据**） | 6 个内核 `-O2` 对象（core/page_alloc/open/fair/memory/dev）、改动前后各编一遍、同一批 flags、抽帧口径复用 `lib/frame_extract.sh`：adjusted 总和 276 288 → 277 136 B（**+848 B，+0.31%**，2243 个函数，函数数不变），`p95` 304 → 304（+0），`max` 1048 → 1048。门限（总和 ≤+1%、p95 ≤+16 B）**PASS** |
| 规模／帧门 `frame_baseline.sh --check` | PASS（adjusted 总和 351 728 B vs 基线 352 128 B ×0.999，p95 304 vs 304）。**但树内对象是 12-02 14:16 的产物，早于本次改动**，所以这一条只说明基线自身没漂，不能当本改动的判据 —— 判据是上一行的 A/B |
| 自举 `scripts/build/bootstrap.sh` | 8 passed / 0 failed（`dcc0` 构建、14 组自检、byte + semantic 确定性、4 文件多编译一致性） |
| torture（`scripts/upstream/torture_test.sh all`） | compile 2012/2012、execute 1701/1701，**fail 0**；na 4（s390x/ia64/powerpc 无后端） |
| 内核 TU 确定性产物读数（6 个 `-O2` 对象，不依赖墙钟） | 字节 5 392 616 → 5 392 240（**−376，−0.007%**）；指令 649 544 → 649 782（**+238，+0.04%**）；callee-saved 存取 9 108 → 8 757（**−351，−3.9%**） |
| 分配自检 `DCC_FACTS_STRICT=1` | 610 夹具 × `-O2` 全扫一遍：`FACTS_STRICT` 与 panic 均 0 次 |
| 时间门 `perf_baseline.sh --check`（旧串行协议） | **无有效结论**：三次尝试（含一次机器近乎空闲的时段）都不通过，且失败集中在**改动管不到的地方** —— `-O0` 就 ×1.04…×1.13（`core.i`/`fair.i` 全档反而在门内），说明绝对时间口径在这台机器上不可复现。可用替代证据是 §11.4 的配对 A/B 编译时间 1.004 |
| 时间门 `perf_baseline.sh --check`（新并行协议 `PERF_JOBS=6`，2026-12-03 18:31，空载 load 0.07） | **17/18 PASS**，且 17 项全部比基线快（`×0.916…×0.992`）。唯一 FAIL 是 `fs/open.i -O1`：median ×1.029（3214 vs 3123 ms），但 **mean 只差 0.8%**（3194 vs 3168），该档 15 个样本 `sd` 327/375（10.5%/11.7%）、范围 2516–3735 ms —— 92 ms 的差落在分布宽度内；同 TU 的 `-O0` ×0.967、`-O2` ×0.980，其余 5 个 TU 全部更快，M1 的实测量级 ≤0.2%，方向矛盾 ⇒ **判为口径噪声，非退化** |

**这道门的分辨率（2026-12-03 复跑的直接产物）**：凡 median <5 s 的档（`fs/open.i` 三档、
`page_alloc.i -O0/-O1`）样本 `sd` 都在 10% 上下，15 个样本的 median 天然可漂 3%，而门槛是
2%。所以**不要靠重录基线消掉单档 FAIL**（那是在追噪声，下次换一档出格）；要把它当硬门，
需先按档内 `sd` 自适应门槛（如 `max(1.02, 1 + 2·sd/median)`）或提高小时长档的 `R`。

内核对象上的「指令数 +0.04%」与语料上的「−0.16%」方向相反，原因是：`call_sites ≤ 1` 的函数里延伸池家的存取是**每次 call 一对**（2 条），与 callee-saved 的函数级 1 save + 1 restore（2 条）基本打平；而 r8/r9 被家占住后，发射侧的嵌套右操作数暂存会更多走 `borrow-rcx`（push/pop 一对）退路。净效果在两种语料上都落在 ±0.2% 内，与「收益量级有限」的判断一致。

**仍未闭合**：`reload_eliminated`（R4 的读数）、段数/`home=None` 段数/段级不交叠断言（R3 的读数）——
两者随 R3/R4 启动才会有，而 R3/R4 未过决策门（§11.2）。时间门已在 2026-12-03 用新并行协议
复跑并定性（§11.6 末两行）：17/18 PASS，唯一 FAIL 落在 `sd` 12% 的小档上，属口径噪声，
不是本次改动的退化；**这道门的结论已闭合，剩下的只是判据精度问题，不再是「未验证」**。

### 11.7 技术债的量化与阻塞点（§11.3 第 1、2 条的续查）

两处债都是「延伸池家的保存槽／存取窗口可以更省」，但**量化之后仍然不能顺手做**，理由不是工作量而是判据不可得：

**量化**（610 夹具 `-O2`，把 `DCC_REGALLOC_STATS` 的 `ext=` 与对象里该函数的 `call` 数对上）：
357 个函数至少有 1 个延伸池家（共 371 个家），其中 **284 个函数对象里一条 call 都没有**
（占 80%），它们的 `<名#save>` 槽纯属浪费 —— **284 × 8 B ≈ 2.3 KB**，足以把 §11.2 的
+720 B 帧增长翻成约 −1.5 KB。只有 53 个函数是「1 call、窗口真开」，其余 20 个函数
在对象里有 ≥2 条 call（最多 64 条）却有延伸池家 —— 这就是下一条偏差的实物证据。

**阻塞点**：要跳过这些槽，需要「本函数不会开窗口」这个事实，而它在两种口径里都拿不到：

- **IR 口径不可用**。`Call`/`Invoke` 之外，以下发射路径也会发 call，而 IR 里没有对应指令：`PreservedDecl` 的 `__attribute__((cleanup))` 调用、`VaArg`、TLS 初始化、栈保护失败路径。按 IR 判定「没有 call ⇒ 不用槽」会在这些函数上直接漏存，属于 miscompile，不是性能问题。
- **发射期口径太晚**。帧在序言就要定下来（`frame_plan` → `LayoutMap::resolve`），而「这段体里到底有没有发过 call」要等体发射完才知道；两阶段发射（体先缓冲、序言后定帧）能解决，但那是重排发射器，不属于「清债」。

因此结论维持不做的同时，记下两条已知偏差（第二条有上文 20 个函数为证）：
1. `call_site_count` 同样只数 `Call`/`Invoke`，所以它对上述四类 call 是**低估**；低估使「不跨 call」更容易成立、更多值进延伸池，而延伸池窗口是无条件兜住的，所以**不会错码**，最坏只是多付存取 —— 这与 §11.3 第 2 条是同一件事。
2. 若要继续压帧，正确的顺序是先让窗口「按点」精确（需要把上述四类 call 纳入 IR 或另设发射事实），再谈撤 `calls ≤ 1` 代价门；反过来做没有收益。

### 11.8 内核负载上的 R3 收益面（2026-12-03 补测）

§11.5 把 R3 的启动条件定为「真实负载上 `poolfull_no_call` ≥2%」，但那个指标此前只在 610 夹具上量过。
本轮把 6 个内核 TU 的 `.i` 直接喂给 dcc（`DCC_REGALLOC_STATS=1`，`-O2`，同一组 `CC_FLAG_ARR`），
逐函数收 `[regalloc-stats]`：

| TU | funcs | cands | bound | spilled | `poolfull_no_call` |
|---|---:|---:|---:|---:|---:|
| `fs/open.i` | 92 | 358 | 201 | 0 | 0 |
| `kernel/sched/core.i` | 472 | 2741 | 1037 | 0 | 0 |
| `kernel/sched/fair.i` | 205 | 1498 | 522 | 0 | 0 |
| `mm/memory.i` | 252 | 1511 | 481 | 0 | 0 |
| `mm/page_alloc.i` | 188 | 2100 | 537 | 0 | 0 |
| `net/core/dev.i` | 363 | 3273 | 974 | 0 | 0 |
| **合计** | **1572** | **11481** | **3752** | **0** | **0** |

被拒原因直方图（合计 15632）：`pool-full` **7729**、`type-not-bindable` 2372、
`not-a-user-local` 2314、`inline-asm-operand` 1492、`address-escaped` 699、
`no-ir-presence` 577、`not-defined-in-entry-block` 297、`static/tls/extern/...` 151、
`shadowed-with-different-type` 1。

**两个读数必须先对齐口径，否则会得出相反结论**：

1. `poolfull_no_call` 只统计 `plan.spilled`（`regalloc.rs:1128-1133`），而 `plan.spilled` 只在
   `shared_slots == true` 时被 push（`:1031`）。`shared_slots = !ctx.unstructured`（`:667`），
   所以**非结构化函数池满时不产 Spill 家，只落 `rejected(pool-full)`**（`:1050-1052`）。
   于是内核上 `spilled == 0` ⇒ `poolfull_no_call` **结构性为 0**，这个 0 不能单独当「没有可救候选」的证据。
2. 反过来，`pool-full` 7729 次能反推出通道：结构化函数池满**必然** push 进 `plan.spilled`
   （`:1031-1049`）。既然 1572 个函数的 `spilled` 全为 0，**这 7729 次池满全部发生在非结构化通道**，
   而 R3 明确不在该通道启用（§1.3 第 4 条、§10）。

**结论**：在内核 6 TU 上，R3 唯一的目标场景 —— 结构化函数里的池满 —— 出现次数为 **0**；
池满全部落在 R3 不打算碰的、没有重建面的通道里。R3/R4/R5 的启动依据不成立，**归档**，
不再以「`poolfull_no_call` 占比」为门（该指标在非结构化负载上恒为 0）；若将来要重新评估，
正确的读数是「结构化函数的 `pool-full` 次数」与「其中不跨 call 的个数」，需要新增一个
只统计 `rejected` 侧的诊断字段。

---

## 12. 结案（2026-12-03）

交付终点是 **M1**（`spans_call` 点位化 + 不跨 call 的值优先延伸池），已合并（`88dbfa66`），
门禁与读数的完整记录见 §11。R3/R4/R5/R6 不启动：

- R3/R4 的启动依据是「结构化通道出现池满」，在内核 6 TU / 1572 个函数上该次数为 **0**（§11.8）；
- R5 依赖 R3、R6 依赖 R5，一并归档。

**归档不等于没有剩余债务**。以下三笔不随本方案关闭，重新启动的前置条件已写明：

| # | 债务 | 出处 | 重新启动的前置条件 |
|---|---|---|---|
| 1 | 延伸池家无条件占 8 B 保存槽（610 夹具上 284/357 个含延伸池家的函数对象里没有任何 call，≈2.3 KB） | §11.7 | 先拿到「本函数会不会开 call 窗口」的发射事实：两阶段发射，或把 `cleanup`/`VaArg`/TLS 初始化/栈保护失败路径四类 call 纳入 IR |
| 2 | `call_site_count` 对上述四类 call 低估 | §11.7 | 同 #1。不会错码（延伸池窗口无条件兜住），最坏多付存取 |
| 3 | 时间门 2% 分辨率不足（`median <5 s` 的档 `sd` 10–12%） | `scripts/kernel/perf_baseline.sh` | 按档内 `sd` 自适应门槛，或提高小档的 `R` |

**若要重新评估 R3**：正确读数不是 `poolfull_no_call`（在非结构化负载上恒为 0），而是
「结构化函数的 `pool-full` 次数」及其中不跨 call 的个数——需先在 `plan_for` 里补一个只统计
`rejected` 侧的诊断字段（§11.8 末）。另外，跨协议比较一律不成立：`scripts/baselines/perf.json`
已按 `parallel_jobs=6 / shard=tu / codegen_threads=1` 重录，`--check` 会对此打印 WARN。

### 12.1 复测（2026-12-10）：不需要新字段，两个账本已经在 `DCC_REGALLOC_STATS` 里

上面那句「需先补一个只统计 `rejected` 侧的诊断字段」是**多余的**：结构化通道的池满候选
拿到的是 `Location::Spill(slot)`，它仍是家、**不进** `rejected`，所以
`spill_names` / `PoolStats::pool_full_rejects` 就是「结构化池满数」，
`poolfull_nocall` 就是其中不跨 call 的那部分；`rejected={pool-full=…}` 只统计
**非结构化**函数（`shared_slots == false`）。两个账本混读会把数放大一个量级。
`src/ssa/regalloc.rs` 的 `None` 臂已在原地写明这一点。

读数（`DCC_REGALLOC_STATS=1`，`-O2`，本轮 HEAD 二进制）：

| TU | 函数 | 候选 | 已绑家 | spill 名字 | spill 槽 | 结构化池满中不跨 call | `rejected={pool-full}`（非结构化） |
|---|---:|---:|---:|---:|---:|---:|---:|
| `fs/open.i` | 92 | 471 | 289 | 10 | 10 | 10 | 158 |
| `kernel/sched/fair.i` | 199 | 1540 | 545 | 11 | 8 | 9 | 834 |
| `mm/memory.i` | 243 | 1564 | 505 | 10 | 10 | 5 | 749 |
| `net/core/dev.i` | 340 | 3293 | 911 | 9 | 9 | 7 | 1787 |
| `sqlite3.c`（3.54.1 amalgamation） | 1540 | 7778 | 3989 | 332 | — | 119 | 2904 |

结论与 12-03 一致、并且现在有数：**内核 TU 上结构化池满只有 9–11 个名字/文件**，
R3（段分裂，14 人日）的收益面按 1572 个函数算不到 0.1% 动态指令；SQLite 是最强反例
（332 个名字、119 个不跨 call），但它是单一巨型 TU，仍不足以支撑 R3。**维持归档。**
真正让内核 TU 上 1540 个候选只剩 545 个家的不是池容量，而是准入判据：
`type-not-bindable` 313 + `not-a-user-local` 304（`fair.i`），这两族是「变量根本没进候选」，
与池大小无关。

顺带把「整段退回 frame slot」的普查也做了（`486cd49f` 那一类的聚类如果还在，会表现为
单个函数里成片 spill）：溢出名字的分布是长尾而不是聚类——`sqlite3.c` 156 个有溢出的
函数里 115 个只有 1–2 个名字（最多 13，`updateVirtualTable`），四个内核 TU 的全部溢出
函数都落在 1–2 个名字（`fair.i` 有一个 6）。即今天的帧流量是**弥散**的分配压力，
不是某个形状被整体降级；要继续降只能动值模型（32 位 `int` 形态）或分配策略，
不是分配器本身。

---

## 13. 已排除：「给非结构化函数也绑家」（2026-12-10 实测，无收益）

**动机**：`sqlite3.o -O2` 上 26% 的指令访问 `(%r13)` 帧槽（97 933 条 `mov X(%r13),%reg`，
gcc 只有 25 607 条栈槽读）。帧访问最密的函数里，`sqlite3VdbeExec`（3 052 次）与
`sqlite3_db_status64`（1 421 次）恰好走**非结构化通道**（`pool-full` 195 / 189），
即整函数不绑家。看上去「让它们也绑」就是那条最大的鱼。

**做法**：`src/ssa/regalloc.rs::plan_for` 加 `DCC_SHARED_SLOTS_ALL=1` 诊断旋钮，
把非结构化函数拉进号共用通道（默认关，产物零变化）。

**读数**（`sqlite3.c -O2`，同一二进制，交错 5 轮）：

| 指标 | 关闭 | 开启 | 变化 |
|---|---:|---:|---:|
| 静态指令 | 395 329 | 396 297 | **+0.25%** |
| `(%r13)` 访问 | 102 626 | 99 641 | −2.9% |
| 运行时中位数 | 8 572 ms | 8 727 ms | **+1.8%（更慢）** |
| `--verify` 哈希 | 同 gcc | 同 gcc | 正确 |

**结论与原因**：池只有 `POOL(4) + AUTO_EXT_POOL(2) = 6` 个号。`sqlite3VdbeExec` 有
195 个候选，绑 6 个、溢出 189 个；而溢出槽（`Location::Spill`，8 B band）的存取是
`mov off(%r13)`，与它原来的普通栈局部**同一成本**。于是「绑上的那 6 个」省下的帧访问，
正好被「溢出登记 + 号共用引入的搬移 + 序言保存 6 个 callee-saved」抵消。

**因此**：帧流量不是「谁没被绑」的问题，是「一个号只能装一个变量、且只有 6 个号」
的结构问题。要真正吃到这 26%，需要的是**基本块内的值级复用**（同一表达式里不重复
从栈读、把中间值留在寄存器里），而不是扩大「变量→家」的映射。R3 段分裂同样解不了
这一点，它优化的是「同一变量在不同区段的号复用」，前提仍是有号可用。

---

## 14. 已落地：块内「载入建立槽事实」（2026-12-10）

§13 指出的第一条值级复用已经做了：`blockopt` 以前只从**写槽**建立「槽 == 号」事实，
读槽从不登记，于是同一个槽连读两次时第二次仍然访存。新增规则位 `R_LOADSLOT`
（`1 << 13`，已进 `DCC_BLOCKOPT` 档 3 的默认位图）在 `observe` 里让一次
`mov [r13+disp],reg` 登记同一条事实；只收 4/8 位载入，volatile / 1、2 位 /
`MovExt` 载入都不建（理由写在规则位文档里）。失效走既有通道（写槽按重叠、
未知基址写整体清、写号 `kill_reg`、`call` 按护栏、标签/裸字节整体清），没有新增
任何别名假设。

读数（`sqlite3.c -O2`，带套件的 `-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_JSON1`）：

| 指标 | 关闭 `R_LOADSLOT` | 开启 | 变化 |
|---|---:|---:|---:|
| 静态指令 | 411 307 | 410 542 | −765（−0.19%） |
| `(%r13)` 载入 | 73 342 | 72 198 | −1 144（−1.6%） |
| 载入建立的事实数 | 0 | 51 920 | — |
| 载入事实命中数 | 11 776 | 12 945 | +1 169 |

运行时（`speedtest1 --verify --testset main,cte,orm,fp --memdb`，19 轮交错）中位数
8 805 → 8 636 ms（**−1.9%**，18/19 同向）；Lua `fib(35)`（7 轮交错）586 → 575 ms
（−1.9%，5/7 同向、1 持平），`luafull.lua` 输出逐字节相同。门禁见
`docs/reports/dcc-sqlite-build-verify-report.md` 的同日小节（`cargo test` / torture 14868 /
夹具 / 可复现全绿，`opt-eq` 与 `rex-hygiene` 维持原 5 + 2 条既有差异）。

**为什么不去做别名细化**：把「未知基址的写」改成「只清落在 `escaped_frames` 里的
槽事实」看上去能把这条规则放大，实测上界（临时关掉整表清理）只多省 **359** 条指令
（命中 12 945 → 13 856）。为 0.09% 静态收益引入一整套别名证明不划算，故不做；§13 里
「需要逃逸事实才能证明槽不可别名」这句的收益面同时被这个上界否掉了。

---

## 15. 复测（2026-12-11）：按通道的池满计数，与「热函数 2×」的动态归因

### 15.1 `chan=` / `poolfull_rej=`（`4e630404`）

§12.1 已经说明「结构化池满数 = `spill_names`、`rejected` 只记非结构化」，但读一行
`[regalloc-stats]` 仍要靠口径知识拆两个账本。`4e630404` 加了两个**只用于诊断**的
字段：`poolfull_rejected`（按 `rejected` 里 `pool-full` 计数，与通道无关）与
`unstructured`（本函数走的是哪条通道），输出为 `chan=structured|unstructured` 与
`poolfull_rej=`；旧 token `poolfull=` 的语义与位置不变（`opt_ssa_gate` 按前缀解析）。

读数（`DCC_REGALLOC_STATS=1`，`-O2`，`4e630404` 二进制）：

| TU | 函数 | 通道 | 候选 | 已绑家 | spill 名字 | `poolfull=` | `poolfull_rej=` |
|---|---:|---|---:|---:|---:|---:|---:|
| `sqlite3.c`（bench 宏） | 1451 | structured | 3888 | 3523 | 365 | 365 | 0 |
| 同上 | 154 | unstructured | 3819 | 609 | 0 | 0 | **3210** |
| `lvm.c` | 6 | structured | — | — | 0 | 0 | 0 |
| 同上 | 4 | unstructured | — | — | 0 | 0 | **57** |

`sqlite3VdbeExec` 196 条、`sqlite3_db_status64` 189、`pager_playback` 148；
`luaV_execute` 45。结论与 §12.1 一致（结构化侧每 TU 只有 10 个左右名字），R3/R4/R5
维持归档；这条改动只是把「哪个账本」从读法变成了字段。

### 15.2 `luaV_execute` 的 2× 差在哪（callgrind 指令级）

`fib(28)`（输出 317811，两产物相同），`--dump-instr=yes`，同一 HEAD 源码：

| | dcc | gcc -O2 | 比值 |
|---|---:|---:|---:|
| 全程序 Ir | 502.33 M | 251.07 M | 2.00× |
| `luaV_execute` Ir | 367.16 M（73.1%） | 187.18 M | 1.96× |

按操作数形态（`luaV_execute`，动态 Ir）：

| 类别 | dcc | 占比 | gcc | 差 |
|---|---:|---:|---:|---:|
| 帧槽读 `mov disp(base),reg`（base ∈ {r13,rsp,rbp}） | 46.28 M | 12.6% | 3.09 M | **+43.2 M** |
| 帧槽写 `mov reg,disp(...)` | 36.51 M | 9.9% | 3.09 M | **+33.4 M** |
| 号→号搬运 | 70.45 M | 19.2% | 33.94 M | +36.5 M |
| `add` | 36.51 M | 9.9% | 13.88 M | +22.6 M |

**帧流量一项就解释了 180 M 差距的 42.5%**：dcc 平均每次 `fib` 调用约 80 次帧
读写，gcc 约 6 次。这是 §13 已经量过的结构性缺口（4 个号 / 一变量一号），本轮
又排掉两个「看起来便宜」的修法：

1. **块内值缓存已经做了**（§14 的 `R_LOADSLOT`）。按「标签/`call` 即清」复算，
   剩余可省载入只有 5.14 M = `luaV_execute` 的 **1.40%**，而这部分全卡在
   「未知基址的写」这条护栏上（§14 末的别名上界：359 条）。
2. **多加两个家号没有用**：`DCC_EXT_POOL=r8,r9` 重建 Lua，`fib(28)` 总 Ir
   502.33 M → **501.82 M（−0.10%）**。与 §13 的 SQLite 运行时 +1.8% 同向。

**结论**：剩余差距来自 AST 直译器的逐次访存与 `%rax` 物化（每次运算把家/栈值搬进
求值基址再算），不是「家」的分配策略。再要动它需要指令选择/全局寄存器分配级的
后端改动，或让 computed-goto 派发进入可重建 IR（`luaV_execute` 与
`sqlite3VdbeExec` 都是 `Dispatch` 族，重建器表达不了）。在这一层做的窄切片，本轮
测到的上界都 ≤1.4%，不再立项。

### 15.3 短路 bail 面：69 例的构成与「放行」实测（负收益，`39ed60a7`）

`DCC_SSA_BAIL=1`（`sqlite3.c -O2`，bench 宏）显示 79 个函数整函数退出 SSA 往返：
69 个「短路右操作数被落到守卫之外」+ 10 个「共享续体的循环」。`39ed60a7` 加了
`DCC_LAZY_PROBE=1`，把落地值的身份打出来（基名 / 是否合成临时值 / 定义指令 / 使用数）。

69 例的构成：

| 落地值来源 | 例数 | 定义指令 |
|---|---:|---|
| 用户具名局部 | 49 | `call` 33、`bin` 13、`load`/`indexload` 3 |
| 合成临时值 / 内联器副本 | 20 | `bin` 10、`other`(PreservedDecl) 7、`cast` 2、`addrof` 2、`call` 1 |

典型形态是 `x = f(); ... if (a && x > 2)`：`x` 是具名局部（`is_temp == false`），
`plan_inlined_temps` 从不内联它，`x > 2` 内联后它的操作数 `x.2` 落到 `subst == None`，
判据因此整函数退出。这个形态**语义上是安全的**（`x` 的赋值本来就在 `if` 之前），
最小夹具 `land2.c` 的 `h2`/`h5` 就是它。

于是把「具名局部的落地不算提前」当作假设做了一次上界实验（临时改判据，不保留）：

| 指标 | 旧判据 | 放行具名局部 | 变化 |
|---|---:|---:|---:|
| SSA bail 函数 | 79 | 31 | −48 |
| 静态指令（sqlite3.o） | 410 562 | 413 172 | **+2 610（+0.64%）** |
| `(%r13)` 访问 | 107 266 | 108 038 | +772 |
| 变差的函数 | — | **46 / 46** | 0 个变好 |

最差的几个：`schemaIsValid` 111 → 494（4.4×）、`splitNodeStartree` 557 → 944、
`openDatabase` 656 → 881。以 `schemaIsValid` 为例，反汇编显示原因：重建把 `&&` 链
的每个右操作数拆成块内临时赋值（`mov %rax,-0x58(%r13)` 一族），右操作数暂存池不够时
退化成 `push/pop`；AST 直译的条件求值反而更紧凑。唯一 −1 条的是 `sumStep`（162 → 161）。

**结论**：这条 bail 同时是正确性闸门**和**性能保护。若要真吃到这些函数，瓶颈不在
「能不能进 SSA」（短路造块），而在重建器与 regalloc 对条件链的还原质量 —— 即使
短路造块做完，上面这 46 个函数的产物也不会自动变小。`#19` 不立项，`DCC_LAZY_PROBE`
保留为默认关闭的诊断窗口（开关不设时产物逐字节相同）。

### 15.4 xmm 家的收益上界（浮点负载 6.12%，本轮不立项）

`bindable_ty` 拒掉 `float`/`double`，所以浮点局部永远是帧槽。人工写的浮点循环
（`fl.lua`：300 万次 `s = s + t*1.5 + i*0.25`），callgrind 指令级：

| | dcc | gcc -O2 | 备注 |
|---|---:|---:|---|
| 全程序 Ir | 1 470.6 M | 693.3 M | 2.10× |
| xmm 与帧槽之间的读写 | **90.0 M（6.12%）** | **0** | gcc 的 double 全程在寄存器 |
| GPR 与帧槽之间的读写 | 312.2 M（21.23%） | 9.0 M（1.30%） | §15.2 同一缺口 |
| `mulsd`+`addsd`+`cvtsi2sd` | 18.0 M（1.22%） | 18.0 M（2.60%） | 算术本身两侧相同 |

基础设施其实已经有一半：`Location::Reg(RegId{bank: RegBank::Simd})` 是既有的值模型，
`LocMap::bind`/`fold_by_base` 与对应用例都按 bank 区分（`ssa/location.rs` 的
`reg_numbers_are_per_bank`），后端也有完整的 `SimdMov`/`SimdArith` 编码器。

真正的缺口是四处，而且每一处都要逐消费点过一遍：

1. `regalloc::bindable_ty` 需要接受 `Float`/`Double`（并以 bank 选池：GPR 池与 xmm 池
   不能混号，`pool_reg_name` 只认 GPR 名）；
2. `apply_bindings` 的放行分支（现在 `r.bank == Gp && pool_reg_name(...).is_some()`）
   要把 Simd 家交付到 `VarDecl::home`；
3. 发射端所有「读/写一个家」的路径要按 bank 发 `movsd`（标识符读写、复合赋值、自增、
   成员/下标基址、`&x` 取址——取址的 double 不能绑，与 GPR 同一条 `address-escaped` 判据）；
4. SysV 的 xmm0–15 **全是 caller-saved**，所以跨 call 的 xmm 家必须进
   `persist/restore` 窗口；可行做法是复用 GPR 延伸池那条「只发给不跨 call 的值」
   （`cross_bases`），使窗口在浮点路径上零开销。

收益面判断：6.12% 只出现在浮点密集负载上；`sqlite3.o` 全部浮点指令 0.73%、其中帧访问
0.22%，内核与 Lua 解释器都不到 1%。而高风险点（bank 化的读写路径漏一处就是静默错值）
落在所有函数上。**本轮不做**；若将来要做，正确顺序是先把第 3 步的读写路径按 bank
收口成一个入口（现在分散在 `emit/expr/*`、`mem/access.rs`、`func_setup.rs` 多处），
再打开第 1 步。




## 16. 已落地：删掉恒等零扩展（2026-12-11）

§15.2 的归因里还有一条独立的静态项：`movzx r,r` 的自反形（`movzbq %al,%rax` 这类）
在全程序动态执行里占 **4 635 694 条 ≈ 0.92%**（`lua_dcc_O2` 跑 `fib(28)` 的 callgrind
计数，`cg.dcc`）。它的来源是「载入窄字段 → 按源码类型再转一次」：前一条已经保证值
装得下，后一条是恒等。

规则位用既有的 `R_ZBITS`（`1 << 3`，档 3 默认已开），新臂在 `decide` 的
`MovExt { sign: false }` 分支：同号自反（`d == s`）、源宽度 `n != 0`、且
`zbits[d] != 0 && zbits[d] <= n` ⇒ `Drop`。判据只认**值上界** `zbits`，不能用
`zext32`：后者只说高 32 位为零，`rax = 0x10000` 也满足，而 `movzbq %al,%rax` 会把它
截成 0。符号扩展（`movsbq`）不共享该判据——负值没有更小的上界。

事实来源同时补了一段：typed `MovExt` 的 `observe` 以前对零扩展只记 `zext32`（还带着
`let _ = from;`），现在对 `to` 宽 ≥ 4 的零扩展补记 `zbits[d] = from*8`，受
`R_IMMSEXT | R_ZBITS` 双门。typed `MovExt` 的 8/16 位目的不记：那一形只写低半，
高位保留。

**这条新消费点当场暴露了一个既有解码错误（随本切片一起修）**：`raw_writes_0f` 把
`66 0F B6/B7/BE/BF`（`movzx/movsx r16, r/m8|16`，即后端的 `movzww`/`movsww`）
也报成 `ZExt`/`SExt`，可 16 位目的只写低 16 位、高 48 位保留旧值。`__thread` 用例里
`movzww %fs:u16,%r8w` 之后紧跟 `movzwq %r8w,%r8`，前者错记的「值 < 2^16」让后者按
恒等被删，主线程于是看到被线程改过的 `u16`（`fails=8`）。修法：`66` 且无 `REX.W`
的这四条形制只报 `Reg`；同族 `66 81/83 /0-/6`（如 `and ax, imm`）只写 16 位，也不再
报 `Masked` 上界。回归锁是单测
`raw_writes_16_bit_destination_claims_nothing_about_high_bits` 与既有的 TLS 集成用例。

读数（HEAD 对照二进制 vs 本切片，同一源码/参数）：

| 负载 | before | after | 变化 |
|---|---:|---:|---:|
| `lvm.o`（`-O2 -std=gnu99 -DLUA_USE_POSIX`）静态指令 | 12 436 | 12 345 | −91（−0.73%） |
| `sqlite3.o`（`-O2 -DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_JSON1`）静态指令 | 404 103 | 402 511 | −1 592（−0.39%） |
| `sqlite3.o` `(%r13)` 行 | 116 276 | 116 291 | +15 |
| Lua 可执行里 `movzbq %al,%rax` | 2 288 | 1 707 | −581 |
| Lua 可执行里自反 `movzx`（8/16 位） | 2 508 | 1 892 | −616 |
| `fib(28)` callgrind Ir | 502 334 902 | 500 274 810 | −0.41% |

`fib(28)` 输出仍是 `317811`；`speedtest1 --verify --testset main,cte,orm,fp --memdb`
的 Verification Hash 与 gcc `-O2` 同号
（`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`）。

门禁：`cargo test --release --lib` 4 178/0、`--test integration` 1 903/0（6 ignored，
含先红的 TLS 用例）、`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、
`check.sh`（173）、`opt_equivalence.sh`（OPT-DIFF 0）、gcc-torture
fail 集合门禁（无新增失败）、SQLite `--verify` 哈希同上。开关面：
`DCC_BLOCKOPT_RULES=0x3027`（默认位图去掉 `R_ZBITS`）即回到本条不生效的产物；TLS 用例
在该位关闭时 rc=0，可据此二分归因。

---

## 17. 已落地：32 位 int 值模型的帧侧读-改-写折叠（2026-12-12）

§12.1 点出的另一条路是「值模型（32 位 `int` 形态）」。把 `int` 的规范形态改成
「低 32 位是值、高 32 位为零」之后，帧槽上的 `a = a op imm` 不再需要先把槽读进
寄存器：x86-64 的 `0x83 /digit ib`（超出 imm8 走 `0x81 /digit id`）支持以内存为
目的操作数的 32 位 ALU，一条 `addl $3, -off(%r13)` 就是完整的读-改-写。

**做法**：parser 把复合赋值脱糖成 `Assign{l: Ident(a), r: Binop{...}}`，已有
的 compound 检测给出 `compound_rhs`（剥掉了「读自身」那一侧）。新增
`DCC_INT32_RMW`（默认开，且 `DCC_INT32=0` 时自动失效）：
`Expr::Assign` 臂在 `dead_here`（语句上下文）时，若目标是**具名局部、4 字节
整型、住 `Location::Stack`**，RHS 是能装进 `i32` 的 `Expr::Int`，op 属于
`{add, sub, and, or, xor}`，且非 volatile / atomic / 全局 / upvar / VLA /
`-ftrapv`，就直接发一条 `op<l> $imm, -off(%r13)` 并返回。编码走
`X86_64Opcode::AluRm` 的 `(Mem, Imm)` 分支（从仅 Cmp 扩到全部整型 ALU；
Cmp 字节序列不变），gas 文本由 typed opcode 渲染，与字节同源。块内优化
对 `AluRm` 的 Mem 目的本来就按 `note_store` 失效，无需改事实层。

**读数**（同一源码、同一参数，`objdump -d` 指令行口径与
`scripts/opt/reg_quality_metrics.sh` 的 `frame_mem` 一致）：

| 负载 | 指令 | `(%r13)` 帧访存 |
|---|---:|---:|
| `sqlite3.c -O2` before | 386 028 | 106 834 |
| `sqlite3.c -O2` after | 384 965 | 106 366 |
| 变化 | −1 063（−0.275%） | −468（−0.438%） |

`sqlite3.o` 里就地 ALU 共 563 条（`addl` 510 / `andl` 24 / `orl` 22 /
`subl` 6 / `xorl` 1）。`lvm.c -O2` 零命中（其复合赋值多数已被提升到寄存器家
或 RHS 不是常量），insn/frame 均为 0 变化——如实登记，不把它算作收益。

**结论**：这条路径确实降帧流量，但幅度小于 §13 那条「绑家」路线的 2.9%：
原因是窄判据只收「帧驻留 + 语句级死值 + 常量 RHS」这一形。要再放大，得放宽
到寄存器 RHS（需要 `AluRm` 的 `(Mem, Reg)` 编码）与非死值上下文（折叠后回读
`dst`）；两者都会重新引入一次帧读，净收益需另测，本轮不立项。

**门禁**：`cargo build --release`、`cargo test --release --lib` 4 199/0、
`check.sh`（173）、`opt_equivalence.sh`（OPT-DIFF 0）、
`asm_text_parity.sh`（无 PARITY-FAIL）、`rex_hygiene.sh`（0 条）、
sanitizer 集成 8/0，全绿。新增集成用例
`int32_frame_rmw_folds_and_matches_gcc` 把产物形态、关臂、值模型绑定与
gcc 执行结果一并锁住。

**预存在的红（本轮不认领、不调基线）**：`cargo test --release --test disasm_snapshot`
与 `--test integration` 在开关开/关两臂下失败集合完全相同（快照 2 154 行 diff
逐行一致、集成 1 907/6 失败），均为上一轮 DCC_INT32 值模型改动尚未同步产物
所致；`cargo clippy --all-targets -- -D warnings` 的 `collapsible_match`
落在 `opcode.rs` 上一轮新增的 `Cvt2Sd` 块（本轮 diff 区间之外）。按红绿纪律
不以调高基线换绿。

开关面：`DCC_INT32_RMW=0` 逐字节回到折叠前；`DCC_INT32=0` 整条值模型回退。
产物字节对拍：`41 83 45 d8 03` = `addl $3,-0x28(%r13)`（与 gcc 同编码），
`41 81 65 d8 ff 00 00 00` = `andl $255,-0x28(%r13)`。
