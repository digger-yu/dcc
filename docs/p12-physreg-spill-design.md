# P12 — 物理寄存器家分配与帧偏移守门人 / 值通道统一

> 本文档是 `src/ssa/regalloc.rs` 与 `src/codegen/x86_64/` 两侧设计的入口。
> 代码注释里旧版的「第 7 节.x」编号来自已下线的 `docs/ssa-pass-upgrade-plan.md`，
> 那些结论现在以本文与代码注释为准；本文件把
> 物理寄存器家（physreg home）分配的**现状**与帧偏移守门人 / 值通道统一的落地结果
> 合在一处，避免读代码时反复跳文件。

## 1. 物理寄存器家（physreg home）

SSA→AST 重建把同基名的多个版本塌缩回同一个可变量，读写的**先后**就是语义，
因此分配粒度只能是变量（基名）。这也决定判定偏保守：活性区间取「该基名在
IR 里最早出现的位置 ~ 最晚出现的位置」，跨分支、跨回边一律按最坏情况算重叠。
少绑一个变量只是少一点收益，多绑一个就是静默错值。

### 1.1 准入条件（每一条都对应一个实测过的失败形态）

1. 只处理局部 `Decl::Var`，且类型是 1/2/4/8 字节的标量整数或指针。
   浮点要换 xmm 通道（后端没有为它准备的宽度口径），聚合/数组/向量本质是
   内存对象，`long double` 是 10 字节对象，`_Atomic` 与位域另有语义。
2. 地址被取走过 ⇒ 不绑。判据复用 `ast_gvn::addr_escaped_names`，绝不自己
   再爬一遍 AST —— 两套逸出判据里弱的那一套会决定产物。
3. 出现在任何内联汇编的操作数里 ⇒ 不绑。asm 输出写回虽然已经认识绑定表，
   但 `"+r"`、`"=m"` 与「栈槽从此没人写」的组合还缺一整批实测，不把未验证
   的形态交给自动分配。
4. 函数体里有嵌套函数 ⇒ 整个函数不绑：嵌套函数按帧偏移访问外层变量，而
   绑定变量的那个偏移没人写。
5. `static` / `_Thread_local` / 纯 `extern` / `volatile` / `cleanup(...)` /
   `__asm__("label")` 过的变量不动；用户已经手写 `register asm` 的名字更
   不动（它占的那个号也从池子里扣掉）。
6. `-g` 不再拦本 pass：Phase 6.2 接线后 `src/debug.rs` 已对每个物理寄存器
   家的局部发 `DW_OP_regN`（见 `register_homes_allowed` 与钉住用例
   `debug_info_no_longer_gates_the_register_home`）。
7. 名字在函数里被**重复声明且类型不同**（遮蔽）⇒ 不绑：后端按名字共用一个家。
8. 基名的**第一次出现必须是 entry 块里的定义**：
   - 只看「先定义」会放过 `int x; if (c) x = 1; return x;` 这种「某条路径
     才初始化」的变量，未初始化的那条路径就会读到调用者留在寄存器里的值
     （-O0 读到的是栈垃圾）—— 同一个未定义行为在两个档位给出两个确定值，
     等价性门禁就变成抛硬币；
   - 形参也不行：它的值由 ABI 送进来，在 IR 里的第一次出现是使用而不是定义。

### 1.2 候选池

- 基础池 `POOL`：GP callee-saved / caller-saved 中不被发射侧当固定暂存号
  的号。
- 延伸池 `AUTO_EXT_POOL`：默认 `{r8, r9}`。`rcx` 已否决（被
  `gen_expr_decay(r, 1)` 当二元运算右操作数的固定暂存号）。
- `DCC_EXT_POOL` 环境变量可逐号裁剪；设为 `0` 即完全关池用于对比。

## 2. 帧偏移守门人（frame-offset gatekeeper）

x86_64 帧分配由 `SretRule` 枚举 + `reconcile_frame_demand` 扫描单一真源驱动：

- **位域 RMW（P0）**：H1/H2 几何下不再手写帧偏移；`bf_rmw_slot(depth)` 带
  边界断言。
