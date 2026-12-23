# dcc 架构级性能重构方案（v2：收益优先）

> 状态：v2，2026-12-03，代码基线 `b76d90e6`。替换 v1（v1 为"先驳再立、防守优先"，本版把**提升性能**作为第一目标重排）。
> 事实来源：`docs/reference/performance.md`、`docs/design/alloc-arena-interning-plan.md`、`docs/reports/dcc-kernel-build-verify-report.md`，以及本文作者的现场实测（标注"本文实测 · 2026-12-03"）。
> 不改任何源码；本文只交付方案与判据。所有命令可直接复制执行。

---

## 一页速览

- **主 KPI 一句话**：内核 warm 编译时间 **< GCC/2**（`docs/reference/performance.md:73-77`）。**现状：`fs/open.i` -O2 = dcc 2.64 s vs gcc 0.66 s = ×4.0，-O1 = ×3.0**（2026-12-03 实测，gcc 腿已进 `perf.json`，§9.1），距目标还需再快约 6–8×。
- **"每 pass 克隆 AST"若真去实现，不会提速**——它已经是现状（39 处 `run_pass` 全部原地改写，唯一整模块 `clone()` 是正确性断言副本）。这一条收益 **0**，见 §1。
- **但"clone 面"值得打**，只是对象不同：**"每函数复制整表"** 已抓到两次，实测 **−26.5%**（D742 名册）与 **−66%**（`implicit_builtins::rewrite` 的 `globals.clone()`）。见 §1.3。
- **最大单一开销是分配**：内核 TU 口径 malloc 家族 **51.38%**、clone+drop **10.66%**（12-02 读数，待按新基线重测）；单 TU 分配 **27.17 M 次 / 2.97 GB**（2026-12-03 重录，§9.2）——比 12-02 记录的 43.20 M 少 37%。
- **尺子已修（2026-12-03）**：`perf.json` 现在有 `gcc_ns`/`ratio_dcc_gcc`（L0-a）；`alloc_count/open-i.raw` 已按 rc=0 完整编译重录并带 `.meta`（L0-b，旧 4.92 M 是残样）；PASSSTAT 复测出真实热点（L0-c）。三项见 §9。

---

## §0 性能记分卡

### 0.1 主 KPI：内核 warm 编译时间 < GCC/2

仓库既有定义（`docs/reference/performance.md:73-77`）：内核编译时间（warm）目标 `< GCC/2`；二进制大小与 GCC 同档；诊断每条 <200 字符。
问题在于**这个 KPI 从来没有被实测过**：`scripts/kernel/perf_baseline.sh --check` 的判据是"相对 dcc 自身冻结基线不退化"（`:637` 时间 ≤基线×1.02、`:650` RSS ≤基线×1.05），`scripts/baselines/perf.json` 的字段里**没有 gcc 侧读数**（顶层键：`dcc/dcc_sha256/inputs/measurements/metric/rounds/...`）。

主 KPI 已进夹具（`perf_baseline.sh` 的 gcc 腿，§9.1）。2026-12-03 实测（同机，`fs/open.i` vs 同一条 `.cmd` 的 `fs/open.c`）：

| 档 | dcc | gcc | dcc/gcc | 目标 | 状态 |
|---|---:|---:|---:|---:|---|
| -O0 | 1.54 s | **不可测** | — | — | gcc `rc=1`：`impossible constraint in ‘asm’`（`compiler_types.h:596`）——内核 TU 在 `-O0` 下 gcc 自己也编不了 |
| -O1 | 1.68 s | 0.56 s | **×3.01** | ≤0.28 s | 可用 |
| -O2 | 2.64 s | 0.66 s | **×3.98** | ≤0.33 s | 可用 |

口径必须写清楚，否则这行数字会被误用：

- dcc 编的是 **kbuild 预处理后的 `.i`**（93 k 行）；gcc 编的是**原始 `.c`** + 同一条 `.cmd` 里的全套旗标（`cwd=/root/build-gcc-ref`，即 `O=` 目录，否则相对 `-I` 找不到 `include/generated`）。两边不是同一工作负载，只用于回答"量级差多少"。
- 直接把 `.i` 喂给宿主 gcc **会失败**：`fs/open.i:55340: static assertion failed: "sizeof(struct filename) % 64 == 0"`（randstruct/配置相关）。所以 gcc 腿只能走 `.c + .cmd`。
- gcc 腿对 `-Werror*` 一律去掉再计时（否则 `-O0` 在 `fs/open.c:196` 撞 `-Werror=return-type`，一行没编完就退出，量到的是失败时间）；去掉与否记在 `gcc_werror_disabled`。

历史对照（同一 TU，dcc 自己）：`perf.json` 冻结基线 4.70 s（11-26），当前 2.68 s ≈ 基线的 ×0.57，与 `perf_baseline.sh --check` 的 ×0.527–0.567 自洽。

### 0.2 副 KPI（不得因提速而退步）

| 指标 | 现状 | 判据 | 来源 |
|---|---|---|---|
| 分配次数 / 字节（`fs/open.i -O2` 完整编译） | **27.17 M / 2.97 GB**（2026-12-03 重录） | 不高于基线；两列都要报 | `alloc_count/open-i.raw` + `.meta`（§9.2） |
| malloc 家族份额 | **51.38%** | ≤18% | `performance.md:183-195` |
| clone+drop 份额 | **10.66%** | ≤5% | 同上 |
| 编译时间比（`-O2/-O0`） | ×1.02–×1.08 | ≤2.3× | `torture_ratio.sh` |
| 帧 adjusted 总和 / p95 | 351808 B / 304 B | ratchet 不退化 | `frame_baseline.sh` |
| 帧 dcc/gcc 比值 | 4.28× | 目标 1.3×（当前**只报不判红**） | 报告 §8.23.7 |
| 二进制大小 | `.text` 有读数（`perf.json` 的 `median_text_bytes`），**a.out 总大小未与 gcc 对比** | 与 GCC 同档 | §7.1 代码尺寸护栏仅比自身基线 ⇒ 待 L0 补 |

### 0.3 计分规则（防止"数字好看但结论错"）

1. **双记**：任何"提速"必须同时给（a）墙钟 median（R≥15，同机同时段）与（b）分配次数/字节（LD_PRELOAD 全量计数）。只报一项不算。
2. **份额与墙钟不可互证**：份额降了墙钟可能不降；墙钟降了份额几乎不动。两个方向都有实测反例（§6.1）。
3. **口径单一**：份额只用"内核 TU 口径"（51.38%/10.66%），禁止与 torture60 口径（2.39%/0.49%）混读——两者差 20–50 倍。
4. **基线不可自签**：刷新基线走独立 job；被测构建里禁止 `--write` 后再 `--check`。
5. **rc=0 才计数**：编译失败/中途退出的样本（"残样"）一律丢弃，用标记文件钉住整轮跑完。

### 0.4 明确不做（性能视角）

| 不做 | 理由 |
|---|---|
| "停止每 pass 克隆 AST" | 已实现，收益 0（§1.1） |
| 重做 SSA / φ / 图着色 / LTO | 已具备；跨块分配方案已结案 M1 |
| 新建 RSS 预算机制 | `perf_baseline.sh --check` 已内建 4096 MB + `W1018` 判红 |
| 再砍 AST 节点尺寸（P1/P2/P3 那类） | 已做完：`Expr` 288→**96**、`Stmt` 624→**160**、`Decl` 704→**208**（`tests/ast_layout.rs:37-56`）。v1 引用的 288/624/704/864 是**旧值** |
| 以"份额降到 18%"作为 P1 目标 | 站点已分散，单点收益 ≤5.8 pts；18% 需要 P5 级结构改造 |

---

## §1 正面回答："每 pass 克隆 AST"若实现，会不会提速

### 1.1 三段式判定

**命题**：当前每个 pass 拿一份 AST clone；改成"一份不可变 AST + side table"能省下 27% malloc + 11% clone。

**源码事实**：

1. `src/opt.rs` 共 **39 处** `run_pass(...)` 调用（`grep -c 'run_pass(' src/opt.rs` = 39），pass 签名统一为 `fn(&mut Module)`，**原地改写**。
2. 全仓唯一的整模块 `module.clone()` 在 `src/opt.rs:790-798`：`fn gate_check_noop(name, module, f)`——只在 `DCC_GATE_CHECK=1` 时把 module 复制一份，用它在副本上再跑一遍 pass，断言"门判定为 skip 时产物指纹不变"。这是**正确性断言**，不是优化路径。
3. `src/opt.rs:1190-1193` 的注释把这件事写死了："借而不是克隆（克隆会把整棵 AST 再抄一份，正是要避免的那种开销）"。

**判定**：**收益 0，不立项。** 该项若写进台账，等于把已完成的优化再做一遍。

### 1.2 反事实：如果当初没做，会损失什么

不必猜——这笔账在本仓已经以另一种形式出现过。若真按"每 pass 克隆"实现，额外分配量是 `39 × N_nodes`（`N_nodes` = 单 TU 的 AST 节点数），而单次分配就是 96–208 B 的 `Expr`/`Stmt`/`Decl`：

- 参考量级：整轮完整编译 43.20 M 次分配（4.32 GB）里，AST 构造只占一部分 ⇒ 39 遍整树复制会把"次数"和"字节"同时抬到 GB 级；这正是 11-27 那次 `prot = globals.clone()` 退化的形态（`fs/open.i` 4.70 s → 11.50 s，§1.3）。
- 结论：**今天这块钱已经不在账上**，所以无法通过"去掉克隆"再赚一次。要在同一维度继续赚，只能减少"节点创建/销毁次数"与"节点字节"。

### 1.3 但 clone 面确实值钱：两个已实测的正例

这两例都**不是** AST clone，而是"每函数复制整表"，收益比任何单个 pass 微优化都大：

| 正例 | 形态 | 实测 |
|---|---|---|
| **D742 名册**（`src/ir.rs:2647/2673/2684`，`d742_apply_function`/`d742_mark`/`d742_restore`） | `ir::lower_ir` 的 D742 名册原先"每换一个函数就整份 `clone()` 文件级三张表"（840 函数 × 上万名字）；改成就地改、只记本函数动过的成员位、函数一换就还原 | `kernel/sched/core.i -fsyntax-only` 3.72 → **2.64 s（−29%）**；`core.i -O1` 9.14 → **6.72 s（−26.5%）** |
| **`implicit_builtins::rewrite`** | 每个函数体执行 `let mut prot = globals.clone();`（整份"已定义函数 + 全局变量"名集）⇒ N 个函数 N² 次 `String` 克隆 | `fs/open.i -O2` 11.50 → **3.95 s（−66%）**；分配 85.43 M → **43.20 M（−49%）**；字节 7.54 → 4.32 GB |

### 1.4 可复用规则（这条进规范，不进台账）

> **要找的是"每函数/每 pass 复制整表/整册"，不是"复制 AST"。**

判据（可直接跑）：

```bash
cd /root/dcc
# 1) 每函数作用域内的整表 clone：函数体循环里出现 clone() 且类型是 HashMap/HashSet/Vec<String>
grep -rn --include='*.rs' -B3 'let mut .*= .*\.clone();' src/ | grep -A3 'for ' | head -40
# 2) 已知的两处"整表"入口（D742 已改，implicit_builtins 已改）——回归检查它们不要退回 clone
grep -n 'd742_apply_function\|d742_restore' src/ir.rs
grep -n 'prot\b' src/implicit_builtins.rs | head -20
# 3) 其余仍存在的整表复制：facts 进 Rc、SSA 分支窄化（见 §2.4）
grep -n 'facts.clone()' src/opt.rs
```

判定标准：**一次 clone 的字节数 ≈ 表大小 × 元素数**，而不是"一次 O(1) 复制"。只有前者值得动。

---

## §2 归因：51.38% 到底是什么

### 2.1 宏观构成（glibc 侧）

`fs/open.i`（R=10，139 K 样本）的 malloc 家族构成：`_int_malloc` **28.61%**、`malloc_consolidate` **13.85%**、`__memmove_avx_unaligned_erms` **9.43%**、`_int_free` **7.47%**、`malloc` **5.29%**、`cfree` **4.91%**。

按驱动因素拆成两类，这决定了"砍次数"和"砍字节"各自能买到多少：

| 驱动 | 组成 | 合计 | 对应手段 |
|---|---|---:|---|
| **次数驱动** | `_int_malloc` + `_int_free` + `cfree` + `malloc` | **≈46 pts** | 减少分配/释放次数（复用、arena、避免临时 String） |
| **字节驱动** | `memmove` + `malloc_consolidate` | **≈23 pts** | 减少单次尺寸/拷贝量（瘦身、避免整表复制） |

⚠ 该构成取自 **71.53% 时期**；当前份额已回到 51.38%，比例需在 L0 复测（不得直接用 46/23 这两个数做预算）。

### 2.2 站点级（最近一次可靠归因）

`Tok` 文本驻留后、`TyBox` 之前（`alloc-arena-interning-plan.md:837-852`）的剩余头部站点，口径是**占分配次数**：

| 站点 | 占比 | 性质 |
|---|---:|---|
| `RawVecInner::reserve` | 9.8% | 通用 `Vec` 增长，全流程摊薄 |
| `Result<(), fmt::Error>`（格式化内联帧） | 8.3% | 诊断/`format!` 拼串 |
| `parse_type_mode` | 7.0% | 判定臂内联后的间接归因 |
| `Option<Expr>::clone` | 4.6% | GNU `x ?: y` 复制条件、`assign_target` 复制目标 |
| `Parser::advance` / `parse_unary` | 各 4.4% | 构造 `Box<Expr>` 子节点 |

此后 `TyBox`（`Type` 的 `Box<QualType>` → 原子共享）把 33–64 B 档砍掉 **−58.2%**（940,211 → 392,916 次），所以上表**必须复测**后才能当预算用。

### 2.3 单 pass 热点（2026-12-03 复测，已不再是“待测”）

> **2026-12-09 更新**：下表已被 §9.10 的三 TU 复测取代。`forward_memory_values` 经 §9.7 的
> 每函数克隆修复后从 409 ms 降到 95 ms，不再是第二大项；`function_inline` 仍是第一；
> `dev.i -O2` 上第二大项是**命中 0 次的 `fold_nonnull_aggregate_conditions`（1012 ms）**。
> 引用预算请用 §9.10 的表。


`kernel/sched/fair.i -O1` 当前总 **5.24 s**（release；12-02 记录是 10.9 s，差的那半是 `implicit_builtins` 的 O(N²)）。`DCC_PASS_STATS=1` 的 26 个 pass 合计 **2.16 s（41%）**，其余是前端/IR 下降/发射。前六名：

| pass | ms | calls | 命中% |
|---|---:|---:|---:|
| `function_inline` | **625.2** | 1 | 100 |
| `forward_memory_values` | **409.2** | 3 | 100 |
| `drop_unused_static_inline_defs` | 269.1 | 1 | 100 |
| `propagate_const_stores_forward` | 180.2 | 3 | 100 |
| `fold_constant_branches` | 139.0 | 5 | 20 |
| `function_inline#2` | 108.7 | 1 | 100 |

三条结论：

1. **历史读数 4.67 s 是指纹钱**：`forward_memory_values` 真身 **409 ms**（3 次调用 ≈136 ms/次）。`pass_probe.rs:72-77` 已把 `fp_module()` 移出计时，所以今天可以信 PASSSTAT 的单 pass 时间（但**总时长**仍被 2×指纹抬高，不作墙钟结论）。
2. **最贵的是内联**：`function_inline` + `function_inline#2` = **734 ms，占该 TU 时长 14%**。但 L1 第一轮证明**这笔钱不能靠预算砍**（§9.4）：预算旋钮在 `fair.i` 上根本不 bind，被拒的候选会回落到 `ExprSubst` 产出同样代码，而 `__always_inline` 是正确性依赖（`DCC_OPT_SKIP=function_inline` 直接 `rc=1`）。⇒ 下一步是**进 pass 内部计时**（候选扫描 vs 强制展开），不是调预算。
3. `forward_memory_values` 仍值得动（7.8%），但优先级低于内联。

### 2.4 结构性项（真实存在、量级待测）

| 项 | 位置 | 形态 | 待测 |
|---|---|---|---|
| facts 整表 clone | `src/opt.rs:899-902`（`run_ssa_passes`） | `facts.materialize_all(source)` 后 `facts.clone()` 装入 thread_local `Rc<ModuleFacts>`；`ModuleFacts.funcs: HashMap<String, FuncFacts>`，`FuncFacts` 含 6 个集合 ⇒ 一次 O(函数数×集合) 深拷贝 | 字节/次数（未测） |
| SSA 分支窄化 clone | `src/opt.rs:9851-9852`（`fwd_stmt`）、`:14148` 等（`narrow_stmt`） | `HashMap<String, MemVal>` 整表复制（**不是** `ModuleFacts`，量级较小但按分支数放大） | 次数占比 |
| GVN 每轮重建表 | `src/ssa/passes.rs:5633` | 每轮重算 `collect_defs`/`var_table`/`rpo_order`/`preds` 并重建 `out_table`；SCCP/VRP/JT 均 ≤16 轮全量重扫 | 每轮耗时 |
| 节点 arena 未接线 | `tests/ast_layout.rs`；`src/ir.rs` | `StableSlab`/`ExprId` 已落地，但**没有任何 AST 字段改用 `ExprId`**（P5 未开始） | 准入条件已满足 |
| 内联预算 | `opt.rs:16939`（ALWAYS=4000）、`:16616-16626`（EXPR_SPLICE 1200 节点/TU）、`:18004`（per-caller 800） | 内联在编译时间上是**负收益**，只能被预算约束 | 预算与墙钟的关系 |

