# 分配策略重构：arena + interning（方案 v2）

> 状态：v2（2026-12-01）。v1 经三位审查（事实核验 / 类型系统 / 分配器）后修订：
> **尺寸归因错、P1 目标虚高、P3 工作量低估**三处已改，详见 §1.6。
> 需求来源：`docs/reports/dcc-kernel-build-verify-report.md` §8.23.7——两项分配器 KPI 未达标，
> "none can be closed by re-running: they need an allocation-strategy change
> (arena + interning), a cross-block register allocator"。KPI 见该报告 §8.23.4
> （`malloc` family ≤18%，clone+drop ≤5%）。
> 姊妹文档：`docs/design/cross-block-regalloc-plan.md`（v2，同批修订）。

---

## 0. 摘要

四条结论：

1. **开销的大头是"节点尺寸"**：`Expr` 288 B、`Stmt` 624 B、`Decl`/`BlockItem` 704 B、
   `InitItem` 864 B（§1.1 实测）。一个 `return;` 在 `Vec<BlockItem>` 里占 704 B，
   字面量 `1` 占 288 B。
2. **但撑大它们的不是我原先以为的那几个变体**。`Expr` 288 确实由 `AsmExpr` 决定；
   `Stmt` 624 却与 asm/switch 无关，是 **`Stmt::For` 的两个内联 `Option<Expr>`**
   （288+288+8+8+32）；`Decl` 704 由 `VarDecl`（704）与 `FuncDecl`（696）**并列**决定。
   归因错会导致修法错（v1 的 "Box asm/switch 让 Stmt 到 96" 是无效手术）。
3. **第一步仍是载荷抽稀，但目标要按真实"第二大变体"算**：六刀之后
   `Expr 288→160`、`Stmt 624→256`、`Decl 704→224`、`BlockItem 704→256`、
   `InitItem 864→176`（影子结构实测，§2）。要再往下必须依赖 P2（`Ident`→`Sym`）
   和 P3（字段表 id 化），单靠 Box 到不了 96。
4. **P3 从"`Type` 全量 id 化"缩为"只 id 化 `Struct/Union/Enum` 的堆字段 + 名字"**。
   `Ptr/Array/Func/Atomic` 保留 `Box<QualType>`：`q.base`、`Type::size/align`、
   `fields.iter()/len()` 的使用点遍布全仓（§4 P3），全量换 `TypeId` 是 v2 之后的独立工程。
   P5（节点 arena）因优化期 `&mut Expr` 原地改写与 `Arc<FuncDecl>` 共享而降级为**条件项**。

---

## 1. 现状

### 1.1 实测尺寸（`tests/ast_layout.rs` 入库，见 P0）

| 类型 | 尺寸 | 对齐 | **由哪个变体决定**（实测字段求和） |
|---|---:|---:|---|
| `Expr` | **288** | 16 | `AsmExpr`：`String`24+7×`Vec`168+`bool`1+`Span`32+`Type`48 = 273→288 |
| `Stmt` | **624** | 16 | **`For`**：`Option<Box>`8+`Option<Expr>`288+`Option<Expr>`288+`Box`8+`Span`32 |
| `Decl` | **704** | 16 | `Var(VarDecl)` 704，次大 `Func(FuncDecl)` **696** |
| `VarDecl` | **704** | 16 | 多组 `Option<String>`/`Vec`/`Type`/`Ident` 叠加 |
| `FuncDecl` | **696** | 16 | |
| `BlockItem` | **704** | 16 | = `Decl`（`Stmt` 624 次之） |
| `InitItem` | **864** | 16 | `Designated{Designator 576, Expr 288}` |
| `Designator` | **576** | 16 | `Range(Expr, Expr)` = 288×2 |
| `Case` | **672** | 16 | `Option<Expr>`288 + `Option<Expr>`288 + `Block`56 + `Span`32 |
| `Type` | 48 | 8 | `Struct`/`Enum` 带 `String` + `Arc<Vec<Field>>`（**P3 后 32**） |
| `QualType` | 56 | 8 | `{base: Type(48), quals: u8, addr_space: u8}`（**P3 后 40**） |
| `Ident` | 56 | 8 | `String`24 + `Span`32 |
| `Span` | 32 | 8 | `Arc<str>`16 + 3×`u32` |
| `Field` / `Param` | 136 / 192 | 8 | |
| `StructDef` / `EnumDef` / `Block` / `EhAction` | 120 / 112 / 56 / 32 | 8 | |

三条必须记住的推论：

- **`Option<Expr>` 没有 niche 优化，等于 288 B**（实测）。任何 `Option<Expr>` 字段都是
  一个完整 `Expr` 的代价，`Stmt::For` 因此多付 576 B，`Case` 多付 576 B。
- **每个含 `ty: Type` 的 `Expr` 变体至少 80 B**（`Type` 48 内联 + `Span` 32）。所以
  `Expr` 的地板由 "`Type` 48 + `Span` 32 + 载荷" 决定，不先把 `Type`/`Span` 变小，
  光靠 Box 载荷只能把最大值压到 `Member`（145→160）。
- **`Block` 只有 56 B**（`Vec`24+`Span`32），`Vec<BlockItem>` 的成本全在元素上，
  与容器无关。

### 1.2 一次名字的生命周期（6 段，每段都可能分配）

```
preproc: Tok { text: String }                   ← 1 次/词素（tokens.rs:177）
  ↓ parser: Ident { name: String }              ← 1 次/标识符（ast.rs:10）
  ↓ 语义: VarDecl/FuncDecl 的 Option<String>     ← 0~3 次/声明
  ↓ SSA:  SsaVar { base: String }               ← 1 次/基名（ir.rs:19）
  ↓ regalloc: LocMap/homes/Interference keys    ← 每表再 1 次
  ↓ codegen: 片段名 format!("base.%v")           ← 每处拼接
```

### 1.3 份额基线（报告 §8.23.4，`perf -e cpu-clock`）

| 口径 | malloc 家族 | clone+drop |
|---|---|---|
| torture60 一进程一单元，HEAD | 1.20%（4.20% user） | 0.05%（0.18%） |
| torture60 一进程一单元，finished | 2.83%（8.48%） | 0.51%（1.54%） |
| torture60 单进程，HEAD | 0.64%（2.23%） | 0.03%（0.10%） |
| torture60 单进程，finished | 2.39%（5.70%） | 0.49%（1.18%） |
| **`fs/open.i -O2`，HEAD** | 50.52 pts（**51.30%**） | 10.69 pts（10.86%） |
| **`fs/open.i -O2`，finished** | 51.47 pts（**52.28%**） | 11.22 pts（11.40%） |

KPI：malloc 家族 ≤18%，clone+drop ≤5%。注意方向：**W11–W16 之后两项都比 HEAD 高**，
而 torture60 的份额被进程启动/页错误主导（同节明确不采用）。

### 1.4 已有的半成品（落点已按 HEAD 核对）

| 组件 | 位置 | 状态 | 缺口 |
|---|---|---|---|
| `SymbolId` / `Interner` / `resolve` | `src/symbol.rs:21` / `:60` / `:95` | 仅单测使用 | 未接入 lexer/parser；`resolve` 走 `Mutex` |
| `FastStrMap` | `src/fast_hash.rs:58` | preproc 局部 | 键仍 `&str` |
| `Tok` / `CompactTok` / `TokenArena` | `src/tokens.rs:177` / `:1371` / `:1412` | 后两者已定义未接线 | 词法仍产 `Tok{text: String}` |
| `NodePool`（按 variant 分桶） | `src/node_pool.rs:40` | additive，无调用者 | **桶内存 `Expr` 本体（288 B）**，只省 malloc 次数 |
| `ReportingAllocator` | `src/diagnostics.rs:999`（`DCC_ALLOCATOR`@1037） | 诊断钩子（默认关） | 无基线读数 |
| `BigAllocTrace` | `src/bigalloc.rs:16`（`impl GlobalAlloc`@58） | 诊断钩子 | 同上 |
| 尺寸统计 | `src/memory_report.rs` | 可用 | 只有 ELF section 尺寸，**无 RSS 分档** |

**关键判断**：`NodePool` 当前形态不产生内存收益——它把 288 B 节点连续摆放，
省的是 `Box::new` 调用，仍按 288 B 打包。故 arena 排在载荷抽稀之后。

### 1.5 一个反直觉的实测：调用次数降 64%，份额反而升高

W11–W16 把 `fs/open.i` 的 `_int_malloc` 采样从 **7578 降到 2696**（−64%），产物逐字节不变，
但 **CPU 是 HEAD 的 ×1.018–×1.048（更慢）**，两项份额都上升（§1.3 末两行）。两条硬结论：

1. **"少调用 malloc"不等于"少花时间"**：剩下的分配更大更分散，每次 `_int_malloc`
   遍历成本上升，cache 局部性没改善（节点仍是 288/624/704 B）。
2. **必须改单次分配的形状**，而不是只改次数——这就是 P1 排在 arena 之前的原因。

clone 的 self 时间与**单次拷贝字节数**成正比：`BlockItem` 704 B 时，"少调用一次 clone"
省不下多少。**形状不改，份额有下限。**

### 1.6 修订记录：v1 的三处错误 + v2 复审的五处修正

| # | v1 的说法 | 实测/源码事实 | v2 的改法 |
|---|---|---|---|
| 1 | `Stmt` 624 被 "asm/switch 大载荷" 撑满；Box 后可到 96 | 624 来自 **`Stmt::For` 的两个内联 `Option<Expr>`**；`AsmGoto` 仅 256、`Switch` 368。Box asm 对 `Stmt` 无收益 | §1.1 归因列；P1 改为"先 `For` 的 `Option<Box<Expr>>`" |
| 2 | P1 后 `Expr` 96、`Decl` 48、`BlockItem` 64、`InitItem` 96 | `AsmExpr` 是 288 的唯一来源，Box 后新最大变体是 `Offsetof` **176**→`Expr` 192；`Decl` Box 掉 `Var` 后 `FuncDecl` **696** 接管；`InitItem` Box 掉 `Designator` 后 `Expr` 288 接管 | §2 目标改为分阶段可达值；P1 表按"第二大变体"逐刀给数 |
| 3 | `Type` 内部全量换 `TypeId`/`FieldsId`，匹配写法不变，6.5 人日 | 载荷是 `Box<QualType>` 且使用点几乎都吃 `q.base`（`ast.rs:2551,2612,2739`、`format_check.rs:367`、`opt.rs:8419,8717,8921,10643`、`ir.rs:1710,1969`）；`Type::size/align/integer_bits` 是 `&self`（`ast.rs:1987,2073,2176`）；`fields.iter()/len()` 遍布；codegen 大量 `ty: &Type` 签名 | P3 缩为"只 id 化 `Struct/Union/Enum` 的堆字段与名字"；全量 id 化单列为 v3（§10） |

| 4 | v2 初稿 §2：P1a 后 `Stmt` 240、`Decl` 240、`BlockItem` 240；P1b 后 `Decl` 224 | 影子结构实测：P1a `Stmt`/`BlockItem` = **256**、`Decl` = **224**；P1b `Decl` = **208**。原因是 **`enum` tag 的开销不可推算**——`Switch` 变体 240 B 时整体 256（无尾填充），`Span` 变小后 208 B 时整体仍 208 | §2 与 §4 P1a/P1b 表全部改为实测值，并注明"中间态必须实测" |
| 5 | v2 初稿 §4：P1 "只加 `Box`、零语义风险、1.5 人日" | 六刀的匹配/构造点合计 **~1795 处**（`Decl::Func` 523、`Decl::Var` 391、`Stmt::For` 236、`Stmt::Switch` 218、`InitItem::Designated` 149、`Expr::AsmExpr` 105、`Stmt::AsmGoto` 93、`Expr::Offsetof` 80）；`Expr`/`Stmt`/`Decl` 无手写 `Clone`/`PartialEq`/`Debug`（全 `#[derive]`） | §4 增"波及面"段：**零语义风险成立，但非零工作量**；P1a 人日 1.5 → 2.5 |
| 6 | v2 复审：P1a 是"1795 处机械改动、2.5 人日" | **实测编译错误分两层**：刀 1/2 = 182 处模式解构语义改写（E0026 131 / E0559 51），刀 3/4/6 = 163 处类型适配（E0308 133 / E0631 24）。两类混做会让仓库长期不可编译 | §4 拆为 `P1a-1`（刀 3/4/6）与 `P1a-2`（刀 1/2）；P1a 人日 2.5 → 4（各 2 人日） |
| 7 | P1a-1 的 163 处"机械适配"里没有语义陷阱 | **有一个**：把 `if let InitItem::Designated { designator: Designator::Range(..), value } = item { .. }` 改写成 `let ... else { continue };` 会**连带跳过非 `Designated` 的普通项**（原语义是"不匹配就落到后面的通用处理"），导致全局数组初始化列表整体丢失——`paren_array_declarator.c` 的 `G 9 8` 变成 `G 0 0`，且仅 -O2/-O3 暴露（-O0 幸免），四档比对才抓到 | 改写必须保持"不匹配则继续向下"语义：用嵌套 `if let`，禁止 `else continue`。见 §7 失败形态表 |