- **trampoline band 动态预留（P2）**：按 `vec_band_slots(vec_size)` 计槽数
  （`max_vec_chain_depth × slot` 的实测形式），替代原固定 512B；浅表达式函数省下
  大部分，深链函数按真实深度给足。
- **Decl 初始化 save/restore 与 sret watermark 配对（P1 follow-up）**：
  `bf0bc38d`。
- **诚实预留（P3）**：`stack_reserve = 0`（动态暂存全部由 `emit_sub_rsp`
  自给）。

所有偏移访问器从带表派生（`src/codegen/x86_64/abi/layout.rs` 的 `FrameLayout`）：
`vec_temp(slot, size)` / `vec_band_slots(size)`、`bf_rmw_slot(depth, slot)`、
`spill_off(slot)` / `spill_band_bottom()`、`late_band_bottom()` /
`fits_in_late_band(low)` / `allows_late_allocation(low)`、`frame_base()`、
`canary_fits()`、`fits_above_bottom(low)`。sret 区由 `resolve()` 期定下的
`sret_region_base` 字段表达（生成期会被单调下移，判据见该文件的布局测试）。

## 3. 值通道统一（channel unification）

双通道（GP / x87 `st(0)`）经 `emit_operand_to_st0` 单一交界入口：

- `float_in_st0(&Type)` 是「这个类型的 rvalue 在 st(0) 吗？」的**单一谓词**，
  识别标量浮点（`Float`/`Double`/`LongDouble`）与 `Type::Imaginary(inner)`
  并委托 `inner.base`。
- `emit_int_to_st0` 是整数→st(0) 的唯一路径，发射
  `sub rsp,32; mov [rsp],rax; fild qword [rsp]; add rsp,32`。

### 3.1 `_Imaginary long double`（P4）

- `_Imaginary long double` 走 x87 st(0) 通道（与 `long double` 同通道）。
- SSA→AST 重建（`src/ssa/expr_rebuild.rs`）与 `parser.rs` 二元类型推导一致：
  - `imag ± imag → imag`
  - `imag * imag → real`（取负）；`imag / imag → real`
  - `real ± imag → complex`
  - `real * imag → imag`；`real / imag → imag`
- 旧实现把 `_Imaginary` 与 `_Complex` 混为一谈一律返回 `Complex(inner)`，
  导致 O2 下 `_Imaginary long double + _Imaginary long double` 被标注为
  `Complex(LongDouble)`，消费端 `emit_operand_to_st0` 认为它不在 st(0) 通道，
  转而 `emit_int_to_st0` → `fild qword [rsp]` 把 `faddp` 算好的 st(0) 覆盖
  成 `rax` 里的垃圾（REX 卫生门禁抓的就是它）。

## 4. 验证门禁

| 判据 | 命令 / 方法 |
|---|---|
| REX 卫生 | `bash scripts/checks/rex_hygiene.sh`（678 个「夹具×档位」组合零违规） |
| 行为等价 | `bash scripts/checks/opt_equivalence.sh`（四档） |
| 产物可复现 | `bash scripts/checks/reproducible_output.sh`（三档哈希） |

语料：`tests/fixtures/c` 与 `tests/fixtures/opt`。

## 5. 已知缺陷：两个同时存活的局部变量拿到同一个物理寄存器家（2026-12-13 实测）

§1 开头那句「多绑一个就是静默错值」在 2026-12-13 被实测撞上了：
**两个存活性区间重叠的局部变量拿到了同一个号**，后写的那个把前一个的值覆盖掉。

同一个根因还让 SQLite `-O2` 逐文件套件里 **12 个文件**的 testfixture
段错误（见下面「对 SQLite 的影响」）。

### 最小复现

```c
#include <stdio.h>
static void sink(int x){ (void)x; }
__attribute__((noinline))
static int g2(int x){
    long c;          /* 跨调用存活 */
    long a = x;
    c = x & 63;
    a += 1;
    sink((int)a);
    return (int)c;   /* gcc: 18，dcc -O2: 19（返回了 a 的值） */
}
int main(void){ printf("%d\n", g2(18)); return 0; }
```