### 2.5 已知缺口（本文明确"不知道"的）

1. `N_nodes`（单 TU AST 节点数）没有直接读数。
2. 27.17 M 次里 `malloc/calloc/realloc` 的拆分（拦截器把 realloc 同时计入 calls；`open-i.raw` 显示 frees/reallocs 为旁挂列：26.6 M frees / 0.48 M reallocs）。
3. `TyBox` 之后的站点分布。
4. ~~`forward_memory_values` 的真实单次耗时~~（已测：409 ms / 3 次，§2.3）。
5. facts 整表 clone 在 `sched/core.i`（840 函数）上的实际字节数——最可能是"看不见的大象"。

---

## §3 工作项台账（按预期收益/成本排序）

排序公式（写死，避免拍脑袋）：

```
预期 self-time 收益 ≈ Σ(被消除的分配/拷贝所占 self-time) × 可消除比例
预期墙钟收益      ≈ 预期 self-time 收益 × 传导系数(0.5–0.8)
```

"可消除比例"与"传导系数"都必须标 **实测** 或 **假设**；标假设的，P0 之后要回填实测。

### L0 修尺子（0 收益，但解锁全部判据）

#### L0-a `perf.json` 增加 gcc 列（S，1 人日）— ✅ 已完成（§9.1）

- **现状**：`perf_baseline.sh --check` 只有 dcc 自身基线（`:637`/`:650`），`perf.json` 无 gcc 字段；主 KPI 不可判定。
- **做法**：以 gcc 参考树的 `.cmd` 为真源取旗标，`cwd=O=`、替换 `-o /tmp/...`、按档覆盖 `-O*`，跑 3 次取 median，写 `gcc_ms`/`dcc_ms`/`ratio`；**必须记录 rc 与 flag diff**（本次实测 `-O0` 腿 rc=1，说明强改档位会破坏旗标组合）。
- **目标**：`perf.json` 每格含 `dcc_ms`、`gcc_ms`、`gcc_rc`、`ratio`、`ratio_target`（0.5）。
- **判据**：
  ```bash
  python3 -c "import json;d=json.load(open('scripts/baselines/perf.json'));\
  m=d['measurements']['fs/open.i']['-O2'];print(m.get('gcc_ms'),m.get('ratio'))"
  # 期望：非 None，且 ratio ≈ dcc_ms/gcc_ms
  ```
- **风险**：`-O0/-O1` 腿可能与 `.cmd` 旗标冲突（本次已见 rc=1）⇒ 冲突时**记 NULL 并标原因**，不许用失败样本的时间。

#### L0-b 重录分配基线（S，0.5 人日）— ✅ 已完成（§9.2）

- **现状**：`scripts/baselines/alloc_count/open-i.raw` 原先记 `calls=4,920,143`（"跑到诊断点就退出"的残样），重录后为 **27,173,848**（3 轮均值，逐轮一致）。用残样当基线，任何"−27% 分配"都是假的（§8.9 的 −27% 就是这么来的）。
- **做法**：`LD_PRELOAD=scripts/dcc_alloc_sites.so` + `kpi_share_probe.sh` 已有的 `ran_ok` 标记纪律；基线文件写明 `rc=0`、命令、sha、日期。
- **目标**：`alloc_count/open-i.raw` 首行是完整编译读数，旁边有 `open-i.meta` 记 `rc=0`/命令/二进制 sha。
- **判据**：`head -1 scripts/baselines/alloc_count/open-i.raw` 与 `open-i.meta` 的 `binary_sha256` 都指向当前二进制；calls 与 `performance.md` 的读数同量级（今天 27.17 M）。

#### L0-c PASSSTAT 结论纪律 + 热点复测（S，0.5 人日）— ✅ 已完成（§9.3、§2.3）

- **现状**：指纹已移出计时（`pass_probe.rs:72-77`），但 `DCC_PASS_STATS=1` 仍会**额外**跑 2×`fp_module()`，抬高总时长；历史读数（4.67 s / 1.04 s）来源存疑。
- **做法**：①文档与判据里写死"PASSSTAT 的总时长不作墙钟结论，只看 pass 间相对占比"；②复测 `forward_memory_values`（fair.i -O1/-O2、core.i），与内层计时交叉验证。
- **判据**：给出 `fair.i -O1` 的 pass 占比表，前三名合计 >50% 或 <30% 都要能解释。

### L1 单 pass 热点治理（预期最大；M，2–3 人日，已由 L0-c 定量）— 🟡 第一轮负结果（§9.4）；2026-12-09 续：N2 已做、N3 负结果，见 §9.10.1；下一步 N4/N9

- **病灶**：`function_inline` + `#2` = **734 ms / fair.i -O1 的 14%**（实测）；`forward_memory_values` **409 ms / 7.8%**。
- **内联预算路线已否**（§9.4）：`DCC_INLINE_TU_NODES` / `DCC_INLINE_BODY_TU_NODES` 两个旋钮已落地（默认关闭、产物零变化），但在 `fair.i` 上不 bind；在 `open.i` 上能 bind 却**不改墙钟也不改产物**（被拒候选回落 `ExprSubst`）；`DCC_OPT_SKIP=function_inline` 直接 `rc=1`（`impossible constraint in 'asm'`）⇒ 强制内联不可裁。
- **内部计时已做（§9.5）**：`#visit` 递归占 544 ms / 76%，`#snapshot` 56 ms、`#table` 33 ms；按 callee memo 两处纯计算后**收益在噪声内**（−2.6% / +1.7%），产物逐字节不变。⇒ 内联这条线到此为止，剩下的 544 ms 需要算法级改写（跳过无候选函数/合并遍历），收益上限 ~0.5 s，优先级低于 `forward_memory_values`。
- **改后的做法**：①`forward_memory_values` 加廉价门 + worklist 化（409 ms 仍是最大可执行项）；②`drop_unused_static_inline_defs`（269 ms）改单趟引用计数；③内联只在"合并两个通道的一次遍历"上再试一次。
- **触及**：`src/opt.rs`（`inline_decision` 与调用点的 probe、`cost_limit`）、`src/opt.rs` 的 `forward_memory_values` 入口与 `opt_skipped` 表。
- **目标**：`fair.i -O1` ≤**3.92 s**（干净墙钟基线 **4.45 s** 的 −12%；旧目标 4.6 s 是按含 PASSSTAT 的 5.24 s 定的，已被实测推翻）。
- **预期**：`forward_memory_values` 压 1/3 ⇒ 136 ms；`drop_unused_static_inline_defs` 压 1/4 ⇒ 67 ms；合计约 **−4.5%**（该 TU）。内联那 734 ms 在内部计时出来之前**不给预期**。
- **判据**：
  ```bash
  DCC_PASS_STATS=1 ./target/release/dcc -std=gnu11 -fpermissive -O1 \
    -c /root/build-7.1-all/kernel/sched/fair.i -o /tmp/f.o 2>&1 | grep PASSSTAT | sort -t'|' -k3 -rn | head -5
  ```
- **回滚**：该 pass 的档位开关（`opt_skipped` 判据）单独回退，不影响其他 pass。

### L2 清扫剩余"整表 clone"（M，2–3 人日）— ✅ 已测否（§9.7：整表 clone 仅 0.1 ms，不改造；真正的 215 ms 在 fmv 的每函数克隆，已修）

- **病灶**：`opt.rs:899-902` 的 `facts.clone()`；`opt.rs:9851-9852` 的窄化 clone；GVN 每轮重建表。
- **触及**：`src/opt.rs`（`run_ssa_passes`、`fwd_stmt`、`narrow_stmt`）、`src/facts.rs`（`install`/overlay）、`src/ssa/passes.rs`（GVN 表维护）。
- **做法**：①`install(Rc::new(facts))` 改为移动（`materialize_all` 之后原值不再需要）；②SSA 窄化改 overlay（只记被改键）；③GVN 的 `out_table` 增量维护、RPO/defs 一次算好。
- **目标**：facts 整表 clone 次数 1→0/每 SSA 入口；GVN 每轮表重建 0 次。
- **预期**：参照 D742 的 −26.5% 与 implicit_builtins 的 −66%，但对象更小 ⇒ **−5~−12%**（假设：整表复制在剩余时间中占 10–25%，P0 校准）。
- **判据**：
  ```bash
  grep -n 'facts.clone()' src/opt.rs          # 期望 0 命中
  grep -n 'install(Rc::new' src/opt.rs        # 期望看到 moved 而非 clone
  R=15 bash scripts/kernel/perf_baseline.sh --check   # 期望 PASS 且 median ≤0.98
  ```
- **回滚**：`DCC_FACTS_RC=0`（新开关）走旧克隆路径。

### L3 三小刀：reserve / format / Option clone（M，2 人日）

- **病灶**：§2.2 的 9.8% + 8.3% + 4.6%（次数口径）。
- **触及**：`src/parser.rs`/`src/ast.rs`（`Vec` 预留）、`src/diagnostics.rs` 与各 `format!` 站点（延迟格式化）、`src/parser.rs`（`x ?: y` 与 `assign_target`）、`src/opt.rs`（GNU 条件表达式复制）。
- **做法**：①`reserve` → `reserve_with` 预估；②诊断延迟格式化（先存结构化参数，最后才拼串；错误路径才格式化）；③`x ?: y` / `assign_target` 改共享只读表达式（`Arc<Expr>` 或借用节点）。
- **目标**：calls −10%；该项 self-time 份额 ≤8 pts。
- **预期**：`51.38 × (9.8+8.3+4.6)% × 50% ≈ 5.8 pts` self-time ⇒ 墙钟 **3–5%**（传导 0.5–0.8）。**假设**：这三类站点可消除一半；**实测**待 L0-b 基线。
- **判据**：L0-b 的 calls 计数前后差 ≥10%，且 `-O2` 墙钟不退化。
- **风险**：`Arc` 化会引入原子操作（`TyBox` 的经验：克隆变贵）；若新增分配 > 消除分配即回退。

### L4 节点 arena 接线（L，5+ 人日，条件项）

- **现状**：`StableSlab`/`ExprId`/`Program.arena` 已落地，AST 字段**一个都没接**（alloc-arena §8.7/§8.10）。
- **触及**：`src/ast.rs`（`Expr`/`Box<Expr>` 字段）、`src/node_pool.rs`（`StableSlab`）、解析器与所有构造点（2593 处）、`src/opt.rs`/`src/ssa/*`（读路径）。
- **做法**：按 P5 的"5-a 第 3 轮"（`Box<Expr>` → `ExprId`，2593 个静态构造点、跨 32 文件）。
- **目标**：calls −20~30%（方案原目标）。
- **预期**：**墙钟未知**——P1–P4 已经证明"次数降了墙钟未必降"（−49% 次数只换回 −66% 墙钟那一次是 O(N²) 特例）。必须先过 L0-b 的判据再投。
- **判据**：`calls` 与 `wall` 双降；只降 calls 不降 wall ⇒ 不合并。

### L5 内联预算收紧（M，1–2 人日）

- **病灶**：`ALWAYS=4000`、`SINGLE_SITE=100000`、`EXPR_SPLICE 1200 节点/TU`——内联是"用编译时间换运行时间"，而主 KPI 是编译时间。
- **触及**：`src/opt.rs`（`cost_limit`、`EXPR_SPLICE_NODES_LEFT`、`INLINE_ARM_BODY_NODES_DEFAULT`）。
- **做法**：给内联加**每 TU 总预算**（按节点数或墙钟），并记录"被预算挡掉的候选数"。
- **预期**：`-O2` 墙钟 **−3~−8%**；**代价**：目标码可能退化（帧/密度），必须同时报帧与 `.text` 两列。
- **判据**：`DCC_INLINE_BUDGET=...` 前后 `-O2` 墙钟与帧 adjusted 总和双列对比。
- **回滚**：预算默认不开，只在"编译时间优先"模式下启用。

### L6 目标码与帧（副目标，L，不在主收益表）

- **现状**：帧 dcc/gcc 4.28×（目标 1.3×）；`--check` 只做 ratchet；`--check-ratio` 不存在。
- **触及**：`scripts/kernel/frame_baseline.sh`、`scripts/baselines/frames.json`、`src/codegen/x86_64/emit/func_setup.rs`（槽复用）。
- **做法**：先加比值门（否则退步无人拦），再谈整函数栈槽复用与 aarch64 回收。
- **位置**：**不进主 KPI**。它服务于 kselftest 与启动链，不服务"编译时间"。

---

## §4 路线与"第一个数字"

| 阶段 | 内容 | 人日 | 出口条件（可判定） |
|---|---|---:|---|
| **P0** 修尺子 | L0-a/b/c | 2 | ✅ **已完成（2026-12-03）**：①`perf.json` 有 `gcc_ns`/`ratio_dcc_gcc`（-O2 ×4.0）；②`alloc_count` 是 rc=0 的 27.17 M 基线 + `.meta`；③pass 占比表落地（内联 734 ms、fwd 409 ms） |
| **P1** 第一个数字 | L1 + L2 | 4–6 | `fs/open.i -O2` ≤2.39 s（2.66 s 的 −10%）；`fair.i -O1` ≤3.92 s（4.45 s 的 −12%）；`calls` 不升 |
| **P2** 结构性收益 | L3 + L4 | 7+ | calls ≤35 M（−20%）；份额 ≤40 pts；墙钟同步下降（否则停） |
| **P3** 权衡项 | L5 + L6 | 3+ | 内联预算有开关与两列读数；帧比值门落地 |

```mermaid
graph LR
  A[L0-a gcc 列] --> B[L0-c 热点复测]
  A --> C[L0-b 分配基线重录]
  B --> D[L1 单 pass 热点]
  C --> E[L2 整表 clone 清扫]
  E --> F[L3 三小刀]
  F --> G[L4 节点 arena]
  D --> H[L5 内联预算]
  G --> I[L6 帧/目标码 副目标]
```

**第一个数字已经出现**（P0 完成）："dcc/gcc = ×4.0（-O2）/ ×3.0（-O1）"与"最贵 pass 是内联（734 ms）"。P1 结束（4–6 人日）时出现第一个**墙钟下降**——在此之前不要宣布任何"提速"。

---

## §5 判据命令（可直接跑）

```bash
cd /root/dcc
# 0) 内核 .i 是 gnu11 预处理的；直接喂 dcc 必须带同一组旗标
CCF='-std=gnu11 -fpermissive -Wno-implicit-declaration -fno-builtin-linker'

# 1) 主 KPI 的 dcc 腿（R=3，取 rc=0）
for r in 1 2 3; do
  /usr/bin/env python3 - "$r" <<'PY'
import subprocess,sys,time
t=time.perf_counter()
r=subprocess.run(["./target/release/dcc","-std=gnu11","-fpermissive",
  "-Wno-implicit-declaration","-fno-builtin-linker","-O2","-c",
  "/root/build-7.1-all/fs/open.i","-o","/tmp/o.o"],capture_output=True)
print(f"dcc -O2 run{sys.argv[1]}: {time.perf_counter()-t:.2f}s rc={r.returncode}")
PY
done

# 2) 主 KPI 的 gcc 腿（.cmd 真源；cwd 必须是 O= 目录）
python3 - <<'PY'
import re,shlex,subprocess,time
s=open("/root/build-gcc-ref/fs/.open.o.cmd",errors="replace").read()
cmd=re.search(r'savedcmd_[^\n]*?=\s*(.*)',s).group(1).replace("\\\n"," ")
argv=shlex.split(cmd.split(";")[0]); argv[argv.index("-o")+1]="/tmp/g.o"
t=time.perf_counter(); r=subprocess.run(argv,cwd="/root/build-gcc-ref",capture_output=True)
print(f"gcc -O2: {time.perf_counter()-t:.2f}s rc={r.returncode}");
print("rc!=0 时读数作废：",r.stderr[:200].decode(errors="replace"))
PY

# 3) 分配次数/字节（完整编译；rc≠0 会被脚本自己拒掉）
DCC_ALLOC_REPS=3 bash scripts/probes/dcc_alloc_count.sh open-i -- \
  ./target/release/dcc $CCF -O2 -c -o /tmp/open.o /root/build-7.1-all/fs/open.i
head -1 scripts/baselines/alloc_count/open-i.raw   # 期望 calls≈43.2e6（旧文件是 4.92e6 残样）

# 3b) 站点级归因（采样，只到 ≤16 B 档；不是全量计数）
DCC_SITE_RATE=5 bash scripts/probes/dcc_alloc_sites.sh -- ./target/release/dcc $CCF -O2 \
  -c /root/build-7.1-all/fs/open.i -o /tmp/o.o
head -3 /tmp/dcc_alloc_sites/sites.raw

# 4) pass 占比（只看相对占比，不看总时长）
DCC_PASS_STATS=1 ./target/release/dcc $CCF -O1 \
  -c /root/build-7.1-all/kernel/sched/fair.i -o /tmp/f.o 2>&1 | grep PASSSTAT | head -10

# 5) 回归门（相对自身基线；R=15 才有结论）
R=15 bash scripts/kernel/perf_baseline.sh --check
```