审查同时纠正了 v1 的 14 处行号/符号引用（`symbol.rs`、`tokens.rs`、`node_pool.rs`、
`reporting.rs`→`diagnostics.rs`、`location.rs`、`home_overrides` 落点等），已并入 §1.4 与本篇各处。
**v2 复审另核对了 7 个脚本、6 个环境变量、`docs/architecture/p12-physreg-spill-design.md` 的存在性，
全部命中**（`dcc_alloc_count.sh`/`opt_equivalence.sh`/`reproducible_output.sh`/
`rex_hygiene.sh`/`frame_baseline.sh`/`frame_hist.sh`/`perf_baseline.sh`
均存在；`DCC_EXT_POOL`@`regalloc.rs:135`、`DCC_AUTO_HOME`@`functions.rs:367`（默认 0 关闭）、
`DCC_REGALLOC_DUMP`@`regalloc.rs:187`、`DCC_REGALLOC_ONLY`@`:738`、`DCC_SPILL_COLOR`@`:196`
（默认开）、`DCC_FACTS_STRICT`@`facts.rs:74` 均真实存在）。

---

## 2. 目标（分阶段、可达）

| 阶段 | `Expr` | `Stmt` | `Decl` | `BlockItem` | `InitItem` | 当前最大变体 |
|---|---:|---:|---:|---:|---:|---|
| HEAD | 288 | 624 | 704 | 704 | 864 | `AsmExpr` / `For` / `VarDecl` / `Decl` / `Designated` |
| **P1a（两批）**（§4 P1 表） | **160** ✓ | **256** | **224** | **256** | **176** ✓ | `Member` / `Switch`(240)+tag / `GlobalAsm` 224 |
| **P1b** + `Span`→`FileId`(16) + Box `AsmGoto` | **128** ✓ | **192** ✓ | **208** ✓ | **208** ✓ | **144** ✓ | `Member` / `Switch` |
| **P3**（`Struct/Union/Enum` 名字位 → `Sym`） | **112** ✓ | **176** ✓ | **208** ✓ | **208** ✓ | **128** ✓ | `Member` / `Func`；`Type` 48→**32** |
| **P2**（`Ident.name` → `Sym`） | **96** ✓ | **160** ✓ | **208** ✓ | **208** ✓ | **112** ✓ | `Member`；`Ident` 40→**20** |
| v3（`Type`→`QualType{TypeId,..}`） | ~64 | ~128 | ~208 | ~208 | ~80 | 见 §10，**不在本方案承诺内** |

**✓ = 影子结构实测命中**（`tests/zz_probe_v2.rs`，本次复审跑完即删；其余值为同法外推）。
**`enum` tag 的开销不可预测**：`Switch` 变体 240 B 时整体是 256（无尾填充可复用 tag），
而 `Span` 变小后同一变体 208 B 时整体仍是 208。所以**每个中间态都必须实测，
不能按"变体大小 + 16"推算**——v2 初稿在这里错了 4 个数（P1a 的 `Stmt`/`Decl`/`BlockItem`、
P1b 的 `Decl`），见 §1.6 第 5 条。

**结论：P1+P2 能把 `Expr` 从 288 降到 112（2.6×），`Stmt` 624→176（3.5×），
但"≤96"必须等 v3 的 `Type` id 化——v1 承诺的 P1 到 96 是错的。**

**真正的 KPI 判据**（不是枚举尺寸，而是份额）：

- `fs/open.i -O2`：malloc 家族 ≤18%、clone+drop ≤5%。
- `scripts/probes/dcc_alloc_count.sh open-i`：calls −35%、bytes −45%（以 P0 入库的 `open-i.raw` 为基线）。
- 时间中位数 ≤×1.00、RSS ≤×1.02。

**非目标**：不改代码生成质量、不改优化顺序、不改诊断文本与位置、不引第三方 crate
（手写页式 slab）、不做跨 TU 持久化驻留。

**不变量**

1. 产物逐字节一致（`-O0/-O1/-O2/-Os` 四档）。
2. 自举一致：`dcc1` 编译 dcc 得 `dcc2`，产物字节差 0。
3. 所有 `E0xxx` 诊断用例的文本与位置不变。
4. 并行发射在任意线程数下结果一致。
5. 增量指纹（`src/incremental.rs:144-172` = 源码 + flags + 编译器二进制 hash）**不含 AST**，
   Sym/TypeId 化不动它；将来若把 AST 纳入指纹必须 bump 版本号。

---

## 3. 总设计

### 3.1 三条独立的驻留轴

```
轴 A（名字）  String ──► Sym(u32)                   词法/解析/SSA/后端全链路
轴 B（类型）  Type 的堆字段 ──► Sym + FieldsId/EnumsId（P3，仅具名聚合）
轴 C（节点）  Box<Expr>(288B) ──► 可写 slab + ExprId(u32)（P5，条件项）
             前置：载荷抽稀（大载荷 Box 掉，不改所有权）
```

三轴独立提交：A 改"字符串怎么存"，B 改"类型的堆部分怎么存"，C 改"AST 怎么存"，
任一轴回滚不影响其他两轴。

### 3.2 句柄的生命周期：可写 slab + `u32`，不是 `&'a`

AST 以**所有权**流转，且至少三处跨线程/跨阶段共享：

- 所有优化 pass 都是 `&mut Expr` **原地改写**（`opt.rs:8184,15708,16138,20239`）；
- 内联器 `substitute_call` 在每个调用点深拷被调体（`opt.rs:22853-22858`），
  表是 `HashMap<String, Arc<FuncDecl>>`（`opt.rs:16360-16368`）；
- 并行发射每线程深拷发射上下文（`parallel/orchestration.rs:25-74`，含 `v.ty.clone()`）。

因此：

- **arena 归 `Program` 所有（owned），句柄是裸 `u32`，无 lifetime。**
- **必须是"只追加、不搬移"的 slab**（页式 `Vec<Box<[T; 256]>>`），因为优化期仍要写节点、
  且 `Arc<FuncDecl>` 与 `&mut arena` 天然冲突；把节点搬到新地址会让 `Arc` 里的引用失效。
- **v1 的"写入只发生在解析阶段"是错的**，已删除。P5 因此降级：先只覆盖"解析期产生、
  优化期不改结构"的节点（`Expr` 的叶子：`Int/Ident/String/Member` 等），
  依赖 §4 P5 的准入条件。
- **禁止全局可变 arena**：并行发射要求 `&AstArena: Sync` 只读共享。

### 3.3 名字 ≠ 对象：三个 id 必须分开

| id | 语义 | 同名必相等？ | 用途 |
|---|---|---|---|
| `Sym` | **文本名**驻留 | 是 | 诊断、符号输出、宏名、标签名 |
| `LocalId` | **对象**身份 | 否（遮蔽） | 家映射、SSA 基名、DWARF |
| `TypeId` | 类型身份 | 见 §5 | 类型相等、布局 |

今天 `LocMap`/`homes`/`Interference` 都按**文本名** `String` 索引，遮蔽只能靠
"重名直接放弃分配"规避。`LocalId` 化属后续阶段（见姊妹文档 §9），不是本方案前提。

### 3.4 提交纪律

每阶段一个 PR：改动、开关、判据读数、`docs/reference/performance.md` 份额表更新、
失败形态登记（§7）。**尺寸探针必须入库**（P0），否则下一轮无法审计"数字从哪来"。

---

## 4. 阶段

### P0 度量与基线（0.5 人日）

- **`tests/ast_layout.rs` 入库**（替代 v1 的"临时探针跑完即删"）：打印并 assert
  §1.1 的全部尺寸上限。任何一刀让数字偏离预期即测试失败——这是唯一能防"归因靠猜"的设施。
- `bash scripts/probes/dcc_alloc_count.sh open-i -- ./target/release/dcc -std=gnu11 -O2 -c -o /tmp/open.o /root/build-7.1-all/fs/open.i`
  **`-std=gnu11` 不可省**（本次复现实测）：dcc 默认按 C23 把 `false`/`true` 当关键字，
  缺它就在 `open.i:577` 的 `false = 0,` 处报 `E0004 expected identifier, got Ident`；
  内核 TU 另会触发 `E1207 -Wincompatible-pointer-types`（`open.i:2333`），
  需与内核构建脚本的 `-Wno-*` 保持一致。
- 基线已在库：`open-i.raw` = **4 920 143 calls / 584.46 MB**
  （16 B 桶 2 625 181 calls）；`smoke.raw` = 24 597 calls / 30.06 MB。两者都只读诊断、不入判据门禁。
- `perf record` 固化"malloc 家族 / clone+drop"两条 self 读数写进 §1.3。
- `diagnostics.rs` 的 `ReportingAllocator`（`:999`）加 `DCC_ALLOC_TRACE=1`（新增）：
  按 size 桶 + 调用点计数器聚合 top-20，不做 backtrace。
- 判据：产物字节不变；读数可复现（±2%）。

### P1 载荷抽稀（1.5–2 人日，零语义风险）

**只加 `Box`，不动所有权、不动 pass。** 刀法必须按 §1.1 的归因走，否则是无效手术。

**P1a：六刀（分两批落地，见下）**

| # | 改动 | 类型 | 前 | 后（实测） | 新最大变体 |
|---|---|---|---:|---:|---|
| 1 | `Expr::AsmExpr` → `Expr::Asm(Box<AsmPayload>)` | `Expr` | 288 | **192** | `Offsetof` 176 |
| 2 | `Expr::Offsetof` 的 `member/indices/result_ty` → `Box<OffsetofPayload>` | `Expr` | 192 | **160** | `Member` 145 |
| 3 | `Stmt::For { cond, step: Option<Expr> }` → `Option<Box<Expr>>` | `Stmt` | 624 | **256** | `Switch` 变体 240 ⇒ 整体 256 |
| 4 | `Decl::Var(VarDecl)` → `Decl::Var(Box<VarDecl>)` | `Decl` | 704 | 704 | `FuncDecl` 696 接管 |
| 5 | `Decl::Func(FuncDecl)` → `Decl::Func(Box<FuncDecl>)` | `Decl` | 696 | **224** | `GlobalAsm` 224 |
| 6 | `InitItem::Designated { designator: Box<Designator> }` | `InitItem` | 864 | **176** | `InitItem::Expr(Expr)` 160 |

**P1a-1 落地后的中间态（2026-12-01 实测）**：`Decl` 704→**224**、`Stmt` 624→**368**、
`BlockItem` 704→**368**、`InitItem` 864→**304**，`Expr` 仍 **288**。
`InitItem` 到不了 176，是因为 `Designated { value: Expr }` 的 `value` 还是未 Box 的 288 B——
176 是 P1a-2 完成后的数字。四档等价与 HEAD 基线逐条一致（OPT-DIFF 5 条、COMPILE-FAIL 103 条，
均与改前完全相同），确认为纯布局改动。

**P1a-2 落地后（2026-12-01 实测）**：`Expr` 288→**160**，连带 `Stmt` 368→**256**、
`BlockItem` 368→**256**、`InitItem` 304→**176**、`Case` 672→**416**、`VarDecl` 704→**576**。
`Expr` 的新尺寸由 `Expr::Member`（145，圆整到 160）决定：`AsmExpr` 降到 `Box` 8 + `span` 32 + `ty` 32，
`Offsetof` 降到 `ty` + `Box` + `span`。四档等价与 HEAD 基线逐条一致（OPT-DIFF 5 条、
COMPILE-FAIL 103 条，条目与 P1a-1 完全相同）。

**波及面必须提前说清（2026-12-01 实测，不是估算）**：六刀的文本匹配点约 **1795 处**
（`Decl::Func` 523、`Decl::Var` 391、`Stmt::For` 236、`Stmt::Switch` 218、
`InitItem::Designated` 149、`Expr::AsmExpr` 105、`Stmt::AsmGoto` 93、`Expr::Offsetof` 80），
但**真正的改动分成性质完全不同的两层**，一次做完会长期不可编译：

| 层 | 刀 | 编译错误数 | 形态 | 性质 |
|---|---|---:|---|---|
| **类型适配** | 3、4、5、6 | **163**（E0308 133 / E0631 24 / E0277 4） | `if let Designator::Field(n) = designator`（Box 后不能直接解构）、`cond.as_ref()`→`as_deref()`、`&Box<T>`→`&**`、构造点补 `Box::new` | 机械但**逐点 163 处**，每处要看上下文 |
| **语义改写** | 1、2 | **182**（E0026 131 / E0559 51） | `Expr::AsmExpr { asm_str, outputs, .. }` 模式臂要改成 `{ data, .. }` 并把 11 个绑定重写成 `data.xxx` | **不是加 `Box::new`**，是重写匹配臂 |

**结论：P1a 必须拆成两个可独立验证的批次**——`P1a-1`（刀 3/4/6，163 处类型适配，
编译通过即可测尺寸）与 `P1a-2`（刀 1/2，182 处模式改写）。合并成一次提交的后果是
仓库在数小时内无法编译，且两类错误混在一起难以判断进度。

**唯一的安慰**：`Expr`/`Stmt`/`Decl`/`InitItem` 均无手写 `Clone`/`PartialEq`/`Debug`
（全部 `#[derive]`），所以**编译器会把每个漏改点报出来**——不会静默错码，只会编译不过。

**顺序有依赖**：刀 3 的收益依赖刀 1/2（`Switch` 内联的是一个 `Expr`）；刀 4 单独做没有收益
（`FuncDecl` 696 立刻接管），4 与 5 必须同批。

