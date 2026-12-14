# dcc 生成质量与 gcc 的差距：根因分析与第一项修复（2026-12-13）

> 状态：诊断完成，并落地了优先级清单里的**第 1 项（小尺寸 memcpy 内联展开）**；
> 顺带查出并修掉一个 ABI 缺陷（§2.2）。
> 事实来源：本机实测（Linux x86-64 / 8 核 / gcc 13.3.0 / SQLite 3.54.1
> `/root/sqlite-src-3540100`），命令可复制执行。
> 基线 commit：`f2112b2a`（`x86_64: land int32 value model and frame RMW fold`）。
> 归因基准 commit：`c9fb0f7a`（本文的 A/B 全部相对它）。

## 0. 目标与可达性（先说边界）

请求是「dcc 的编译性能提升 10 倍」。经与提出者确认口径为**产物运行时**：
dcc 编译出的 SQLite 从 8654 ms 降到 865 ms。

**这个倍数在生成质量层面不可达**，理由是算术，不是保守估计：

| 量 | gcc | dcc | 说明 |
|---|---:|---:|---|
| 运行时（speedtest1，`--testset main,cte,orm,fp --memdb :memory:`） | 4027 ms | 8654 ms | dcc/gcc = 2.15× |
| 动态指令（callgrind Ir） | 16.71 G | 40.41 G | dcc/gcc = 2.42× |
| 静态指令（`objdump -d`） | 235 079 | 418 487 | dcc/gcc = 1.78× |

- 即便 dcc 动态指令**完全追平 gcc**，按同等 IPC 只能到 ~3579 ms（1.29× 提速）。
- 要真到 865 ms，动态指令需降到 gcc 的 21%，或 IPC 显著高于 gcc。
- 结论：10× = 比 gcc 还快 4.65×，属于「生成质量超越成熟优化编译器」，
  需要比 gcc 更好的算法/向量化，不是「消除冗余」能达到的量级。

**本文据此把目标定为「追平 gcc」（约 2.15× 提速，动态指令 −48%）**，
并给出按收益排序的根因清单。

**本轮进展**（§2.1）：第 1 项落地后，dcc 的 `-O2` 运行时
8654 → 8362 ms（**−3.23%**，7/7 同向），dcc/gcc 从 2.145× 降到 **2.076×**。
libc `memcpy` 的动态调用数从 56.7 M 降到 24.3 M（gcc 24.2 M），
即这一项已经把 memcpy 这条差距**抹平**。剩下的差距在别处（§2 清单 2~6 项）。

## 1. 根因总览

差距**不是单点缺陷**，是三件事叠加。下列读数全部可复现。

### 根因 A：局部变量的地址逸出判据是「程序级按名字并集」⇒ 短名形参成片失去寄存器家

`src/codegen/x86_64/emit/functions.rs::collect_addr_escaped` 把**所有**函数的
`escaped_names` 并进一个 `HashSet<String>`，随后
`register_binding_allowed(name)` 用它判**每一个**局部对象能否绑寄存器。

后果：任何函数里对叫 `p` 的变量取过地址，**所有**函数的 `p` 形参都被判为
「地址逸出」从而拿不到寄存器家。SQLite 里 `p`/`i`/`j`/`flags`/`n` 到处都是。

**实测证据**（`DCC_PARAM_HOME_DUMP=1` 诊断窗，本轮新增）：

```
PARAM-HOME fn=sqlite3SrcListDup param=db    param_home=Some("Reg(3)")  homes=Reg(3)    ← 正常
PARAM-HOME fn=sqlite3SrcListDup param=p     param_home=Some("Reg(12)") homes=none       ← 被跳过
PARAM-HOME fn=sqlite3SrcListDup param=flags param_home=Some("Reg(14)") homes=none       ← 被跳过
```

`param.home` 有值（`%r12`/`%r14`），但注入 `homes` 时被
`register_binding_allowed` 挡掉 ⇒ 形参改落帧槽。

**量化后果**（`sqlite3.o -O2`，产物级 objdump 统计）：

| 指标 | gcc | dcc |
|---|---:|---:|
| 参数存入栈槽 | **4** | **4 943** |
| 从栈槽重载回参数寄存器 | — | **13 346** |
| 帧 load 总数 | 1 838 | 52 249 |
| 帧 load 中「无写入间隔的重复 load」 | 845 (46.0%) | **35 312 (67.6%)** |

**修复**（本轮已落地）：`local_binding_allowed(fname, name)` ——
局部对象按**本函数**作用域判逸出，file-scope 对象仍走程序级并集。
正确性依据：`ast_gvn::addr_escaped_names` 对嵌套函数体**递归**
（`walk_addr_of` 的 `Decl::Func` 臂），所以本函数集合已覆盖
「嵌套函数取了外层变量的地址」这一情形。

**实测收益**：帧访存 106 366 → 101 462（−4.6%）；运行时 8779 → 8721 ms（−0.7%）；
动态指令 40.42 G → 41.22 G（**+2.0%**）。

> ⚠️ **诚实结论：这一项的净收益接近零，甚至略负。** 变量进寄存器省了帧访存，但引入了
> 内存→寄存器的搬运指令，动态指令反而 +2%。它**是正确性上更准确的实现**
> （消除了跨函数的名字污染），但**不是性能抓手**。下文 §2 才是。
>
> 后续复测（§2.1 的四配置交错测量）把这一项单独量出来了：单独落地它时
> 运行时 8641 → 8749 ms（**+1.25%**，7 轮里 7 轮都更慢），动态指令 +1.99%。
> 副作用已经定位：局部变量从帧槽搬进寄存器后，那些 `a = a op imm` 不再是
> 「帧驻留」，于是 **RMW 内存 ALU 折叠的命中点从 568 降到 439**
> （`sqlite3.o -O2`，`addl/subl/orl/andl/xorl $imm, -off(%r13)` 计数）。
> 也就是说这一项与 §2.1 的 RMW 折叠是**互相抵消**的一对。