---

## §6 双向失效与回滚

### 6.1 两个方向的实测反例（这就是为什么必须双记）

| 形态 | 实例 | 数据 | 教训 |
|---|---|---|---|
| **墙钟降、份额不降** | D742 名册就地改 | `core.i -O1` 9.14→6.72 s（−26.5%），而 malloc 份额 51.30%→51.38% | 省的是"拷贝字节/系统调用"，不是"分配次数占比"；只看份额会判它无效 |
| **份额不动、单次成本降** | W11–W16 | `_int_malloc` 单次成本 7 578→2 696 样本，CPU ×1.018–1.048，份额未动 | 只报 CPU 会让它显得没有价值；只报份额又会高估 |

### 6.2 读数被夹具污染（已发生的三次）

| 事件 | 现象 | 处置 |
|---|---|---|
| **残样** | `alloc_count/open-i.raw` 4.92 M vs 完整编译 43.20 M（×8.8，12-02 读数；今天重录为 27.17 M）；§8.9 的"−27% calls"来自残样 | L0-b：`ran_ok` 标记 + rc=0 + `.meta` |
| **perf 夹具假成功** | `perf record` 包住 `bash -c '…'` 时，内层编译失败、`perf record` 仍返回 0（残样照样被统计） | `kpi_share_probe.sh` 已加 `ran_ok` 标记文件 |
| **PASSSTAT 指纹** | 指纹时间曾被计入 pass（对外报 1.04 s，真身 73 ms） | 当前代码已修（`pass_probe.rs:72-77`）；历史读数需复测 |

### 6.3 基线与噪声

- 桩基线自身有 ~10% 系统偏差（`page_alloc.i -O0` 4.45 s vs `perf.json` 4.01 s）⇒ 跨时段比较一律作废，重录前先同机同档跑一次。
- `-O1` 曾出现 1.39–1.67× 的系统性退化，根因是新 pass（`forward_memory_values`）而非档位漂移 ⇒ 看到"整档退化"先怀疑**新增 pass**，不是先怀疑 allocator。

### 6.4 回滚开关

| 改动 | 回滚 |
|---|---|
| L1 pass 门/算法 | 该 pass 的 `opt_skipped` 档位判据单项回退 |
| L2 clone 清扫 | `DCC_FACTS_RC=0` 走旧克隆 |
| L3 共享只读表达式 | 该站点单独回退（按文件分批合） |
| L4 arena | 不接线的旧路径保留；`ExprId` 与 `Box` 双轨直到准入 |
| L5 内联预算 | 预算默认关，`DCC_INLINE_BUDGET=0` |

---

## §7 勘误压缩表（为什么旧杠杆是 0）

| # | 旧命题 | 当前事实 | 裁决 |
|---:|---|---|---|
| 1 | 每 pass 克隆 AST | 39 处 `run_pass` 原地改写；唯一 `module.clone()` 是 `DCC_GATE_CHECK` 断言副本（`opt.rs:790-798`） | **说法作废**（§1） |
| 2 | malloc 27% / clone 11% | 报告 §5.13 自己撤回：那是 `SipHasher::write`/`do_user_addr_fault` 两个符号 | **说法作废**；真实值 51.38%/10.66% |
| 3 | 没有共享事实集 | `ModuleFacts`/`FuncFacts`/`Policy`/`run_pass` 都在（`facts.rs`）；短板是 `pass_policy` 只让 `qualifier_aware` 保留事实 | 部分成立（非性能主线） |
| 4 | 没有 alias/escape 集 | 有名字级 `escaped_names`（唯一真源 `ast_gvn::addr_escaped_names`）；无全局 points-to | 部分成立 |
| 5 | temp slot ≥2 地板 | 已取消（`SpillDepth::NoSite` + `DCC_FRAME_TEMP_ZERO` ⇒ 0 槽） | **已修** |
| 6 | 帧无 gate | 有 ratchet 与硬预算；缺 dcc/gcc 比值判红 | 部分成立（副目标） |
| 7 | 审计只到 `.cmd` | 已有 4 个审计（含 8 个宿主工具 smoke、dtbo 逐字节） | **说法作废** |
| 8 | `-m16` 缺失 | 已实现 M0–M7，bzImage 启动到 `/init`；是脚本口径没同步 | **已修** |
| 9 | 无 per-TU 内存预算 | `DCC_MAX_RSS_MB` + perf 门已内建（4096 MB，`W1018` 判红） | 机制在，覆盖面不足 |
| 10 | 节点尺寸 288/624/704/864 | 那是 P1/P2/P3 之前的旧值；现为 `Expr 96`、`Stmt 160`、`Decl 208`、`BlockItem 208`、`InitItem 112`（`tests/ast_layout.rs:37-56`） | **口径过期**（v1 引用错误） |

---

## §8 事实索引

| 主题 | 位置 | 数值/结论 |
|---|---|---|
| 主 KPI 定义 | `docs/reference/performance.md:73-77` | 内核 warm 编译时间 < GCC/2 |
| 分配份额（内核 TU 口径） | `docs/reference/performance.md:183-195` | 51.38% / 10.66%；3.95 s / 43.2 M |
| 份额构成（glibc 侧） | alloc-arena `:977-981` | `_int_malloc` 28.61%、`consolidate` 13.85%、`memmove` 9.43%、`_int_free` 7.47% |
| 站点级归因 | alloc-arena `:841-852` | reserve 9.8% / format 8.3% / parse_type_mode 7.0% / Option clone 4.6% |
| TyBox 效果 | alloc-arena `:890-899` | 33–64 B calls −58.2%；calls −13.3% |
| D742 就地改 | `src/ir.rs:2647/2673/2684`；alloc-arena `:1218-1222` | 3.72→2.64 s；9.14→6.72 s |
| `implicit_builtins` N² 克隆 | alloc-arena `:1060-1082` | 11.50→3.95 s；85.43→43.20 M |
| 残样陷阱 | alloc-arena `:915`、`:986-987` | 3.59 M vs 85.4 M |
| PASSSTAT 指纹 | `src/pass_probe.rs:72-77`、`:97-106` | 指纹已在计时外；`probe_fn` 不算指纹 |
| perf 判据（dcc 自身） | `scripts/kernel/perf_baseline.sh:637`、`:650` | 1.02 / 1.05，仅对自身基线 |
| gcc 腿（新增） | `gcc_measure` / `gcc_cmd_path` / `gcc_capability`（同一脚本） | 每格 `gcc_ns`/`gcc_rc`/`ratio_dcc_gcc`/`ratio_target=0.5`；`--check` 打印 `RATIO:` |
| 分配基线 meta（新增） | `scripts/probes/dcc_alloc_count.sh` 尾部 + `baselines/alloc_count/open-i.meta` | `rc=0` / 命令 / `binary_sha256` / 日期 |
| 分配计数器 | `scripts/dcc_alloc_sites.{sh,c}`、`dcc_alloc_count.c:50-62` | calls=malloc+calloc+realloc；frees/reallocs 旁挂 |
| facts 整表 clone | `src/opt.rs:899-902` | `facts.clone()` 进 thread_local `Rc` |
| SSA 窄化 clone | `src/opt.rs:9851-9852`、`:14148` | `HashMap<String, MemVal>` |
| GVN 每轮重建 | `src/ssa/passes.rs:5633` | 全量重扫 ≤16 轮 |
| 节点尺寸（当前） | `tests/ast_layout.rs:37-56` | Expr 96 / Stmt 160 / Decl 208 / Ident 20 / Span 16 |
| 帧 ratchet | `frame_baseline.sh`、`pid1_chain.txt:29-30` | 351808 B / p95 304 B；budget 10500 |
| 本文实测（2026-12-03） | `fs/open.i` -O2 vs `fs/open.c` -O2 | dcc 2.68/2.72 s；gcc 0.67/0.69 s；×4.0 |
| 本文实测（2026-12-03） | `fs/open.i` -O0 vs `fs/open.c` -O0 | dcc 1.55 s；gcc 0.40 s **rc=1（作废）** |

---

## §9 实施记录（L0 已完成，2026-12-03）

### 9.1 L0-a：gcc 腿进 `perf_baseline.sh`

改动只在 `scripts/kernel/perf_baseline.sh`：

| 改动 | 位置 |
|---|---|
| 新增 `gcc_cmd_path` / `gcc_capability` / `gcc_measure` | `measure_once` 之后 |
| `measure_one_input` 每档跑一次 gcc 腿，落 `gcc.<name>.tsv` | 预热之后、R 轮之前（与 R 无关） |
| `measure_all` 合并为 `gcc.tsv` 并清理分片 | TU 循环内 |
| `write_json` 写 `gcc_ns`/`gcc_rc`/`gcc_err`/`gcc_flag_overrides`/`gcc_werror_disabled`/`ratio_dcc_gcc`/`ratio_target`，顶层 `gcc_capability`/`gcc_ref`/`gcc_reps`，`schema: 2` | JSON 生成器 |
| `--check` 每档打印 `RATIO: dcc/gcc ×N.NN（目标 ≤0.50）（只报）`；`PERF_RATIO_GATE=1` 时按 `PERF_RATIO_MAX`（默认 1.0）判红 | 判据段 |

口径（同时写进脚本头部）：gcc 腿从 `$GCC_REF/<dir>/.<obj>.o.cmd` 的 `savedcmd_` 取 kbuild 原命令，`cwd=$GCC_REF`，只改 `-o` 与 `-O*`，去掉 `-Werror*`（并记录），每档 `GCC_REPS=3` 取 median；`rc≠0` 的档只记 `gcc_rc`/`gcc_err`，不产生比值。

**实测（`fs/open.i`，2 轮 × 3 档）**：见 §0.1 表——-O2 **×3.98**、-O1 **×3.01**、-O0 不可测（`impossible constraint in ‘asm’`，gcc 自己也编不了内核 TU 的 `-O0`）。这与计划里“-O0 是旗标冲突”的猜测不同，已按实测更正。

### 9.2 L0-b：分配基线重录

- 新基线：`calls=27,173,848` / `bytes=2,970,012,699` / `frees=26,617,944` / `reallocs=479,723`（3 轮均值；三轮差异 <0.001% ⇒ 计数确定性好）。
- 新增 `scripts/baselines/alloc_count/open-i.meta`：`command`、`binary_sha256`、`generated_at`、`rc=0`、`reps`；`dcc_alloc_count.sh` 每次跑完自动落这份 meta。
- 旧 `open-i.raw` 的 4.92 M 是残样；`performance.md` 的 43.20 M 是 12-02 的 HEAD，今天同口径 27.17 M（−37%）。

### 9.3 L0-c：PASSSTAT 复测

结果进 §2.3：`fair.i -O1` 总 5.24 s，pass 合计 2.16 s，`function_inline` 734 ms（含 `#2`）> `forward_memory_values` 409 ms。历史 4.67 s 是指纹钱。

### 9.4 L1 第一轮：内联预算旋钮（负结果，2026-12-03）

**改动**（`src/opt.rs`，全部默认关闭）：

| 旋钮 | 语义 | 默认 |
|---|---|---|
| `DCC_INLINE_TU_NODES` | 表达式位置整块展开的每 TU 节点预算（覆盖 `INLINE_EXPR_SPLICE_NODE_BUDGET`） | 1200（= 历史值） |
| `DCC_INLINE_BODY_TU_NODES` | **语句位置**非强制整块展开的每 TU 节点预算（新增 `charge_body_splice`） | 0 = 不限 |

拒绝走 `InlineVerdict::Reject("…预算用完…")`，所以 `DCC_INLINE_TRACE=1` 的输出可以直接计数"被挡候选"。

**A/B（`fair.i -O1`，5 reps，干净环境）**：旧二进制 **4.43 s**（4.39–4.52）/ 新二进制 **4.45 s**（4.42–4.52），产物 642800 B 不变 ⇒ 默认路径 **等价、无回归**。

**扫描（`fair.i -O1`）**：`TU_NODES` ∈ {1200, 600, 300, 0}、`BODY_TU_NODES` ∈ {0, 500, 1000, 2000, 4000}，**expr 拒 = 0、body 拒 = 0**，产物恒为 642800 B。⇒ `fair.i` 的 734 ms 不在这两条通道里（该 TU 的候选在任何预算之前就被"让位给逐表达式替换"等判据拒掉了）。

**能 bind 的 TU（`-O2`）**：`open.i` 在 `TU_NODES=0` 时 expr 拒 291、在 `BODY_TU_NODES=1` 时 body 拒 569；`core.i` 分别 816 / 649。但：

| 配置（`open.i -O2`） | 墙钟 | 产物 |
|---|---:|---:|
| 默认 | 2.71 s | 132560 B |
| `TU_NODES=0`（制造 291 次拒绝） | 2.74 s | 132560 B |

⇒ 被拒的 body-splice **回落到 `ExprSubst`**，最终代码逐字节相同，预算只省掉"试一次"的成本（噪声内）。

**另一个硬约束**：`DCC_OPT_SKIP=function_inline` ⇒ `rc=1`，
`error[E0311]: ../impossible constraint in 'asm'`（`arch_static_branch_jump` 的 `key`/`branch` 要常量）⇒ **强制内联是正确性依赖**，不能当成本项裁掉，L5 的"内联预算"必须绕开 `always_inline`/static-key 路径。

**结论**：L1 的内联预算路线收益 ≈ 0，改走"进 `function_inline` 内部计时 + `forward_memory_values`/`drop_unused_static_inline_defs` 的廉价门"（§3 L1 已改）。旋钮保留（默认关闭），作为后续实验工具。

### 9.5 L1 第二轮：`function_inline` 内部计时（2026-12-03）

**新增能力**（`src/pass_probe.rs`，`DCC_PASS_STATS` 关闭时零开销）：`span(name) -> Option<Span>`，
drop 时按 `<parent>#<phase>` 记账；`flush` 的降序表天然把子阶段排在父 pass 旁边（父子**不可相加**）。

**三段拆分**（`fair.i -O1`，两次 `function_inline` 共 718 ms）：

| 子阶段 | ms | calls | 占父 pass |
|---|---:|---:|---:|
| `#visit`（`inline_calls_in_block` 递归） | **544** | 7927 | **76%** |
| `#snapshot`（每函数体 `Arc::clone` 深拷） | 56 | 2 | 8% |
| `#table`（`InlineTable::build` + `forced_only`） | 33 | 2 | 5% |
| `#visit_forced`（强制通道兜底遍历） | 22 | 30 | 3% |
| `#prepare`（`arms_walkable`） | 14 | 7927 | 2% |

⇒ 要动的是**逐调用点的判决**：47064 次判决（trace 计数）里，每次都要把 callee 体重扫
2–4 遍（`simple_stmt_body_ok`/`scan_block`/`max_local_object_bytes`/`arm_budget_ok_for`）
并跑一遍调用图 BFS（`calls_graph_reaches`）。

**已落地**：`InlineTable` 内按 callee 名缓存两处纯函数（`body_cost` memo 替代
`estimate_inline_cost` 的体部分、`reaches_itself` memo 替代 `calls_graph_reaches`）；
缓存键是只读 `Arc` 快照的名字，与逐次重算**逐位等价**。

**A/B（交错 4 轮，两份二进制同时存在）**：

| 输入 | 旧 | 新 | Δ |
|---|---:|---:|---:|
| `fair.i -O1` | 4.06 s | 3.95 s | −2.6% |
| `fs/open.i -O2` | 2.44 s | 2.48 s | +1.7% |
| `kernel/sched/core.i -O2` | 13.00 s | 12.99 s | −0.1% |

⇒ **收益在噪声内**（一正一负）。产物 `sha256` 与改动前**逐字节相同**（`open.i -O2` 两万字节级一致）。
结论：这 544 ms 不是两处 memo 能拿走的，剩下的是递归遍历本身 + 每站点的改写成本。

**同法拆 `forward_memory_values`**（387 ms / 3 次调用，`fair.i -O1`）：

| 子阶段 | ms | calls | 说明 |
|---|---:|---:|---|
| `#func`（每函数主循环） | **369** | 3 | 循环体里的 8 趟前置扫描 |
| `#fwd`（真正改写 `fwd_items`） | **21** | 1647 | 只占 5% |
| `#setup`（TU 级准备） | 15 | 3 | 全局表/static 事实/别名集合 |

⇒ 这个 pass **96% 的时间花在"每个函数把体扫 8 遍"**（`func_contains_rt_call`、
`block_mentions_goto_or_label`、`collect_cleanup_fn_names`、`count_var_decls`、
`collect_fwd_local_storage`、`scan_copy_facts_items`、`analyze_call_exposure`、
`ast_dispatch::collect`），改写本身只有 21 ms。

**因此"廉价前置门"不是这里的最优解**：要证明"跳过安全"必须先排除 `#name` 全局常量的
标量前送、局部拷贝事实等路径（写错就是静默改语义），代价高于收益；真正的收益点是
**把 8 趟扫描合成一次遍历多出口**（预估可拿回 200+ ms，≈ `fair.i` 的 5%）。这条已列为
`forward_memory_values` 的下一步，不在本轮做。