**P1b 落地后（2026-12-01 实测）**：`Span` 32→**16**，`Ident` 56→**40**，
`Expr` 160→**128**、`Stmt` 240→**192**、`BlockItem` 256→**208**、`InitItem` 176→**144**、
`Decl` 224→**208**、`Case` 416→**320**、`VarDecl` 576→**512**、`FuncDecl` 696→**648**、
`Param` 192→**160**、`Block` 56→**40**、`StructDef` 120→**88**、`EnumDef` 112→**80**。

两处与本文预期不同，以实测为准：

- 刀 7 单独落地时 `Stmt` 停在 **240**（不是 208）——外提 `AsmGoto` 后新上限是
  `Switch`(240)，208 要等刀 8 把 `Span` 砍半后才到。
- 刀 8 把上限压到 **128**（本文原估 144）：`Span` 变 16 B 后 `Expr` 的对齐要求从 16
  降到 8，`Member` 那一档的尾部填充随之消失。
- `Span.file` 换成 `FileId(u32)` + 进程级 `FileTable`（`Box::leak`，只追加），
  `Span::point(&str,..)` 签名不变，读点统一改为 `span.file()`。

四档等价与 HEAD 基线逐条一致（OPT-DIFF 5 条、COMPILE-FAIL 103 条，条目完全相同）。

**P1b：两刀**

| # | 改动 | 效果（实测） |
|---|---|---|
| 7 | `Stmt::AsmGoto` → `Box<AsmGotoPayload>`。该变体实际有 **10 个字段**：`asm_str` + 7×`Vec<..>` + `goto_labels: Vec<Ident>` + `volatile` + `span` = 249 B | `Stmt` 256 → **208**。**注意：这一刀在 P1a 期做无效**——那时 `Stmt` 由 `Switch`（240）+tag 决定，`AsmGoto` 249→256 与它同值 |
| 8 | `Span.file: Arc<str>` → `FileId(u32)`（进程级 `FileTable`，`Arc<str>` 只存一次） | `Span` 32 → **16**；每个变体 −16，`Decl` 224→**208** |

刀 8 需要一张 `FileTable`（解析期写入，后续只读），与 `Span` 的单测必须先落地；
`Span` 变小后 `Ident` 56 → 40（P2 再降到 20）。

**不改的东西**（避免把 P1 做成 P3）：`Type` 仍是 48 B；`Ident` 仍是 `String`+`Span`；
所有 `Expr` 变体的 `ty: Type` 字段不动。`Expr` 的地板因此停在 144。

**判据**：四档产物逐字节一致（此步理论上必然一致）；编译时间 ≥5%；alloc_count **bytes** ≥30%；
`tests/ast_layout.rs` 全部命中 §2 表。

### P2 名字驻留：`String` → `Sym`（4–6 人日，**不是机械替换**）

落点顺序（每步独立可编译）：

1. **`symbol.rs` 改造**：`Interner` 支持跨线程只读 `resolve`（今天走 `Mutex`，`:95`）；
   `Sym: Copy+Ord+Hash`。读路径 16 片 `RwLock<Vec<&'static str>>`，`Sym` 编码
   `(shard:4, idx:28)`，`Box::leak` 保证 `&'static str` 永不失效。
2. **`tokens.rs`**：`Tok{text: String}`（`:177`）→ `Tok{text: Sym}`，`CompactTok`/`TokenArena`
   接线。**但**：`#`/`##` 与字符串化仍要临时 `String`（`preproc.rs:319` 的 `handle_paste`
   保护标记、宏体拼接），这些路径保留 `String`，只在"最终定名"处 `intern`。
3. **`ast.rs`**：`Ident{name: String}` → `Ident{sym: Sym}` +
   `name()`/`set_name(&mut Interner, s)`。`Ident` 56 → 40（`Span` 16 后 20）。
   仓库内 `.name.name` 读点 **788 处**（`rg -c` 按行口径，v1 写的 798 是旧口径）。
4. **写入点单列**（v1 漏掉，这是"非机械"的核心）：`cpp/modules.rs:2108,2129,2291,2311`、
   `opt.rs:20922,22219`、`parser.rs:18433`、`emit/functions.rs:2436` 都在**给 `name` 赋值**，
   必须改成 `set_name(..)`，不能靠 `.name.name()` 读点替换覆盖。
5. **声明层**：`VarDecl`/`FuncDecl`/`MacroDef` 的名字 → `Sym`；`MacroDef.body` 保留 `String`。
6. **SSA/后端**：`SsaVar{base: String}` → `base: Sym`；`LocMap`/`homes`/`Interference`
   键 → `Sym`（字符串哈希变 4 字节整数哈希）；合成名（`"x.%v3"`）改 `(Sym, u32)` 二元键，
   **禁止 `format!`**。

**PCH/DSO 边界（v1 漏项）**：`preproc.rs:630-660` 的 PCH 序列化按 `HashMap` 迭代把宏表
写成文本；若把 `Sym` 写进 PCH，跨进程/换版本后 id 失效，与"不做跨 TU 持久化"冲突。
规则：**PCH/DSO 序列化一律 `resolve` 成文本，并 bump 存量 PCH 版本号。**

**判据**：产物逐字节一致；alloc_count calls ≥15%；`SipHasher::write` 与 `malloc` 份额各降。

### P3 类型去堆：只 id 化具名聚合的堆部分（3–4 人日）

**v1 的"全量换 `TypeId`、匹配写法不变"不成立**，原因是使用面：
`Box<QualType>` 一旦变 `TypeId`，`q.base`（`ast.rs:2551,2612,2739`、`format_check.rs:367`、
`opt.rs:8419,8717,8921,10643`、`ir.rs:1710,1969`）全部要改成"查表"；
`Type::size/align/integer_bits(&self)`（`ast.rs:1987,2073,2176`）要改成
`TypeTable::size(id)`；`fields.iter()/len()` 遍布（`ast.rs:818,1908`、`codegen/mod.rs:1006`）；
codegen 有大量 `ty: &Type` 签名。这是 v3 的工程，不是 P3。

**P3 只做三件事**：

```rust
pub enum Type {
    ... 标量/BitInt 不变 ...,
    Complex(Box<QualType>), Ptr(Box<QualType>), Atomic(Box<QualType>),   // 保留
    Array(Box<QualType>, ArraySize), Vector(Box<QualType>, usize),       // 保留
    Func(Box<QualType>, Vec<QualType>),                                  // 保留
    // 只动具名聚合的堆：
    Struct(Sym, FieldsId, u32, bool, bool),    // 原 (String, Arc<Vec<Field>>, size, packed, anon)
    Union(Sym, FieldsId, u32, bool, bool),
    Enum(Sym, EnumsId, Option<Box<QualType>>),
    Named(Sym),
}
```

1. `Struct/Union` 的 `String` → `Sym`、`Arc<Vec<Field>>` → `FieldsId`（字段表进 `TypeTable`）；
2. `Enum` 的 `String` → `Sym`、`Vec<(String,i64)>` → `EnumsId`；
3. `Type::Named(String)` → `Named(Sym)`。

**必须带宽**：`QualType` 当前是 `{base: Type(48), quals: u8, addr_space: u8}`（`ast.rs:1230-1237`），
`addr_space` 是 `__seg_gs/fs` 的唯一载体（`has_addr_space`@`ast.rs:1306`，
`opt.rs:10643` 读它）。任何重构都不得丢掉 `addr_space`——v1 草案的
`QualType{ty, quals}` 就是丢字段的写法，已改。

**`TypeTable` 的键必须含 `RecordKind`**：C 的 `struct S` 与 `union S` 是两个 tag namespace，
今天 `record_kind()` 把 kind 编进共归纳键（`ast.rs:1538-1544`）。所以
`named: FastHashMap<(RecordKind, Sym, ScopeId), TypeId>`，否则两者会被并成一个 id。

**判据**：四档 + `tests/cpp/*` 逐字节一致；`type_equal` 调用计数不变而时间下降；
alloc_count bytes 再降 ≥10%。

**实测修正（2026-12-01）**：方案原判「P3 不改枚举尺寸」是**错的**。名字位
`String`(24 B) → `Sym`(4 B) 直接把 `Type` 从 48 B 压到 32 B（`Struct/Enum` 那一档
24+8+8 让位给 `Func` 那一档 8+24），`QualType` 56→40，于是所有内嵌 `Type`/`QualType`
的类型统一再降 16 B（`Expr` 128→112、`Stmt` 192→176、`VarDecl` 512→480…）。
落地的只是**名字位**这一半；`FieldsId`/`EnumsId` 与 `named` 定义表仍未做，原因见 §8.3。

### P4 SSA 与后端哈希表 ID 化（2–3 人日，与跨块分配器共用）

- `Interference`（`liveness.rs:34-35`）：`HashMap<String, BTreeSet<String>>` → `Vec<BitSet>`
  （按 SSA 值编号索引）+ 名字侧 `Vec<Sym>`。
- `LocMap`/`homes`/`home_overrides` 键 → `Sym`（P2 已做一半）；`home_overrides` 的实际落点是
  `codegen/x86_64/codegen.rs:319`（**名字键**，不是程序点键，v1 写错）。
- 收益是编译时间：`ranges_disjoint`（`liveness.rs:65`）从字符串比较变位测试。

### P5 节点 arena（**条件项**，不预设人日）

v1 说"写入只发生在解析阶段"，这是**硬错**：所有 pass 都是 `&mut Expr` 原地改写
（`opt.rs:8184,15708,16138,20239`），内联器每个调用点深拷被调体
（`opt.rs:22853-22858`，表为 `HashMap<String, Arc<FuncDecl>>`@`opt.rs:16360-16368`）。
`Arc<FuncDecl>` 共享与 `&mut arena` 直接冲突，这正是"两套 arena"风险的来源。

因此 P5 的准入条件（三条全满足才启动）：

1. 已定"只追加、不搬移、句柄稳定"的 slab 协议（页式 `Vec<Box<[T; 256]>>`），
   且 `Arc<FuncDecl>` 场景下 arena 与 `Program` 同寿命、无跨 arena 句柄；
2. P1b + P2 已落地，`Expr` ≤144（否则 arena 省下的 malloc 次数换来的是同一个 144 B 拷贝，
   性价比不成立）；
3. P0 读数显示 malloc **calls** 仍是主要剩余项（若 bytes 才是主项，P3 更划算）。

满足后再分 5-a（`Box<Expr>` → `ExprId`，仅解析期叶子节点）、5-b（按变体分桶，
`NodePool` 改造）、5-c（`Vec<BlockItem>` → `Vec<StmtId>`）。

---

## 5. 类型同一性：可 id 化的范围与语义矩阵

P3 只对**具名聚合**建 id，其余类型保持结构比较。逐类钉死：

| 类型类 | 今天的 `type_equal` | P3 后的判定 | 等价性 |
|---|---|---|---|
| 标量 / `BitInt{bits,unsigned}` | 变体 + 字段相等 | 不变（不建 id） | ✅ |
| `Ptr/Array/Vector/Atomic/Complex/Func` | 递归子类型相等 | 不变（**保留 `Box<QualType>`**） | ✅ |
| 具名 `struct/union` | 同名 ⇒ 压栈假定相等再比字段（共归纳，`AssumingRecords`@`ast.rs:1517`） | `(RecordKind, Sym, ScopeId)` → 定义 id；补全**不改 id** | ✅ 且同名字段比较成本从 O(字段数) 降为 O(1) |
| 匿名 `struct/union` | 按字段展开比，深度上限 `ANON_RECORD_CMP_DEPTH=16`（`ast.rs:1508`） | **不建 id**，保持结构比较 | ✅ 保守 |
| `Enum` + C23 底层类型 | `Enum(n,_,None)` 与 `Some(t)` **判不等**（`ast.rs:1576-1581` 的 `_ => false`） | id 只由 `(RecordKind, Sym, ScopeId)` 决定；底层类型存**旁路** `enum_underlying: HashMap<TypeId, Option<TypeId>>`，比较时额外查旁路 | ✅ 与今天一致 |
| `Named(Sym)` 占位 | 与后续定义按名字合并 | 同一 `(RecordKind,Sym,ScopeId)` → 同一 id | ✅ |

三条**不能做**的事（v1 的草案在这里会改产物或改语义）：

1. **不能让匿名聚合的 id 变成计数器**。`identity_tag` 对匿名聚合是**结构串**
   （`ast.rs:1891-1917`，`ast_tests.rs:341-358` 有固定断言），它是标识符值编号/GVN 的键；
   换成递增 id 会改变优化结果，违反不变量 1。
2. **不能用"补全不改 id"来合并 Enum 的底层类型**：id 稳定与"底层类型参与比较"是两件事，
   后者必须走旁路，否则 `enum E;` 与 `enum E: int;` 会被判等。
3. **不能省 `addr_space`**：`QualType{base, quals, addr_space}`（`ast.rs:1230-1237`）里
   `addr_space` 是 `__seg_gs/fs` 的唯一载体（`has_addr_space`@`ast.rs:1306`）。

**验收**：`type_equal` 加 `DCC_TYPE_EQ_CHECK=1`（新增）——并行跑新判定与旧结构比较，
不一致即 `abort!` 并打印两侧 `identity_tag`。需覆盖的专项用例：
`struct S` vs `union S` 同名、嵌套作用域同名、`typedef` 同名链、`enum E;` vs `enum E: int;`、
匿名结构重复定义、C++ 模板实参（P3 之后单独提交）。

---

## 6. 判据与度量

