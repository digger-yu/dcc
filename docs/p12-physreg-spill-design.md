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
| REX 卫生 | `bash scripts/check_rex_hygiene.sh`（678 个「夹具×档位」组合零违规） |
| 行为等价 | `bash scripts/check_opt_equivalence.sh`（四档） |
| 产物可复现 | `bash scripts/check_reproducible_output.sh`（三档哈希） |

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
这也解释了为什么 `scripts/check_sqlite_verify.sh` 的 `wal3` 一项从
`RESULT: PASS`（commit `5fdc69e9` 时）变成了红。

### 状态与建议的修法

**未修**（2026-12-13 记录）。两条可能的修法：

1. **对齐口径**：号分配应当在**重建后的 AST** 上算干涉，而不是在 IR 上；
   现在的「IR 干涉 + AST 交付」组合天生对不上。
2. **兜底校验**：交付家之后，在重建后的 AST 上再算一次同名变量的存活区间；
   发现同号两变量区间重叠就解绑其中一个（退回栈槽）。这条更保守，
   代价是多一遍 AST 扫描，但能同时兜住同类形状的其他触发方式。

还有一条**回退**路：把 `f20264b8` 的作用域收窄改回去（地址逸出判据回到
程序级并集）。代价是那次改动想拿的收益（局部变量进寄存器、帧访存 −4.6%）
基本没了，而且那次改动本身是**正确性修复**（消除跨函数的名字污染），
直接回退会把那个污染放回去。⇒ 首选还是 1 或 2。

§1.1 的准入条件只管**能不能绑**，没管**两个绑定者会不会撞号**；
撞号的那一半要靠「交付前按最终形态复核」来补。