**三列验收（本轮改动：内联两处 memo + pass 子阶段计时；默认路径产物零变化）**：

| 列 | 旧 | 新 | 判定 |
|---|---:|---:|---|
| 墙钟 `fair.i -O1`（交错 4 轮） | 4.06 s | 3.95 s | −2.6%，噪声内 |
| 墙钟 `fs/open.i -O2`（交错 4 轮） | 2.44 s | 2.48 s | +1.7%，噪声内 |
| 分配（`fs/open.i -O2` 完整编译） | 27.17 M / 2.97 GB | **26.99 M / 2.96 GB** | −0.7%，未上升 |
| 产物 `sha256` | `bc727db1…`（open）/ `4fa43357…`（fair） | 同 | **逐字节相同** |

**一个必须写下来的测量陷阱**：同一份**旧二进制**今天测出 4.06 s，而 §9.4 记的是 4.45 s
（差 9%）。机器状态（频率/热）在长跑之间会漂，所以：

> **跨轮次不能直接比墙钟。** 任何"提速 X%"必须用**同轮交错 A/B**（两份二进制交替跑）得出；
> `PASSSTAT` 的绝对 ms 同理，只能在同一进程/同一轮内做相对比较。

### 9.7 L2 + `forward_memory_values`：先测后改（2026-12-03）

新增逐趟 span 后，`fair.i -O1` 的 `forward_memory_values`（376 ms）第一次被拆到「格」：

| 子阶段 | ms | 占 pass |
|---|---:|---:|
| `#pf_nondistinct`（每函数 `nondistinct_symbols.clone()`） | **214.9** | **57%** |
| `#pf_params`（形参名集合 + `Type` 登记） | 44.9 | 12% |
| `#fwd`（真正改写） | 20.9 | 5.6% |
| `#pf_facts_build`（每函数从 static 事实重建 `facts`） | 17.6 | 4.7% |
| 八趟前置扫描合计 | **47** | 12.5% |
| `#pf_unreg` | 1.6 | 0.4% |

三条判决（都按占比判据得出，不是按代码顺序）：

1. **八趟扫描不融**：`scan_rt` 14.9 + `scan_decls` 13.2 + `scan_storage` 6.8 + `scan_copyfacts` 5.3 + `scan_cleanup` 3.7 + 其余 4.1 = 47 ms（12.5%）。融合的收益上限不到 TU 的 0.3%，却要复刻 8 套遍历匹配臂 ⇒ **风险/收益不成立**（fuse-gates / fuse-collectors 取消）。
2. **L2 不做**：`ssa_passes#facts_clone` 实测 **0.1 ms**（`fs/open.i -O2`），远低于 1% 阈值。`run_ssa_passes` 每 TU 只调一次，整表深拷本来就不在关键路径上 ⇒ `Rc<HashMap>` 改造取消。
3. **真凶是「每函数克隆一份 TU 级集合」**：`function_nondistinct = nondistinct_symbols.clone()` 在 1647 个函数上各做一次，215 ms。

**改动**（`src/opt.rs`）：`FwdCtx.nondistinct_symbols` 由 `HashSet<String>` 改为 `Rc<HashSet<String>>`（整 TU 一份，循环前 `Rc::new` 一次），新增 `nondistinct_extra` 存本函数增量（asm 提及 / static 别名，通常为空）；唯一消费点的判据改为「基线 ∪ 增量」。该集合在 pass 内只被 `contains` 读取，写入都是本函数增量 ⇒ 语义等价。

**结果（同轮交错 A/B，各 4 轮）**：

| 项 | 前 | 后 | Δ |
|---|---:|---:|---:|
| `forward_memory_values`（`fair.i -O1`，PASSSTAT） | 376 ms | **104 ms** | −72% |
| `fair.i -O1` 墙钟 | 4.16 s | **3.86 s** | **−7.2%** |
| `fs/open.i -O2` 墙钟 | 2.55 s | 2.56 s | +0.4%（该 TU 的 fmv 只 28 ms） |
| 分配（`fs/open.i -O2`） | 27.17 M / 2.97 GB | **26.83 M / 2.96 GB** | −1.2% |
| 产物 `sha256` | `4fa43357…` / `bc727db1…` | 同 | **逐字节相同** |

单测：`--lib opt::tests` 77 项、`--lib facts` 14 项全过；`DCC_FACTS_OFF=1` 旧路径 `rc=0`、产物 642800 B 不变。

**剩下 104 ms（校正账）**：`#fwd` 21 + 八趟扫描 47 + `#pf_facts_build` 17.6 + `#pf_params` 独占约 13 + `#pf_unreg` 1.6。注意 `#pf_params` 的 44.9 ms 是**嵌套 span**，里面已含 `scan_rt` 14.9 + `scan_decls` 13.2 + `scan_cleanup` 3.7 + `scan_goto` 0.2（共约 32 ms），所以不能把 44.9 ms 当成它的独占开销。

**不再继续压 fmv**：剩下最大的八趟扫描 47 ms，融合收益上限 <0.3% TU 且要复刻 8 套遍历臂；`#fwd` 是必要改写；`#pf_facts_build`/`#pf_params` 独占项各 ~15 ms，改它们要重写 `FwdCtx` 的事实来源，风险高于收益。本轮 −7.2% 已是这条线上安全可拿的部分。

### 9.8 `function_inline` 判决表：按 callee 预计算（2026-12-09）

**做了什么**（`src/opt.rs`）：

1. `InlineTable` 建表时一次算出每个 callee 的 `body_nodes` / `max_local_bytes` / `arm_ok` /
   `splice_{blocked,needs_pack,calls_ok}` / `simple_shape` / `calls`；`RECURSION` 用这批调用边
   跑一次 Kosaraju SCC，判决退化成表查询（表外名字仍回落原算法）。
2. `measure_items` 把「AST 节点数」与「最大单个局部对象」合成一趟遍历。
3. `T x = f(...)` 的重写不再用 `format!("{:?}", synth)` 前后比对（`Type::Debug` 会顺着共享
   类型 DAG 打印整张字段表）；改成 thread-local 的「展开计数」。
4. 首趟遍历记录「有没有整块跳过 `Label`/`Switch`/`GotoIndirect`」，没有就省掉强制内联兜底那趟
   （`fair.i` 35 → 31 趟）。

**同轮交错 PASSSTAT（`fair.i -O1`，3 轮中位数）**：

| 项 | 旧 | 新 | Δ |
|---|---:|---:|---:|
| `function_inline#visit` | 738.7 ms | 696.8 ms | −5.7% |
| `function_inline#table` | 35.0 ms | 55.6 ms | +20.6 ms |
| `function_inline`（外层） | ≈819 ms | ≈797 ms | −2.7% |
| 墙钟 `fair.i -O1`（交错 5 轮） | 5350 ms | 5334 ms | 噪声内 |
| 墙钟 `fs/open.i -O2`（交错 5 轮） | 2675 ms | 2683 ms | 噪声内 |

产物 `sha256`（`fair.i -O1` = `882cd38a…`、`open.i -O2` = `84e96ff9…`）逐字节相同；
`cargo test --release` 全绿；`scripts/checks/opt_equivalence.sh` 的 5 条 OPT-DIFF 与改前二进制
逐条相同（存量，3 个文件，非本轮引入）。`measure_items` 与
`item_node_count`/`max_local_object_bytes` 的一致性由 `debug_assert_eq!` 守住。

**读数说明（重要）**：`#visit` 只降约 6%，`#table` 反而 +20 ms。逐站点扫描**本来就不是大头**：
`fair.i` 每趟 pass 有 **20970 次成功展开**、28183 次拒绝，`#visit` 的剩余时间是展开机器的
克隆/改名/`prune_spliced_items` 与 `inline_expr` 的「整棵表达式重建」，不是 callee 体的
2–4 遍重扫。⇒ 这条线的下一个杠杆是**判定前不克隆**（`call_site_shape`/`try_stmt_inline_call`
的 `args.clone()`）与 `inline_expr` 就地改写，不是继续加表。

### 9.9 `run_ssa_passes` 归因与 `definitely_assigned` 位图化（2026-12-09）

**方法**：`DCC_PASS_STATS=1` 在 `run_ssa_passes` 里按阶段挂 `span`（`<parent>#<phase>` 记账，
父行含子行，求和时只加深一层）；函数内部用现成的 `DCC_RTIME=1`（`regalloc::plan_for` 的分段
计时）。父行 `pass=run_ssa_passes` 自带两次 `fp_module` 全树指纹，单独量过一次 ≈14 ms，不足以
解释差额；`DCC_OPT_SKIP=run_ssa_passes` 的墙钟差与父行读数一致（≈1.4 s），所以父行可信。

**`net/core/dev.i -O2`（TU ≈15.3 s）的归因**：

| 阶段 | 读数 |
|---|---:|
| `run_ssa_passes`（父行） | 1380–1407 ms |
| `#setup_materialize` | 216–228 ms |
| `#build`（9647 次调用） | 380–390 ms |
| **analysis-only regalloc（151 个函数）** | **616–641 ms** |
| 　其中 `#plan_only`（`plan_and_split`） | 616 ms |
| 　其中 `#deliver_only` | 6.5 ms |
| `#inner_passes`（194 次） | 44–49 ms |
| `#rebuild` | 21 ms |
| 其余门禁 / `#fact_escaped` / `#regalloc_plan` / `#deliver` | 合计 ≈40 ms |

结论很直接：**SSA pass 本体只占 `run_ssa_passes` 的 3.4%**。SCCP 的 16 趟全扫（`ssa.sccp`
≈3 ms）与 GVN 每轮重建 `collect_defs`/`var_table`/`rpo`/`preds`（`ssa.gvn` ≈13 ms）都不是成本
来源，改成 worklist 的收益上限 <0.4% TU；`1a55e0af` 落地的分析缓存已覆盖支配/后支配/RPO/前驱，
剩余三处裸 `collect_all_preds`（`ssa/lower.rs:575`、`ssa/pipelining.rs`）也不在这条热点上。
真正的大头是**非结构化函数的 analysis-only 通道**：151 个 goto 密集函数，`plan_and_split`
单函数 ≈4 ms。

**根因**（`ssa/defassign.rs::definitely_assigned`）：块级 must 数据流的 IN/OUT 是
`HashSet<String>`，初值「全集」按块克隆，不动点每一轮再整张求交/并集新分配；附带每个使用点
无条件 `format!` 一个 dump 字符串。`luaV_execute` 一类 800 块函数的代价是数百次
`HashSet<String>` 克隆，而它只回答「每个基名是否处处已赋值」。

**改法**：基名先 intern 成位号，IN/OUT 压成 `(V+63)/64` 个 `u64`；前驱求交是词级 `&=`，
后继用工作队列（只有 IN/OUT 真的变小时重算）；初值仍是 ⊤、入口仍是形参、不可达块仍按 ⊤
跳过，最大不动点语义不变；dump 现场字符串改为只在 `DCC_DEFASSIGN_DUMP` 打开且真判为未赋值时
构造。

**读数（`dev.i -O2`，344 次 `plan_for`）**：

| 项 | 旧 | 新 |
|---|---:|---:|
| `plan_for(total)` | 560 ms | 35 ms |
| `setup`（含 `definitely_assigned`） | 449 ms | 12 ms |
| 墙钟 `net/core/dev.i -O2`（交错 3 轮中位数） | 15.39 s | 14.91 s（−3.1%） |
| 墙钟 `kernel/sched/core.i -O2`（交错 2 轮） | 13.27 s | 12.86 s（−3.2%） |

产物逐字节相同：`dev.i` = `7f6301d4…`、`core.i` = `d1345eb7…`、`memory.i` = `a186acbd…`、
`fair.i -O1` = `882cd38a…`、`open.i -O2` = `84e96ff9…`；`check.sh` 173 项全过；
`opt_equivalence.sh` 仍是那 5 条存量 OPT-DIFF（3 个文件，与改前二进制逐条相同）；
`cargo test --release` 全绿（`--lib` 4144 项，含 `ssa::defassign` 新增的 5 项：单臂未初始化 /
双臂都定义 / 不可达前驱按 ⊤ / 循环体定义不能喂循环头首用 / 入口定义要能穿过循环）。

**下一步**：`#build`（380 ms）与 `#setup_materialize`（220 ms）是新的前两项，合计 ≈4% TU；
`build_from_func` 在 `addr_taken` 非空时会构建两遍（探针 + 正式），值得先量「两遍各占多少、
事实集已给出 `escaped_names` 时第一遍是否还能省」。

### 9.10 全阶段归因与新台账（2026-12-09）

> 口径：单机同日、单轮（未做交错 A/B），只用于**排序**，不构成「提速 X%」的结论。
> 二进制 = `02629046`；`dev.i` 产物 sha256 = `7f6301d4…`（与 §9.9 同一枚）。

**1）本次最大的发现：`codegen` 占 44%，而它没有计时台账。**

`DCC_DBG_MEM=1` 只给阶段累计墙钟（`debug.rs::dbg_phase`），`cg-*` 那批走的是
`dbg_mem`，**只有 RSS 没有时间**。所以「优化 pass 占 41%」只是这 41% 内部可归因，
另外 44% 目前无法定位到具体环节。

| 阶段（`dev.i -O2`，总 14.83 s） | 耗时 | 占比 | 有计时台账 |
|---|---:|---:|---|
| preprocess | 0.75 s | 5% | ✅ |
| parse | 0.85 s | 6% | ✅ |
| cprop-pre-sanitize + lower | 0.45 s | 3% | ✅ |
| opt-passes | 6.10 s | 41% | ✅ PASSSTAT |
| **codegen** | **6.47 s** | **44%** | ❌ 只有 `DBGRSS` |

`fs/open.i -O2`（总 2.63 s）同形：preprocess 0.39 / parse 0.44 / cprop+lower 0.19 /
opt 0.96 / codegen 0.59。codegen 段 RSS 从 388 MB 涨到 714 MB（`dev.i`），
峰值也在这一段。

**2）opt-passes 内部（top-level 合计，子阶段已折叠）**

| pass | `dev.i -O2` ms（占比） | `open.i -O2` ms（占比） | `fair.i -O1` ms（占比） | 命中 |
|---|---:|---:|---:|---:|
| `function_inline` | 2061（36.3%） | 474（49.9%） | 823（41.1%） | 100% |
| `fold_nonnull_aggregate_conditions` | **1012（17.8%）** | — | — | **0%** |
| `run_ssa_passes` | 930（16.4%） | 60（6.3%） | — | 100% |
| `propagate_const_stores_forward` | 230（4.1%） | 17（1.8%） | 230（11.5%） | 50–67% |
| `drop_unused_static_inline_defs` | 216（3.8%） | 135（14.2%） | 178（8.9%） | 100% |
| `cross_function_dce` | 174（3.1%） | 23（2.4%） | — | 100% |
| `fold_constant_branches` | 170（3.0%） | — | 153（7.6%） | 20–75% |
| `fold_asm_immediate_consts` | 94（1.7%） | 53（5.6%） | 80（4.0%） | 100% |
| `propagate_const_locals_in_conditions` | 105（1.9%） | 19（2.0%） | 72（3.6%） | 100% |
| `forward_memory_values` | 98（1.7%） | 27（2.8%） | 95（4.7%） | 33–50% |

内联子阶段（`dev.i -O2`）：`#walk` 1781 ms、`#visit` 1727 ms、
**`#table` 561 ms**、`#2` 437 ms。`#table` 是 §9.8 预计算引入的新形状——
它对**全部有体函数**（`dev.i` 实测 9314 个）做 `scan_block` + `measure_items`，
其中只有 3294 个出现在任何调用点上（其余从未作为 callee 被判定过）。

**3）两处「白跑」**

- `fold_nonnull_aggregate_conditions`：`dev.i -O2` **1012 ms、命中 0**。§10.4 把它
  下沉到 O1 后没有配套的廉价门，于是每个 TU 对**每个函数**跑一次
  `ast_dispatch::collect`（`opt.rs:4988`）再什么都不改。
- `fold_constant_branches`：`fair.i -O1` 5 次调用只 1 次命中（命中 44 ms、未命中 110 ms）；
  `propagate_const_stores_forward` 在 `dev.i` 2 次调用里 miss 115 ms。
  两者都是固定跑 n 次，而不是拿上一轮的 `changed` 位驱动。

**4）尺子缺口**

| 缺口 | 位置 | 后果 |
|---|---|---|
| codegen 无阶段计时 | `src/debug.rs`（`cg-*` 走 `dbg_mem`） | 44% 的 TU 时间不可归因 |
| `ParseProfile` 4 个字段从未赋值 | `parse_profile.rs:9-14`（`lex_time_ns`/`ast_node_count`/`alloc_count`/`alloc_bytes`） | `--profile-parse` 输出里 4 项恒 0，已确认全仓无写入点 |
| release 剥符号 | `Cargo.toml:20`（`strip = "symbols"`） | perf 拿不到 pass/函数级符号 |
| 三套读数各自为政 | `DBGPHASE` / `PASSSTAT` / `DCC_RTIME` / `--profile-parse` | 没有一张 GCC `-ftime-report` 式的总表；PASSSTAT 也没有「pass 合计 / TU %」汇总行 |

**5）按收益/可判定性排的新清单**