### 根因 B：dcc 的成员访问是「先算地址到寄存器，再访存」，gcc 是「base+disp 一次寻址」

以最大热点 `sqlite3VdbeExec` 为例（`--testset main` 下占 dcc 动态指令 26%）：

| 指令形态 | gcc | dcc |
|---|---:|---:|
| 帧槽访问（`disp(%r13)` / `disp(%rbp)`） | 551 | **4 031** |
| base+disp 成员访问（`0x18(%r14)`） | **745** | 108 |
| 纯 base 内存（`(%r8)`） | 59 | 16 |
| `add $imm`（地址算术） | 85 | **788** |
| `mov` 带内存操作数 | 2 477 | 5 716 |

gcc 的典型序列是 `mov 0x18(%r14),%rax`（一次寻址）；
dcc 是 `add $0x18,%rax` + `mov (%rax),%rax`（两步）。

**架构原因**：dcc 的发射路径是 `gen_lvalue_addr` → 地址进寄存器 → 再 load/store，
x86 的 `base+disp` 折叠没有接进这条路径。

**可折叠点规模**：`add $imm` 后紧跟 `mov (%reg),%reg` 的模式，dcc 2 386 处（0.56%），
gcc 只有 50 处（0.02%）。即：**上限约 0.56% 的指令**，不是 2.42× 的主因。

### 根因 C：gcc 做了两件 dcc 完全没做的事

| gcc 能力 | gcc | dcc | 差距 |
|---|---:|---:|---|
| **函数克隆/特化**（`.part.0` / `.constprop.0` / `.isra.0`） | 148 个克隆函数，22 390 条指令（占 gcc 指令 9.5%） | **0** | dcc 无此 pass |
| **热路径 memcpy 内联展开** | memcpy 动态调用 24.15 M | 56.72 M（**2.35×**） | dcc 全部调 libc |

`rep movsb` 计数（`sqlite3.o -O2`，`objdump -d`）：gcc **11** 处，dcc **69** 处。
这 69 处**不是** `__builtin_memcpy` 内建臂发的（内建臂只在内联路径不成立时
才发 `rep movsb`），而是**结构体/向量拷贝**的发射点
（`emit/expr/aggregate.rs`、`emit/expr/lvalue.rs`、`abi/tyclass.rs`）。
普通 `memcpy(...)` 调用（非 builtin）在 dcc 里原本**完全没有内联路径**，
一律调 libc ⇒ 这就是 2.35× 动态调用差的来源。

> 更正一处早期读数：本文早期版本记的是「`rep movsb` dcc 1 806 处 vs gcc 260 处」。
> 那是计数口径错误（数到了别的产物/别的匹配式）。按 `sqlite3.o -O2` 的
> `objdump -d` 重数是 **69 vs 11**，与本文其余读数同一口径。

## 2. 优先级清单（按实测收益排序）

| # | 动作 | 依据 | 实测 | 风险 |
|---|---|---|---|---|
| 1 | **小尺寸 memcpy 内联展开**（编译期已知 size ≤ 32 时发 mov 序列，不用 `rep movsb`、不调 libc） | memcpy 动态调用 2.35× 差；SQLite 有 284 处 `memcpy(...)`，其中 97 处尺寸已知 | **已落地：运行时 −3.23%（7/7 同向），动态指令 −0.79%** | 低（长度已知 ⇒ 无重叠语义问题） |
| 2 | **热函数 `sqlite3VdbeExec` 的代码质量**（寄存器分配 + 帧槽 ⇒ 寄存器直用） | 单点差距 gcc 5.35 G vs dcc 10.73 G = **+5.37 G**，占总差 24.18 G 的 **22%**；静态指令 9 271 vs 13 394（mov 3 424 vs 6 759，add 164 vs 1 133，lea 583 vs 222） | **部分落地（2026-12-14）**：发射层四项把它从 **13 430 → 12 940** 条（−3.6%）；SSA/regalloc 仍不进管线 | 中 |
| 3 | **函数克隆/特化 pass**（`.constprop` / `.isra` 形态） | gcc 148 个克隆占其指令 9.5%；dcc 零 | 未做 | 高（需要新的 SSA 变换 + 调用点改写） |
| 4 | **成员访问 base+disp 折叠** | `sqlite3VdbeExec` base+disp 745 vs 108；`add$imm` 3.75× | **部分落地**：自反装载 `add $N,%rX; mov (%rX),%rX` 全部折成 `mov N(%rX),%rX`（含类型化 `MovRm/MovExt` 形态），原子装载另走「基址已死」证明；单运行时下标的 `imul+add+load` 折成 SIB（818 点）；整个 `sqlite3.o` 少 **962** 条 `add`（32 718 → 31 756）；一般非自反形状仍需活性证明，未接 | 中（触及发射核心路径） |
| 5 | **内联小/热函数**（dcc 有 `function_inline` 但命中率低） | 总调用数 gcc 340 M vs dcc 578 M（1.70×）；gcc 侧被内联掉、dcc 侧仍存在的函数 **601 个 / 9.29 G** | **实测天花板 ≈ 5%**：放开内联预算（`DCC_INLINE_CALLER_NODES=0 DCC_INLINE_BODY_TU_NODES=0`）动态指令 40.89 G → 38.77 G（**−5.2%**），但 `.o` 2 502 520 → 5 450 072 B（**+118%**）、编译 8.2 s → 76 s（**8.6×**）；再放开臂体上限（`DCC_INLINE_WALK_MAX=20000`）⇒ **误编译** | 中（且与臂体上限组合会误编译） |
| 6 | `addr_escaped` 按函数作用域（**已落地**） | 帧访存 −4.6%，但动态指令 +1.99%、运行时 +1.25% | ≈0 或略负 | 低（已过门禁；正确性修复） |
| 7 | **memset 内联**（memcpy 的同构缺口） | memset 动态调用 dcc **8.64 M** vs gcc **2.46 M**（3.51×）；静态调用点 313 vs 79 | **已实测并否决**：动态调用降 23%、动态指令只降 **0.07%**，运行时反而 **+0.8%** | — |