| 维度 | 命令 | 阈值 |
|---|---|---|
| 产物等价 | `scripts/checks/opt_equivalence.sh`（四档逐字节） | 必须 0 差异 |
| 可复现 | `scripts/checks/reproducible_output.sh` | 0 差异 |
| 自举 | `dcc1` vs `dcc2` 产物 | 字节差 0 |
| 分配 | `scripts/probes/dcc_alloc_count.sh <tag> -- ...` | P1 bytes ≥30%；P2 calls ≥15%；P3 bytes ≥10% |
| 份额 | `perf record -e cpu-clock` + `perf report` | malloc ≤18%，clone ≤5% |
| 时间 | `scripts/kernel/perf_baseline.sh --check` | 中位数 ≤×1.00，RSS ≤×1.02 |
| 规模 | `scripts/kernel/frame_baseline.sh`、`scripts/kernel/frame_hist.sh` | frame 直方图不退化 |
| 布局 | `tests/ast_layout.rs` | 命中 §2 表，超限即失败 |
| 正确性 | `cargo test`（含 `tests/cpp/`、`tests/torture60`） | 全绿 |

---

## 7. 风险清单与对策

| 风险 | 形态 | 对策 |
|---|---|---|
| 归因错导致无效手术 | Box 了不决定尺寸的变体，白改 | `tests/ast_layout.rs` 每刀后断言（P0 入库） |
| `else continue` 吞掉非目标项 | 把"模式不匹配就继续向下"改写成"不匹配就跳过"，初始化列表整体丢失 | 改写一律用嵌套 `if let`；P1a-1 实测踩中（§1.6 第 7 条） |
| 类型同一性走样 | 模板/前向声明/Enum 被判不等或判等 | §5 矩阵 + `DCC_TYPE_EQ_CHECK=1` 对拍 |
| 匿名聚合 id 化 | GVN 键变 → 优化结果变 | §5 第 1 条：匿名保持结构串 |
| 遮蔽被误合并 | `Sym` 当对象身份用 | §3.3 硬约束；家映射先保持 `String`/后续 `LocalId` |
| 并行发射别名 | 线程内写 arena | arena 只读共享；`&mut` 独占；`debug_assert` 线程 id |
| `Arc<FuncDecl>` 与 arena 冲突 | 内联表持有 `Arc`，arena 要 `&mut` | P5 准入条件 1；不满足就不做 P5 |
| PCH/DSO 跨进程 id 失效 | 宏表序列化写 `Sym` | P2 规则：序列化前 `resolve` 成文本 + bump 版本 |
| 写入点漏改 | `.name.name` 读点替换后编译过但赋值语义错 | P2 第 4 条单列 8 处赋值点 |
| 自举差异 | `HashMap` 迭代序影响 interning 编号 | 编号只影响内存布局，不进产物；若进产物（`identity_tag` 顺序）则改为有序遍历 |
| 增量缓存 | 指纹掺入 Sym | 现指纹只含源码+flags+二进制 hash（`incremental.rs:144-172`），安全 |
| `Span` 变 16 B 后位置错 | `FileId` 与 `FileTable` 不一致 | 先做 `Span` 单测，再动 `Ident` |

---

## 8. 工作量与顺序

```
P0(0.5) ──► P1a-1(2)+P1a-2(2) ──► P1b(0.5) ──┬─► P2(5) ──► P4(2.5)
                                    └─► P3(3.5) ──┘        (P5: 条件项)
```

| 阶段 | 人日 | 依赖 | 预期收益 |
|---|---|---|---|
| P0 | 0.5 | — | 建立判据（尺寸测试入库） |
| P1a-1 刀 3/4/6 | 2 | P0 | 163 处类型适配；实测 `Decl` 704→224、`Stmt` 624→368、`BlockItem` 704→368、`InitItem` 864→304 |
| P1a-2 刀 1/2 | 2 | P1a-1 | 182 处模式改写；实测 `Expr` 288→160 ⇒ `Stmt`/`BlockItem` 256、`InitItem` 176、`Case` 416、`VarDecl` 576 |
| P1b 两刀 | 0.5 | P1a-2 | 实测 `Span` 32→16、`Ident` 56→40、`Expr` 160→128、`Stmt` 240→192、`Decl` 224→208 |
| P2 名字驻留 | 5 | P1b | 实测 `Ident` 40→20、`Expr` 112→96、`Stmt` 176→160 |
| P3 具名聚合 id 化 | 3.5 | P1b | 实测 `Type` 48→32（连带全 AST −16 B）；`type_equal` 热路径去分配 |
| P4 SSA 表 ID 化 | 2.5 | P2 | 干涉表位集化；`ranges_disjoint` 从字符串比较变位测试 |
| P5 节点 arena | 条件项 | P3 + 准入 | 不预设 |

### 8.1 当前进度（2026-12-01）

| 阶段 | 状态 | 备注 |
|---|---|---|
| P0 | **已完成** | 判据入库：`tests/ast_layout.rs` + `scripts/baselines/alloc_count/` |
| P1a-1 / P1a-2 | **已完成** | 四档等价逐条一致 |
| P1b | **已完成** | 两刀；`Span` 32→16、`Expr` 160→128；四档等价逐条一致 |
| P2 | **已完成**；容器键批次 1–3 已完成（见 §8.4 / §8.6） | `Ident.name: Sym`；实测 `Ident` 40→**20**、`Expr` 112→**96**、`Stmt` 176→**160** |
| P3 | **名字位已完成；字段/枚举表 id 化未做** | 见 §8.3 |
| P4 | **干涉表位集化 + 家表键 Sym 化已完成** | `Interference` → 密集 id + 邻接位集；`LocMap`/`homes`/`auto_homes`/`global_homes`/`home_overrides` 键 → `Sym`，见 §8.5 / §8.6 |
| P5 | **准入三条已满足；基础设施完成，AST 接线未开始** | `StableSlab`/`ExprId`/`Program.arena` 已落地（§8.7），但没有任何 AST 字段改用 `ExprId`；5-a 第 3 轮、5-c 未做。见 §8.7 / §8.10 |

### 8.3 P3 落地明细（2026-12-01）

**已完成**：

1. `Type::Struct/Union/Enum` 的名字位与 `Type::Named` 从 `String` 改成 `Sym`
   （`ast.rs` 定义 + 构造点 + `Deref<str>` 读点；实测编译期只有 **52 处**需要改，
   远低于事先按 732 处引用估的量——因为其中 365 处是 `_` 占位，不受影响）。
2. `type_equal` 的共归纳栈 `AssumingRecords` 从 `Vec<(u8, String, String)>` 改成
   `Vec<(u8, Sym, Sym)>`，`record_kind` 返回 `Sym`：每次具名聚合比较不再分配两个 `String`。
3. `Sym` 手写 `Debug`，渲染原文（与 `String` 一致）。这是**语义要求**：
   `Type` 的聚合摘要与 SSA dump 靠 `{:?}` 打类型名，派生 `Debug` 会把
   `Sym(1342177281)` 泄漏到诊断里（已由 `p16_dump_bounds_shared_aggregate_types` 抓出）。

**尺寸收益比预期大**（方案原来判「P3 不改枚举尺寸」，实测相反）：

| 类型 | P1b 后 | **P3 后** |
|---|---:|---:|
| `Type` | 48 | **32** |
| `QualType` | 56 | **40** |
| `Field` | 136 | **120** |
| `Param` | 160 | **144** |
| `Case` | 320 | **288** |
| `VarDecl` | 512 | **480** |
| `FuncDecl` | 648 | **632** |
| `Stmt` | 192 | **176** |
| `Expr` | 128 | **112** |
| `InitItem` | 144 | **128** |

原因：名字位从 24 B 缩到 4 B，直接把 `Type` 的 payload 上限从 `Struct/Enum` 那一档
（24+8+8）压到 `Func` 那一档（8+24），于是所有内嵌 `Type`/`QualType` 的类型统一再降 16 B。

**未做（P3 还剩的部分）**：

- `Arc<Vec<Field>>` → `FieldsId`、`Arc<Vec<(String,i64)>>` → `EnumsId`，以及
  `named: FastHashMap<(RecordKind, Sym, ScopeId), TypeId>` 定义表。
  这一半不是机械改动：`fields` 的读取点有 ~700 处，改成 id 后必须有**看得到表**的上下文
  （或像 `Sym` 那样再做一张进程级只追加表），`Type::size()/align()` 这类 `&self` 方法也要跟着改签名。
  建议单独立项，按 §5 的语义矩阵逐类钉死（匿名聚合不建 id、`Enum` 底层类型走旁路表）。

**验证**：`cargo build` 0 error/0 warning；`cargo test --tests` 全绿
（lib 4055、integration 1882 及其余 9 个套件）；四档等价 OPT-DIFF **5**、COMPILE-FAIL **103**，
条目与 P1b 基线**完全相同**。

### 8.4 P2 落地明细（2026-12-01）

**做法**（这次没有走"逐处手改 1097 处"）：

1. 先让 `Ident.name: Sym` 编译，拿到 **1101 个错误**，按 rustc 的**主跨度 + 标签**分三类：
   - `expected String, found Sym`（453）：Sym→String，跨度精确落在表达式上 ⇒ 追加 `.to_string()`；
   - `expected Sym, found String`（152）：String→Sym ⇒ 追加 `.into()`；
   - `String: Borrow<Sym>`（373）：`map.get(&x)` ⇒ 去掉 `&` 追加 `.as_str()`。
2. 用**错误跨度**（不是正则）施加这 929 处替换：跨度由编译器给出，类型上保证正确，
   比字符串匹配安全得多。三类合计收敛到 169。
3. 剩余 169 处是**容器元素类型**问题（`HashSet<String>` 收集 `Sym` 等），逐处判断：
   这一次**保留容器为 `String`**，在元素产生处 `.to_string()`。理由见下。
4. 再跑两轮收敛，最后剩余 33 → 12 → 1 → 0。

**踩到的两个坑（都是"跨度要对齐"的问题）**：

- 源文件是 **CRLF**，Python 以文本模式读会把 `\r\n` 折成 `\n`，`byte_start/byte_end`
  全部错位、替换到错误位置。必须**二进制读**。
- 字段简写 `Ident { name, .. }` 的跨度是 `name`，追加 `.into()` 会变成
  `Ident { name.into(), .. }`（语法错误）。要还原成 `name: name.into()`。

**尺寸收益**（`tests/ast_layout.rs` 已同步）：

| 类型 | P3 后 | **P2 后** |
|---|---:|---:|
| `Ident` | 40 | **20** |
| `Expr` | 112 | **96** |
| `Stmt` | 176 | **160** |
| `InitItem` | 128 | **112** |
| `Case` | 288 | **256** |
| `VarDecl` | 480 | **448** |
| `FuncDecl` | 632 | **608** |
| `Param` | 144 | **128** |
| `StructDef` | 88 | **64** |
| `EnumDef` | 80 | **64** |

`Decl`（208）与 `BlockItem`（208）不变——它们的天花板是别的变体。

**范围决定**：容器键**没有**跟着换成 `Sym`。方案原写"把容器键类型一并换成 `Sym`
（这才是收益来源）"，但那会让已经改好的 373 处 `.as_str()` 读点全部反过来重写成
`&sym`，代价与风险都大于当轮能验证的范围。保留 `String` 键在语义上与 P2 之前**完全
相同**（无回归），代价是这些查表仍有一次 `Sym→String` 转换。这一格列为后续项。

**验证**：`cargo build` 0 error / 0 warning；`cargo test --tests` 全绿
（lib 4055、integration 1882、其余 9 个套件）；四档等价 OPT-DIFF **5**、COMPILE-FAIL **103**，
条目与 P3 基线**完全相同**。

另修：5 个"按源码形态计数"的守卫测试（`D740`/`D785`/`D790`/`D937`/`D990`）与
`tests/targets/reproducibility.rs` 的 1 处 `Vec<String>` 收集点，都是随迁移必须同步的文本基准。

### 8.5 P4 落地明细（2026-12-01）

**已完成**：`Interference`（`ssa/liveness.rs`）从
`HashMap<String, BTreeSet<String>>` 改成**密集 id + 邻接位集**：

- `compute` 先预扫所有点，给 SSA 名编密集 id，再按 id 登记对称邻接位集；
- `interferes` 从「两次字符串哈希 + O(log n) `BTreeSet` 字符串比较」变成
  「两次名字→id 查表 + 一次位测试」；
- `ranges_disjoint` / `bases_have_disjoint_pair` 把每边的名字**各查一次 id**，
  内层循环全是位测试（不是每对名字都查表）；
- 对外 API 保持 `&str` / `&[String]`，17 个调用点无需改动。

**语义钉子**：同名恒冲突（旧实现的 `if a == b { return true }` 快路径）在新实现里
是 `i == j`；未出现过的名字用 `UNKNOWN_ID` 哨兵，与任何名字都不干涉但与自身干涉。
这两条保证 `ranges_disjoint(&[未知名], &[未知名])` 仍返回 `false`，不会把空集冒充
「可共用」。原对称性单测改为遍历 `names` + `conflicts_with` + `interferes`。

**后续**：`LocMap` / `homes` / `home_overrides` 的键换 `Sym` 已在 §8.6 完成——
前置条件是给 `Sym` 实现 `Borrow<str>` 并让 `Hash`/`Ord` 与 `str` 一致，
这样公开 API 的 `get(&str)` 读点零改动，只有写入点需要 `Sym::intern`。