| # | 项 | 预期 | 成本 | 判据 |
|---|---|---|---|---|
| N1 | codegen 阶段计时（`cg-emit-functions` / `cg-collect-symbols` / `cg-rel-relocations` / `be-compile-module`） | 0（解锁 44%） | S | 时间之和 ≈ `codegen` 段 |
| N2 | `fold_nonnull_aggregate_conditions` 加廉价门 | `dev.i` −1.0 s（≈7%） | S | 产物 sha256 不变 + PASSSTAT 该行 <50 ms |
| N3 | `function_inline#table` 改惰性（只算真被判决的 callee） | ~~−0.4~0.5 s~~ **实测无收益，已回退** | M | 产物 sha256 不变 + `#table` <150 ms |
| N4 | `fold_constant_branches` / `propagate_const_stores_forward` 用 `changed` 位驱动 | ~~100~200 ms~~ **实测 −30~36 ms，已做（仅 fold）** | S | 产物不变 |
| N5 | `run_ssa_passes#build` 两遍构建合并（事实集已给 `escaped_names`） | 200~400 ms | M | 产物不变 |
| N6 | `drop_unused_static_inline_defs` 名字 intern 成 `u32` + 位图 | 100~150 ms | M | 产物不变 |
| N7 | 共享 per-function `ast_dispatch::collect`（12 个调用点，随体变更失效） | 待测 | M | 产物不变 |
| N8 | `ParseProfile` 补 4 字段 + bench profile 带符号 + 汇总成一张表 | 0 | S | 字段非 0 / 有符号 |
| N9 | 内联判定前不克隆（§9.8 已定位的下一步；`#snapshot` 92 ms） | 待测 | L | 产物不变 |
| N10 | 前端 L3 三小刀（§2.2 需按 `TyBox` 后口径复测） | 3–5% | M | calls −10% + 墙钟不退化 |

N1–N3 是本次按顺序做的三项，执行结果见 §9.10.1。

#### 9.10.1 N1–N3 执行结果（2026-12-09 晚，同一 `dev.i -O2`）

**N1（已做）：codegen 计时落地，44% 全部落在 `emit_functions`。**

`debug.rs` 新增 `dbg_lap(tag, &mut Instant)`（`DCC_DBG_MEM=1` 时打印区间墙钟 + RSS），
`compile_rel` 在启动静态局部分析前起表，`backend.rs::compile` 另起一张。读数（总 codegen
6.67 s）：

| 分段 | ms |
|---|---:|
| `cg-emit-functions`（含静态局部分析） | **6515** |
| `cg-patch-label-diff` | 0 |
| `cg-move-sections` | 2 |
| `cg-ifunc` | 0 |
| `cg-patch-jumps`（本地跳转 + LSDA） | 2 |
| `cg-collect-symbols` | 20 |
| `cg-rel-relocations` | 6 |
| `cg-eh-relocations` | 0 |
| `be-aux-sections` | 2 |

结论：后续要动 codegen，只能从 `emit_functions` 内部切（按函数归因），外围后处理合计 <40 ms。

**N2（已做）：`fold_nonnull` 从 1012 ms 降到 1.662 ms，产物 sha256 不变。**

根因不是主循环，而是 `nonnull_aggregate_escapees`：它先对每个函数体
`ast_dispatch::collect` 判 asm，再走两遍 `walk_block_ref`；而一旦任一函数有 asm（内核 TU 的
常态）或文件级 `GlobalAsm`，全部候选都会逃逸，主循环根本不会执行。新增
`nonnull_program_has_asm` 做短路总闸（复用 `ast_dispatch::collect`，不另起 walker），
并在逃逸集合已覆盖全部候选时提前返回。实测 `PASSSTAT fold_nonnull_aggregate_conditions`
1012 → **1.662 ms**，`/tmp/base.o` 对 `dev.i -O2` 的 sha256 仍为 `7f6301d4…`。

**N3（已试，已回退）：惰性量尺不省总时间。**

把 `measure_items`（节点数/最大局部/臂体预算）改成 `CalleeFacts` 里的 `OnceLock` 按需算，
`#table` 从 585 ms 降到 551 ms，但量尺成本原样搬进 `#walk`（1731 → 1801 ms）。
交替 A/B 三轮（`dev.i -O2` 全量墙钟，两枚二进制产物 sha256 相同）：

| 版本 | 三轮 ms | 均值 |
|---|---|---:|
| 回退版（量尺在建表时算） | 13658 / 13473 / 13554 | **13562** |
| 惰性量尺 | 13598 / 13784 / 13323 | **13568** |

差异在噪声内，故回退，不保留这次复杂度。拆分读数（`#table` 内部，两次 pass 合计）：
`scan_block` 397–410 ms（68–70%）、剩余事实构造 134–158 ms（23–27%）、SCC 9 ms、asm 名 6 ms。
`scan_block` 不能惰性化：`sites` 必须数全 TU 的调用点，才能保证内联判决与旧实现逐位一致。
这项的真实下一步见 N9（`#snapshot` 的 92 ms 深克隆）与“把体形/量尺并进同一次扫描”（需先证明
两张 walker 覆盖一致）。

**N4（已做，收益比预估小）：不动点循环里的 `fold_constant_branches` 加脏位门。**

`propagate_const_stores_forward` 的那个 `for _ in 0..3` 循环里，六个上游 pass（`tramp` /
`again` / `narrowed` / `copied` / `forwarded` / `pointer_origins`）全部返回 `changed`。它们
**都没改树**时，当前输入与上一次 fold 跑完时逐字节相同；`fold_constant_branches` 是纯函数
（只读 `Module`，`DCC_SX_TRACE` 只影响打印），相同输入只能给出相同输出 ⇒ 再跑一次必然 no-op。
门判为可跳过时 `gate_check_noop` 在模块副本上真跑一遍并断言结构指纹不变
（debug 默认开，release 用 `DCC_GATE_CHECK=1`）。实测：

| TU | fold 调用（前→后） | miss ms（前→后） | 产物 sha256 |
|---|---|---|---|
| `dev.i -O2` | 4 → 3 | 36.0 → **0** | 不变 `7f6301d4…` |
| `fair.i -O1` | 5 → 4 | 110–122 → **78–95** | 不变 `882cd38a…` |
| `open.i -O2` | 4 → 3 | — | 不变 `84e96ff9…` |
| `core.i -O2` | 4 → 3 | — | 不变 `d1345eb7…` |

即 **−30~36 ms / TU（≈0.25–0.5%）**，远低于 N4 原估的 100–200 ms：`fair.i` 剩下的 3 次 miss
里，一次是管线**首次**调用（没有「上一轮输入」可比），其余在真实 TU 上都是「上游确实改了树」，
没有可门控的空白；`dev.i` 剩下的 3 次调用**全部命中**。`fold#2` / `fold#3` 两处理论上还能门，
但需要给 `fold_empty_void_calls` / `propagate_const_locals_in_conditions` 补 `changed` 返回
（要串 5 个递归函数），而 `dev.i` 上这两处都命中、`fair.i` 上最多再省 ~40 ms —— 不值得这份改动。

### 9.6 下一步

1. **N1/N2/N3/N4 已完成**（结果见 §9.10.1）：codegen 计时已落地且 44% 全在 `emit_functions`；
   `fold_nonnull` 1012 → 1.7 ms；`#table` 惰性量尺无收益已回退；fold 脏位门 −0.3~0.5%。
2. **单 TU 内并行默认关闭**（见 §9.10.2）：`-O2` 现在走串行发射，并行改为 `DCC_PARALLEL=1`
   显式 opt-in。跨文件并行仍交给外层 `make -j`。下一个有量级的目标是 `emit_functions`
   的 per-function 归因（串行下 codegen 占 TU ~25%，且 97% 时间在 `emit_functions` 内）。
3. **L1 第二轮**：`function_inline` 内部计时三段（候选枚举 / cost 计算 / 搬运）+ `forward_memory_values` 廉价门；目标 `fair.i -O1` ≤3.92 s（干净基线 4.45 s）。
4. **L2**：`opt.rs:899-902` 的 facts 整表 clone；两条尺子（`perf.json` + `alloc_count`）都已就位。
5. 用 `kpi_share_probe.sh` 重测份额，替换 51.38%/10.66% 这组 12-02 读数。

#### 9.10.2 单 TU 内并行改为 opt-in（2026-12-09 晚）

**结论：`-O2` 默认串行；`DCC_PARALLEL=1` 才是并行。**

`src/cli.rs::parallel_codegen_requested` 是新口径：默认 `false`，
`DCC_PARALLEL=1`（或 `true/yes/on`）显式开启，`DCC_NO_PARALLEL=1` 仍然是否决开关。
理由与 GCC/cc1 同构 —— 一个编译单元一个线程，跨文件并行交给 `make -j`（Kbuild 本来就这么调度）。

**读数（8 核，同一二进制，只切 `DCC_PARALLEL`）**

| TU | 串行 墙钟 / CPU | 并行 墙钟 / CPU |
|---|---:|---:|
| `net/core/dev.i -O2` | **10.01 s / 9.65 s** | 13.89 s / 52.57 s |
| `kernel/sched/core.i -O2` | **9.27 s / 8.91 s** | 13.22 s / 57.70 s |
| `fs/open.i -O2` | **2.17 s / 2.00 s** | 2.68 s / 5.75 s |
| `kernel/sched/fair.i -O1` | 5.394 s / 5.134 s | 5.411 s / 5.151 s（O1 不开并行，对照组） |

即墙钟 −19%~−30%、CPU −2.9×~−6.5×。`dev.i` 的 codegen 段：串行 2.484 s vs 并行 6.583 s。

**根因（每函数固定开销，不是锁竞争）**：`compile_func` 里两处程序级扫描
（`collect_addr_escaped` / `collect_asm_operand_names`）在 worker 中每个函数都重扫整个
`Program`（`done` 位随新建的 Codegen 一起失效），叠加 `emit_func_chunk` 每函数克隆整份
发射上下文。判定实验：`DCC_CODEGEN_THREADS=1`（保留分块、单线程）`cg-emit-functions`
**21.1 s**，比串行 2.5 s 慢 8.5 倍 —— 重复计算而非抢锁。注意该变量会把情况弄得更糟，
逃生阀是 `DCC_NO_PARALLEL=1`（现在是默认）。

**顺带修的真 bug：`cld` 的判定粒度。**
`Codegen::asm_sets_direction` 原本是**整个实例的单调 OR**，而 `memmove` 内建展开会置位。
串行路径一个实例跑完 TU ⇒ 一旦出现过 memmove，之后**每个**函数的 `rep movs` 前都留一条
多余 `cld`（gcc 参照树 266 条 `rep movs/stos`、`cld` **0** 条）。并行路径每函数一份实例
⇒ 不保留，于是同一份源在两条路上的 `.text` 不同：`dev.i -O2` 并行 429517 B / 串行 429549 B，
452 个函数的相对偏移被推后。现已改为**顶层函数入口复位**（嵌套函数继承，其 asm 事实由
外层 `collect_asm_facts` 递归收全），两条路的 `.text` 逐字节相同。

**产物口径**：`dev.i -O2` 默认（串行）sha256 = `ddef887f…`，`DCC_PARALLEL=1` = `7f6301d4…`；
两者 `.text` / `.rodata` / `.data` / `.rela.*` 全部相同，唯一差异是 `.strtab` 里内部
`.L` 标号的编号（并行按 slot 分区命名，`parallel_label_span` 的设计）。§9.9/§9.10.1 里
沿用至今的 `7f6301d4…` 是并行命名下的读数；机器码等价，但对**整文件哈希**做黄金基线的
脚本需要按新的默认值重录。

**`opt_equivalence.sh` 的两条红不是本次引入的**：`c_nested_loops_run.c`（`-O2/-O3` 超时）
与 `c_uint64_to_double_rounding.c`（`-O2/-O3` `rc=3`）在 `2501161d`（12-07，早于本轮全部
提交）的二进制上同样复现，`docs/reports/dcc-sqlite-build-verify-report.md` §「Session total」也早已
把它们登记为 pre-existing（另一条 `enum.c` 已被 `807b502b` 修掉）。这两个是优化器常量折叠
的口径缺口（`nested_loops_run` 是 `-O2` 死循环，`uint64_to_double_rounding` 是把
`(double)0x8000000000000001` 按 RNE 折死、无视运行时 `fescr`），与并行默认值无关，
留作独立任务。

#### 9.10.3 对照 GCC 的「编译并行、链接串行」模型（2026-12-09 晚）

把 dcc 逐条放进 GCC + Make 的经典模型（cc1 单文件单线程、链接串行、并行责任归外层
`make -j`）里过一遍。**已经同构的三处**：单 TU 内发码默认串行（§9.10.2）；预处理→优化→
发射流水本身无线程（`opt.rs` 的注释也写明「TU 内的优化是单线程」）；链接器
`src/link/` 里没有任何 `thread`（符号解析用 `HashMap`，不是线性扫描），符合「链接串行」。

**8 核实测（同一二进制，7 个内核 TU `-O2`，每进程一个文件）**

| 调度 | 墙钟 | user CPU |
|---|---:|---:|
| 串行（1 进程） | 71.0 s | 69.0 s |
| `-P4`（≈`make -j4`） | **25.2 s** | 91.9 s |
| `-P7` | 25.7 s | 103.2 s |
| `-P4` + `DCC_PARALLEL=1` | 46.5 s | **273.2 s** |

两条结论：外层到 4 路已接近饱和（8 核上 P7 不再涨），再叠内层并行是净亏损 —— 墙钟
退化 1.85×、CPU 浪费 2.97×。这与「并行责任交给外层调度」一致，也说明 §9.10.2 的
opt-in 是必要的。

**修掉的一处真缺口：多文件 `-E`/`-M` 的流式输出被并行打乱。** 这两档把结果写进同一个
流（多文件时 `-o` 被 CLI 拒绝，`-E` 恒走 stdout），并行 worker 的写出顺序由完成顺序
决定。实测同一条 `dcc -E a.c b.c` 连跑 5 次出现两种 sha256，`dcc -M a.c b.c` 的
`a.o:` / `b.o:` 两行也会换位。GCC 这两档逐文件串行，现已同样强制单 worker
（`src/driver.rs::compile_multiple_files` 的 `shared_stream_output`）；`-c`/`-S`/`-MD`
仍并行（每文件独立产物），回归用例
`tests/integration/glue_misc.rs::m2_6_multi_file_stream_output_is_ordered` 连跑 8 轮
钉住顺序与字节。

**尚未改、留待决策的一项**

1. **多文件 `-j` 默认值是 `available_parallelism()`**（`src/driver.rs:1363`），即
   `dcc -c a.c b.c` 隐式开 2~N 线程。GCC 对多文件是串行，并行只属于外层；这里与
   GCC 不一致，嵌进 `make -j` 的多源规则会叠乘。改成默认 1、显式 `-j` 才并行更贴近
   模型，但会牺牲直接调用的便利，所以先记账不动。

**排除**：`MergedModule::get_function` 的线性 `iter().find`（LTO 唯一一处线性符号查找）
只在单元测试里被调用，不在热路径，不构成 O(n²)。

#### 9.10.4 行标记（linemarker）：`-E` 输出、输入识别与 `-fpreprocessed`

ccache 的 direct mode / distcc 把预处理产物反查回源文件，靠的是 `# <line> "<file>"`。
这一轮补齐了三段：

1. **`-E` 输出发标记**（`src/driver.rs`）：用已有的 `insert_linemarkers`（原来只服务
   `.S`）按 `line_map` 在「文件变了 / 行号不连续」处插标记；C 与 `.S` 两条 `-E` 都发。
   `-P`（含 `-Wp,-P`）抑制，与 GCC 同义。标记的**行号取逻辑行**（见第 3 点）。
2. **输入识别**（`src/preproc.rs::handle_linemarker`）：`# 100 "fake.c" [1|2|3|4]`
   等价于 `#line 100 "fake.c"`。`# 0 "x"` 是 GCC 给伪文件（`<built-in>`）的扩展，
   照收不报错。**行号语义以 GCC 为准：标记描述的是下一行，`# 100` 后第一行是 100**
   （实测 `gcc -E`：`# 100 "fake.c"` + `int a = __LINE__;` → `a = 100`）。
   顺带修正：`#line` 的重映射原来是整实例 append-only，`#include` 里出现 `#line`
   会漏给外层；现在改为「当前态 + `process_text` 进出保存恢复」，符合「只在本文件
   内生效」。
3. **`line_map` 记逻辑行号**：`file` 已经被标记换成真实源文件，行号必须同步换，否则
   (file, line) 自相矛盾（诊断、DWARF 行表、`-E` 标记都会带着这个矛盾）。无 `#line`/
   标记时逻辑行 == 物理行，行为不变。
4. **`-fpreprocessed`**：不再刷 `unknown -f option ignored`，并实现 GCC 口径 —— 不再
   展开宏、不执行 `#define`/`#include`/`#if` 一族，只保留行标记、`#pragma`、
   `#error`/`#warning`。走 `preprocess_with`（`preprocess` 的 127 个调用点保持原签名）。