### 2.0 排序修订（2026-12-13）：为什么第 5 项被下调、第 2 项被上调

「总调用数 1.70×」这条依据曾把「内联小/热函数」排在第 4 位。实测把它的
**天花板钉死在 ~5%**：

| 臂 | 动态指令（callgrind，`--testset main`） | `sqlite3.o` 字节 | 编译耗时 | INLINE 命中数 |
|---|---:|---:|---:|---:|
| 默认（基线） | 40 891 221 804 | 2 502 520 | 8.2 s | 2 136 |
| 放开内联预算（`DCC_INLINE_CALLER_NODES=0 DCC_INLINE_BODY_TU_NODES=0`） | **38 766 576 006（−5.2%）** | **5 450 072（+118%）** | **76 s（8.6×）** | 26 353 |
| 再放开臂体上限（加 `DCC_INLINE_WALK_MAX=20000`） | 848 795（**进程立刻死掉**） | — | — | — |

最后一行的 848 795 不是读数，是**误编译**的证据（speedtest1 首例即
`database disk image is malformed`；bigfile-1.4 复现崩溃形态）。单独放开臂体
上限（不加预算）则正常。⇒ 这条路不是「调参就能拿到的收益」。

对照逐函数归因（callgrind，自成本，解析器 `/tmp/cgfn.py`，总量与 `summary:` 一致）：

| 量 | gcc | dcc |
|---|---:|---:|
| 全部动态指令 | 16 711 630 073 | 40 891 221 804 |
| `sqlite3VdbeExec` 自成本 | 5 352 615 233 | **10 726 183 269** |
| gcc 侧被内联掉、dcc 侧仍存在的函数 | — | **601 个 / 9 287 250 393** |

`sqlite3VdbeExec` 一个函数就占了总差 24.18 G 的 **22%**，而「把 601 个函数
都内联掉」实测只省 ~2.1 G。⇒ **钱在热函数的代码质量上，不在内联预算上**。

## 2.1 第 1 项的落地与实测（memcpy 内联展开）

**实现**（`src/codegen/x86_64/special/builtins.rs`）：

- 新增 `gen_memcpy_inline_or_false(args)`：长度实参是编译期常量且
  `0 ≤ n ≤ INLINE_MEMCPY_MAX` 时，按 **src → dst** 的顺序求值两个指针
  （中间用栈暂存，因为 `%rsi`/`%rdi` 是 caller-saved，后续实参里含函数
  调用会把先前装好的值冲掉），再发搬运序列。
- 新增 `emit_inline_memcpy(n)`：把 `%rsi` 的 `n` 字节复制到 `%rdi`，
  **精确长度**，不按 8 字节向上取整 —— 8/4/2/1 字节宽度依次补齐尾部，
  所以源和目标都只碰 `n` 个字节（无越界读写）。用 `%rax` 当搬运暂存。
- `memcpy` 与 `__builtin_memcpy` 两臂共用这条路径。
- 判据里有一条**不能省**：本 TU 自己定义了 `memcpy` 时（`defined_funcs`
  命中）必须退回普通调用 —— 那时 `memcpy` 是用户语义，不是 libc 的。
- 阈值 `INLINE_MEMCPY_MAX = 32`，可用 `DCC_INLINE_MEMCPY_MAX` 覆盖
  （0 = 完全关闭，用于 A/B）。

**静态效果**（`sqlite3.o -O2`，runtime 宏组合）：

| 指标 | gcc | dcc before | dcc after |
|---|---:|---:|---:|
| 链接产物里 `call <memcpy>` 静态点 | 132 | 284 | **187** |
| `sqlite3.o` 指令数 | 227 191 | 399 346 | 403 949（+1.2%，内联序列展开的代价） |
| `(%r13)` 帧访存 | 3 271 | 55 554 | **52 369**（−5.7%） |

**动态效果**（callgrind，`--testset main`）：

| 指标 | gcc | dcc before | dcc after |
|---|---:|---:|---:|
| libc `memcpy` 调用次数 | 24 152 327 | **56 717 706** | **24 260 189**（几乎追平 gcc） |
| `__memcpy_avx_unaligned_erms` 自身指令 | — | 808.6 M | **376.0 M**（−53.5%） |
| 全部动态指令 | 16.71 G | 40.41 G | 40.89 G（+1.18%，见下） |

**运行时**（speedtest1 `--verify --testset main,cte,orm,fp --memdb :memory:`，
4 配置交错 7 轮，每轮轮转顺序）：