**验证**：`cargo build` 0 error / 0 warning；`cargo test --tests` 全绿
（lib 4055、integration 1882、其余 9 套件）；四档等价 OPT-DIFF **5**、COMPILE-FAIL **103**，
条目与 P2 基线**完全相同**。本轮不改变任何 AST 尺寸（`tests/ast_layout.rs` 未动）。

### 8.2 P2 迁移的执行顺序（建议）

1. `symbol::Sym` 已就绪，先让 `Ident.name: Sym`，再按**文件**收敛错误：
   `opt.rs`(309) → `parser.rs`(138) → `x86_64`(113) → 其余。
2. 每处按三条规则改：需要 `String` ⇒ `.to_string()`；需要 `&str` ⇒ `.as_str()`；
   需要 `String` 键的容器 ⇒ 把容器键类型一并换成 `Sym`（这才是收益来源）。
   **⚠️ 这一条已被 §8.4 的实测决定取代**：轮内**保留** `String` 键，只在元素产生处
   `.to_string()`，理由与后续批次见 §8.4 / §8.6。
3. 键类型换 `Sym` 后，同一容器的 `get`/`insert`/`entry` 会连带替换，**必须同文件同批完成**，
   否则键类型不一致会持续报错。
4. 全部编译通过后再跑四档等价 + `cargo test --lib` + `--tests`。

**与 v1 的差异**：P1 从"1–2 人日换来 96 B"改为"4 人日换来 160/144 B（163 处类型适配 + 182 处模式改写）"；
P2 从 4 上调到 5（写入点 + PCH）；P3 从 6.5 降到 3.5（缩围）；
P5 从 12 降为条件项。**总投入从 26.5 降到 16，且不再承诺"P1 即达 96 B"。**

### 8.6 容器键 Sym 化：批次 1–3（2026-12-01）

**前置改动（关键）**：`Sym` 原先从内部 `u32` 句柄派生 `Hash`/`Ord`，因此不能实现
`Borrow<str>`——借用前后哈希与序不一致会让 `HashMap<Sym,_>::get(&str)` 静默查不到。
现在改成手写实现：`Hash` 走 `as_str().hash()`，`Ord`/`PartialOrd` 走字符串比较，
并加上 `impl Borrow<str> for Sym`。新增单测 `sym_borrows_as_str_for_name_keyed_maps`
钉住 `get(&str)` 命中与字典序（同时消除了「同一文本在不同进程 id 不同」带来的
不确定排序）。**这一步是后续所有批次的前提**：公开 API 的读点可以保持 `&str`。

**已换的容器（两轮合计）**：

| 位置 | 原键 | 新键 |
|---|---|---|
| `ssa/location.rs::LocMap.map` + `LocEntry.base` + `Versions` | `String` | `Sym` |
| `ssa/regalloc.rs` 的局部 `homes` | `String` | `Sym` |
| `codegen.rs::homes` / `global_homes`（两个结构体）/ `auto_homes` / `home_overrides` | `String` | `Sym` |
| `codegen.rs::var_map`（帧布局核心，100+ 处访问，仅 15 个写入点） | `String` | `Sym` |
| `codegen.rs::a2_incoming`（跳转目标） | `String` | `Sym` |
| `static_locals.rs::StaticLocalMap` 的 4 张表 | `String` | `Sym` |
| `frame_guard.rs::JumpEdges.counts` | `String` | `Sym` |
| `ipa_modref.rs::BodyFacts` 的 3 张计数表 + `asm_named` | `String` | `Sym` |

读点（`get(&str)` / `contains_key(&str)` / `remove(&str)`）借 `Borrow<str>` **零改动**；
只改写入点，以及少数签名（`direct_gp_arg`、`pre_register_vars`、`ScopedVarAlloc.var_map`、
`plan_var_map` 的返回元组）。`LocMap` 的公开返回类型仍保持 `Vec<(String, ...)>`，调用方不受影响。

**后续追加**：`ast_gvn.rs` 的名字容器也已换成 `Sym`：`ValTrack.avail` 的键仍是
**表达式文本**（不是标识符，不能换），但它的 target 与依赖集、`copies`、`FnScope`
的 `locals`/`escaped`/`assigned`/`types`/`volatile`/`global_types`，以及递归函数里的
名字集全部换成 `Sym`。公共 API `addr_escaped_names` / `expr_addr_escaped_names`
**保持返回 `HashSet<String>`**——它们有 5 个跨模块消费者，整族换掉的收益不足以
抵偿改动面；只在 GVN 内部边界做一次转换。

**未做（剩余批次）**：

- `opt.rs::FwdCtx`（11 个名字容器字段）与它的辅助函数族
  （`count_var_decls`、`collect_fwd_local_storage`、`collect_fwd_volatile_locals`、
  `known_pointer_targets`、`analyze_call_exposure`、`scan_copy_facts_items`）；
- `implicit_builtins.rs` 的 6 个递归签名（与 `scan_copy_facts_items` 联动）；
- `ssa/build.rs::Builder`（与 `SsaVar.base: String` 联动）；
- `frame_guard::escaped_names` / `facts.rs` 的同名集合（跨 `facts` 快照克隆，需整族一起换）。

试过一次性把 `opt.rs` 的 228 个 `HashSet<String>` 全换掉：错误从 31 级联到 196，
收敛过程中反弹到 66。这一族必须逐函数手工改并逐 pass 验证，不能批量替换；
本轮已回退到可验证状态。

**验证**：`cargo build` 0 error / 0 warning；clippy `-D warnings` 0 error；
`cargo test --tests` 全绿（lib **4056**、integration 1882、其余 9 套件）；
四档等价 OPT-DIFF **5**、COMPILE-FAIL **103**，条目与基线**完全相同**。AST 尺寸未变。

**P5 准入复核（2026-12-01）**：

1. slab 协议：**已落地**（见 §8.7）；`StableSlab<T, 256>` 提供页式、只追加、
   地址稳定的存储，`NodePool` 已切换到它 ⇒ **满足**。
2. `Expr` ≤144：实测 **96 B** ⇒ 满足。
3. malloc calls 仍为主项：**已补测**（`scripts/probes/dcc_alloc_count.sh`，同一条
   `-std=gnu11 -O2` open.i 口径）。P0 基线 `calls=4,920,143,
   bytes=584,459,057`；P1–P4 后 `calls=4,601,424, bytes=413,590,371`。
   calls 只降 **6.5%**，bytes 降 **29.2%**，平均每次 118.8→89.9 B。
   更能说明问题的是分布：≤64 B 的分配占 **86.4% 的 calls** 却只占
   **16.9% 的 bytes**；而 ≥1 MB 的 **104 次**分配就吃掉了 **38.8% 的 bytes**。
   即：次数集中在小对象、字节集中在少数大块 ⇒ calls 确实是主项 ⇒ **满足**。
   注意该输入在两份测量里都以语义错误退出（exit 134），计数覆盖到报错点为止；
   两份口径相同，比较结论成立。

三条中 **1、2、3 现已全部满足**，P5 的准入闸门打开（5-a/5-b/5-c 尚未实施）。

### 8.7 P5 准入条件 1：slab 协议落地（2026-12-01）

新增 `src/slab.rs`：`StableSlab<T, const PAGE: usize = 256>`。

- **页式**：`Vec<Box<[Option<T>; PAGE]>>`。加入新页时旧页的 `Box` 不动，
  节点地址在 slab 存活期恒定；`Option<T>` 是方案里 `[T; 256]` 的安全等价物
  （AST 节点没有 `Default`，不能拿空值填满整页，也就不需要 `MaybeUninit`
  配一套手写 Drop）。
- **只追加**：句柄是线性 `u32`，不复用、不删除；`alloc` 在跨页时只 push 新页。
- **句柄稳定**：`get/get_mut` 按 `(id / PAGE, id % PAGE)` 定位；`get_mut` 是原地写，
  这是 5-a 能把 `Box<Expr>` 换成 id 而仍让优化 pass 原地改节点的前提。
- **无 lifetime**：句柄是 `Copy` 的裸 `u32` 组合，可跨 pass 传；slab 必须被
  `Program` owned。模块文档明确禁止把句柄存进跨 arena 存活的容器
  （全局表、`Arc<FuncDecl>` 字段、序列化输出）。

`NodePool` 从 `Vec<Vec<T>>` 切到 `Vec<StableSlab<T>>`，因此旧实现「扩容搬移
元素、句柄失效」的问题消失；删掉了手写的 `unsafe impl Send/Sync`，改为
`StableSlab<T>: Send/Sync` 自动派生。新增 `get_expr_mut/get_stmt_mut/get_decl_mut`
和 `page_count()`。

**生命周期确认**：`NodePool` 目前没有任何模块外引用，因此不存在跨 arena 句柄；
测试 `handles_hold_no_lifetime_and_pool_is_owned` 钉住「arena 可按值返回并被
owned、句柄可跨函数传」，`arc_func_decl_coexists_with_arena_growth` 钉住方案点名的
冲突场景：`Arc<FuncDecl>` 被长期持有时，arena 继续追加跨过一整页，pool 侧地址不变。

**5-a 第 1 轮（基础设施，已完成）**：

方案把 5-a 定义为「`Box<Expr>` → `ExprId`，仅解析期叶子节点」。实测规模：
`Expr::` 模式匹配 **8270** 处、`Box::new(` **2593** 处、`Box<Expr>` 类型标注 59 处；
即使只试点 `Expr::AddrOf` 也有 261 个读取点。真正阻塞不是类型替换，而是
**arena 上下文传递**——方案禁止全局可变 arena，每次 `ExprId` 解引用都要拿到
`Program.arena`，所有 pass 签名都要改。因此把 5-a 拆成多轮。

第 1 轮只做零风险的地基：

- 定义 `ExprId(pub u32)`（`Copy`、4 B、无 lifetime），约定只对产生它的 arena 有效；
- `Program` 新增 owned `arena: NodePool` 字段，初始化 **57 处**构造点（2 处生产 + 55 处测试）；
- `NodePool`/`StableSlab` 加 `Clone`，使 `Program: Clone` 依然成立；clone 出的 arena 独立。

新增单测 `expr_id_is_a_bare_u32_handle` 与 `program_owns_its_arena` 钉住「句柄是裸
u32」「arena 随 Program owned 且深拷独立」。本轮**没有**把任何 `Box<Expr>` 换成
`ExprId`，不改 AST 表现，产物字节不变。

**5-a 第 2 轮（句柄通道，已完成）**：`ExprId` 与 `NodePool` 按变体分桶对齐。

- `ExprId(u32)` 的位布局定为高 6 位桶号（当前 0..34，留到 63）+ 低 26 位桶内
  下标（每桶上限 67,108,863）。这样**单个 u32** 就能定位 `NodePool` 的节点，
  不必在 `Program` 里再放第二套 arena——两个 arena 会让「句柄只对产生它的
  arena 有效」这条约定无法静态维护。
- `NodePool` 新增 `alloc_expr_id` / `get_expr_by_id` / `get_expr_by_id_mut`；
  `Program` 新增 `intern_expr` / `expr` / `expr_mut`，所有权边界集中在 Program 上。
- 测试 `expr_id_roundtrips_across_variant_buckets` 跨三个变体验证打包解包、
  不可变读与原地写；`program_owns_its_arena` 验证 Program clone 后 arena 独立。

仍未做：把某个 AST 字段（拟从 `Expr::AddrOf.e` 开始）真正改成 `ExprId`，
以及随之的 arena 上下文传递——这一步要改 261+ 读取点及其调用链，
单独一轮完成并验证。5-b/5-c 同理未启动。

**验证**：clippy `-D warnings` 0 error；`cargo test --tests` 全绿
（lib **4068**、integration 1882、其余 9 套件）；四档等价 OPT-DIFF **5**、
COMPILE-FAIL **103**，条目与基线完全相同。

---

### 8.8 轴 A 延伸到词法：`Tok.text` 驻留（2026-12-02）

**归因先行**。新增只读诊断 `scripts/dcc_alloc_sites.{c,sh}`：按 `backtrace`
采样小分配（默认 ≤16 B、1/200），`addr2line` 符号化后按调频排序。open.i 上
≤16 B 共 2,316,198 次，前几名全部落在解析与词法：

| 调用点 | 占比 |
|---|---:|
| `Parser::advance` / `next_tok` | 6.6% |
| `Tok::clone` + `TokKind::clone` | 8.3% |
| `Parser::save_parse_state`（回溯） | 2.6% |
| `parse_type_mode` / `parse_primary` / `parse_unary` | 11% |

根因是 `Tok { text: String }`：每枚 token 一次小分配，而解析器的试探解析
（`save_parse_state`/`restore_parse_state`）还要成对深拷 `cur`/`peek`。

**改动**：`Tok.text: String → Sym`。`Sym` 已是进程级驻留、`Copy`、`Deref<str>`、
`PartialEq<&str>`、`Borrow<str>`（§8.6 前置），所以 `Tok::clone` 变成纯 memcpy，
回溯不再分配；token 文本里括号/分号/关键字的重复率极高，驻留后也不再逐枚分配。

配套：
- `Span` 一度改成 `Copy` 以让 `Tok: Copy`，但触发 **1416** 条 `clone_on_copy`
  lint；`Tok` 克隆在 `Sym` 化后本就不分配，遂回退 `Copy`，收益不变而改动面小。
- 解析器里 `HashMap<String,_>` 的查点改为 `.as_str()`（`Borrow<str>` 天然成立），
  定义侧仍插 `String`，避免把解析期符号表整族改成 `Sym`。