**读数**：7 个内核 TU 的 `.i` 各插 3 400 条人工标记后重编，产物与无标记版**逐字节
相同**；`net/core/dev.i`（8.7 MB / 17 万行）带标记 9.47 s vs 不带 9.89 s（噪声内，
重映射是 O(1) 当前态而非每行扫表）。诊断归属实测：`gcc -E orig.c > orig.i` 后
`dcc -c orig.i` 报 `orig.c:3:10`，与 gcc 完全一致（此前报 `orig.i:<输出行>`）。

**仍未对齐**：`.debug_line` 的行号取的是 AST span（预处理输出行），没有走 `line_map`，
所以 `.i` 的 DWARF 仍写 `orig.i:<输出行>` 而不是 `orig.c:3`。这是**存量**缺口
（`.c` + 头文件宏展开时也一样），不属于本轮；诊断侧已经正确。

### 9.11 扫描密集型基线与「前置扫描融合」判决（2026-12-11）

**为什么要这份读数**：`forward_memory_values` 对每棵函数体先跑一串只收事实的
前置扫描（`#scan_*`；`opt.rs` 的注释沿用「八趟」，代码实际有 9 个 span），
再进入真正改写的 `#fwd`。把这些扫描融成一趟是「纯开销」里最直观的候选，但先要知道
它们在当前语料上占多少，否则会重复 L1 内联预算那种「做了个不 bind 的旋钮」。
上一轮只有夹具级读数，缺内核尺度。

**输入一：合成 TU** `tests/bench/scan_dense.c`（本次新增，不参与 fixture 门禁）

- 64 个 `fN` 函数，每函数 48 个局部 + 一条 48 项求和；64 个 `int` 全局、64 个
  `static const`（喂 `#setup` 的常量求值）；
- 函数间调用（`chain_all`）、`__asm__ volatile`、取址、`goto`/label、`cleanup`
  属性各一，分别落在 `scan_callx` / `scan_copyfacts` / `asm_mentioned` /
  `addr_taken` / `scan_goto` / `scan_cleanup` 的判据上（后两族函数会被提前
  `continue`，正好量出「被拒函数也付扫描钱」的部分）。

```bash
DCC_PASS_STATS=1 target/release/dcc -O2 -c tests/bench/scan_dense.c -o /tmp/sd.o 2>&1 \
  | grep '^PASSSTAT|pass=forward_memory_values'
```

同二进制 3 次取中位数；`ms` 只作同进程内相对比较，不作墙钟结论。

| 阶段（合成 TU，-O2，3 次中位数） | ms | 占 pass 总时长 |
|---|---:|---:|
| pass 总时长 | 377.7 | 100% |
| `forward_memory_values`（含子阶段） | 12.8 | 3.4% |
| ├ 前置扫描合计（9 个 `#scan_*`） | 2.9 | 0.78% |
| │ ├ `scan_decls` | 1.38 | 0.37% |
| │ ├ `scan_storage` | 0.90 | 0.24% |
| │ ├ `scan_copyfacts` / `scan_rt` | 0.19 / 0.19 | 0.05% / 0.05% |
| │ └ 其余五趟（cleanup/nested/callx/volatile/goto） | 0.29 | 0.08% |
| ├ `#pf_params`（每函数前导记账） | 2.11 | 0.56% |
| ├ `#fwd`（真正改写） | 5.33 | 1.41% |
| └ `#setup`（模块级名字/常量收集） | 1.83 | 0.48% |

`-O1` 同形：pass 总 223.5 ms，fmv 15.4 ms（6.9%），前置扫描 3.2 ms（1.4%），
`#pf_params` 2.3 ms。`-O1` 分母小，占比自然抬高；融合上限仍按绝对 ms 看。

**输入二：内核 TU（6 个，-O2）**

```bash
for f in kernel/sched/fair kernel/sched/core fs/open mm/memory mm/page_alloc net/core/dev; do
  DCC_PASS_STATS=1 target/release/dcc -std=gnu11 -fpermissive -O2 \
    -c /root/build-7.1-all/$f.i -o /tmp/pf.o 2>&1 | grep '^PASSSTAT'
done
```

| TU | pass 总 ms | fmv ms（占比） | 前置扫描 ms（占比） | `#pf_params` ms（占比） | `#setup` ms（占比） |
|---|---:|---:|---:|---:|---:|
| sched/fair | 11722 | 136.5（1.16%） | 59.3（0.51%） | 63.3（0.54%） | 17.0（0.15%） |
| sched/core | 12351 | 434.0（3.51%） | 94.6（0.77%） | 91.3（0.74%） | 236.1（1.91%） |
| fs/open | 2996 | 41.2（1.38%） | 5.6（0.19%） | 15.5（0.52%） | 10.2（0.34%） |
| mm/memory | 18639 | 193.5（1.04%） | 88.7（0.48%） | 92.8（0.50%） | 24.0（0.13%） |
| mm/page_alloc | 10859 | 277.5（2.56%） | 76.8（0.71%） | 73.4（0.68%） | 146.7（1.35%） |
| net/core/dev | 16336 | 178.0（1.09%） | 65.4（0.40%） | 62.9（0.38%） | 21.0（0.13%） |

**判决：不把前置扫描融成一趟（#14 关闭为负结果）**

- 上限 = 扫描合计 − 一趟的成本。合成 TU 上 ≈ 2.6 ms / 377.7 ms = **0.7%**；
  内核上 **0.2–0.8%**。低于 §9.4 里 5 reps 的墙钟波动（4.39–4.52 s，≈±1.5%），
  做出来也拿不到可归因的墙钟改善。
- 代价：这些扫描现在各有 `DCC_PASS_STATS` 子阶段和 debug 等价断言
  （`FwdSeparateFacts` 逐字段对拍）兜着；融成单趟要么丢掉这份可核对性，要么让
  「单趟 vs 旧八趟」两份实现并存，维护面反而变大。
- 更值得动的两处（本轮不改，记账）：`#pf_params` 每函数 63–93 ms（内核
  0.4–0.7%），`#setup` 最多 236 ms（`core.i` 1.9%，主项是逐 `static const` 的
  `const_eval`）。两者都在扫描之外，融合碰不到；若继续做 fmv，应从这里入手。


---

## §10 从 `architecture.md` 移入的性能内容

> 2026-12-09 由 [`architecture.md`](../architecture/architecture.md) 移出：以下只涉及读数、开关 A/B、档位与复杂度坍塌，与分层结构无关。分层与三层寄存器结构仍留在架构文档。

### 10.1 寄存器分配与指令选择（原架构 §6.2–§6.5）

三层结构（变量家 / 表达式暂存 / 块内事实）见 `architecture.md` §6。

#### 10.1.1 开关

四个默认全关，逐个 A/B：

| 开关 | 落点 | 作用 |
|---|---|---|
| `DCC_LEA_MUL` | `emit_mul_const` | 乘常数三档：`2^k`→`shl`、`3/5/9`→`lea`、其余→`imul $imm` |
| `DCC_ALU_IDENT` | 同上 | `x+0` / `x-0` 不发 ALU |
| `DCC_LOOP_HOME` | `regalloc.rs::loop_weighted_accesses` | 候选按 `1 << min(depth,3)` 加权 |
| `DCC_LEAF_HOME` | `regalloc.rs::plan_pool` | 只有无调用函数把 `r8/r9` 纳入候选 |

`DCC_EXT_POOL=r8,r9` 是独立开关，理由与实测表在 `regalloc.rs::ext_pool_selection` 上方。

#### 10.1.2 读数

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

#### 10.1.3 结论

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

#### 10.1.4 表达式层

已修常量位移，形态锁在 `tests/disasm_snapshots_x86_64/const_disp_load/`：

| 阶段 | `a[3]` 的发射 | 指令数 |
|---|---|---|
| 修前 | `mov %rbx,%rax; add $0xc,%rax; movslq (%rax),%rax` | 3 |
| `DCC_CONST_DISP_LOAD=1` | `mov %rbx,%rax; movslq 0xc(%rax),%rax` | 2 |

构造点 `mem/access.rs::emit_address_descriptor` 在 `ByteOffset::Constant` 上不再发 `add`，
`materialize_address::LoadScalar` 改用 `emit_load_mem_typed_disp`。这里踩过一个真回归：
disp 版 load 漏了 `__int128` 的"先高后低"分支，`-O2` 返回 3（应为 0）；补上 size=16 的
双次 `mov_rm_mem` 后转绿。disp 上限也收到 `i32::MAX - 8`，给高半字的 `disp+8` 留空间。

`scripts/probes/temp_access_buckets.sh` 把 `[r13+off]` 按偏移分桶：`move` 的 37 次帧访存是变量区
33 / 表达式深度槽 0 / 其它帧带 4，那 33 次落在 `_tcast_3`、`_tbin_4`、`_tcall_8` 这些编译器
临时变量上，所以"合并表达式临时槽"这条路找错了对象。`DCC_DEFASSIGN_HOME` 只收"所有出现
都在同一个块、第一次出现是定义"的局部，`move` 的两个 `temp` 分处不同块仍不进家——要收它
得把判据从"基名单块"改成"每个 SSA 版本各自单块"。

**决定：`DCC_CONST_DISP_LOAD` 等新开关同样默认关。** 单开对墙钟是噪声（−0.2%）。
（后由 §10.5 与另外四个开关合成翻档：合成后三个口径同向。）

复跑：

```bash
bash scripts/opt/reg_quality_metrics.sh --cc dcc --opt -O2 --src tests/bench/regpressure/p8.c --fn run
DCC_LEA_MUL=1 DCC_ALU_IDENT=1 DCC_LOOP_HOME=1 DCC_LEAF_HOME=1 \
    bash scripts/opt/reg_quality_metrics.sh --cc dcc --opt -O2 --src tests/bench/regpressure/p8.c --fn run
```

### 10.2 优化档位的性能读数与决定（原架构 §7.1 / §7.4）

档位派生机制与向量化边界见 §10.4。

性能相关的两条 A/B：

| 变更 | 读数 | 决定 |
|---|---|---|
| caller-saves 延伸池 O2/O3 默认开 | 开池/关池 median 1.0091，95% CI [1.0021, 1.0354]，慢约 0.9% | 回退，默认关 |
| O3 单轮 peel | 含 `if (i==0)` 的循环 +68.7% | 默认关，`DCC_LOOP_PEEL=1` 显式开 |

peel 的 +68.7% 不是实现错，而是副作用：guard 插在 for 之前，归纳变量不再定义在 entry
block，`regalloc` 把它从 `%r12` 赶到栈（`skip i: not-defined-in-entry-block`）。按"退化即
回滚"默认关。

#### 10.2.1 四档门禁读数

2026-12-08：gcc-torture `compile`（`LEVELS=0 1 2 3`）四档均 **2016/0**；
`cargo test --release` 6125 passed / 0 failed / 6 ignored；`make bootstrap` 8/0；
`make opt-eq` 既有 5 条；`make rex-hygiene` 既有 2 条；`make golden-cross` 6/0。

快速档图灵机 bb5 运行时中位数：dcc O0/O1/O2/O3 = 536/531/545/521 ms，同轮 gcc O1/O2/O3
在 261–287 ms（gcc-O0 为 690 ms）。编译期中位数 dcc 88/107/181/194 ms 对 gcc
26/49/70/75 ms——O1 只比 O0 贵 20%，O2 因整条 SSA 往返翻倍。四档产物 md5 互不相同。

本机沙箱有 10 条 sanitizer/gdb 用例不可运行（`RLIMIT_DATA` 容不下 ASan shadow，`ptrace` 被
seccomp 拒绝），宿主 gcc 构的程序同样失败，故 `tests/common/harness.rs` 探测后跳过；
其它失败原因照常报红。

### 10.3 SSA 往返的平方级坍塌（原架构 §8）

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
   函数最大 4084 语句（`sqlite3VdbeExec`）、最大 349 臂（`yy_reduce`）、块预算 0 命中；
   病理形状如 `limits-caselabels.c` 的 100002 语句 / 100000 臂。
   超限 ⇒ 函数保持 AST 原形（correct-by-bail，与 `has_multi_exit_cycle` 同一退路），
   不做 SSA 优化但产物仍正确。

语义不变的证据：`sqlite3.c -O2` 产物与改动前逐字节相同（2509624 B）；`cargo test
--release` **6129 passed / 0 failed / 6 ignored**（lib 4112，含支配树 oracle、深链活性
传播，以及准入预算两侧用例）；`disasm_snapshot` 与 `g10_snapshot_baseline` 基线未动。
新增诊断窗口 `DCC_SSA_SHAPE=1`（逐函数形状）与 `DCC_RTIME=1`（扫描/活性/分配分段
耗时），两者只读、不进任何判据。

### 10.4 优化档位与向量化边界（原架构 §7）

按 GCC `Optimize-Options` 对齐。判据三条：同档重复编译字节一致、四档与 gcc 对拍、绑核
配对计时。

peephole 与 blockopt 随档位派生：`O0→0`、`O1→1`、`O2→3`、`O3→3`（`peep_level_for` /
`level_for_opt`），每档一个 `OnceLock`，四档可同进程并行编译而不串味；
`DCC_PEEP` / `DCC_BLOCKOPT` 显式覆盖仍优先。

| 变更 | 读数 | 决定 |
|---|---|---|
| peephole / blockopt 随档位派生 | O2/O3 字节不变；O0 不再做帧槽往返删除，`g10_*.sha256` 基线重录 | 采用 |
| 便宜局部 pass 下沉到 O1 | `make opt-eq` 无新增 | 采用 |
| 向量化成本模型 | `vectorize_block` 只做形态匹配，无 profitability 模型 | 不动，见下 |

下沉到 O1 的是 `fold_nonnull_aggregate_conditions`、`prune_dead_stores`、
`prune_dead_locals`，`loop_opt` 只做 LICM 的门槛从 `level < 2` 降到 `level < 1`。O2 起
保留 `ipa_modref`、`ast_gvn`、`fold_aggregate_values_after_loops`、跨变量/跨函数 DCE 与
整条 SSA 往返。

向量化边界：`try_vectorize_for` / `try_vectorize_vnni` 都要求 `parse_counted_for(..., 4)`
（常量上界 ≤4）、body 单条赋值、`Type::Vector(elem, n)` 的 `count == n`；VNNI 侧
`lanes = vec_bits/16`（AVX2 = 16、AVX-512 = 32）与"常量 n ≤ 4"在语义上并不自洽。这是模式
标记而不是成本模型。按仓内纪律（无依赖分析不得重排/替换），本轮不动它。

### 10.5 求值基址复用与位移折入的翻档（2026-12-11）

「AST 直译器每次访问都付帧读写 + `%rax` 物化」这条线索的最后一段，是把**求值结果留在
目的号**：`p[i]` / `p->f` 的地址本来就该落在目的寄存器里，旧路径却统一搬到 `%rax`、
装载完再搬回来。五个开关合成这一刀，全部默认开（`=0` 逐个退回，关掉时产物逐字节不变）：

| 开关 | 形态 |
| --- | --- |
| `DCC_CONST_DISP_LOAD` | `add $imm` 折进 `[base+disp]` |
| `DCC_DEST_LOAD` | 地址已在目的号时 `mov dst,[dst+disp]`，省掉 `mov rax,dst` → load → `mov dst,rax` |
| `DCC_DEST_BASE` | 基址是寄存器家时 `mov dst,[home+disp]`；命中即返回，优先于折入路径（少一次搬进 `%rax`） |
| `DCC_POSTINC_FOLD` | `i++` 的旧值与紧随的读合并 |
| `DCC_DEAD_CONST_STMT` | 纯常量表达式语句（`1;`）不发字节 |

`DEST_BASE` 只收 `AddressBase::HomeLoad` 且家是 `Gp` 号（排除 `%r13` 帧指针），
段限定与浮点通道各有自己的寻址约定，仍走旧路径。读数（同一 `dcc -O2`，全开 vs 全关）：

| 对象 | 全关 | 全开 | 变化 |
| --- | --- | --- | --- |
| `lvm.c` `.text` 指令数 | 12492 | 12214 | −2.2% |
| `sqlite3.c` `.text` 指令数 | 385555 | 382643 | −0.77% |
| Lua `fib(28)` callgrind Ir | 500,272,887 | 485,359,303 | −2.98% |
| SQLite speedtest1 墙钟（5 轮交错中位） | 9449 ms | 9236 ms | −2.3% |
| Lua `fib(35)` 墙钟（7 轮交错中位） | 621 ms | 578 ms | −6.9% |

**决定：五个开关全部翻默认开。** §10.1.4 的「单开是噪声」针对的是单独
`CONST_DISP_LOAD`（−0.2%）；合成后静态、动态指令数与墙钟三个口径同向，且
`speedtest1 --verify`（`main,cte,orm,fp`）哈希不变（`65386787 199446be…`）。

产物级不变量：`tests/disasm_snapshots_x86_64/` 七个用例与
`tests/fixtures/g10_*.sha256` 两个夹具重录，差异只有 `add $imm` 折入 disp、
`mov %rax` 往返消失和 `mov $0x0` 常量语句消失；五个 g10 夹具的运行输出与 gcc 逐字节一致。

### 10.6 store 侧复用求值基址（2026-12-11）

§10.5 只覆盖 load：写内存仍先物化地址、押栈、再搬进 `%rcx`。最后一段是让
`p[i] = v` / `p->f = v` 直接写 `[home+disp]`，右值求值完一条 store 落地。开关
`DCC_DEST_STORE`（默认开，`=0` 退回旧路径且产物逐字节不变）：