| 配置 | 中位数 | 最小 | 最大 | vs `head` |
|---|---:|---:|---:|---:|
| `head-2`（`c9fb0f7a`，两项改动都没有） | 8641 ms | 8618 | 8717 | — |
| `mc0-2`（只有 `addr_escaped` 按函数作用域） | 8749 ms | 8676 | 8799 | **+1.25%**（0/7 同向） |
| **`new-2`（两项都有 + 栈对齐修复）** | **8362 ms** | 8289 | 8457 | **−3.23%（7/7 同向）** |
| `gcc-2` | 4028 ms | 3959 | 4059 | — |

dcc/gcc 倍率：2.145× → **2.076×**。

**归因分解**（同一批次、同一负载）：

| 改动 | 动态指令 | 运行时 |
|---|---:|---:|
| `addr_escaped` 按函数作用域（单独） | +1.99% | +1.25% |
| memcpy 内联展开（相对上一行） | **−0.79%** | **−4.43%** |
| 合计（相对 `head`） | +1.18% | **−3.23%** |

> 也就是说：**这一轮的性能收益全部来自 memcpy 内联展开**；
> `addr_escaped` 按函数作用域是正确性修复，单独看是小幅负收益
> （它与 RMW 折叠互相抵消，见 §1 根因 A 的补注）。
> 两项改动**分开提交**，便于单独回退。

**阈值扫描**（同一批次交错 5 轮，中位数）：

| `DCC_INLINE_MEMCPY_MAX` | 0 | 16 | 32（默认） | 64 | 128 |
|---|---:|---:|---:|---:|---:|
| 运行时 | 8748 ms | 8401 | 8428 | 8394 | 8408 |
| 静态 memcpy 调用点 | 284 | 192 | 187 | 165 | 158 |

16/32/64/128 彼此在噪声内等价，0 明显最差 ⇒ 取 **32**：
它是「mov 序列不超过 4 对」的自然上限，再往上 glibc 的 AVX 路径
（32 字节向量）本来就不吃亏，展开只是把代码变大。

### 2.2 顺带查出的 ABI 缺陷：内建实参暂存让被调方栈帧错位 8 字节

内建函数的实参暂存（`push64`/`pop64`）走的是**裸字节**路径
（`mem::load_store::push_reg` 直接 `cg.emit(&[0x50|reg])`），
而本后端的 `stack_shift` 账本只认**类型化** `Stack{Push,Pop}` 指令
（`Codegen::push`/`pop` 是函数内 push/pop 的唯一形态）。
调用点按 `stack_shift.rem_euclid(16)` 决定要不要在 `call` 前后补
`sub rsp, N` / `add rsp, N` —— 暂存没记账 ⇒ 补的量算少了。

`memcpy(dst, src, n)` 的 dst 实参里若含调用（`memcpy(g(), buf, 16)`），
此刻有一个暂存格活着 ⇒ `call` 处 rsp 偏 8 ⇒ **被调方的栈帧不满足
SysV 的 16 字节对齐**，被调方若用 `movaps` 访问对齐栈槽就是 #GP。

实测（被调方取自己 16 字节对齐局部变量的地址）：

| 情形 | gcc | 裸字节暂存 | 类型化暂存（修复后） |
|---|---:|---:|---:|
| 普通调用 | 0 | 0 | 0 |
| `memcpy(g(), buf, 16)`（dst 含调用） | 0 | **8** | 0 |
| `memcpy(buf, g(), 16)`（src 含调用） | 0 | 0 | 0 |
| `__builtin_memcpy(g(), buf, 16)` | 0 | **8** | 0 |

`__builtin_memcpy` 那一条是**本轮之前就存在**的缺陷（dst 先求值、
src 后求值，中间只活着一个暂存格）；memcpy 内联展开把它扩散到了
普通 `memcpy` 调用上。修复方式：`push_reg`/`pop_reg` 改走类型化
`Codegen::push`/`pop`（**字节与 gas 文本都不变**，只是让账本跟上）。
修完 `call` 处会补一条 `sub rsp,8` / `add rsp,8`：

```
  lea    0x0(%rip),%rsi
  push   %rsi
  mov    $0x0,%al
  sub    $0x8,%rsp        ← 新增：补齐 call 处的 16 字节对齐
  call   22 <f+0x22>
  add    $0x8,%rsp        ← 新增
```

该修复对 SQLite 产物的影响是**逐字节无差别**（`sqlite3.o -O2` 全量
只差 37 条指令，speedtest1 哈希不变）—— SQLite 的 memcpy 实参里没有
含调用的表达式，所以缺陷此前在产品上没被触发。

### 2.3 本文基线 commit `f2112b2a` 自带一个**误编译**（2026-12-13 修掉）

本文的基线 commit `f2112b2a`（int32 值模型 + 帧 RMW 折叠）引入的不是
「代码质量差一点」，而是**算错值**：

```c
x = 5 - x;    /* dcc 算成 x -= 5  ⇒ 实测 5，应为 -5 */
```

**根因**：parser 把复合赋值 `LV op= R` 脱糖成 `Assign{l: LV, r: Binop{op, …}}`，
并对**可交换**的整型算子把操作数对调（`x += f()` ⇒ `x = f() + x`，读在右）。
于是「读在右」有两处来源：parser 的对调（**就是**复合赋值）与用户手写的反向
表达式（`x = 5 - x`，**不是**复合赋值）。三处同族判据只按**形状**匹配
（「binop 的某个操作数与左值结构相同」），没区分这两者：