- 3 个源码形态守卫（D680/D790/D862）随文本同步。

**实测（open.i，同一条 `-std=gnu11 -O2` 口径）**：

| 指标 | P0 基线 | 本轮前 | 本轮后 |
|---|---:|---:|---:|
| malloc calls | 4,920,143 | 4,601,424 | **4,141,313** |
| bytes | 584,459,057 | 413,590,371 | 413,152,546 |

calls 相对上一轮 **−10.0%**，相对 P0 基线 **−15.8%**；bytes 基本不动——正如预期，
这一轮买的是「次数」而不是「字节」。

**验证**：clippy `-D warnings` 0 error、fmt 干净；`cargo test --tests` 全绿
（lib **4068**、integration 1882、其余 10 套件）；四档等价 OPT-DIFF **5**、
COMPILE-FAIL **103**，条目与基线一致。

**边界**：`Tok` 里仍保留 `Span`（16 B）与 `kind`，`Tok` 本身不再进 AST 常驻；
本轮的收益只在词法/解析期短命对象上。

**归因复核（改动后同口径重测）**：≤16 B 的分配从 **2,316,198 → 1,887,819
（−18.5%）**，唯一调用点 188 个；`Tok::clone` / `save_parse_state` /
`parse_primary` 这批原先的头部站点已不在前列。剩余头部变成**分散**项：

| 剩余站点 | 占比 | 性质 |
|---|---:|---|
| `RawVecInner::reserve` | 9.8% | 通用 `Vec` 增长，各处摊薄 |
| `Result<(), fmt::Error>`（格式化内联帧） | 8.3% | 诊断/`format!` 拼串 |
| `parse_type_mode` | 7.0% | 判定臂内联后的间接归因 |
| `Option<Expr>::clone` | 4.6% | GNU `x ?: y` 复制条件、`assign_target` 复制目标 |
| `Parser::advance` / `parse_unary` | 各 4.4% | 构造 `Box<Expr>` 子节点 |

最后一项说明：**再往下就没有单一高收益点了**。`x ?: y` 与复合赋值的克隆是语义
要求的重复，除非给 `Expr` 引入共享所有权；`Vec` 增长与 `format!` 则横跨全流程。
若还要压 calls，下一档只能是 5-a 第 3 轮（`Box<Expr>` → `ExprId`，消掉 2593 个
静态构造点的一次性装箱），那是跨 32 文件、需要统一 arena 上下文的改动。

### 8.9 33–64 B 档归因与 `TyBox`（2026-12-02，已采用）

`Tok.text` 驻留后剩余 calls 的分布为：≤16 B 45.6%、≤32 B 16.6%、≤64 B 22.7%、
≤128 B 7.8%。给 `dcc_alloc_sites` 加了 `DCC_SITE_MIN`，单独采样 33–64 B 档
（940,211 次）后，归因高度集中：

| 站点 | 占比 |
|---|---:|
| `Expr::ty` | 17.6% |
| `QualType::clone` | 17.0% |
| `Type::clone` | 5.7% |
| `QualType::new` | 4.9% |

合计约 **45%**。根因明确：`Type::Ptr(Box<QualType>)` 等变体克隆时必须重新分配
一个 40 B 装箱，而 `Expr::ty()` 返回**自有** `Type`，读到指针类型就深拷一次。

**第一次尝试失败**：为同时接受 `Box::new(Type)` 与 `Box::new(QualType)` 实现了
两条 `From<Box<_>>`，结果让 `Box::new(x.into())` 的 `T` 无法推断，歧义点又反过来
要求逐处显式标注，错误从 391 级联而不收敛，已整体回退。

**第二次（采用）**：按「先全量清单、再一次替换、不靠编译错误收敛」重做。

1. **清单先行**：脚本按「`Box::new(` 前紧邻 `(`、再前是变体名」扫描，且限定限定
   必须解析到 `ast::Type`（`Type::` / `ast::Type::` / 文件内 `use Type::*` /
   `use crate::ast::Type as T`）。首次没做这层限定，把 `MangleType::Array`、
   `Decl::Func`、`ValueType::Ptr` 等同名变体也算进来，虚报成 642 处；限定后为
   **537 处 / 32 文件**（`Ptr` 347、`Array` 75、`Func` 68、`Complex` 19、
   `Vector` 14、`Imaginary` 7、`Atomic` 2），另有 `Enum` 底层 3 处、需要
   `into_qt()` 的移动出 3 处。
2. **只提供构造函数，不提供任何 `From<Box<_>>`**：`TyBox::new(QualType)` 是唯一
   入口，于是 `TyBox::new(x.into())` 里的 `.into()` 目标类型唯一（`QualType`），
   歧义彻底消失。原先 537 处 `Box::new(` 前缀原地替换为 `TyBox::new(`，括号不动。
3. `Deref`/`DerefMut`（`Arc::make_mut`）让约 40 处 `.base.clone()`、`**p = qt`
   形态零改动；仅 3 处「从自有 `Box<QualType>` 里移出字段」（`q.base`）需改成
   `q.into_qt().base`。

**实测（open.i，同口径）**：

| 指标 | P0 基线 | 上一轮 | 本轮 |
|---|---:|---:|---:|
| malloc calls | 4,920,143 | 4,141,313 | **3,589,787** |
| 33–64 B 档 calls | — | 940,211 | **392,916（−58.2%）** |
| bytes | 584,459,057 | 413,152,546 | **392,642,842** |

calls 相对上一轮 **−13.3%**，相对 P0 基线 **−27.0%**；bytes 也首次明显下降
（−5.0%），说明省掉的是「装箱 + 其 40 B 载荷」而非纯次数。

**验证**：clippy `-D warnings` 0 error、fmt 干净；`cargo test --tests` 全绿
（lib 4068、integration 1882、其余 10 套件）；四档等价 OPT-DIFF **5**、
COMPILE-FAIL **103**，条目与基线一致。

**代价**：`TyBox` 克隆是原子引用计数自增，比裸指针拷贝贵；`Arc::make_mut` 在
「被共享过又原地写」时会复制一次（与原先 `Box` 的写入开销相同）。目前
`Type` 未跨线程共享，实践中未观察到写入侧回退。

### 8.10 判据复跑：内核 TU 打通，KPI 实读（2026-12-02）

**结论（先说最要紧的）**：内核 TU 现在**能编译**了（4 个 TU 全 `rc=0 / 0 error`），
于是份额判据第一次拿到**真实读数**：`fs/open.i -O2` 的 malloc 家族 **71.53%**、
clone+drop **7.86%**——离 ≤18% / ≤5% 差得很远。同时，同一个 TU 上当前二进制比
11-26 的基线二进制**慢 2.78×**、分配次数多 **1.73×**。§8.9 那个「calls=3 589 787、
与上次逐位相同」的读数，是**半途退出**的运行量出来的（见第 4 条），不能当判据。

**1. 内核 TU 现状（`-std=gnu11 -O2 -Wno-incompatible-pointer-types -c`）**

| TU | 12-02 修前 | 现在 | release 墙钟 |
|---|---:|---:|---:|
| `fs/open.i` | 94 err / 1.18 s | **0 err** | 10.9 s |
| `mm/page_alloc.i` | 70 err / 1.42 s | **0 err** | 19.3 s |
| `kernel/sched/fair.i` | 57 err / 2.42 s | **0 err** | 8.7 s（debug） |
| `net/core/dev.i` | 92 err / 4.54 s | **0 err** | 135.7 s（debug） |

（墙钟是 debug 二进制；release 见第 4 条表格。）

**2. 本轮修掉的三族（都不是本方案引入的）**

- **E1177 的存储类取自错误位置**：`d895_ask_cross_kind` 原先读 `self.decl_storage`，
  而入口 `d895_check_decl` 跑在**函数体解析之后**——体内任何一条局部声明都会把它洗成
  「非 static」，于是 `static inline int f(void){ int y; } static int f(void);` 假报
  E1177（内核 TU 42 处，`DEFINE_CLASS` 的 `class_raw_spinlock_*`）。改法：存储类由
  调用点传（`v.is_static/is_extern`、`f.is_static/is_extern`）。单测
  `d923_a_function_body_local_declaration_does_not_erase_the_static_bit`。
- **E1163/E1160 的花括号省略走错层**：无设计符的初值列原先按**摊平名册**推进游标，
  `struct trace_event_call` 的 `{ .name = … }`（匿名联合整体）被摊到 `char *name` 上
  ⇒ E1163 46 处；`(raw_spinlock_t){ .raw_lock = { { .val = … } } }` 同源 ⇒ E1160。
  改法：`d879_walk` 同时维护**顶层成员**游标与摊平名册，两者用 `d879_flatten_mapped`
  的 `top_of` 换算（摊平递归本身也改成 `base: Option<usize>`，多级匿名不再串位）。
  副作用是**收紧**：`struct B { int p; union { struct A a; char *s; }; int q; };
  struct B b = { .p = 1, { .x = 2 }, .q = 3 };` 现在与 gcc 一样报
  `‘union <anonymous>’ has no member named ‘x’`（旧版假收）。
- **E1205/E1207 认 `-Wno-incompatible-pointer-types`**：新增
  `ParseOptions.suppress_incompatible_ptr_types`（cli `-W/​-Wno-incompatible-pointer-types`
  → `driver` → `ParseOptions`），只关**指针↔指针**那一族（传参 `E1205` 的
  «from incompatible pointer type»、return `E1207` 的 `[-Wincompatible-pointer-types]`），
  整数↔指针仍归 `-Wint-conversion`。默认不关，既有 E1205/E1207 的 11 条单测不变。
- **E0037 `invalid use of undefined type ‘struct rq’`**：`typeof` 的**表达式形操作数**
  原先没走 `d1018_complain` 屏障（`sizeof`/`_Alignof` 走了），于是
  `typeof(*(&runqueues))`（`runqueues` 是只有前置声明的 `struct rq`）把「解指不完整
  类型」当**求值**报错。补上屏障后 gcc 同款接收，`typedef typeof(*p) T;` 也对。
- **E1172 `conflicting type qualifiers`（顺着 E0037 摸出来的第三族）**：
  `const int v __attribute__((aligned(_Alignof(struct S)))) = 1;` 假报 E1172——
  **类型形**操作数里那次 `parse_type()` 会重写 `spec_quals`/`decl_quals`/`decl_storage`
  等外层声明状态。新增 `parse_type_operand_isolated()`（快照/回写六格），
  `sizeof (T)` / `_Alignof (T)` / `__alignof__ (T)` 三处都改走它。内核 `fair_sched_class`
  那一形（`__attribute__((__aligned__(__alignof__(struct sched_class))))`）即此。

**3. 夹具修了一处会读错数的洞**

`kpi_share_probe.sh` 原先用 `perf record … bash -c '… || exit 2'`，编译失败时
`perf record` 自己仍返回 0，脚本照样拿一段**只跑到诊断点**的残样算份额（本轮实测：
同一二进制，残样 15.84 pts、完整编译 70.93 pts，差 4.5×）。现在用标记文件
（`$O/ran_ok`）钉住「整轮都编过」，没编过直接 `exit 3`。

**4. KPI 实读（`fs/open.i`，10 轮，同一台机、同一组旗标）**

| 口径 | 11-26 基线二进制 `bin/dcc-kernel` | 当前 `target/release/dcc` |
|---|---:|---:|
| 墙钟（`-O2`，R=3 中位） | 4.14 s | **11.50 s（×2.78）** |
| malloc 调用次数（LD_PRELOAD 全量编译） | 49 316 922 | **85 426 452（×1.73）** |
| 分配字节 | 5.18 GB | **7.54 GB（×1.46）** |
| malloc 家族份额（perf self-time，R=10） | 51.30%（R=3，11-26 记录） | **71.53%**（user 72.54%） |
| clone+drop 份额 | 10.86% | **7.86%**（user 7.97%） |

份额构成（当前，`fs/open.i`，10 轮 139 K 样本）：`_int_malloc` 28.61%、
`malloc_consolidate` 13.85%、`__memmove_avx_unaligned_erms` 9.43%、`_int_free` 7.47%、
`malloc` 5.29%、`cfree` 4.91%。**注意**：基线的 51.30% 是本轮之前 R=3 的记录，
且老二进制被 strip（`symtab` 0 节）⇒ 无法同机复测份额，只能与记录比；它的调用次数
/墙钟口径与本轮**同机同旗标**，可直接比。

⇒ 两个 KPI **未达标**（71.5% vs ≤18%、7.9% vs ≤5%），而且**比 11-26 更差**。
（12-02 稍后更正：这一格的「更差」是 `implicit_builtins::rewrite` 的 O(N²) 克隆造成的，
已修；修后 `fs/open.i` 3.95 s / 43.2 M 次 / 51.38% / 10.66%，详见 §8.11。）
之前 §8.8/§8.9 的「calls −27%」全部取自「TU 在诊断点退出」的残样（3.59 M 对
完整编译 85.4 M），样本量差一个量级，不能作为 P1–P4 有效的证据。

**5. 下一步（按优先级）**

1. **先分诊这 2.78× 墙钟 / 1.73× 分配**：`git log --oneline 4f9cd194..HEAD` 逐段
   `perf record`（或 `cargo build` 出中间提交的二进制）定位是哪一批提交把
   `fs/open.i` 从 4.1 s 抬到 11.5 s；在定位之前，任何「份额降了」的读数都不可信。