| 档位 | gcc | dcc |
|---|---:|---:|
| `-O0` / `-O1` | 18 | 18 ✓ |
| `-O2` / `-O3` | 18 | **19** ✗ |

触发条件的三个必要成分（下面「根因」一节逐条对上）：

1. `return` 里带一次 **cast**（`return (int)c;`）：它造出一个临时量，
   重建时会被折回「读变量 `c`」。`return c;`（无 cast）就**不**触发。
2. 另有一个**在 IR 里是死代码**的局部变量（`sink` 是空函数，调用被 DCE 掉，
   `a` 的两条赋值因此在 IR 里没有读者）。
3. `c` 的类型要**宽于** int（`long` / `unsigned`）：`int c` 时 cast 不会
   产生临时量，同样不触发。

产物形态：两个变量同住一个号（重建后的 AST 里 `c` 与 `a` 的 `home` 都是
`Reg(Gp, n=3)`），`c = x & 63` 写进那个号，`a += 1` 紧接着把它覆盖成
`a` 的新值，`return` 读到的就是 `a`。

### 定位与规避

| 观察 | 读数 |
|---|---|
| `DCC_OPT_SKIP=ssa_regalloc` | **恢复正常** ⇒ 问题在 SSA 的物理寄存器家这条通道（`opt.rs:1445/1542/1632` 的 `register_homes` 分支），不在 AST 层 |
| `DCC_OPT_SKIP=ssa` / `run_ssa_passes` | 恢复正常 |
| `DCC_OPT_SKIP=gvn/ast_gvn/prune/const` | **不恢复** ⇒ 与 AST 层 GVN 无关 |
| `DCC_SSA_OFF=1` | **不恢复** ⇒ 不是「SSA 开关」这一层 |
| 提交 `a2dbce15`（int32 值模型 `f2112b2a` 之前） | **同样中招** ⇒ 不是新回归，是既存缺陷 |

### 根因（2026-12-13 定位到语句级）

**号分配用的干涉表是按 SSA IR 算的，而家最终挂在重建后的 AST 的变量上；
两者的存活区间可以不一致。**

最小复现里 `g3`（`return c;`）是对的，`g4`（`return (int)c;`）是错的 ——
差别只有一次 cast。把两者的过完 pass 的 IR 打印出来（`DCC_SSA_IR_DUMP=1`）：

```
g3:  c.2 = x & 63
     a.1 = x
     a.2 = a.1 + 1
     ret c.2                       ← 直接读版本

g4:  c.2 = x & 63
     _tcast_1 = (int)c.2           ← cast 是**临时量**
     a.1 = x
     a.2 = a.1 + 1
     ret _tcast_1
```

干扰表按 IR 算：`g4` 里 `c.2` 的最后一次读是 `_tcast_1`（紧跟在定义之后），
所以 `c.2` 的存活区间只有「定义 → cast」这一小段；`a.1`/`a.2` 在 `c.2` 之后
（调度把**死代码** `a.1`/`a.2` 沉到了下面，因为 `sink(a)` 那个空函数调用
被 DCE 掉了）—— 两边**看起来不重叠** ⇒ 号槽可以共用。

但重建（`src/ssa/expr_rebuild.rs`）把 `_tcast_1 = (int)c.2` + `ret _tcast_1`
折成了 `ret (int)c`：**返回语句读的是变量 `c`，不是临时量**。于是重建后的
AST 里 `c` 从第 1 条活到最后一条（`return`），而 `a` 的两条赋值夹在中间 ——
两者在重建后的 AST 里**确实重叠**，但号已经按 IR 发完了。

产物形态：重建后的 AST 里 `c` 与 `a` 的 `home` 都是 `Reg(Gp, n=3)`（同一个号），
发射出来就是

```asm
mov  %edi,%ebx          ; x
mov  %ebx,%r12d         ; a = x
and  $63,%r12d          ; c = x & 63   ← 写进 a 的家
mov  %ebx,%r12d         ; a = x（重新materialize）
...
mov  %eax,%r12d         ; a = a + 1    ← 把 c 的家覆盖掉
mov  %r12,%rax          ; return       ← 返回的是 a，不是 c
```