| 位置 | 后果 |
|---|---|
| `src/codegen/x86_64/emit/expr/dispatch.rs`（单求值路径 + 它喂的 `try_int32_rmw` 帧 RMW 折叠） | `*p = 5 - *p` 得 5（应为 −5）；帧折叠发 `subl $5, -off(%r13)` |
| `src/ssa/build.rs`（SSA 读—改—写降级） | 同样算成 `old - 5` |
| `src/opt.rs`（调用并入赋值） | **未受影响**：`Dest::CompoundAssign` 保持原操作数次序，只有（未指定）求值次序变了 |

**SQLite 的命中面**：`src/test_md5.c` 有两处
（`t = 64 - t;`、`count = 64 - 1 - count;`），都被折成了 `t -= 64` / `count -= 63`
⇒ md5 摘要全错（`bigfile-1.1` 哈希不符），且 `count` 变成 `0xffffffc3`
后喂给 `memset` 的长度是 4 294 967 227 ⇒ 段错误（`bigfile-1.4`）。
源码级扫描全部 `x = … - x;`：`src/util.c:1468`（RHS 不是常量、lvalue 无副作用）
与 `src/vdbe.c:2120`（`op` 是 `u8`）**没有**命中 ⇒ 这就是为什么
`sqlite3.o` 逐字节没变。

**修法**：新增 `semantics::reversed_compound_equivalent(op, ty)` —— 整型类型
（且非指针/数组）**且** `Add|Mul|Or|And|Xor`，与 `src/parser.rs:20933` 的
`is_commutative` 判据**逐字一致**；两处「读在右」分支改为必须满足它。
`Sub/Div/Mod/Shl/Shr` 被有意排除：它们不可交换，且 `Shl/Shr` 的结果类型取自
**左**操作数，不能靠交换 IR 操作数来「修」。

**代价**：`sqlite3.o -O2`（`-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS`）
在修复前后**逐字节相同**（md5 `5a70720bb0ada3161d7ebba66ba74ff4`，2 600 672 B）
⇒ 基准负载的性能**零影响**。只有受影响的 TU 变了：`src/test_md5.o`
143 752 B → 143 800 B（+48 B，每处多 2 条指令，在冷路径的测试辅助函数里）。

**回归夹具**：`tests/fixtures/opt/compound_assign_reversed_sub.c`
（局部变量 / 带副作用左值 `*p` / 结构体字段 / 数组下标 / unsigned 的 md5 原形
+ 三条反向对照 `x -= 5`、`x = 5 + x`、`x = 5 * x` + 一条除法对照 `x = 20 / x`），
由 `tests/integration/opt.rs::reversed_assignment_is_not_compound_assign`
在 `-O0/-O1/-O2/-O3` 四档跑。

### 2.4 发射层四项：恒定跳转消除 + 位移折叠（含原子装载与 SIB）（2026-12-14）

这两项都不改 SSA/寄存器分配，只改**发射到字节流时的形态**，所以对
「`sqlite3VdbeExec` 不进 SSA」这个根因是绕过而不是修复；但它们把每个函数都会
命中的冗余指令拿掉了，收益是全局的。

**a. `jmp L; L:` ⇒ 删掉 `jmp`**（`src/codegen/x86_64/instructions.rs::drop_tail_jmp_to`）

落点是紧接着的下一条指令的无条件跳转，跳与不跳逐位等价（不碰寄存器、标志、rsp 账）。
发射期维护 `tail_jmp`（失效点与窥孔同源：任何字节发射、函数边界），`label(L)` 到来时
若最后 5 字节正是 `jmp L` 就整条回撤，并同步三本账：字节、`-S` 的唯一真源
（`insn_records`）、待回填表（`pending`）。同一个 `jmp` 与 `L` 之间可能还夹着同址标号
（`jmp L; .Lelse: .Ljoin:`），它们的偏移要随 5 字节一起前移 —— 漏掉这一步实测会让
`jl` 落进下一条 `mov` 的第 4 个字节（`speedtest1 --verify` 当场 SIGILL）。

**b. 自反装载的位移折叠**（`fold_addr_add_into_load` / `fold_typed_self_load`）

`add $N, %rX` + `mov (%rX), %rX` ⇒ `mov N(%rX), %rX`。原先只认手写字节（`Raw`）的
`mov r64, [rX]`/`movsxd`/`movzx`；本轮补上 `MovRm`/`MovExt` 两种**类型化**操作数形态
（`emit_load_mem` 一族发的是 `movq (%rax), %rax` 这型），且明确只收整字写
（`B32/B64`；`B8/B16` 只写低半，折叠会改高半）。语义边界仍是「装载目的 == 被加的号」：
装载整字写回该号，`add` 的结果在装载后没有读者。

**c. 非自反装载的唯一安全形状：原子内建**（`take_dead_base_add`）

`__atomic_load_n(&p->x, …)` 的地址是 `mov p,%rdi; add $off,%rdi`，随后
`mov (%rdi),%eax` —— 装载目的不是 `%rdi`，自反规则匹配不上。这里把那条 `add`
折进位移（`mov off(%rdi),%eax`）是安全的：本函数只有 `emit_mov_from_mem` 一个
调用点，而它的 `%rdi` 是纯暂存，装载之后没有读者。实现上仍要求「`add` 是最后
一条字节」并回撤字节/`insn_records`/`peep_last`/`eval_holding`，只是把
「目的 == 被加的号」换成调用点给出的「基址已死」证明 —— 不推广成通用规则。

**d. 单运行时下标的 SIB 装载**（`try_sib_load` / `emit_load_mem_typed_at_sib`）