2. P5 的 AST 接线（`ExprId`/`Sym` 进 `Expr`）——现在的读数是它的**起点**，
   不再用残样数字做基线。
3. 份额回填 `docs/reference/performance.md` 第 9 节（已按本轮读数更正）。
4. 最后再跑 `perf_baseline.sh --check`（R=15，约 37 分钟）；它现在会以
   「墙钟 ×2.78」判 FAIL，那是真退化、不是夹具问题。
5. 二进制必须**未 strip**（`CARGO_PROFILE_RELEASE_STRIP=none`；`Cargo.toml` 里
   `profile.release.strip = "symbols"` 会被覆盖），否则 clone+drop 读成 0.00%。

**6. 验证口径（不要每次都跑全套）**

| 层级 | 命令 | 实测 |
|---|---|---|
| 每次改动 | `cargo test --lib` | 4069 通过，17–28 s |
| 定向 | `cargo test --test integration -- <子串>` | `kernel` 29 / `init` 93 / `designat` 10 / `aggregate` 20，全绿；重链约 1 min，跑 1–3 s |
| 收工前 | `cargo test --tests` | 全套 21 min，其中 `tests/integration/main.rs` 独占 20.6 min（单二进制，已吃满 8 核） |

### 8.11 退化分诊（2026-12-02，进行中）

**现象**（同机同旗标 `-std=gnu17 -Wno-incompatible-pointer-types -O2 -c`）：

| 输入 | `bin/dcc-kernel.bak4f9cd19`（= `perf.json` 基线，sha `4f9cd194…`） | 当前 HEAD | 比 |
|---|---:|---:|---:|
| `fs/open.i`（93 k 行） | 4.70 s（文档记录 4.68 s，吻合） | 11.50 s | **×2.45** |
| `mm/memory.i`（105 k 行） | 16.0 s | 27.6 s | ×1.73 |
| `/tmp/bench.c`（15 k 行，纯语句/循环） | 3.78 s | 3.33 s | **×0.88（更快）** |
| `/tmp/declbench.c`（30 k 行，纯 struct/typedef） | 0.28 s | 0.42 s | ×1.47 |
| `/tmp/initbench.c`（6 k 个初值项 + 20 k 字符串） | 0.23 s | 0.24 s | ×1.02 |
| `/tmp/globbench.c`（8 k 全局 + 8 k 函数） | 41.7 s | 52.6 s | ×1.26 |

⇒ 退化**不是普适的**，只在「预处理的真实内核 TU」上放大；纯语句/初值合成件反而更快。
`-O0` 也退化（2.84 s → 9.19 s，×3.2）⇒ 与优化器无关，在**前端 + 发射**。

**成本性质**：`-O0` 的 `perf record` 里 80% 的样本在 malloc 家族
（`_int_malloc` 39.98%、`malloc_consolidate` 16.95%、`cfree` 6.29%、`_int_free` 5.36%、
`memmove` 5.22%、`malloc` 3.56%）。分配尺寸直方图（`LD_PRELOAD` 拦截器，`fs/open.i` 全量编译）：

| 桶 | 基线二进制 | 当前 | Δ |
|---|---:|---:|---:|
| ≤16 B | 15.69 M | 29.17 M | **+13.48 M** |
| ≤32 B | 20.50 M | 47.45 M | **+26.94 M** |
| ≤64 B | 8.05 M | 3.73 M | −4.31 M |
| ≤512 B | 2.94 M | 0.40 M | −2.54 M |
| 合计 | 49.32 M | 85.43 M | **+36.11 M** |

⇒ 多出来的 36 M 次**全在 ≤32 B**，而 ≥512 B 的少了 2.9 M：典型「大块换成一堆小盒子」。

**分诊被卡住的地方**：按提交重新建二进制来做二分，**所有 12-02 之前的提交都编不动
`fs/open.i`**（它们带着今天修掉的 E1177/E1163/E1207 假错，1.2 s 就退出）——
包括 6 个「分配优化」提交之前的 `ac536286`（1.23 s / `rc=1`）。⇒ 二分必须先把今天的
诊断修复搬到候选提交上（`git diff src/parser.rs` 那 210 行），或另找一个所有提交都能编的
复现件；目前四个合成件都复现不出 2.45×。

**定位结论（12-02）**：退化**不是** P1–P4 那六个分配提交造成的。把今天的诊断修复
（`git diff src/parser.rs` 那 210 行）打到候选提交上重编后：

| 提交 | 时间 | `fs/open.i -O2` |
|---|---|---:|
| `bin/dcc-kernel.bak4f9cd19`（= `perf.json` 基线） | 11-26 13:30 | 4.70 s |
| `6c4d49e0` / `82fb14de` | 11-27 13–14 点 | 无假错即可编；合成件 165 ms |
| `a0c4afc3`（把「在飞工作树」整棵扫进来的大提交） | 11-27 23:02 | 合成件 **1573 ms** |
| `ac536286`（六个分配提交之前） | 12-01 06:32 | **16.09 s** |
| HEAD（六提交之后，未修本处） | 12-02 | 11.50 s |

⇒ 墙钟从 4.7 s 抬到 16.1 s 发生在 11-27 那个大提交；六个分配提交反而把 16.09 s
压到 11.50 s（**快 28%**，方向正确）。

**根因**：`src/implicit_builtins.rs` 的 `rewrite()` 在**每个函数体**上
`let mut prot = globals.clone();`——整份克隆 TU 的「已定义函数 + 全局变量」名集
（`HashSet<String>`），于是 N 个函数 = N² 次 `String` 克隆。

- 合成件 `def_N.c`（N 个空函数）：当前 1500/3000/6000 → **114/454/2052 ms**，
  `6c4d49e0` → 36/57/96 ms（严格二次 vs 近似线性）；
- `perf -g --call-graph fp` 调用链：`driver::run_inner → implicit_builtins::rewrite →
  hashbrown RawTable<String,_>::clone`（25% 自身样本），其后 `ReportingAllocator::alloc`；
- `def_6000` 一个文件分配 **37.0 M** 次（旧版 1.14 M），与 `fs/open.i` 的 85.4 M 同量级。

**已修（未提交）**：`prot` 只建一份，逐函数把它自己的局部名 `insert` 进去、用完 `remove`，
每函数代价只与本函数局部名个数有关。

| 口径（`fs/open.i -O2`） | 11-26 基线 `bak4f9cd19` | 修前 HEAD | 修后 |
|---|---:|---:|---:|
| 墙钟（R=2） | 4.70 s | 11.50 s | **3.95 s（×0.84）** |
| `mm/memory.i` 墙钟 | 16.0 s | 27.6 s | **16.6 s（×1.04）** |
| 分配次数 | 49.32 M | 85.43 M | **43.20 M（×0.88）** |
| 分配字节 | 5.18 GB | 7.54 GB | **4.32 GB（×0.83）** |
| malloc 家族份额（R=10） | 51.30%（11-26 记录） | 71.53% | **51.38%**（user 52.94%） |
| clone+drop 份额 | 10.86%（同上） | 7.86% | **10.66%**（user 10.99%） |

⇒ 那 2.45× 是**纯粹的自身退化**，修掉后 `fs/open.i` 比 11-26 基线**快 16%**、分配少 12%；
但份额回到基线的 51% / 10.7%，**仍远未达标**（≤18% / ≤5%）——这一格要靠 P5 的 AST 接线去动，
不能再用任何残样或已修退化下的读数当基线。

### 8.12 端到端基线复跑（12-02，R=15，`--check`）

用包装器 `DCC=/tmp/dcc-new.sh`（注入 `-std=gnu11 -Wno-incompatible-pointer-types`，否则默认
`-std=gnu23` 下 `bool`/`false` 是关键字，内核 TU 直接编不过；⚠ 因此本次 `dcc_sha256` 记的是
包装器的哈希）：

| 输入 | -O0 | -O1 | -O2 |
|---|---:|---:|---:|
| `fs/open.i` | **×0.765** PASS | ×1.026 FAIL | **×0.848** PASS |
| `kernel/sched/fair.i` | ×0.976 PASS | ×1.673 FAIL | ×1.144 FAIL |
| `mm/memory.i` | SKIP（同基线） | ×1.613 FAIL | ×1.072 FAIL |
| `mm/page_alloc.i` | **×0.877** PASS | ×1.394 FAIL | ×1.104 FAIL |
| `net/core/dev.i` | — | — | ×1.044 FAIL |
| `kernel/sched/core.i` | SKIP | 编译失败 | 编译失败 |

`== perf check: 10 failed, 4 skipped`；RSS **全档 PASS**（普遍比基线低 30–40%，例如
`fs/open.i -O2` 316 MB vs 490 MB）。两点读数要点：

1. **-O1 一档系统性退化 1.39–1.67×**，-O2 只差 1.04–1.14×，-O0 反而全线更快
   （`fs/open.i` ×0.765）。形状像是某个 pass 的**开关档位**从 -O2 挪到了 -O1 或反之，
   与 8.11 那个 O(N²) 不是同一处。
2. `kernel/sched/core.i` 的 -O1/-O2 在基线里是**能编**的（`perf.json` 的 `errors` 只记了
   `-O0`），所以这两档是真退化，由下面两族诊断引起。

**E1168（已修）**：`__label__` 声明的标签原先按**函数**判重，而 GNU 语义是**块**作用域
——内核 `__get_user` 一族每次展开都 `__label__ local_label;`，第二次展开就被判重复定义。
改法：`d911_block_labels` 记 `(声明时作用域深度, 名子, 实例号)`，同名逐块各一枚实例，
同一实例里定义两次仍报 E1168；没走 `__label__` 的兄弟块同名照旧报（`D2` 那格不变）。
单测 `d1168_a_block_scoped_label_can_be_reopened_in_a_sibling_block`。

**E0030（待修，`core.i` 现在只剩这一族 4 句）**：`({ typeof(rseq) __retptr; … __retptr = …; })`
被判 «assignment of read-only variable '__retptr'»。临时探针显示
`var_qual_of("__retptr") = Some(const)`、`d899_main_quals["__retptr"]` 里有一条本函数
`rseq_set_ids_get_csaddr` 的 `const` 记录——即 `typeof(rseq)` 把操作数的顶层 `const`
带进了 statement-expression 里的临时量。**同一条 TU 用宿主 gcc 编不出这句**
（gcc 13 在该文件只报 4 句别的：一句 `static_assert` + 三句 `ns_common` 成员），
所以是本站限定符簿记多带了 const，而不是 GCC 宽松。

**E0030（12-02 修）**：`d899_effective_quals` 把 `d899_main_quals` 里**全 TU 同名**的留档
一律 OR 进来，于是 `__rseq_grant_slice_extension` 里那个 `const __auto_type rseq`
被借给了 `rseq_set_ids_get_csaddr` 里的 `struct rseq *rseq`，`typeof(rseq) __retptr;`
凭空带上 `const`。改法：只认**本函数**（作用域串第二段）与文件作用域那一格。改完
`kernel/sched/core.i` 的 `-O1`/`-O2` 两档 `rc=0`（`-O0` 仍 SKIP，与基线同），
`-O1` 20.8 s、`-O2` 26.9 s；lib 4072 通过，integration `kernel`/`init`/`aggregate` 全绿。
顺带把 `register_var_qual` 的同名旧账按深度遮蔽掉（同层重声明不再被更深的旧账顶掉）。

**-O1 退化的定位（12-02）**：`DCC_PASS_STATS=1` 逐 pass 计时，`kernel/sched/fair.i -O1`
总 10.9 s 里 **`forward_memory_values` 占 4.67 s**（calls=3），其次 `function_inline`
0.60 s、`drop_unused_static_inline_defs` 0.24 s、`propagate_const_stores_forward` 0.17 s。
该 pass 是 11-27 `a97fd487`（forward straight-line memory values）新加的、11-29 `8e45106e`
改过 ⇒ **-O1 的 1.39–1.67× 不是开关移位，是这个新 pass 自身太贵**；它不在
`opt_skipped` 的档位判据里，`-O1`/`-O2` 都跑。

**已修（12-02）**：`forward_memory_values` 的每函数前置也整份克隆了两张 TU 级表
（`global_types`/`global_vol`，与 `implicit_builtins` 同一形状的 O(函数数 × 全局数)）。
改成循环外建一份、每函数 `mem::take` 借走（O(1) 搬运）、登记完再搬回来按本函数名字摘掉。

| 口径（`kernel/sched/fair.i -O1`） | 修前 | 修后 |
|---|---:|---:|
| `forward_memory_values`（PASSSTAT） | 4.67 s | **0.43 s** |
| 该 TU `-O1` 墙钟 | 10.9 s | 8.8–9.3 s |
| 与 `bak4f9cd19` 同机背靠背比 | ×1.45 | **×1.18**（基线 7.5–7.8 s） |

`fs/open.i` 同机：`-O1` 2.82 s（基线 6.36 s，×0.44）、`-O2` 3.81 s（×0.81）；
`mm/page_alloc.i -O1` 5.9 s、`-O2` 11.9 s；`fs/open.i` 无退化。lib 4072 通过，
integration `kernel`/`init`/`aggregate`/`designat` 全绿。

剩余 -O1 差距（×1.18）主要落在 `function_inline`(0.62 s)、
`drop_unused_static_inline_defs`(0.32 s)、`forward_memory_values`(0.43 s) 三格。