### 对 SQLite 的影响（同一根因）

`-O2` 逐文件套件里有 **12 个文件**让 testfixture 段错误（`rc=139`）：
`decimal`、`sort5`、`sort2`、`index4`、`sortfault`、`collate5`、`dbstatus2`、
`vacuummem`、`wal3`、`sort`、`orderby1`、`index5`（全在 sort/index 家族）。
崩溃点是 `src/vdbesort.c:620` 的 `vdbeSorterMapFile`：
`pFd->pMethods->iVersion` 读到了 `pMethods == NULL`（出错地址 `0x10`）。

用 `DCC_OPT_SKIP=ssa_regalloc` 重编同一份 testfixture，这 12 个文件**全部**
跑完且 0 错（`sort` 99、`sort2` 11、`sort5` 16、`index4` 9、`index5` 4、
`orderby1` 67、`decimal` 50、`collate5` 38、`dbstatus2` 33、`vacuummem` 7、
`wal3` 490、`sortfault` 32 954 项）⇒ 与本节是同一个根因。

**已修**（2026-12-13）：修法与实测见下面「状态：已修」一节 —— 修复后这 12 个
文件用 dcc `-O2` 重建的 testfixture 跑，**全部跑完且 0 错**，条数与上面那组
`DCC_OPT_SKIP=ssa_regalloc` 的读数逐项相同。

同一根因还有第三个表现形态：`-O2` 套件里的 `vtabH-3.0`…`-3.2` 原来是**抛错**
（`Error: SQL logic error`，而不是断言不匹配）—— 虚拟表约束路径上的家被踩掉，
于是冒出一个泛化错误。修复后这三条在 `-O2` 下与 gcc 一样是 `Ok`，`-O0` 与
`-O2` 的失败名集合第一次变成同一个（各 6 条）。

### 回归引入点（2026-12-13 二分到 commit）

本节的**干涉缺陷**是老缺陷（`a2dbce15` 之前就在），但它在产品上**变成崩溃**
是 `f20264b8`（`x86_64: scope the address-escape test to the declaring
function`）引进来：那次改动把「局部变量能不能绑寄存器」的判据从
**程序级名字并集**收窄到**本函数作用域**，于是大批局部变量拿到了寄存器家
⇒ 撞家从「理论上可能」变成「天天发生」。

逐 commit 用同一份 argv 重建 testfixture（只换编译器）后跑
`test/wal3.test` / `test/sort.test`：

| 编译器 | wal3 | sort |
|---|---|---|
| `a2dbce15`（int32 值模型之前） | 通过 | 通过 |
| `0bbc1647`（= `f2112b2a` + memcpy 内联） | 通过 | 通过 |
| **`f20264b8`（地址逸出改按函数作用域）** | **段错误** | **段错误** |
| `HEAD`（含本节的反向赋值修复） | 段错误 | 段错误 |

⇒ **回归引入点是 `f20264b8`**，触发条件是「两个局部同时拿到同一个号」。
这也解释了为什么 `scripts/upstream/check_sqlite_verify.sh` 的 `wal3` 一项从
`RESULT: PASS`（commit `5fdc69e9` 时）变成了红。

### 状态：已修（2026-12-13，交付前复核的形态）

**已修**。采用的是「**兜底校验**」的形态，但把「解绑」放在**交付之前**
（而不是交付之后）：交付之后的解绑会让分裂表与实际发射不一致（多一个声明却没家的
局部会改变帧内布局），而交付之前改位置表就没有这个问题。

#### 修法

新增 `src/ssa/ast_liveness.rs`：在**重建后的 AST** 上算每个局部（AST 局部名）的
存活区间；`src/ssa/regalloc.rs::revoke_ast_live_conflicts` 在交付前用它复核，
同号两个局部区间重叠就撤掉**更冷**的那个的家（退回栈槽）。

判据是**两侧都要成立**：