`a[i]` / `p->arr[i]`（元素宽 1/2/4/8）过去是 `movslq; imul $s,%rcx; add %rcx,%rax;
mov (%rax)`，现在直接 `mov dst, [base + rcx*scale + disp]`。判据：描述符恰好一个
运行时项、`stride ∈ {1,2,4,8}`、addend 可放进 disp32、元素是 GP 标量、无段前缀、
索引求值只写自己的落点（`rhs_only_writes_stage`）。基址固定 `%rax`、索引固定
`%rcx`：那条「只写落点」的证明是按「左值停在 `%rax`」这一场景验证过的，换别的
基址号没有同等证据；结果不在 `dst` 时照通用路径补一条 `mov dst,%rax`，仍比
`imul`+`add` 少一条。`DCC_SIB_LOAD=0` 关闭（A/B 用）。

**静态效果**（`sqlite3.o -O2`，`-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS`）：

| 指标 | dcc before | dcc after | Δ |
|---|---:|---:|---:|
| `sqlite3.o` 字节 | 2 600 672 | **2 554 720** | −45 952（−1.77%） |
| 全部指令 | 403 948 | **394 626** | −9 322（−2.31%） |
| 落点是下一条的 `jmp` | 7 091 | **49** | −7 042 |
| `sqlite3VdbeExec` 指令 | 13 430 | **12 940** | −490（−3.6%） |
| 其中 `add $imm` | 1 133 | **1 035** | −98 |
| 原子装载位移折叠点 | — | 11 | — |
| SIB 索引装载折叠点 | — | 818 | — |
| Lua 5.5.1 解释器字节（a–d 四项合计，`DCC_TAILJMP=0 DCC_ADDR_FOLD=0 DCC_SIB_LOAD=0` 对照） | 824 832 | **767 488** | −57 344（−6.95%） |

剩下 49 条不是漏判：它们与目标之间还隔着**另一条**跳转（`jmp .Lbody; jmp .L12;
.L11: jmp .Lend; .L12: .Lbody:` 这类块结构产物），中间那条字节一落地 `tail_jmp`
就按纪律失效了。

**动态效果（轮内配对 A/B，`scripts/ab_pair.sh`）**：

| 负载 | 只切的开关 | 轮数 | median(r) | 95% CI | 更快轮数 |
|---|---|---:|---:|---|---:|
| Lua 5.5.1（fib(31) + table.sort + string.concat） | `DCC_TAILJMP` | 31 | **0.9862** | [0.9719, 0.9982] | 23/31 |
| speedtest1（main,cte,orm,fp） | `DCC_TAILJMP` | 11 | **0.9861** | [0.9764, 0.9896] | 11/11 |
| speedtest1（同套件） | `DCC_ADDR_FOLD_TYPED` | 11 | 0.9985 | [0.9971, 1.0041] | 7/11 |
| speedtest1（同套件） | `DCC_SIB_LOAD` | 11 | 0.9915 | [0.9704, 1.0033] | 8/11 |

前两行是跳转删除的净效果（约 −1.4%）；后两行在噪声内或接近可判下界，但它们都是
**纯静态收缩**（类型化折叠：`sqlite3.o` 少 933 条 `add`、speedtest1 链接产物
2 180 160 → 2 171 968 B；SIB：少 818 组 `imul`/`add`、链接产物 → 2 167 872 B），
没有观察到负向，故默认保留。

这直接推翻了旧的「删 135 条恒定跳转慢 3.8%」结论：那条结论用的是「各臂
best-of-9 取 min」的老口径，`scripts/ab_pair.sh` 头部已记录同二进制跨轮 min 能漂
11%，该比较方式会掩盖方向。按轮内配对重测，方向是**一致的小幅加速**（约 −1.4%），
`tests/integration/opt_ssa_gate.rs` 里那条反向防线相应改成
`jmp_to_next_is_elided_at_emit_time` 并把两组读数写进注释。

**开关**：`DCC_TAILJMP=0` 关闭跳转删除（A/B 用），`DCC_TAILJMP_TRACE=1` 逐条打印；
`DCC_ADDR_FOLD=0` 关闭三项位移折叠（含原子装载），`DCC_ADDR_FOLD_TYPED=0` 只关类型化
自反那一支，`DCC_ADDR_FOLD_TRACE=1` 打印折叠点；`DCC_SIB_LOAD=0` 关闭单下标 SIB
装载，`DCC_SIB_LOAD_TRACE=1` 逐点打印。全部默认开。

**门禁**：`cargo test --release` 全绿（含重录的 `disasm_snapshots_x86_64`
用例与 `g10_*.sha256`）；`check_fixtures.sh` / `check_opt_equivalence.sh`
（0 OPT-DIFF）/ `check_asm_text_parity.sh`（无 PARITY-FAIL）/ `check_rex_hygiene.sh`
全部通过；`LEVELS=2 check_sqlite_verify.sh` **PASS**（select1–5、speedtest1
`--verify`、rtree/json/star 内容哈希均与 gcc 一致）；
`check_reproducible_output.sh` 通过。

### 已排除的方向（有实测证据，不要重走）

- **扩寄存器池**（`DCC_EXT_POOL=r8,r9,rsi,rdi`）：静态指令 384 955 → 397 296/403 967，
  **变差**。原因：延伸池号的跨调用存/取窗口是**按名字无条件执行**的
  （`src/codegen/x86_64/abi/call.rs::persist_ext_homes`），每个 call 一对 store/load，
  不认识活区间。⇒ 要扩池必须**先**把存/取窗口改成活区间感知。
- **形参寄存器家**（`DCC_HOME_PARAMS=0` 对照）：静态指令 384 955 → 379 799，
  运行时 8731 vs 8793 ms（噪声内）。⇒ 当前形态下形参家不是抓手。