| 形态 | 命中条件 | 发射 |
| --- | --- | --- |
| 元素 store | 非位域、无段前缀、基址为 `Ident` 且住在 callee-saved 家 | `mov [home+disp], src` |
| 成员 store | `is_arrow`、非位域、非 SSO、非 VLA、无段前缀、基址为 `Ident` | `mov [home+field_off], src` |

基址家只收 `rbx/r12/r14/r15`：右值先求值、后写内存，`r8/r9` 是 caller-saved，
右值里的调用会踩掉它。位域是 RMW 掩码、SSO 要大端翻转、VM struct 偏移运行时算，
三类都让回旧路径。读数（同一 `dcc -O2`）：

| 对象 | 全关 | load 侧 | + store 侧 | store 增量 |
| --- | --- | --- | --- | --- |
| `sqlite3.c` `.text` 指令数 | 385555 | 382643 | 380804 | −1839（−0.5%） |
| `lvm.c` `.text` 指令数 | 12492 | 12214 | 12202 | −12 |
| Lua `fib(28)` callgrind Ir | 500,272,887 | 485,379,266 | 481,262,734 | −0.85% |

墙钟无回退：Lua `fib(35)` 7 轮交错中位约 −1%，SQLite speedtest1 5 轮交错中位略快。
`speedtest1 --verify`（`main,cte,orm,fp`）哈希仍 `65386787 199446be…`；Lua 功能输出
与全关版逐字节一致。`g10_snapshot_baseline` 与 `disasm_snapshot` 均通过，说明
store 侧未造成快照/基线漂移，无需重录。

同批试过并**按无收益回退**的两条（读数留档，避免重走）：

| 假设 | 读数 | 结论 |
| --- | --- | --- |
| 嵌套描述符常量折叠（`ExprAddr` 链折成 `home+Σoff`） | `sqlite3.c` 380804→380804，`lvm.c` 12202→12202 | 零收益，回退 |
| `DCC_DEST_SIB`：单个运行时下标 + stride∈{1,2,4,8} 直接 `[home+rcx*stride+disp]` | `sqlite3.c` 380804→380775（−29，0.008%），`-O0` 339631 不变 | 无收益，回退；连带删除 `mov_rm_mem_sib_disp` 等发射辅助 |

运行时下标若还要再做，先解决 `mem/access.rs::emit_address_descriptor_with_index`
里 `BASE=0` / `INDEX=1` 的硬编码与临时寄存器分配（历史上 `dst==1` 与 `%rcx`
重合导致过 `base*stride` 的 bug）。

### 10.7 右值纯度的常量口径与死溅出（2026-12-11）

§15.2（`cross-block-regalloc-plan.md`）把 `luaV_execute` 的 2× 差拆成「帧流量 +
`%rax` 物化」之后，剩在发射层的第一个具体形状是 `s2v(base + GETARG_x(i))`：

```
mov %r14,%rax          ; base
mov %rax,-0x30(%r13)   ; ← 把基址押进帧临时槽
mov %r12,%r8           ; i
shr $7,%r8 ; and $0xff,%r8 ; imul $0x10,%r8
add %r8,%rax           ; 基址其实一直在 rax
```

右值（`(Instruction)((i>>POS_A)&MASK1(...))`）整棵树只写暂存号 `%r8`，`add` 用的仍是
`%rax` 里的基址 —— 那次押槽是**纯死存储**（实测该槽被写 7 713 432 次、读 0 次）。
根因不在发射臂，而在判据：发射臂的移位快道用 `const_eval::eval` 把计数折成
`shr $imm`，而 `rhs_only_writes_stage` 的移位计数只认 `Expr::Int`/`Expr::Char`。
`DCC_RHS_WHY=1 DCC_RHS_CONST_CNT=0` 编 `lvm.c` 共报 194 条拒绝，其中 120 条正是
`Cast(Int) → And.l → Shr 的计数不是 0..=63 的常量`：计数是没被前端折掉的
`Binop{Add, Int 0, Int 7}`（`POS_A = (POS_OP + SIZE_OP)`，随内联副本一路活到发射期）。
注意**手写的最小宏夹具里 `MASK1(8,0)` / `POS_B` 会在解析/常量折叠阶段就变成
`Int 255` / `Int 15`**，两臂产物一样，测不到判据 —— 这也是第一版回归夹具假绿的原因；
回归用例改用 `(int)7.9`（`const_eval` 得 7，但前端不折）把未折叠节点稳定送到发射臂。

修法（判据单源化）：

* `rhs_only_writes_stage` 改成 `rhs_stage_why(r).is_none()`，判据本体只有一份；
* 新增 `shift_count_imm`：与发射臂**同一条** `const_eval` + `0..=63` 判据
  （超出范围的计数会退回 `%cl` 通道，那条路写 `%rcx`，不得放行）；
  `folds_to_imm_int` 供乘法一侧用，同样走 `const_eval`；
* 计数命中快道时**不再递归判据计数树**：快道根本不求值计数，`offsetof(...)`、
  `(int)7.9` 这类可常量求值、但不在叶子白名单里的节点不该被误判成「写了别的号」；
* `DCC_RHS_CONST_CNT`（默认开；`=0` 退回「只认字面量」，与改动前逐字节相同）；
* `DCC_RHS_WHY=1` 诊断窗口：打印判据**拒绝的原因**（`Cast→_Bool` / 计数非常量 /
  非标量成员 ……），扩白名单前先用它分类，而不是只看布尔值。

读数（同一 `dcc -O2`，`DCC_RHS_CONST_CNT=1` vs `=0`）：

| 对象 | `=0` | 默认 | 变化 |
| --- | ---: | ---: | ---: |
| `lvm.c` 指令数（`objdump -d`） | 12 055 | 11 934 | −121（−1.00%） |
| `sqlite3.c` 指令数（`objdump -d`） | 389 549 | 389 536 | −13 |
| Lua `fib(28)` callgrind Ir（`--dump-instr=yes`） | 476 084 614 | 470 425 702 | **−1.19%** |
| `luaV_execute` Ir | 351 732 790 | 346 076 272 | −1.61% |
| `luaV_execute` 帧槽写 | 36 510 243 | 30 853 725 | −5.66 M（正是那批死存储） |

**墙钟：不可判。** `fib(35)` 15 轮交错（两产物由同一编译器在两种开关下各建一次）：
min 565.5 → 566.4 ms（+0.16%），中位 599.5 → 586.2 ms —— 噪声（本机 sd ≈ 10–15%）。
这一条只按「去掉死存储、静态/动态指令同向」记账，**不记墙钟收益**；也再次说明
「指令数下降 1% 在这个负载上换不到 1% 墙钟」。

`=0` 的产物与改动前逐字节相同：另存 HEAD 二进制直接对照，`lvm.c -O2 -S` 与
`sqlite3.c -O2 -c` 两边 `cmp` 全等，回滚粒度是「一个环境变量」。
回归用例 `const_evaluable_shift_count_does_not_spill_the_base` 锁四件事：
`DCC_RHS_WHY=1` 下关臂报出计数口径、开臂不报；开臂 `f` 里的 `mov` 更少；
开臂没有 `mov %rax,-N(%r13)` 这条基址押槽；两臂运行结果一致。

判据当时仍拒的形态：`Comma`（`Protect` 宏的 `savestate(...)` 前缀）57 处、
`Union("Value")` 成员 7 处、`Deref` 4 处；这四类在 §10.8 一并处理。
§10.7 单独成立，仍然**不是**全局寄存器分配。

---

### 10.8 指令选择层收口：内存真值测试、右值形状、`%rax` 物化（2026-12-11）

§10.7 之后剩下的两类每步代价：`if (trap)` 先把帧槽搬进 `%rax` 再 `test`，
以及解引用固定落 `%rax`。这是**指令选择**问题，不是「多选几个家号」——
旧读数已经证明后一条路（§15.2：`DCC_EXT_POOL` −0.10%、`DCC_SHARED_SLOTS_ALL`
+1.8%）是零和。本轮把发射层能静态证明的形态全部吃掉：

* `DCC_MEM_TRUTH`（默认开）：`opcode.rs` 的 `AluRm::encode` 新增 `(Mem, Imm)`
  的 CMP 编码（`80/81/83 /7`，ModRM/disp 与 `gas.rs::modrm_disp_bytes` 同口径）；
  `Insn::cmp_mem_imm` 附同源 GAS 文本；`gen_cond_jump_to_inner` 对「帧/spill 家的
  标量局部」直接发 `cmp $0,disp(%r13)` + jcc。全局与嵌套捕获名不进这条路
  （它们没有帧 home，误调 `home_for` 会触发 E1134）。
* `DCC_RHS_SHAPES`（默认开）：`(void)常量, expr` 的逗号前缀在
  `gen_expr_cast` 里一条不发，可以并入白名单；≤8 字节 union 成员走
  `emit_load_self_typed(size, …)`，与标量同属 dst-directed 装载；其余 Comma
  与 >8 字节 union 仍拒。`DCC_RHS_WHY=1` 编 `lvm.c` 的拒绝数从 74 降到 3。
* `DCC_DEST_DEREF` 翻默认开：A/B 实测再降 0.76% Ir、帧写少 2.06 M。翻默认前
  先修掉两处真实缺陷：快道对**全局指针**误调 `home_for`（`luac.c::doargs`
  的全局 `output` 报 E1134 + E1133），以及**第一个** deref 快道漏查 %gs/%fs
  段前缀（把段访问降级成普通装载，`seg_qualifier` 用例当场抓到）。

读数（`DCC_*=0` 关臂 → 本轮默认；关臂与改动前逐字节 `cmp` 全等）：

| 对象 | 关臂 | 默认 | 变化 |
| --- | ---: | ---: | ---: |
| `lvm.c` 指令数（`objdump -d`） | 11 934 | 11 711 | −223（−1.87%） |
| `sqlite3.c` 指令数（`objdump -d`） | 389 549 | 386 685 | −2 864（−0.74%） |
| Lua `fib(28)` 总 Ir | 470 425 702 | 457 057 269 | −2.84% |
| `luaV_execute` Ir | 346 076 272 | 333 734 777 | −3.56% |
| `luaV_execute` 帧载入 | 50 908 666 | 41 138 320 | −9 770 346（−19.2%） |
| `luaV_execute` 帧写 | 30 853 725 | 28 796 811 | −2 056 914（−6.67%） |

墙钟（`fib(35)`，15 轮交错）：min 567.2 → 549.5 ms（−3.11%），中位
581.3 → 558.8 ms（−3.88%），sd ≈ 12 ms。方向一致但本机噪声不小，仍不作为
唯一判据。产物级证据：`objdump` 中 `lvm.o` 新增 103 条 `cmp $0,disp(%r13)`，
8 个反汇编快照与 G10 的 `stmt_expr.c` 基线按审查后的新形态重录
（差异全是「直接按家装载 / 少一次押槽 / 内存比较」）。

**仍未实现的是 SSA 版本级全局寄存器分配**：`ra`/`cl` 等跨 label 局部仍占帧槽；
要给它们家号必须先让 `Dispatch` 函数进入可重建 IR，并在非结构化通道闭合
label phi 的使用点改名（§15.2、`regalloc.rs` 的 `shared_slots=false` 理由）。
本轮没碰这条结构改变，是因为现有证据（§13 的 +1.8%、§15.2 的 −0.10%）
表明只扩池/只开共用是净亏；把它做对需要重写 `ssa/rebuild.rs` 的 Dispatch
臂与 `to_loc_map` 的版本粒度生产端，属于下一层，不用本轮的窄切片冒充。

### 10.9 非结构化通道：Dispatch 屏障解除与 label phi 的严格口径（2026-12-12）

本节把 §10.8 结尾挂着的「下一层」做完：computed goto（`goto *expr`）的函数不再
被整函数挡在 SSA 通道外，label 汇合点的 phi 改成严格口径，并给出「同基名多版本」
与「版本级寄存器分配」的量化读数（含一次读数订正）。

#### 10.9.1 Dispatch 屏障：根因与改法

根因在 `src/opt.rs` 的提升门禁：函数里只要出现 `goto *expr`，整函数就不进 SSA
通道，于是 computed goto 的函数（解释器主循环那种）拿不到全局寄存器分配 ——
它们只能走 AST 通道，每个局部都在帧里。

改法：

* `Terminator::Dispatch { target, targets }` 带上**运行期目标表达式**。它不能被
  写成 `Unreachable` + 手塞 `succs`：后继集合是活性/支配/支配边界的输入，
  `term_succs` 只认终结符，手塞的缓存会被下一次 `refresh_cfg` 抹掉；
* `src/ssa/build.rs` 用 `pending_dispatch: Vec<(String, Operand)>` 存降级后的
  目标（label 可能全部出现在这条语句之后），`src/ssa/build.rs` 末尾统一接边；
* `src/ssa/rebuild.rs` 的 `force_flat` 路径发 `Stmt::GotoIndirect`，结构化
  `rebuild_bb` 仍然**显式拒绝** Dispatch（结构化重建器的 `while`/`if` 恢复算法
  以结构化 CFG 为前提）。

两个必须一起做的副产物（缺一个就是 SIGSEGV）：

* `rewrite_source_labels`：linear rebuild 把标签发成 `label.L0`，而静态跳表的
  初值仍是 `&&L0` —— 运行期跳到不存在的落点。它**只改 `LabelAddr`**，不改已经
  改过名的 `Goto`；
* `refresh_static_inits`：把重建后体里同名 static local 的初始化式换进静态局部
  表，后端预注册才能拿到 `&&label.*` 并重定位到真实 label。**仅对含 `label.*`
  的重建函数刷新**。

还有一条会咬人的：VRP 曾把 computed goto 的循环条件折掉（`main` 无限循环），
根因是 VRP 没有 Dispatch 边的传播、而循环推理假设可约 CFG。修法是补 Dispatch 边
传播，并**对含 Dispatch 的函数跳过 VRP**。

#### 10.9.2 label phi 的严格口径（`DCC_LABEL_PHI_STRICT`，默认开）

旧实现在三处不完整，任何一处单独都会静默读到错版本：

1. **判据只看第一个前驱**。`first_vars` 是第一个前驱的定义集，第一个前驱没定义
   某个基名时（比如 `if (x) goto L1;` 那一支上该变量没被赋值），那个基名整族漏掉
   —— 它在汇合点上的值同样取决于走了哪条路，一样需要 phi。
2. **版本号取「前驱里的最大版本 + 1」**。两个 label 各自对同一基名建 phi 时，
   两个 dest 会**同名** —— 两个不同的定义共用一个名字，改名阶段就会把一条指向
   另一个定义的引用改过来。
3. **改名是「全局一张表打所有 label BB」**，且只落在 label BB 自身。两个 label
   对同名变量各自建 phi 时，后写的 dest 覆盖先写的，前一个 label 里的读被指向
   **另一个**汇合点的合并值；而 phi 的效力覆盖它**支配**的所有后继块，那些块里
   记的旧版本名已经被 phi 取代，不改就读到被取代的版本。

改法：

* 判据看**所有前驱定义的并集**，并沿**支配链**回溯补上前驱自己没定义的那些入边
  （否则 phi 少一条入边，合并值在缺的那条路上根本没被算进去）；
* 版本号取「函数全局最大版本 + 1」并逐个递增；
* 改名按**支配关系**逐 label BB 进行：一个块里的读只受「它自己 + 它所有支配祖先」
  上的 phi 影响，所以每个 label BB 只用自己那张表改**它支配的块集合**；多级 phi
  的链式替换由「浅的先改」自然级联（浅层把 `x.3` 改成 `x.4`，深层再把 `x.4` 改成
  `x.5`），不需要把祖先的表累积进后代的表（那样反而让后代表里的键被祖先的 dest
  覆盖）。

为此给 `Dominators` 加了 `idom_of`。**坑**：`compute_dominators` 把 entry 的 idom
设成它自己（`idom[entry] = entry`），所以「idom 指向自己」就是「没有支配者」，
必须在那里断开 —— 否则「沿 idom 链向上走」的调用方会绕成死循环（第一版就踩了：
支配深度读数全是上限 100000）。

`=0` 逐字回到改动前的实现（`insert_label_phis_legacy`），供 A/B 与回滚臂用。

**A/B 读数**（`sqlite3.c` 同一份源、`dcc -O2`）：

| 对象 | `DCC_LABEL_PHI_STRICT=0` | 默认 | 变化 |
| --- | ---: | ---: | ---: |
| `sqlite3.c` 产物字节 | 2 513 824 | 2 513 952 | +128（+0.005%） |
| `sqlite3.c` 指令数（`objdump -d`） | 389 619 | 389 612 | −7（−0.002%） |

语义侧：SQLite shell（`sqlite3.c` + `shell.c`）在 gcc 与 dcc 两个产物上跑同一组
17 条 SQL（建表/索引/事务/多表 join/聚合/`group_concat`/子串与大小写函数/递归
CTE/`json_object`/`json_array`/`LIKE` 与 `GLOB`/`CASE` 分组/`PRAGMA
integrity_check`/`sqlite_master` 列表），输出**逐字节一致**。