| 侧 | 判据 | 粒度 | 挡住什么 |
|---|---|---|---|
| IR（原有） | `liveness::compute` 的逐点干涉表 + `ranges_disjoint` 的 ∀ 判据 | **版本** | 「本来就不该同时活着」的那部分 |
| AST（新增） | 一方的**写点**不得落在另一方的**存活段**里 | **局部** | 「重建把读推迟之后才变同时活着」的那部分 |

只做 IR 侧会漏掉后者（就是本节这个复现）；只做 AST 侧会误杀「同基名多次写、
但两个版本的区间错开」的那部分（在 AST 上是安全的：值在两次写之间本来就死了）。
`Sub/Div` 之类不可交换算子与 cast 那一族的触发条件见上面的三个必要成分。

#### 位置口径（判据里的「位置」是什么）

AST 侧的存活区间靠**位置序号**排先后，而这个序号取的是「**一个操作**一个号」
（一次读或一次写各占一个号），按**求值顺序**递增 —— 不是「一条语句一个号」。

这条口径是被**实测打回来过一次**的：最初按「一条语句一个号」实现，
`z = (a << 2) + (b >> 1)` 这类语句里的「写 z」与「读 b」被记在同一个序号上，
于是 `z` 的写被算成落在 `b` 的存活段内部 ⇒ **误报**撞号 ⇒
`tests/disasm_snapshots_x86_64/arithmetic_basic` 的快照变了（帧 0x50 → 0x60，
两个本来能共用号的局部被拆开）。改成逐操作编号后误报消失，快照恢复原样。

求值顺序的取法与 C 的未规定顺序无关，取**保守**的那一侧：

- `lhs = rhs`，左边是简单标识符 ⇒ 赋值在**右值算完之后**发生；
- 左边本身带副作用（`z = (x = 5) + b`）⇒ 那次写按「在右值**之前**」记
  （C 没规定两者的先后：取「先」会多报冲突 ⇒ 少绑；取「后」会漏报 ⇒ 撞号）。

存活段是**开区间**：写点上的值在写点之后才开始活，读点上的值在读点被消费掉
⇒ 另一方的写点落在段**内部**（`start < w < end`）才踩得到它，落在端点上不算。

#### 复核的位置与处置

- 复核只在**结构化通道**（重建发生过的那条路）上做：`opt.rs` 里 `rebuild_block`
  之后、`deliver` 之前。非结构化通道（goto/label）与 analysis-only 退路**不重建**
  ⇒ IR 与 AST 的形状本来就一致，不复核。
- 处置是**撤销家**而不是报错：物理寄存器池只有 4 个 callee-saved 号（+2 延伸池），
  「这一对不能共用」在别的号上多半也装不下 ⇒ 报编译错误会把大量正常程序拒掉。
  撤掉更冷的那个（访问次数少者；次数相同则名字靠后者，保证确定序）让它退回栈槽：
  少一个寄存器家只是少一点收益，撞号则是静默错值。
- 撤的是**基名**的全部条目（不是单个版本）：同基名的多个版本在 AST 上是同一个格子，
  只撤一半会让「同基名两个版本两个家」这种不可表示的形状留在表里。
- `plan.loc` 与 `func.value_loc`（IR 侧那张表的副本）同步撤，两处答案必须一致。

#### 实测

| 项 | 修复前 | 修复后 |
|---|---|---|
| 最小复现（`long c` + `return (int)c`） | dcc `-O2`/`-O3` 返回 19（应为 18） | **18** ✓（四档全对，与 gcc 一致） |
| `-O2` SQLite 崩溃文件 | **12 个**（`decimal`/`sort5`/`sort2`/`index4`/`sortfault`/`collate5`/`dbstatus2`/`vacuummem`/`wal3`/`sort`/`orderby1`/`index5`） | **0 个**（12 个文件全部跑完且 0 错，条数与 gcc 参照逐项相同：`sort` 99、`sort2` 11、`sort5` 16、`index4` 9、`index5` 4、`orderby1` 67、`decimal` 50、`collate5` 38、`dbstatus2` 33、`vacuummem` 7、`wal3` 490、`sortfault` 32 954） |
| `-O2` 套件的失败名 | 9 个（6 个存量 + `vtabH-3.0`…`-3.2`） | **6 个**（存量那 6 个；`vtabH` 三条现在 `Ok`，与 gcc 一致） |
| `sqlite3.c -O2` 的号数（`[regalloc-stats] bound=` 求和） | 3 909 | **3 908**（撤掉 **1** 个基名，−0.03%） |
| 同上，溢出槽数（`spill_names` 求和） | 333 | 333（不变：撤掉的那些退回**普通**栈槽，不是溢出带） |
| 同上，被撤的基名（`ast_conflict=` 求和） | —（该列不存在） | **1**：`vdbeSorterMapFile`（正是原崩溃的那个函数） |