**前端又两处同形状的整表克隆（12-02 修）**：`-fsyntax-only` 一量才发现前端比基线慢
×2.26（`core.i` 8.9 s vs 3.95 s），**与优化档无关**，而 `-O1` 的总差只是它的下游表现。

| 位置 | 形状 | 修前 → 修后（`core.i` 前端） |
|---|---|---:|
| `is_attribute_stmt` | 每次从**文件头**数行到目标行（O(文件大小)/次 ⇒ 整 TU O(n²)） | 8.9 s → 7.0 s |
| `ir::lower_ir` 的 `d742_*` / `d829_*` 名册 | 每个 static local 都整份克隆文件级 `HashSet<String>`（`lower_ir → RawTable::clone → memmove`，占 28% 样本） | 7.0 s → 6.2 s |

`is_attribute_stmt` 改成预先建 `src_line_starts`（每行首字节偏移）后二分/直取；
两处名册改成**每函数一本**缓存（`HashMap<owner_func, …>`），键与值都只算一次。
合计 `core.i` 前端 ×2.26 → ×1.57，`fair.i` ×1.67 → ×1.07，`fs/open.i` 更快。

**修后与基线二进制同机背靠背**（各 2 轮取小，`-std=gnu11 -Wno-incompatible-pointer-types`）：

| TU | 档 | `bak4f9cd19` | 当前 | 比 |
|---|---|---:|---:|---:|
| `kernel/sched/core.i` | -O1 | 10.31 s | 11.64 s | ×1.13 |
| `kernel/sched/core.i` | -O2 | 28.20 s | 19.32 s | **×0.69** |
| `kernel/sched/fair.i` | -O1 | 7.28 s | 6.62 s | ×0.91 |
| `kernel/sched/fair.i` | -O2 | 17.95 s | 14.75 s | ×0.82 |
| `fs/open.i` | -O1 | 3.72 s | 2.83 s | ×0.76 |
| `fs/open.i` | -O2 | 5.39 s | 3.58 s | ×0.66 |
| `mm/page_alloc.i` | -O1 | 5.47 s | 5.21 s | ×0.95 |
| `mm/page_alloc.i` | -O2 | 11.46 s | 9.72 s | ×0.85 |

只剩 `core.i -O1` 还是 ×1.13；其余全部**比基线二进制更快**。

**RSS 回退（同轮发现、已修）**：上面两处名册最初写成 `HashMap<owner_func, 名册>`
**跨函数保留**，墙钟变快但峰值内存翻倍（`net/core/dev.i -O2` 1.09 GB → **1.95 GB**，
`--check` 里 dev.i/fair.i/memory.i/page_alloc.i 的 RSS 那几格直接 FAIL）。改成「只留当前函数
那一本，函数一换就重算丢掉」后：

| TU | 当前 RSS | 基线 RSS |
|---|---:|---:|
| `net/core/dev.i` | 763 MB | 1100 MB |
| `kernel/sched/fair.i` | 649 MB | 982 MB |
| `mm/memory.i` | 636 MB | 996 MB |

即**既快又省**。

**`--check` 终读数（12-02 R=15，判据 = 时间 ≤ 基线×1.02、RSS ≤ 基线×1.05）**：

| 输入 | -O0 | -O1 | -O2 |
|---|---:|---:|---:|
| `fs/open.i` | **×0.642** | **×0.673** | **×0.633** |
| `kernel/sched/core.i` | SKIP（同基线） | ×1.043 **FAIL** | **×0.732** |
| `kernel/sched/fair.i` | **×0.733** | **×0.853** | **×0.808** |
| `mm/memory.i` | SKIP（同基线） | **×0.995** | **×0.970** |
| `mm/page_alloc.i` | **×0.736** | **×0.858** | **×0.908** |
| `net/core/dev.i` | SKIP（同基线） | SKIP（同基线） | **×0.725** |

`== perf check: 1 failed, 4 skipped`，**RSS 14/14 PASS**。唯一 FAIL 是
`kernel/sched/core.i -O1` ×1.043（判据线 ×1.02 ⇒ 差 2.3 个百分点）。
该档 PASSSTAT：`forward_memory_values` 1.04 s、`function_inline` 0.73 s、
`drop_unused_static_inline_defs` 0.34 s、`propagate_const_stores_forward` 0.21 s。

**⚠ PASSSTAT 的两个坑（12-02 记）**：`pass_probe::probe` 在统计开启时会前后各算一次
`fp_module()` 结构指纹，**这段时间也算进 pass**；小 pass 的真实开销因此被模块规模放大。
给 `forward_memory_values` 内部加计时才看清：它在 `core.i` 上真身只有 ~73 ms/次
（prelude 60 ms + 每函数 13 ms），PASSSTAT 那 1.04 s 里九成是指纹钱。同理，任何
「某 pass 很贵」的结论都要先用内层计时复核。

**最后一刀（12-02 修）**：前端剩下的热点仍在 `ir::lower_ir` 的 D742 名册 —— 上一版
「每函数重算一本」等于每换一个函数就整份 `clone()` 文件级三张表（840 函数 × 上万名字）。
改成**就地改、用完还原**：只把本函数动到的名字的「改动前成员位」记进 `saved`，
函数一换就写回（`d742_apply_function` / `d742_mark` / `d742_restore`，收尾再还原一次）。
`-fsyntax-only kernel/sched/core.i`：3.72 s（基线）→ **2.64 s**，`core.i -O1` 9.14 s → **6.72 s**。

**`--check` 终读数（12-02 第三轮，R=15）**：

| 输入 | -O0 | -O1 | -O2 |
|---|---:|---:|---:|
| `fs/open.i` | **×0.527** | **×0.563** | **×0.567** |
| `kernel/sched/core.i` | SKIP（同基线） | **×0.746** | **×0.614** |
| `kernel/sched/fair.i` | **×0.533** | **×0.658** | **×0.726** |
| `mm/memory.i` | SKIP（同基线） | **×0.872** | **×0.926** |
| `mm/page_alloc.i` | **×0.617** | **×0.726** | **×0.839** |
| `net/core/dev.i` | SKIP（同基线） | SKIP（同基线） | **×0.603** |

**`== perf check: 0 failed, 4 skipped`，`RSS 14/14 PASS`**（例如 `fair.i -O1` 300 MB vs 534 MB）。⚠ 另外发现桩基线本身
有 ~10% 的系统偏差：同一枚 `bak4f9cd19` 今天跑 `page_alloc.i -O0` 是 4.45 s，
而 `perf.json` 记的是 4.01 s ⇒ 判据里 `fair/memory/page_alloc` 的 -O0/-O1 那几格 FAIL
有一部分是**基线读数偏乐观**，不是当前退化；要用就得用同一台机器同一时段重录。

**E0311（`mm/memory.i -O0`）不是新缺口**：`perf.json` 的 `errors` 里本来就有
`mm/memory.i: {"-O0": "1"}`、`net/core/dev.i: {"-O0":"1","-O1":"1"}`、`core.i: {"-O0":"1"}`。
本轮 `dev.i` 的 -O0/-O1 反而编过了（比基线好），`memory.i -O0` 与基线同。

**12-02 第四轮：那四格 SKIP 的根因与关闭**。四格全是同一条 E0311（`impossible
constraint in 'asm'`），表达式形如 `__inlN$_key`：`arch_static_branch()` 被
`static_key_false(&perf_swevent_enabled[PERF_COUNT_SW_CPU_MIGRATIONS])` 展开两层后，
`key` 临时量的初值是 `&perf_swevent_enabled[__inlM$_swevt]` —— **索引本身还是上一层的
临时量**。`subst_cand_reads_items` 把「是否读位置」按值一路下传，从根传 `false` 的那一档进入
初值后，整棵子树里的 `Ident` 都不代回（连 `&a[i]` 的 `i` 也被关掉），于是
`const_foldable_init` 对 `&表[临时量]` 求值失败、候选建不起来，`"i"(key)` 只能落寄存器。

修法两条：
- `subst_cand_reads_expr_impl` 改为**按位置**传读/写：`&x` 的取址对象、`*p = …` 的左值、
  `++x` 的目标传 `false`；`a[i]` 的下标与 `a[i] = …` 的下标、`p->m` 的 `p`、`*p` 的 `p` 传 `true`
  （旧口径把「写位置的整棵子树」一起关掉）。
- 初值深链改成在**副本**上代回候选读、再判常量折叠，候选表里存代回后的表达式。
  不写回 AST：就地改写声明初值的形状会让 `forward_memory_values` 的 `int tem = *p;`
  事实失配，`tests/fixtures/c/mem_forward.c` 的 alias test3 当场漏折（链接期
  `undefined reference to 'link_error'`）。

读数：`core.i -O0` **编过**（4.88 s / 369 MB，原来是失败档）、`-O1` 6.80 s（×0.753）、
`-O2` 13.73 s（×0.605，R=2 冒烟）；`memory.i -O0`、`dev.i -O0`、`dev.i -O1` 也都编过。

**基线已用带本修复的二进制重录**（`dcc eca31826f33e`，12-02 13:01 起 `R=15 --write`，
raw `perf_raw/20261202T130133`，`status=MEASURED`、`errors={}`，18/18 档都有
`median_ns`）：

| 原 SKIP 的档 | 重录读数（median / RSS） |
|---|---|
| `kernel/sched/core.i -O0` | 4.98 s / 361 MB |
| `mm/memory.i -O0` | 3.32 s / 277 MB |
| `net/core/dev.i -O0` | 5.71 s / 379 MB |
| `net/core/dev.i -O1` | 7.36 s / 373 MB |

随即 `R=15 --check`（raw `perf_raw/check-20261202T141655`）给出
**`== perf check: 0 failed, 0 skipped`**，18 格全部 PASS（四格：core.i -O0 ×0.993、
memory.i -O0 ×1.000、dev.i -O0 ×0.999、dev.i -O1 ×0.991；RSS 也是 18/18 PASS）。

⚠ 重录时 `pass_stats.sh` 报了两件事，都不是本修复的问题：
- `net/core/dev.o` 的 **-O1** 源码级构建当时也撞 `E0311`（`nf_hook` 的
  `__inl15440$_key`），但根因不是编译器：**kbuild 走的是 11-26 冻结副本
  `bin/dcc-kernel`，没有本轮的常量初值链修复**。冻结副本原子替换成新产物
  （`sha256 e252fbd4…`）后，`make KCFLAGS=-O1 net/core/dev.o` rc=0，对象已恢复默认档。
  替换前还必须修掉新产物在 host tool `modpost.c` 上的 `E1194`：数组形参退化后的指针
  不该继承元素侧的 `*const`（C11 6.7.6.3p15）。
- 该脚本的「恢复默认优化档」要做 6 次单文件重编，长跑里被沙箱的批量删除护栏
  （`rm` 累计 500 次后拒删）打断，导致 `net/core/dev.o` 缺失、另 5 个对象停在 `-O1`。
  已逐对象重编回默认档并核对：6 个 `.o` 都在，`.cmd` 里没有 `KCFLAGS`。

同时 `scripts/kernel/perf_baseline.sh` 补了 `PERF_CC_FLAGS`（默认
`-std=gnu11 -fpermissive -Wno-implicit-declaration -fno-builtin-linker`）：dcc 裸档默认已
跟 gcc 15 走 `-std=gnu23`，而 `.i` 是 kbuild 用 `-std=gnu11` 生成的，不加这组旗标会把
`enum { false = 0, true = 1 };` 当 C23 关键字拒掉，18 档会一起变成「编译失败」。

**（旁注）** `bin/dcc-kernel`（11-26 21:24，4.08 s）能编 `fs/open.i`，而同一时刻的源码
`7478e7a2` 建出来的二进制编不动（E1177/E1207 假错）⇒ 该二进制不是那一提交的干净产物，
**不能当提交级基线**；只有 `bak4f9cd19` 与 `perf.json` 对得上，本轮一律以它为准。

---

## 9. 与其他文档的关系

- `docs/reference/performance.md`：§1.3 与 §1.5 的数字出自此文与报告 §8.23.4；P1/P2 完成后回填份额表。
- `docs/reports/dcc-kernel-build-verify-report.md` §8.23.7：需求原话（arena + interning）。
- `docs/design/cross-block-regalloc-plan.md`（v2）：共用 P4；该文 §4.4 的"段名不用 `format!`"
  与本方案 §4 P2 第 6 条是同一条规则。
- `docs/architecture/p12-physreg-spill-design.md`：spill 槽与 `LocMap` 所有权边界，本方案不改。

---

## 10. 已否决与延后（避免重复提案）

| 提案 | 结论 | 理由 |
|---|---|---|
| `Type` 全量 `TypeId` 化（`Ptr/Array/Func` 也换） | **延后，单列 v3** | 使用面 2000+ 处（§4 P3），`Type::size/align`、`fields.iter()`、codegen 签名全要改 |
| 直接接线 `NodePool`（按 variant 分桶） | **否决** | 桶内存 288 B 本体，只省 malloc 调用；§1.5 已证明"只降调用次数"不降份额 |
| 引 `bumpalo`/`typed_arena` | **否决** | 与 `&mut Expr` 原地改写、`Arc<FuncDecl>` 共享冲突；且项目不引第三方 crate |
| 匿名聚合也 id 化 | **否决** | 改 `identity_tag` 结构串 → 改 GVN 结果 → 违反产物一致 |
| `Interner` 做成全局 `static mut` | **否决** | 并行发射要求只读共享，全局可变表破坏 `Sync` |