Lua 侧：32 个官方测试文件逐个与 gcc 版对照，**27 个完全一致**；余下 5 个
（`attrib` / `big` / `files` / `math` / `sort`）的差异全部归因于「进程随机种子不同」
与「路径名不同」，不是语义差异 —— 补一组**确定性**对照（`math.randomseed(42)` 后
对 2 万元素排序、累加、字符串排序）：gcc / 新口径 / 旧口径三方输出**逐字符相同**
（`sorted[1]=0.00015294293279488613`、`sum=10020.954131215`、`k00047 k49658
k99994`）。`fib(27)` 三方同为 `982090`；墙钟新旧口径无差异（3 轮 60–64 ms，
gcc 39–41 ms）。

#### 10.9.3 同基名多版本本来非零：读数订正与版本级的下一步

任务名里的「SSA 版本级」在本仓落到一个具体问题：**同基名的不同 SSA 版本，能不能
分到不同的号**。为此给分配器加了一个读数（`DCC_REGALLOC_VERSION_CENSUS=1`，
只诊断、不参与任何决定）：`version_split_census` 按 `each_occurrence` 的 `pos`
统计同基名版本之间「不重叠」的版本对（`liveness::compute` 的逐点口径只会更紧，
这是**上界**）。

本节初稿把第二行读成了 0，并据此推出「IR 构造层不做变量版本化」。那条推论是
**读数误读**，不是 IR 事实。订正后的读数（同一批源、同一个 `dcc -O2`）：

| 载体 | 版本总数 | 同基名多版本 | 其中可分号 | 不重叠对 |
| --- | ---: | ---: | ---: | ---: |
| `sqlite3.c`（1588 个进 SSA 的函数） | 60 373 | **1 827** | 1 138 | 8 715 |
| `lvm.c` 等 Lua 源（502 个函数） | 28 861 | **676** | 247 | 34 790 |
| 对照用例（两个 label 各自对 `a` 建 phi） | 7 | 1 | 1 | 1 |
| 对照用例（一段 `for` 循环，**优化前**的 IR） | 13 | 2 | 1 | 1 |

关键读数是前两行：**分配决策点上（`plan_for` 拿的是优化之后的 IR），同基名仍然
有大量多版本**。原因是本仓的 IR 构造层从很早就在做变量版本化：`Builder::define`
只负责把已经发出的定义登记为当前版本；版本号由每个写点在发射指令前调用
`next_version` 取得 —— `Expr::Assign`、声明初始化、自增自减、内联汇编输出与
`lower_lvalue` 都是同一条规则，phi（`insert_loop_phis` / `insert_label_phis`）
只是又一类发号者。旧文把「`define` 按基名更新 `current`」误当成「按基名覆盖
定义」，于是把版本 > 0 全归给 phi，又进一步误以为优化会把它们收敛掉。简单的
`for` 循环走完整个 pass 管线后 `acc` / `i` 仍各有多个版本，单测
`version_split_census_sees_multi_versions_after_the_pass_pipeline` 钉住这一点。

于是结论要分开写：

* **不需要**为了「让同基名多版本非零」升级 IR 层；它本来就非零，旧表的 0 是读数
  误读。
* **普通汇合点的合法 SSA 已在构造层补齐**：
  - `if/else` 两臂从同一份入口状态起降，汇合块为「两臂版本不同」的基名补
    `phi`（`Builder::merge_join`），分支内新声明的变量不参与合并；
  - 循环入口 phi 的入值改成 **preheader 末尾的到达定义**（`reaching_def_at_end`
    沿支配链找），不再用「RPO 里 header 之前的最后一个定义」；嵌套循环因此拿到
    外层循环头 phi 的合并值，而不是外层出口 phi 或进函数前的初始值；
  - preheader 判据从「不在单 latch 的自然循环体里」改成「不被 header 支配」，
    `while` 内 `continue` 的双分支不会再被误当成循环外前驱；
  - `VRP` 增加 phi 的**多区间**折叠（单区间 hull 会填平 `!(j∈[1,7])` 的洞），
    `merged_anti_impossible` 一类的 anti-range 证明不回退。
* **switch 汇合与多出口循环也已补齐**：
  - `Builder` 记录每条控制流边的 `current` 快照（`edge_state`）；`break`/
    `continue`/提前退出发生在块中间，不能再拿「块末尾状态」当边值；
  - 循环出口（正常落出 + 所有 `break`）与 `switch` 出口（各 case + 无 default
    的未命中路径）用 `merge_at_edges` 按**边**合并并补 phi；
  - 循环体改名作用域从「自然循环体」扩展到「header 支配 − 不经 header 可达」，
    侧出口（`if (i==1) return …`）不再漏改名；
  - `insert_loop_phis` 前先 `refresh_cfg`，`find_loop_body` 不再读建树期的旧
    `preds`（`do`/`for` 组合实测漏块、循环携带变量不建 phi）；
  - `jump_threading` 的空跳板合并只处理**单前驱**跳板，并把目标块 phi 里来自
    跳板的前驱名改标到源块；旧写法在多前驱汇合上会删掉循环变量的 phi 行
    （实测按版本分裂后死循环）。
* 分裂门现在只剩一条：**闭合 SSA**（`base_is_safe_to_split` = 每个使用都被唯一
  定义支配）。`if/else`、循环头/出口、switch 汇合、`break`/`continue` 边都已有
  phi，跨块基名也可分裂；label / computed-goto 函数仍保持基名粒度（那套 IR 用
  label phi + 线性重建承载，不参与版本挑号）。
* 产物面：
  - 默认档对 `tests/fixtures/{c,opt}` 全量 614 个夹具做 `-O0/-O1/-O2/-O3`
    执行对拍，**0 条 OPT-DIFF**（`make opt-eq` 绿）；
  - `DCC_VERSION_HOME=1`（**去掉单块限制后**）同档位开/关对拍
    **0 条 GATE-DIFF、0 条编译失败**；
  - Lua 5.5.1 官方套件（`ltests/plain/user` × `-O0..-O3`）归一化后逐行与
    `gcc -O2` 相同；这里暴露过一条新的 IR 边界：`unpackint` 的同名局部
    `lua_Unsigned mask` / `int mask` 是**不同类型遮蔽**，SSA 按基名只能发一条
    声明。strict 通道因此整函数退回 AST（`collect_local_decls` 的
    `decl_type_conflict`）；analysis-only 不拦（不重建，且 regalloc 的
    `shadowed-with-different-type` 已拒绑），否则 `luaV_execute` 会丢掉整份
    家信息，Lua heavy 负载实测 +11%。
  - `cargo test --release`、`check_fixtures`、`bootstrap` 全绿。
  `DCC_JOIN_PHI=0` 只关「普通汇合点 phi」，用于 A/B 定位；循环入口/出口/switch
  的合并没有独立开关，所以它不是整轮回滚臂（整轮回滚仍靠既有 `DCC_*` 组合与 git）。

**交付端**则已经彻底版本粒度化：`to_loc_map` 逐个 SSA 版本显式 `bind`，键是版本名
而不是基名；默认档「同一基名的所有版本拿到同一个家」由「决策按基名」保证，并由
单测 `to_loc_map_covers_every_ssa_version_with_one_home_per_base` 的第 (c) 条钉住。
`DCC_VERSION_HOME` 打开后，同基名不同家是**预期形状**，由 `compute_splits` 消化；
真出现不可分裂基名却拿到两个家，`to_loc_map` 仍会点名（`plan_house_conflict`）。
重建端在分裂表非空时改走平面化（`needs_flat_rebuild`），用真 phi 拷贝而不是
「phi dest 当入值别名」的结构化折叠 —— 后者假定一个基名在 AST 里是一个可变变量。

所以现在的状态是：**普通汇合、循环、switch 的 IR 都已合法 SSA**，版本级决策的
安全门只剩「闭合 SSA」这一条，跨块基名也能分裂。剩下的只是**产物层**选择：
`DCC_VERSION_HOME` 仍默认关，等 A/B 读数（多出分裂局部与号槽归属变化）背书后再
决定是否默认打开；IR 侧的合流点/phi/到达定义/边状态框架已经完整。

#### 10.9.4 回滚臂

本轮全部新行为都挂在开关下，`=0` 逐字节回到基线：

```
DCC_RHS_CONST_CNT=0 DCC_MEM_TRUTH=0 DCC_RHS_SHAPES=0 DCC_DEST_DEREF=0 \
DCC_SSA_UNSTRUCT=0 DCC_LABEL_PHI_STRICT=0 DCC_VERSION_HOME=0
```

对 `sqlite3.c -O2`，该组合的产物与 HEAD 在**同一环境变量**下的产物逐字节一致
（`615fa961…`，2 513 824 B / 250 081 6 B）。这条对照必须两边同环境：
`DCC_SSA_UNSTRUCT` 是 HEAD 就有的开关（默认开），只在一侧关掉它就是在比两件
不同的事 —— 早期一次误判就是这么来的（把 `=0` 只加在当前版本上，得出「回滚臂
不成立」的假结论）。

本轮门禁：`cargo test --release` 1913 passed / 0 failed / 6 ignored（另有 4184 个
库内单测）；`cargo fmt --check`；`cargo clippy --all-targets -- -D warnings`；
`scripts/fixtures/check.sh`（1345 个候选夹具）；`scripts/checks/opt_equivalence.sh`
→ `OK (0 OPT-DIFF)`；`scripts/upstream/torture_gate.sh` → compile 2016/0、execute 1701/0。

---

### 10.10 峰值内存、O(B²) 与 -O0 快路径（2026-12-12）

本节按「先降峰值内存 → 消 O(B²) → 补 -O0」的顺序收口。所有改动只影响调度、
诊断与扫描范围，不改变产物字节：`sqlite3.c` 的 `-O0` / `-O2` 目标文件 sha256
与改动前逐字节相同（`343ad16b…` / `1945cfba…`）。

#### 10.10.1 内存审计：边状态只记汇合出口

上一轮给 `Builder` 加了逐边 `current` 快照后，lvm.c 单 TU 从 0.55 s 涨到 1.1 s。
根因不是「记录边状态」本身，而是**每一条控制流边都克隆整张变量表**
（O(边数 × 变量数)）。现在的口径：

* `join_targets` 只收循环 `end` 与 switch `exit`；普通 `if/else` 用两臂快照，
  不写 `edge_state`。
* `note_edge` 在 `analysis_only` 通道直接返回：这条通道不重建、不插 phi，
  边状态没有任何消费者。`luaV_execute`（799 块 / 7533 指令）实测
  `edge_clones=0`，SSA 建树 285 → **246 ms**，函数总耗时 363 → **326 ms**，
  RSS 116 → **107 MB**。
* `incoming_edges` 改为「只 push、不逐次线性查重」，汇合点统一 `sort + dedup`。
  旧写法在「N 个 case 落到同一 switch 出口」时是 O(边数²) 字符串比较。
* `merge_at_edges` 用 `remove` 取走边快照，合并前不再把每张表再 `clone()` 一次；
  大 switch 的边状态在合并后立即释放（同一个汇合点只消费一次）。
* `DCC_MEMDBG=1` 新增 `dcc: memdbg-edge <fn> joins=… edge_clones=… edge_vars=… label_snaps=…`：
  `edge_vars`（累计克隆的变量项）就是这类回归的单一审计读数。

其余大块分配点复核：`Function::fork` 只在 `pipelining::apply_plan` 的「副本落地 →
验证 → 提交」里按**接受计划**出现，不在逐边/逐块路径；`ssa_passes#facts_clone`
在 SQLite 上 **0.017 ms**；`definitely_assigned` 的 `HashSet<String>` 已在 §9.9
位图化。

testfixture 的 88 个 TU 仍按 `scripts/upstream/check_sqlite_suite.sh` 的「一 TU 一进程 +
一次链接」构建；dcc 自己的多文件入口另加内存上限（§10.10.4）。

#### 10.10.2 O(B²)：`pending` 闭合检查的 O(函数数 × 累计跳转数)

`20001226-1.c`（8192 条 goto）的 `preds.dedup()` 已在 §10.3 删除，当前
`-O0/-O2` = **0.32 / 0.43 s**（9 轮中位），不再有 20 s 的建 IR。

本轮又抓到一处同型扫描：`check_pending_labels_closed` 在**每个函数收尾**时遍历
整个 TU 累积的 `pending` 跳转表（到 `resolve` 阶段才清空）。SQLite `-O0` 的
perf 读数里它占 **14.8%**，紧随其后的 `__memcmp` **11.5%** 也是它在
`labels.contains_key(&String)` 里打出来的。改法是每个函数记下进入时的
`pending.len()`，收尾只检查 `pending[start..]`。跳转表语义不变，未闭合内部标号
仍然当场报 `E1102`。

#### 10.10.3 -O0：profile 后的两刀

`-O0` 的 `DCC_DBG_MEM` 分段（SQLite，干净单进程）：

| 阶段 | 改前 | 改后 |
|---|---:|---:|
| preprocess | 322 ms | 322 ms |
| parse | 442 ms | 442 ms |
| lower | 264 ms | 264 ms |
| opt-passes（仅 always_inline 等） | 296 ms | 296 ms |
| codegen | 2.30 s | **1.00 s** |
| 合计墙钟（中位） | **3.65 s** | **2.35 s** |

codegen 里的两笔浪费：

1. **`pending` 闭合检查**（§10.10.2）：函数体发射 2.32 → **0.83 s**。
2. **`CommonImage` 镜像组装**：x86_64 的 `compile()` 曾把 `code`/`rodata`/`data`
   整段克隆、对每条重定位 `format!("{:?}")`、逐节复制 `extra_sections`，随后
   `emit()` 只读诊断/透传字段，全部丢弃。新增 `CommonImage::diagnostics_only`
   后这部分约 **0.09 s** 归零。`build_object()` 一直用的是后端自己的 `self`，
   产物字节不受影响。

同机同轮对照：

| 对象 | 改前 | 改后 | gcc | dcc/gcc |
|---|---:|---:|---:|---:|
| SQLite `-O0` | 3.65 s | **2.35 s** | 2.84 s | **0.83×** |
| SQLite `-O2` | 9.98 s | **8.34 s** | — | — |
| lvm.c `-O0` | — | **0.16 s** | — | — |
| lvm.c `-O2` | — | **0.57 s**（RSS 121→113 MB） | — | — |
| kernel `fs/open.i` `-O0/-O1/-O2` | — | **1.55 / 1.85 / 1.97 s** | — | — |

`-O0` 已从报告里的 1.14× 拉到 **1.0× 以内**；剩余热点是 malloc/free 等通用分配
（perf 单项均 <7%），不再有单一 O(n²) 扫描。

#### 10.10.4 并行/调度：按 RSS 限制 `-j`

多文件入口（`dcc -c a.c b.c …` 与内置链接器的源文件编译）的 worker 数不再只看
CPU，还按内存压：

| 环境变量 | 默认 | 语义 |
|---|---:|---|
| `DCC_JOBS_RSS_MB` | 512 | 每个并发 TU 的峰值 RSS 估算；`0` 关闭内存限制 |
| `DCC_JOBS_MEM_PCT` | 80 | 可用内存的使用上限百分比 |
| `DCC_JOBS_TRACE=1` | 关 | 打印 requested/cpu/available/per_job/最终 worker 数 |

可用内存取 `/proc/meminfo` 的 `MemAvailable`，再与 cgroup v2/v1 配额取小；
显式 `-jN` 也会被压住（这正是「按 RSS 限制 -j」的含义），需要完全交给外层
`make -j` 排程时设 `DCC_JOBS_RSS_MB=0`。纯函数 `cap_degree_by_memory` 有 6 条
单测覆盖（内存未知、关闭限制、按内存压、充足、永不为 0、headroom 上限）。

#### 10.10.5 内联预算：不动

本轮**没有**提高内联预算，也没有改 `ALWAYS=4000` / `EXPR_SPLICE=1200` /
per-caller `800` 的默认值。报告里的反例仍然成立：SQLite 上把预算
60k → 120k → unlimited，编译时间 53.7 → 58.3 → **233.4 s**，指令数
425k → 449k → **1 002k**。当前代码体质量下，内联确实是「把胖函数复制一遍」；
下一步应先修 body quality，而不是继续放松预算。

#### 10.10.6 门禁与回滚

* `cargo test --release --lib`：4196 passed / 0 failed。
* `scripts/fixtures/check.sh`：1345 个候选夹具全过。
* `scripts/checks/opt_equivalence.sh`：`OK (0 OPT-DIFF)`。
* `sqlite3.c -O0/-O2` 对象 sha256 与改动前一致（见本节开头）。
* 回滚：`DCC_JOBS_RSS_MB=0` 关闭并行内存压；其余为无开关的扫描范围/镜像构造
  优化，不改变产物。

---

## 结语

v1 的排序是"先把门修好，再谈收益"；v2 的顺序是"**先让收益可判定，再按收益排序**"。
两者都要修尺子，但 v2 多了一句必须写下来的话：

> **唯一能证明提速的是墙钟，唯一能解释提速的是分配/拷贝账；两者缺一，结论不成立。**

而"每 pass 克隆 AST"这条线索的真实价值，不在它自己（收益 0），而在它训练出的那条规则——
**去找"每函数复制整表"，别去找"复制 AST"**。这条规则已经在本仓兑现了 −26.5% 与 −66% 两次。