⇒ 代价是 **1 个号**（只影响 1 个函数），换来 12 个崩溃 + 3 条假失败消失。

读数口径：`sqlite3.c` 用 `-O2` 编一遍，`DCC_REGALLOC_STATS=1` 的
`[regalloc-stats]` 行逐函数求和（1526 个函数）。`bound` 是「实际发出的家」的个数，
撤掉一个家就少一个号；`spill_names` 不变是因为退回去的是**普通**栈槽。
「修复前」那一列取自父提交 `b5fb9d60` 在**独立 worktree**里的干净构建
（同一台机器、同一套工具链、同一份源码），不是另一个会话的读数。

#### 门禁读数（修复后的二进制，sha256 `9fe51424…`）

| 门禁 | 读数 |
|---|---|
| `cargo test --release` | 全绿（含新的用例与 disasm 快照） |
| `scripts/fixtures/check.sh` | all fixture checks passed (scanned=173) |
| `scripts/checks/opt_equivalence.sh` | 0 OPT-DIFF（COMPILE-FAIL 是存量债，不置红） |
| `scripts/checks/asm_text_parity.sh` | 无 PARITY-FAIL |
| `scripts/checks/rex_hygiene.sh` | REX-HYGIENE OK |
| `scripts/checks/reproducible_output.sh` | 14 610 组合全部可复现 |
| `scripts/upstream/check_sqlite_verify.sh`（`-O0`/`-O2`） | **RESULT: PASS**（speedtest1 哈希与 gcc 相同；select/家族/session/rtree/json/star 逐字节相同） |
| `scripts/upstream/check_sqlite_suite.sh`（`-O0`/`-O2`） | RESULT: FAIL (2 issue(s)) —— 两档各 6 个存量失败名；`-O2` 现在能跑到汇总行（此前有 12 个文件没有汇总行） |

#### 回归钉子

- 夹具 `tests/fixtures/opt/physreg_home_collision.c`（三个触发族 + 三个反向对照）；
- 用例 `tests/integration/opt.rs::physreg_home_collision_is_revoked_before_delivery`
  （`-O0`/`-O1`/`-O2`/`-O3` 四档）。
- 诊断读数：`DCC_REGALLOC_STATS=1` 的 `ast_conflict=` 一列（被撤掉的基名数）。

#### 仍然open的那一半

另一条路（把号分配整体改到重建后的 AST 上算）**没有做**：它要重排 pass 的顺序
（分裂表必须在重建之前存在），代价远大于本次的复核。现状是「IR 侧逐版本判据
+ AST 侧局部级复核」两层，够挡住已知的这一族；将来若出现新的触发方式，
先看 `ast_conflict=` 这一列有没有异常，再按同一形状补夹具。

还有一条**回退**路没有走：把 `f20264b8` 的作用域收窄改回去（地址逸出判据回到
程序级并集）。代价是那次改动想拿的收益（局部变量进寄存器、帧访存 −4.6%）
基本没了，而且那次改动本身是**正确性修复**（消除跨函数的名字污染），
直接回退会把那个污染放回去。⇒ 复核这条路才是对的。

§1.1 的准入条件只管**能不能绑**，没管**两个绑定者会不会撞号**；
撞号的那一半现在由「交付前按最终形态复核」（`revoke_ast_live_conflicts`）来补。