- **`DCC_DEFASSIGN_HOME=1`**（放宽 entry-block 定义判据）：384 955 → 385 308，
  无效。⇒ `not-defined-in-entry-block`（913 次拒绑）不是主因。
- **RMW 折叠成内存目标 ALU**：该模式在 dcc 产物里只有 427 处（0.10%）。
  （注：这是**默认档**的数；`addr_escaped` 作用域修复落地后降到 439 处命中点，
  仍远不是主因。）
- **memset 内联展开**（本轮实现后实测否决，已回退）：把 memcpy 的做法照搬过来
  —— 填充值与长度都是编译期常量、长度 ≤ 32 时发「构造重复字节模式 + 精确长度
  store 序列」。结果：静态 memset 调用点 313 → 261，**动态**调用 8 641 789 →
  6 669 999（−23%），但**总动态指令只降 29.2 M（−0.07%）**，运行时反而
  **+0.8%**（7 轮里只有 1 轮更快）。
  原因很清楚：glibc 的 `__memset_avx2_unaligned_erms` 对小尺寸本来就极便宜
  （一次调用省下约 15 条指令），而 dcc 真正调用 memset 的那 8.6 M 次里，
  **绝大多数长度是运行时的**（sqlite3.c 里 memset 的长度实参多是
  `sizeof(x)`、`nByte` 这类，其中能被常量折叠的只有 52 个静态点）。
  ⇒ **调用次数的倍数不是收益指标**；要看被省掉的指令数。memcpy 之所以有效，
  是因为每次调用省下的是 ~35 条指令（AVX 分派 + 调用开销），
  而 memset 只省 ~15 条。**这条教训对清单上其它「倍数很大」的项同样适用。**

## 3. 复现命令

```bash
# 阶段计时（预处理/解析/优化/代码生成）
cd /root/sqlite-src-3540100
DCC_DBG_MEM=1 /root/dcc/target/release/dcc -O2 -c sqlite3.c -o /tmp/b.o 2>&1 | grep DBGPHASE

# pass 级耗时
DCC_PASS_STATS=1 /root/dcc/target/release/dcc -O2 -c sqlite3.c -o /tmp/b.o 2>&1 | grep PASSSTAT

# 家绑定被拒原因 + 绑定号分布（本轮新增 `DCC_PARAM_HOME_DUMP=1` 诊断窗）
DCC_REGALLOC_STATS=1 /root/dcc/target/release/dcc -O2 -c sqlite3.c -o /tmp/b.o 2>&1 | grep regalloc-stats
DCC_PARAM_HOME_DUMP=1 /root/dcc/target/release/dcc -O2 -c sqlite3.c -o /tmp/b.o 2>&1 | grep PARAM-HOME

# 动态指令
valgrind --tool=callgrind --callgrind-out-file=/tmp/cg.out \
    ./speedtest1 --testset main --memdb :memory: 2>&1 | grep 'refs:'
callgrind_annotate --auto=no --threshold=99 /tmp/cg.out | head -20

# libc memcpy 的**动态调用次数**（callgrind 的 cfn= 名字表是压缩的，
# 直接 grep 'calls=' 会漏掉只出现一次的 id 映射）
python3 - <<'EOF'
import re
names={}; calls={}; cur=None
for line in open("/tmp/cg.out"):
    line=line.rstrip("\n")
    m=re.match(r'c?fn=\((\d+)\)(?:\s+(.*))?$', line)
    if m:
        i,nm=m.group(1),m.group(2)
        if nm: names[i]=nm
        cur=names.get(i,"?"); continue
    if line.startswith("calls=") and cur:
        calls[cur]=calls.get(cur,0)+int(line.split("=")[1].split()[0])
for k,v in sorted(calls.items(), key=lambda kv:-kv[1]):
    if "memcpy" in k or "memmove" in k or "memset" in k:
        print(f"{v:>14,}  {k}")
EOF

# 交错运行时 A/B（每轮轮转配置顺序，TIMEFORMAT 必须设）
TIMEFORMAT='%R %U %S'
for r in $(seq 1 7); do
  for j in 0 1 2; do
    name=$(ls /tmp/sqlbench/bin | sed -n "$(( (r+j)%3+1 ))p")
    { time /tmp/sqlbench/bin/$name --verify --testset main,cte,orm,fp --memdb :memory: ; } \
      2>&1 | awk -v n="$name" '/^real/{printf "%s\t%.0f\n", n, $2*1000}'
  done
done

# memcpy 内联阈值的 A/B（同一个 dcc 二进制，只换环境变量）
for m in 0 16 32 64 128; do
  DCC_INLINE_MEMCPY_MAX=$m dcc -O2 $DEFS -I. -c sqlite3.c -o /tmp/sqlbench/obj/mc$m/sqlite3.o
  ...
done
```

## 4. 本轮落地的代码改动

| 文件 | 改动 | 性质 |
|---|---|---|
| `src/codegen/x86_64/special/builtins.rs` | 新增 `emit_inline_memcpy(n)`（精确长度 8/4/2/1 字节 load/store 对）与 `gen_memcpy_inline_or_false(args)`（长度常量判据 + src→dst 求值与栈暂存）；`memcpy` / `__builtin_memcpy` 两臂改走这条路径；新增 `DCC_INLINE_MEMCPY_MAX`（默认 32，0 = 关闭） | **性能**（第 1 项） |
| `src/codegen/x86_64/mem/load_store.rs` | `push_reg`/`pop_reg` 改走类型化 `Codegen::push`/`pop`：字节与 gas 文本不变，但内建实参暂存从此记进 `stack_shift`，调用点按账本补齐 16 字节对齐 | **ABI 修复**（§2.2） |
| `src/codegen/x86_64/emit/functions.rs` | 新增 `local_binding_allowed(fname, name)`：局部对象按本函数作用域判逸出；`collect_addr_escaped` 的注释补上「为什么局部不能并进程序级并集」 | 正确性（消除跨函数名字污染） |
| `src/codegen/x86_64/emit/func_setup.rs` | `bind_decl_home` 改用 `local_binding_allowed` | 同上 |
| `tests/disasm_snapshots_x86_64/pr105613/expected.s` | 重录：形参 `r` 的家从帧槽改成 callee-saved `%rbx`（序言保存、尾声恢复；xmm 对槽位下移 8 字节仍连续） | 快照（已人工 review） |
| `src/pass_probe.rs` | 新增 `count_build` / `flush_build_counts`（`DCC_SSA_BUILD_COUNT=1`）：统计每函数 SSA IR 构建次数 | 诊断窗 |
| `src/ssa/build.rs` | `build_ssa_once` 挂构建计数探针 | 诊断窗 |
| `src/codegen/x86_64/emit/functions.rs` | `DCC_PARAM_HOME_DUMP=1` 诊断窗：打印形参的 `Param::home` 与注入后的 `homes` 查表结果 | 诊断窗 |
| `src/opt.rs` | 优化收尾时 flush 构建计数 | 诊断窗 |
| `src/semantics.rs` | 新增 `reversed_compound_equivalent(op, ty)`：「读在右」是否与复合赋值等价（整型 + `Add\|Mul\|Or\|And\|Xor`，与 parser 的对调条件逐字一致） | **正确性**（§2.3） |
| `src/codegen/x86_64/emit/expr/dispatch.rs` | 「读在右」那一支的复合赋值识别加上 `reversed_compound_equivalent` 闸门（单求值路径 + 帧 RMW 折叠） | **正确性**（§2.3） |
| `src/ssa/build.rs` | SSA 读—改—写降级的同一处识别加上同一闸门 | **正确性**（§2.3） |
| `tests/fixtures/opt/compound_assign_reversed_sub.c` + `tests/integration/opt.rs` | 回归夹具与四档回归用例 | 回归测试（§2.3） |
| `src/codegen/x86_64/instructions.rs` | 新增 `TailJmp` 记录与 `drop_tail_jmp_to`：`jmp L; L:` 在 `label()` 处整条回撤（字节 / `insn_records` / `pending` / 同址标号偏移）。`DCC_TAILJMP=0` 关闭、`DCC_TAILJMP_TRACE=1` 打印 | **性能**（§2.4a） |
| `src/codegen/x86_64/instructions.rs` | `fold_addr_add_into_load` 增加 `fold_typed_self_load`：`MovRm`/`MovExt` 的类型化自反装载也把 `add $N` 折进 `disp`（只收 `B32/B64` 整字写）；新增 `take_dead_base_add`，把原子内建 `__atomic_load_n` 的 `%rdi` 地址加数折进装载位移（调用点证明基址已死） | **性能**（§2.4b/§2.4c） |
| `src/codegen/x86_64/mem/access.rs` | 新增 `try_sib_load`：单运行时下标、元素宽 1/2/4/8、GP 标量、无段前缀时直接发 `[base+rcx*scale+disp]`；基址物化从 `emit_address_descriptor_inner` 提成 `emit_addr_base` 复用。`DCC_SIB_LOAD=0` 关闭 | **性能**（§2.4d） |
| `src/codegen/x86_64/instructions.rs` | 新增 `emit_load_mem_typed_at_sib`：带 index/scale/disp 的 GP 标量装载（含 movsx/movzx/movsxd 扩展规则） | **性能**（§2.4d） |
| `tests/integration/opt_ssa_gate.rs` | 旧的「恒定跳转必须保留」反向防线改为 `jmp_to_next_is_elided_at_emit_time`，注释记录配对 A/B 两组读数与旧 min 口径的失效理由 | 回归测试（§2.4a） |
| `tests/disasm_snapshots_x86_64/{11 例}/expected.s`、`tests/fixtures/g10_{float,stmt_expr}.sha256` | 重录：删掉的恒定跳转与折叠后的 `mov N(%rX)` | 快照（已逐条 review：11 例的删行全部是 `jmp`） |

诊断窗全部由环境变量门控，关闭时只多一次 `OnceLock` 读与分支，不进产物字节。

**门禁状态**（改动后）：`cargo test --release` 6240 passed / 0 failed；
`check_fixtures.sh` 173 扫描全过；`check_opt_equivalence.sh` **0 OPT-DIFF**；
`check_asm_text_parity.sh` 无 PARITY-FAIL；`check_rex_hygiene.sh` 零违规；
SQLite `--verify` 哈希与 gcc 逐字节一致
（`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`）。

**INT32 回退臂未被破坏**（`sqlite3.o -O2`，帧内存 ALU 折叠命中点计数
`addl/subl/orl/andl/xorl $imm, -off(%r13)`）：

| 环境 | 折叠命中点 | 判据 |
|---|---:|---|
| 默认 | 439 | 折叠开着 |
| `DCC_INT32_RMW=0` | 74 | 折叠关掉（74 是别的发射点，与折叠无关） |
| `DCC_INT32=0` | 74 | 同上：RMW 折叠随整条值模型一起失效 |

`DCC_INT32=0` 与 `DCC_INT32=0 DCC_INT32_RMW=0` 的产物**逐字节一致**
（实测），即「RMW 折叠在值模型回退时自动失效」这条契约仍然成立。
