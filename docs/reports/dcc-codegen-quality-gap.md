# dcc 生成质量与 gcc 的差距：根因分析与第一项修复（2026-12-13）

> 状态：诊断完成，并落地了优先级清单里的**第 1 项（小尺寸 memcpy 内联展开）**；
> 顺带查出并修掉一个 ABI 缺陷（§2.2）。
> 事实来源：本机实测（Linux x86-64 / 8 核 / gcc 13.3.0 / SQLite 3.54.1
> `/root/sqlite-src-3540100`），命令可复制执行。
> 基线 commit：`f2112b2a`（`x86_64: land int32 value model and frame RMW fold`）。
> 归因基准 commit：`c9fb0f7a`（本文的 A/B 全部相对它）。

## 0. 目标与可达性（先说边界）

> 最新三方读数与路线见 **§6**（2026-12-14 收口，1.98×）。本节数字是
> 第一轮基线（`c9fb0f7a` 之前），保留作起点对照。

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

**2026-12-14 第二轮**（§2.5）：把 `sqlite3VdbeExec` 接进 analysis-only 寄存器家
（该函数此前连分析 IR 都建不出来），并把成员访问的基址搬运折进装载。四组 20 轮
配对 A/B 的轮内中位数在 **0.979～0.985**（约 −1.5%～−2.1%，18/20～19/20 同向）；
`sqlite3VdbeExec` 静态指令 12 940 → 11 814，帧访存 4 031 → 2 812（−30%）。
编译时间从 8.4 s 涨到 9.5 s（+13%），phi 插入的 7.5 s 已按 §2.5c 跳过。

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

**动态效果（轮内配对 A/B，`scripts/opt/ab_pair.sh`）**：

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
best-of-9 取 min」的老口径，`scripts/opt/ab_pair.sh` 头部已记录同二进制跨轮 min 能漂
11%，该比较方式会掩盖方向。按轮内配对重测，方向是**一致的小幅加速**（约 −1.4%），
`tests/integration/opt_ssa_gate.rs` 里那条反向防线相应改成
`jmp_to_next_is_elided_at_emit_time` 并把两组读数写进注释。

**开关**：`DCC_TAILJMP=0` 关闭跳转删除（A/B 用），`DCC_TAILJMP_TRACE=1` 逐条打印；
`DCC_ADDR_FOLD=0` 关闭三项位移折叠（含原子装载），`DCC_ADDR_FOLD_TYPED=0` 只关类型化
自反那一支，`DCC_ADDR_FOLD_TRACE=1` 打印折叠点；`DCC_SIB_LOAD=0` 关闭单下标 SIB
装载，`DCC_SIB_LOAD_TRACE=1` 逐点打印。全部默认开。

**门禁**：`cargo test --release` 全绿（含重录的 `disasm_snapshots_x86_64`
用例与 `g10_*.sha256`）；`check.sh` / `opt_equivalence.sh`
（0 OPT-DIFF）/ `asm_text_parity.sh`（无 PARITY-FAIL）/ `rex_hygiene.sh`
全部通过；`LEVELS=2 check_sqlite_verify.sh` **PASS**（select1–5、speedtest1
`--verify`、rtree/json/star 内容哈希均与 gcc 一致）；
`reproducible_output.sh` 通过。

### 2.5 分析通道接受 switch + 基址搬运折叠（2026-12-14，第二轮）

这一轮只动两处，都直接服务 §1 的根因 A/B：

**a. analysis-only 通道接受语句位置的 `switch`**（`src/ssa/build.rs`）

`sqlite3VdbeExec` 是 `goto` + 巨型 `switch` 的解释器主循环。它有
`has_unstructured_flow`，本来会走 analysis-only（只回填寄存器家、不重建），
但 `build_ssa_once` 的第一道 `is_structured` 对 `Stmt::Switch` 一律拒收 ——
于是它连分析 IR 都建不出来，`pOp` / `pIn1` / `pOut` 这些最热的局部一个号都
拿不到。修复只在 **analysis-only** 通道放行「第一处拒收原因就是 switch」的
函数；重建通道继续整函数拒收（`structured_reject` 的 Switch 臂原样保留）。

正确性依据不是「switch 降级得对」，而是这条通道的**家模型**：

- analysis-only 不重建、不分裂版本，`shared_slots == false`，一个号只发给一个
  基名（`DCC_REGALLOC_ONLY` 之外没有共用）；
- 因此绑定正确性只要求「同一变量的所有 AST 读写都走同一个号」，不依赖 IR 的
  逐点活性。`lower_switch` 已经为 case 建了 `SwitchTable`、维护 `break` 栈，
  prelude / 真 fallthrough 在 IR 里不精确 —— 那只影响候选的活性精度（少绑
  一个），不会把两个同时活着的值绑到同一个号。
- volatile / 取址 / 类型不可绑的拒绑判据全部在 AST 事实（`func_refs_volatile`、
  `escaped_names`、`bindable_ty`）上，与 IR 的 switch 建模无关。

开关 `DCC_SSA_SWITCH_ANALYSIS=0` 关闭（A/B 用），默认开。

**b. 基址搬运折进自反装载**（`src/codegen/x86_64/instructions.rs`）

`gen_expr_member_rvalue` 算成员地址时先把基址复制进目的号，再按字段位移装载：
`mov %rbx,%rax; add $0x18,%rax; mov (%rax),%rax`。§2.4b 已经把 `add` 折进位移，
剩下的 `mov %rbx,%rax` 仍是一对一的多余搬运。新增 `fold_copy_base_into_load`：

```
mov %rA, %rB          ; 紧跟
mov disp(%rB), %rB    ⇒ mov disp(%rA), %rB
```

判据：上一条是 64 位寄存器搬运且仍是最后一条字节；本条的**目的号就是被复制的
号**（整字写回它，搬运结果此后无读者）；本条必须整字写目的（`MovRm` 的
B32/B64、`MovExt` 的 B64）；内存操作数不把目的号当 index、无段前缀。手写字节
形态（`emit_load_mem` 与位移折叠的产物）走 `raw_load_rebase`：解出
REX/opcode/ModRM/disp 后只换基址号与 REX.B，`rsp/r12` 新基址按需补 SIB。
为让 `add` 折叠后仍能看见那条搬运，新增 `peep_prev`（上一条的前一条），失效点
与 `peep_last` 完全相同。开关 `DCC_COPY_FOLD=0` 关闭（A/B 用），默认开。

**c. analysis-only + switch 不插 phi**（同一文件）

`insert_loop_phis` / `insert_label_phis` 在「巨型 switch + 大量 goto」的函数上
是建 IR 的绝对大头：`sqlite3VdbeExec` 实测 7.5 s（每条回边跑一遍
`find_loop_body` + `rename_uses_in`，每个 label 再按变量快照补一轮），占整次
编译 40%+。这条通道不重建、不共用号，家按基名独占 —— 绑定正确性只要求
「同一变量的所有读写走同一个号」，不依赖逐点活性闭合，所以 phi 可以整段跳过。
只对**本轮新放行的 switch 函数**生效，其它 goto/label 函数保持原样；
`DCC_ANALYSIS_PHIS=1` 强制保留（A/B 用）。

编译时间（`sqlite3.c -O2`，同机、同一命令行）：

| 配置 | 编译耗时 | 产物 |
|---|---:|---|
| before（`DCC_SSA_SWITCH_ANALYSIS=0 DCC_COPY_FOLD=0`） | 8.4 s | 2 554 720 B |
| a + b，但保留 analysis phi | **16.8 s** | 2 532 416 B |
| **最终（跳过 analysis phi）** | **9.5 s** | 2 532 416 B（逐字节同上一行） |

即：phi 跳过把这一项的编译代价从 +100% 压回 **+13%**，产物不变（VdbeExec
仍是 11 814 条 / 2 812 条帧访存）。

**静态读数**（`sqlite3.o -O2`，`-DSQLITE_ENABLE_RTREE
-DSQLITE_ENABLE_MATH_FUNCTIONS`；「before」= `DCC_SSA_SWITCH_ANALYSIS=0
DCC_COPY_FOLD=0`）：

| 指标 | before | 只开 a | a + b（最终） |
|---|---:|---:|---:|
| `sqlite3.o` 字节 | 2 554 720 | 2 548 928 | **2 532 416** |
| 全部指令 | 394 626 | 394 493 | **388 221**（−1.62%） |
| `sqlite3VdbeExec` 指令 | 12 940 | 12 555 | **11 814**（−8.70%） |
| 其中 `mov` | 6 771 | 6 596 | **5 849** |
| 帧访存 `disp(%r13)` | 4 031 | **2 812** | **2 812**（−30.2%） |

**动态读数**（`scripts/opt/ab_pair.sh sqlite`，CPU=3，R=20，`task-clock`；两臂
在同一轮内交替，比值是轮内配对的 `cand/base`）：

| 对比 | median(r) | 95% CI | 更快轮数 | 判定 |
|---|---:|---|---:|---|
| a + b（保留 phi，第一组） | 0.9755 | [0.9693, 0.9869] | 18/20 | 保留 |
| a + b（保留 phi，第二组） | 0.9747 | [0.9712, 0.9863] | 19/20 | 保留 |
| **最终 vs before（第一组）** | **0.9846** | [0.9797, 0.9922] | 18/20 | 保留 |
| **最终 vs before（第二组）** | **0.9792** | [0.9762, 0.9863] | 18/20 | 保留 |
| 跳过 phi vs 保留 phi（直接配对） | 0.9975 | [0.9931, 1.0097] | 6/12 | 不可判（运行期等价） |
| 只开 a | 0.9874 | [0.9808, 0.9961] | 17/20 | 不可判（>0.985） |
| 只开 b | 0.9996 | [0.9904, 1.0044] | 10/20 | 不可判 |
| 再加 `DCC_IF_COND_HOMES=1` | 0.9870 | [0.9788, 1.0061] | 13/20 | 不可判 ⇒ 保持默认关 |

最终两组的轮内中位数落在 **0.979～0.985**（约 **−1.5%～−2.1%**，dcc/gcc 从
2.076× 降到约 **2.03×**）；跳过 phi 与保留 phi 直接配对是 0.9975（6/12），
即 phi 跳过买到的是编译时间，不是运行期。单看 a 或 b 都在本仓「3% 以下要
25 轮」的判据边界内，故收益只按组合记；`DCC_IF_COND_HOMES` 仍维持默认关
（与本轮无关的既有结论，见 `docs/reports/dcc-sqlite-build-verify-report.md` P0 表）。

**门禁**：`cargo test --release` 全绿（重录 `bitfield_shl` / `bitfield_shr` /
`direct_cond_branch` 三份快照，逐条 diff 只有「删一条搬运 + 基址从 `%rax`
换成 `%rbx`」）；`check.sh`、`opt_equivalence.sh`（0 OPT-DIFF）、
`asm_text_parity.sh`（无 PARITY-FAIL）、`rex_hygiene.sh` 全部通过；
`reproducible_output.sh` **14610 组合全部可复现**（每组合 3 次连跑字节一致）。

### 2.6 P0：冻结三方基线并重新归因（2026-12-14）

§2.5 的数字来自一个**未提交的工作树**（9 个文件，+364/−15），而 §0 的
8654 ms / 40.41 G 来自 `c9fb0f7a`。两者之间隔了 memcpy 内联、addr_escaped 作用域、
tail-jmp、位移折叠、SIB、copy-fold、switch analysis 七项改动，但从没有过一批
「同时刻、同负载、同链接」的三方读数。本节补上。

方法：`scripts/perf/bench_gap_baseline.sh`（本文件 §3 有调用示例）。
`gcc 13.3.0 -O2` / `dcc c9fb0f7a -O2` / 当前工作树 `-O2`，同一组
`-DSQLITE_ENABLE_{RTREE,MATH_FUNCTIONS}`，`gcc -no-pie` 链接，pin CPU 3，
轮内轮转，校验三方的 `Verification Hash` 完全一致
（`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`）。

| 配置 | `.text` (B) | 墙钟中位数 | 相对 gcc（轮内配对） | 同向轮数 |
|---|---:|---:|---:|---:|
| gcc | 912 129 | 4 443 ms | 1.0000 | — |
| `c9fb0f7a` | 1 757 455 | 9 278 ms | **2.1097** [2.073, 2.127] | 15/15 |
| 当前树 | 1 692 351 | 8 667 ms | **1.9351** [1.910, 1.958] | 14/15 |

- 当前差距是 **1.94×**，不是外推的 2.00×；相对 `c9fb0f7a` 累计约 **−9%**。
- **`.text` 只从 1.93× 降到 1.86×**：本轮收益全部是「同样/更短的代码少执行」，
  不是「代码变短」。这与「问题在值的位置管理」一致，与「指令选择不够多」不一致。
- 绝对值不能和 §0 的 4027 ms 直接比：同一台机器在当前负载下 gcc 也要 4443 ms，
  只有比值可跨批次。

动态口径（`--testset main`，与 §0 的 Ir 同集；Callgrind `--branch-sim=yes`）：

| 量 | gcc | 当前 dcc | 比值 |
|---|---:|---:|---:|
| Ir | 16.713 G | 38.797 G | **2.32×** |
| 分支 | 2.622 G | 2.715 G | 1.035× |
| 条件分支 | 2.370 G | 2.463 G | 1.039× |
| 间接分支（含 ret / 间接 call） | 252.5 M | 252.2 M | **0.999×** |
| 误预测 | 183.4 M | 187.0 M | 1.020× |
| 间接误预测率 | 37.4% | 37.3% | — |
| 每条分支之间的指令数 | 6.37 | 14.29 | 2.24× |

**结论：差距几乎全部是直线指令，不是控制流。** 多出 22.08 G 条指令，
只多 93 M 条分支、3.6 M 次误预测。任何以「分支/派发」为主因的解释
（包括 switch 分派质量）都得不到这组读数支持：`sqlite3VdbeExec` 的间接分支
gcc 103.3 M vs dcc 108.9 M（+5.4%），`sqlite3BtreeIndexMoveto` 两边都是 28.69 M；
`sqlite3VdbeExec` 的**间接误预测 86,204,351 vs 86,204,349**（逐位相同），
即 opcode 序列、跳转结果、预测器状态三者都一致 —— dispatch 路径没有差异可挖。

按函数归因（`scripts/perf/cg_func_diff.sh`，`--testset main`）：

| 函数 | gcc Ir | dcc Ir | ΔIr | 占总差 |
|---|---:|---:|---:|---:|
| `sqlite3VdbeExec` | 5.353 G | 9.829 G | 4.477 G | 20.3% |
| `sqlite3BtreeIndexMoveto` | 1.083 G | 2.611 G | 1.528 G | 6.9% |
| `balance_nonroot` | 0.564 G | 1.672 G | 1.108 G | 5.0% |
| `btreeParseCell`（gcc 已内联/合并，无同名符号） | 0 | 0.850 G | 0.850 G | 3.8% |
| `vdbeRecordCompareInt` | 0.357 G | 1.118 G | 0.761 G | 3.4% |
| `sqlite3BtreeNext.isra.0` | 0.193 G | 0.712 G | 0.519 G | 2.4% |

覆盖率：Top1 = 20.3%，Top5 = 39.5%，Top10 = 51.7%，Top30 = 71.9%。
⇒ 只优化 `sqlite3VdbeExec` 最多拿到五分之一，必须同时处理
`BtreeIndexMoveto` / `balance_nonroot` 这一类「同形状、多实例」的函数体质量。

**已知局限**（写在这里防止被当成结论外推）：

1. 本机 perf 的 PMU 读数为 0（guest 无 vPMU），**cycles / L1D / L1I / 真实
   retired instructions 拿不到**；上表的「分支/误预测」是 Callgrind 的模拟值。
2. Ir 与墙钟来自不同 testset（`main` vs `main,cte,orm,fp`），所以
   **不要用 38.797 G / 8.667 s 反推 IPC**。
3. 墙钟读数取自另一条 20 轮 sweep 同时在跑的时间窗，绝对值整体漂移过 2×；
   表里是轮内比值，不是绝对值。
4. `btreeParseCell` 这类「gcc 侧无同名符号」的行不做强行归并；`--group`
   视图只是把 `.isra/.constprop/.part/.cold` 并到基名，合并来源单独列。

### 2.7 P0：动态指令分类（`--dump-instr` 归因，2026-12-14）

§2.6 只回答了「哪个函数多」。本节回答「多出来的指令长什么样」：
`scripts/perf/ir_category.sh` 把 Callgrind 的「地址→执行次数」与
`objdump -d -Mintel` 的「地址→助记符/操作数」连接，按指令形态聚合。
解析正确性由总量钉住：分类求和 = Callgrind `refs:` 逐位一致
（gcc 16,712,589,323 / 当前 dcc 38,797,332,768）。

**口径**：按基址寄存器分族。dcc 的局部帧基址是 `%r13`；gcc 有帧指针时是 `%rbp`，
`-O2` 下多数函数没有帧指针、局部直接 `%rsp` 相对。所以**不能拿 gcc 的 FRAME_*
直接和 dcc 的 FRAME_* 比**，要看 `FRAME + STACK` 合计（本文的「局部槽」）。
`SPILL_RELOAD` / `CALL_SAVE_RESTORE` 需要帧布局与 ABI 知识，本表不做推断：
`push/pop` 单列 `STACK_PUSH`，其余按访问形态归类。

全程序（`--testset main`，只统计落在各自 `.text` 的地址；libc 单列）：

| 类别 | gcc Ir | 当前 dcc Ir | Δ | 倍率 | 占总差 |
|---|---:|---:|---:|---:|---:|
| FRAME_LOAD | 0.182 G | **5.853 G** | +5.671 G | 32.1× | 25.7% |
| FRAME_STORE | 0.083 G | **4.299 G** | +4.217 G | 51.9× | 19.1% |
| REG_COPY | 1.390 G | 4.687 G | +3.297 G | 3.37× | 14.9% |
| ALU | 2.282 G | 5.642 G | +3.360 G | 2.47× | 15.2% |
| STACK_PUSH | 0.742 G | 2.764 G | +2.021 G | 3.72× | 9.2% |
| FIELD_LOAD | 0.894 G | 2.136 G | +1.243 G | 2.39× | 5.6% |
| EXT_FIELD | 1.129 G | 1.572 G | +0.444 G | 1.39× | 2.0% |
| EXTEND | 0.473 G | 1.272 G | +0.799 G | 2.69× | 3.6% |
| CALL_RET | 0.409 G | 1.085 G | +0.676 G | 2.65× | 3.1% |
| BRANCH | 2.401 G | 3.010 G | +0.608 G | 1.25× | 2.8% |
| CMP_TEST | 1.927 G | 2.140 G | +0.212 G | 1.11× | 1.0% |
| ADDR_CALC（lea） | 0.940 G | 0.504 G | −0.436 G | 0.54× | — |
| **局部槽合计** | **1.408 G** | **11.255 G** | **+9.846 G** | **7.99×** | **44.6%** |

（局部槽 = FRAME_LOAD/STORE/RMW + STACK_LOAD/STORE/RMW + EXT_FRAME/EXT_STACK。
程序级 `.text` 内合计 15.113 G vs 37.160 G；libc 侧只差 37 M，即差距全在自产代码。
`ADDR_CALC` 的 −0.436 G 有相当部分搬进了 `ALU`（`add/sub $imm` 形态），
两者相加仍是 3.222 G vs 6.146 G（1.91×），所以「dcc 算术更多」不是地址计算挪位置
就能解释掉的。）

`sqlite3VdbeExec` 单独看，结论更尖锐：

| 类别 | gcc | dcc | Δ | 倍率 |
|---|---:|---:|---:|---:|
| FRAME_LOAD | 0.136 G | 1.998 G | +1.862 G | 14.7× |
| FRAME_STORE | 0.059 G | 1.030 G | +0.971 G | 17.4× |
| ALU | 0.746 G | 1.498 G | +0.753 G | 2.01× |
| STACK_PUSH | 0.013 G | 0.547 G | +0.534 G | **43.3×** |
| REG_COPY | 0.380 G | 0.717 G | +0.338 G | 1.89× |
| EXTEND | 0.139 G | 0.428 G | +0.289 G | 3.08× |
| BRANCH | 0.860 G | 1.115 G | +0.254 G | 1.30× |
| STACK_LOAD/STORE | 0.527 G | 0.082 G | −0.445 G | 0.16× |
| ADDR_CALC（lea） | 0.481 G | 0.092 G | −0.389 G | 0.19× |

局部槽：gcc 0.802 G → dcc 3.153 G（Δ +2.351 G，占本函数总差 4.560 G 的 **51.6%**）。

**最热的一个直线块就是 opcode dispatch 本身**（`sqlite3VdbeExec`，各 83.3 M 次）：

gcc（寄存器里维护 pc / opcode）：
```asm
movzx  edx,BYTE PTR [r14]      ; 取 opcode
add    r15,0x1                 ; pc++（寄存器）
cmp    dl,0xb9
ja     default
lea    rsi,[rip+table]
movzx  ecx,dl
movsxd rax,DWORD PTR [rsi+rcx*4]
add    rax,rsi
notrack jmp rax
```

dcc（pc 与 opcode 都住帧槽，且有 store→reload）：
```asm
mov    rax,QWORD PTR [r13-0x268]   ; pc 从帧槽读
add    rax,0x1
mov    QWORD PTR [r13-0x268],rax   ; 再写回
movzx  rax,BYTE PTR [rbx]          ; 取 opcode
mov    BYTE PTR [r13-0x2a0],al     ; 又存一份 byte
mov    QWORD PTR [r13-0x2a8],rax   ; 再存一份 8 字节
cmp    rax,0xb9
jbe    ...
jmp    default
mov    rcx,QWORD PTR [r13-0x2a8]   ; 把刚存的重新读回来
jmp    QWORD PTR [rbp+rcx*8]       ; 绝对地址跳转表
```
外加回边 `mov rax,rbx; add rbx,0x18; jmp`。

三件事在这里同时可见：(a) 局部变量没有驻留寄存器，pc/opcode 每轮往返帧槽；
(b) 一次 store 之后紧跟同槽 reload，中间没有任何写——最基础的基本块前递就能删；
(c) `mov [r13-0x2a0],al` 这类「存了但同轮就被覆盖」的槽，是死存储候选。
按 83.3 M 次 × 每次多 3~4 条算，单这一个块就是 ~0.3 G 条指令，
和 gcc 的 4.56 G 函数差相比不大 —— 但它是**形状证据**，不是收益上限。

### 2.8 P0：局部槽冗余的静态形态与动态覆盖（2026-12-14）

§2.7 的结论是「44.6% 的差距是局部槽流量」。但那 11.25 G 里有多少是**可以在基本块内
证明冗余**的、有多少只是「变量本来就住在内存」，决定的不是同一个优化。本节用两个
互相独立的方法量这件事：

* **编译器内影子表**（`DCC_SLOT_SHADOW=1`，`blockopt::shadow`）：它按真实的
  块内事实表记账，在每次「真实表查不到、于是要发帧载入」时问影子表「本可转发吗」。
  静态候选 **21 619** 条，屏障分布：label 11 734 / pressure 6 093 / call 3 699 /
  capacity 93 / raw 0。
* **离线扫描**（`scripts/probes/dead_value_scan.sh slots`）：只读反汇编 + Callgrind 的
  「地址→Ir」，按基本块（唯一前驱继承）找三类形态，并给出**动态权重**。
  静态候选 23 323 条，与影子表的 21 619 同一量级、口径不同 —— 两个独立实现
  互相校验，说明候选不是某一侧的实现偏好。

| 形态 | 判据 | gcc 站点 | dcc 站点 | gcc 动态 | dcc 动态 | 直接可省的 Ir |
|---|---|---:|---:|---:|---:|---:|
| `RELOAD_LIVE` | 同块内存过同槽，且存槽源寄存器**未被改写** | 94 | **5 043** | 1.37 M | 355.8 M | 需配合 copy-prop 才是净删 |
| `RELOAD_DEAD` | 同块内存过同槽，但源寄存器已被改写 | 50 | **18 280** | 1.03 M | **1 280.4 M** | 不属窥孔，属分配 |
| `RMW` | `mov r,[槽]; op r,imm; mov [槽],r` | 6 | **1 101** | 0.004 M | 294.5 M | **589 M**（每次 2 条） |
| 合计 | | 150 | 24 424 | 2.4 M | **1 930.7 M** | |

1 930.7 M = dcc 总动态指令的 **5.0%**；gcc 同口径 2.4 M = **0.014%**，
差 800 倍。三类里最热的单点就是 §2.7 里那个 dispatch：

```text
83,361,680  RMW          sqlite3VdbeExec      mov rax,QWORD PTR [r13-0x268]   ; pc++
83,301,619  RELOAD_LIVE  sqlite3VdbeExec      mov rcx,QWORD PTR [r13-0x2a8]   ; 刚存进去又读回
28,690,218  RELOAD_DEAD  sqlite3BtreeIndexMoveto  mov rcx,QWORD PTR [r13-0x38]
```

**由此得出的取舍**（这是本节的结论，不是猜测）：

1. `RMW` 里有**两种来源**，AST 折叠只能碰到第一种：
   * **源码级复合赋值**（`a = a op imm`）：`try_frame_rmw` 能折，但 sqlite 里
     8 字节的只有 **23 个站点**（§2.9 实测），动态权重很小；
   * **编译器临时量**：最热的 83.36 M 那个槽（`-0x268`）**没有任何源变量**，
     它是值模型/重建阶段的临时槽，走 `mov r,[槽]; add r,1; mov [槽],r`。
     AST 判据看不到它 ⇒ 这一半的收益属于发射器/SSA，不属于 §5 的 home RMW。
   所以 §2.8 里「589 M 可直接省」是**把两类混在一起的估计**，实测上限要按
   §2.9 的数字修正。
2. `RELOAD_LIVE`（355.8 M）不是「缺一条窥孔规则」：`-O2` 已经把块内规则开到
   最高档（`R_SEXT|R_COPY|R_SLOT|R_RAW|R_ZBITS|R_IMMSEXT|R_LOADSLOT`），
   影子表的屏障分布说明事实主要死在 **label（54%）** 和
   `kill_all` 一类（pressure 28%）。最热的那个 83.3 M 也正好卡在
   `jbe`/`jmp` 之后的汇合点上。所以这条是 **CFG/汇合点上的事实存活**问题，
   属于 P2 的活性工作，不是再加一条 peephole。
3. `RELOAD_DEAD`（1 280.4 M，3.3%）是**分配问题**：值确实被需要，只是没留在寄存器里。
   窥孔和块内前递都碰不到它，只能靠「局部变量更多地拿寄存器家」。
4. 三类全做完的上限约 2.2 G（5.7%），够拿 M1（1.8%）还有余，但离 M2（9.6%）差一半 ——
   **这正好说明 P2 的分配/活性工作不能推后**。

### 2.9 P1 第一刀：64 位帧 RMW（顺带修掉一个 float 误编译，2026-12-14）

§2.8 判定「RMW 是唯一能独立闭环的一类」，于是先把折叠从 32 位扩到 64 位。
实现时发现同一处判据还放过两类非整数，其中一类是**真误编译**，所以这一刀
拆成「修正确性 + 扩宽度」两半，正确性那半先落地。

#### 2.9.1 误编译：`float` 的复合赋值被折成整数 ALU

旧判据只查 `var_access_shape` 的字节数（`sz == 4`），
`float f; f += 2;` 因此满足「4 字节具名局部 + RHS 整型常量」，被发成
`addl $2, -off(%r13)` —— 2 被加在 IEEE-754 位模式上：

```text
f = 1.5f (0x3FC00000);  f += 2    ⇒ 0x3FC00002 = 1.5000001
实测输出 1.500（正确 3.500），-O0 与 -O2 都中招；DCC_INT32_RMW=0 才正确。
```

同一判据也放过**指针**：`p += n` 的元素缩放在 binop 发射时才乘
（`needs_scale` / `bytes_off = v * scale`），而折叠看到的是**未缩放**的源码常量，
折了就会少乘 `sizeof(*p)`。

修法：`try_int32_rmw` 改名 `try_frame_rmw`，先过类型闸门
（`ty.is_int()` 或 `Type::Enum`，排除指针/浮点/向量/复数），再按尺寸选宽度。
回归：`tests/fixtures/opt/compound_assign_nonint_fold.c` +
`tests/integration/opt.rs::compound_assign_does_not_fold_non_integers`
（四档 `-O0..-O3`）。用旧二进制跑该夹具会红（`float_home` 得 2.5、
`float_slot` 得 9.000002），新二进制四档全绿。

#### 2.9.2 宽度：`DCC_RMW64`（默认开）

`sz == 8` 的整型局部也发 `addq/subl/orq/andq/xorq $imm, -off(%r13)`。
`DCC_RMW64=0` 逐字节回退（实测 `addq` 归零、只剩 `addl`），
`DCC_RMW_TRACE=1` 打印 `var/width/off`。它同时受 `DCC_INT32=0` 总回退约束
（见 §4 末的契约说明）。

实测（SQLite `sqlite3.c -O2`，同一棵源码）：

| 指标 | 改前 | 改后 |
|---|---:|---:|
| `[rmw]` 命中总数 | 378（全 B32） | 378（355 B32 + **23 B64**） |
| `sqlite3.o` `.text` | 1 692 351 B | **1 692 095 B**（−256 B） |
| `--verify` 结果哈希 | `65386787 …` | 同左（逐位一致） |

运行时（31 轮轮内配对，`new/cur`）：中位数 **1.0040**，95% CI [0.977, 1.034]，
20/31 轮更慢，符号检验 p=0.15 —— **无可测变化**。这与「23 个站点、且都不在热路径」
一致；收益上限本来就只有几十万条动态指令。

#### 2.9.3 结论：§2.8 的 589 M 高估了，原因已定位

机器级扫描找到的 1 089 个 8 字节 RMW 站点里，**只有 23 个是源码级复合赋值**。
最热的那个（83.36 M 次）在 `-0x268` 槽上，而 `DCC_RMW_TRACE` 里**没有任何变量**
落在那个偏移 —— 它是编译器临时量的「装载-加一-写回」，不是 `a += 1` 的脱糖形。
所以：

* 这类临时量的 `mov [槽],r; … mov r,[槽]` / `add` 往返，**归发射器/SSA 的值位置管理**，
  在 AST 上再加折叠规则碰不到；
* §5 的 home-aware RMW 仍然成立，但它的收益盘子是「源码级复合赋值」那一块
  （本函数 355 个 B32 + 23 个 B64 站点），不是 §2.8 表里 RMW 的 294 M。

**这一刀的真实价值是正确性**：修掉了一个 `-O0/-O2` 都会触发的 float 误编译，
外加 256 B 代码缩小和一条可回退的 64 位通道。性能上记为「中性、不占收益预算」。

门禁：`make test`（含 fixtures 自测）、`make opt-eq`（0 OPT-DIFF）、
`make rex-hygiene`、`check_asm_text_parity`（无 PARITY-FAIL）、SQLite `--verify` 哈希一致。

| 文件 | 改动 | 性质 |
|---|---|---|
| `src/codegen/x86_64/emit/expr/dispatch.rs` | `try_int32_rmw` → `try_frame_rmw`：先过类型闸门（`is_int`/枚举，排除指针与浮点），再按尺寸选 `B32`/`B64`；`DCC_RMW_TRACE` 打印命中 | **正确性**（float/指针）+ 性能 |
| `src/codegen/x86_64/emit/expr/mod.rs` | 新增 `frame_rmw64()`（`DCC_RMW64`，且受 `DCC_INT32=0` 总回退约束） | 开关 |
| `tests/fixtures/opt/compound_assign_nonint_fold.c` | 新增：float/double 两条路径、指针缩放、long/unsigned long、char/short、int 正向对照 | 回归夹具 |
| `tests/integration/opt.rs` | 新增 `compound_assign_does_not_fold_non_integers`（`-O0..-O3`） | 回归测试 |

### 2.10 `-S` 文本缺陷（2026-12-14，顺手修掉三类）

`-c` 直产字节与 `-S` 文本是两套 renderer，而且**默认 `-S` 那条没有任何门禁**：
`asm_text_parity.sh` 只比对 `-S --asm-fallback=gas`（另一条通道），
所以下面这些错能一直活着。发现方式是把默认 `-S` 的产物真喂一次汇编器：

```bash
dcc -O2 -c sqlite3.c -o /dev/null            # 正常
dcc -O2 -S sqlite3.c -o /tmp/s.sql && gcc -c /tmp/s.sql   # 一堆 Error
```

| 缺陷 | 形态 | 根因 | 影响 |
|---|---|---|---|
| 双向转换助记符 | `cvtss %xmm0,%xmm0` | 按 `"cvt"+宽度` 拼成 `cvtss`/`cvtsd` | GAS 直接拒绝；`-c` 字节正确 |
| 手写构造子缺 `$`/宽度后缀 | `add 8,0xd0(%r13)`、`mov $16,0xd0(%r13)` | `insn.rs` 里三个 va_arg/builtin 手工字节构造子，文本是手拼的 | `add` 是硬错，`mov` 是 GAS 警告+默认宽度（更危险） |
| `shrd` 操作数序 | `shrdq %rdx,%rax,%cl` | 把计数放到了最后 | GAS `operand size mismatch` |

修法：`cvtss2sd`/`cvtsd2ss` 按方向取；三个构造子的文本补 `$` 与 `l`/`q`；
`shrd` 计数移到第一位（`shrdq %cl, src, dst`）。
回归：`tests/integration/c_asm.rs::s_output_float_conversion_mnemonics_assemble`
把 `-S` 产物交给宿主 `cc -c` 真汇编（这是唯一能钉住「助记符不存在」的判据），
并断言 `shrd` 的计数在第一位。

**已修（2026-12-14）**：常量池标号。

根因不在文本渲染：`-S` 是对已编码字节的反向渲染，而常量池引用的
`(pc, rodata_offset)` 表（`float_refs` / `x87_float_refs` / `string_refs`）在
`resolve()` 里被 `mem::take` 掉了 —— 渲染时看到的是空表，只能印 `0(%rip)`
或占位符 `<sym>(%rip)`。修法三处：

1. `resolve()` 在 `emit_asm_text` 下改成 `clone` 不 `take`，把表留给渲染；
2. `output.rs` 按表把操作数改写成 `.LC<off>(%rip)`（浮点、x87、字符串 LEA
   各一条路径），并在 `.rodata` 转储里在**精确偏移**上补 `.LC<off>:` 标号
   （标号不一定落在 8 字节边界，按块内下一个标号提前收口）；
3. 全局浮点**写**（`mem/access.rs`）的 `SimdMovRip` / `movups` 直接带符号名
   作为 gas text，不再依赖渲染器的 `<sym>` 占位。

验证：

* `pf.c`（`0.0f` / `2.5f` / `__builtin_inf` / 字符串）：`-S` 汇编、链接、
  运行输出与 `-c` 产物逐字相同；`sqlite3.c -S` 零汇编错误（原 2 处 `<sym>`）；
* 抽样 `tests/fixtures/c` 的 80 个文件：**79 个可被 GAS 接受**（原 74），
  剩下 1 个是 `bootstrap_selftest.c` 的内联汇编 `lock` 被反汇编回退读错
  （`lock mov ...`，与常量池无关）；
* `-c` 产物逐字节不变：`sqlite3.o` sha256 `61f94b43…`。

**仍未修（新暴露的独立缺口）**：`-S` 不转储 `.data` / `.bss`，所以整 TU
（有全局变量时）的 `.s` 能汇编、不能链接（`undefined reference to
sqlite3Stat` 一类）。这是文本写出的另一个家族，不在常量池这一项里。

### 2.11 P2 第一块砖：机器层活性（只统计，2026-12-14）

先做的是三件事：反汇编 → 基本块 → `USE/DEF` → 逆向不动点求 `LIVE_IN/LIVE_OUT`，
然后回答三个「值是否还活着」的问题。当时的探针是按调试期脚本写的（Python），
按仓库规则已移出仓库；**其中能长期复现的一类（死存储）改写成
`scripts/probes/dead_value_scan.sh deadslot`**，另外两类的读数保留在下表，标注为
一次性探针结果。

**建模上踩过两个坑，都是抽样看反汇编才发现的**（读数因此差近 100 倍）：

1. 不能把 `rbx/r12-r15` 在尾声的恢复装载算成「死」—— 那是被调方的 ABI 义务；
2. `call` 必须把实参寄存器（`rdi/rsi/rdx/rcx/r8/r9/rax`）算成**隐式读**，
   否则「下一个调用的实参准备」会被整批误判成死值。

修正后（SQLite `-testset main` 剖面，当前树）：

| 问题 | 静态条数 | 动态 Ir | 占 dcc 总 Ir |
|---|---:|---:|---:|
| 调用后的帧槽装载，目的号在该点已死（一次性探针） | 55 | 1.33 M | 0.003% |
| 块内 `push/pop` 配对，`pop` 的目的号已死（一次性探针） | 804（共 5 326） | 24.7 M | 0.06% |
| 整函数内**从未被装载过**的帧槽，其每条存槽 | 3 787 | **342.6 M** | **0.88%** |

最后一行是三类里最大的，而且性质不同：前两类是「值被恢复但没人用」，
第三类是**值被写进槽之后再也没人读**。抽样确认过形态，例如：

```text
sqlite3BtreeIndexMoveto: mov QWORD PTR [r13-0x30],r8     ; 28.7 M 次，函数内无任何 [r13-0x30] 装载
btreeParseCell:          mov QWORD PTR [r13-0x48],rax    ; 14.4 M 次，下一条就是 movzx rax,[rax] 直接用寄存器
```

（判据排除两类误报：函数里出现过 `lea reg,[r13+…]` 就整函数放弃——取过地址后
调用可能经指针读写；`rsp` 相对槽不算——可能是出参区，被调方读。
槽按精确 `(base,disp)` 匹配，更宽的装载覆盖相邻槽这类情形会误报，抽样未发现。）

**对原计划的影响：`persist_ext_homes` 的活性化不值得做。** 用
`DCC_EXT_POOL=r8,r9,rsi,rdi` 编译同一份源码做对照：

| 指标 | 默认 | 扩池 |
|---|---:|---:|
| `.text` | 1 692 095 B | 1 741 623 B（+2.9%） |
| 调用后 `r8` 恢复装载（静态） | 1 278 | 6 143 |
| 其中目的号已死 | 16 | 603（新增部分里 **12%**） |

也就是说活性化最多省掉扩池新增流量的 12%，而扩池本身已经用 +2.9% 代码和更差的运行时
否掉过一次（§「已排除的方向」）。**这一项按实测否决，不再实现。**

### 2.12 SSA 层死存储：一次尝试与它的否决条件（2026-12-14）

§2.11 把「整函数内从未被装载过的帧槽」定为最大的干净类别（342.6 M）。
先定位它们是谁：给 `store_stack` 临时加 `#[track_caller]` 打印（已撤），
得到落槽写来自 `mov_to_stack`，变量名是 **`_tsubaddr_1`** —— SSA 侧
`build.rs` 生成的「成员地址」合成临时量。IR 形状（`DCC_SSA_DUMP` 临时打印，已撤）：

```text
_tsubaddr_1 = MemberAddr { obj: p, field: "info", is_arrow: true }
_tmem_2     = MemberLoad { obj: _tsubaddr_1, field: "nSize", is_arrow: true }
ret _tmem_2
```

`_tsubaddr_1` 只有**一个**使用点，且就是紧邻的那条 `MemberLoad`。现有的
`addr_temp_folds_at_sole_memop` 只认「`AddrOf` + 紧邻 `Load`/`Store`」，
不认 `MemberAddr` + `MemberLoad`，所以它被钉住，然后落槽、而消费方又从
求值寄存器直接取址 —— 那条落槽写永远没人读。

照着同一判据放宽（只收指针基址、非 volatile、紧邻、单用）后：

| 指标 | 改前 | 改后 |
|---|---:|---:|
| `int f(struct Cur*p){return p->info.nSize;}` 的指令 | 5 | **2**（`mov 48(%rbx),%eax`） |
| `sqlite3.o` `.text` | 1 692 095 B | 1 684 991 B（−7.1 KB） |
| `--verify` 结果哈希 | `65386787 …` | 同左 |

**但门禁红了一条**：`arrow_on_array_member_keeps_field_type_matches_gcc`
在 `-O1` 上 `arrow2` 输出 `z=600000011`（应为 `700000013`）。原因正是该夹具
注释里写的那条不变量：`MemberLoad/MemberStore/MemberAddr` 的 `is_arrow`/`obj_ty`
跟着**基址操作数怎么物化**走（`build.rs::member_base_is_ptr_operand`），
把地址临时量换成内联后的 `&(base).f` 会改变这个物化形态。只收指针基址也挡不住
（`arrow2` 本身就是指针基址）。**已整体回退，门禁恢复绿。**

结论：这一类的正解不是「放宽内联窗口」，而是让**重建出来的临时量拿到寄存器家**
（`plan_auto_homes` 默认 `DCC_AUTO_HOME=0`，而 `v.home` 由 SSA 分配器给；
`_tsubaddr_*` 两边都没有），或者做一次真正的 IR 死存储消除，并让它知道
「消费方会用求值寄存器而不是槽」。两者都比一条内联豁免大，也都必须先有活性
（§2.11 的工具是它的第一步）。

### 2.13 「把持有约定写进 IR」：实现了，也被产物否决（2026-12-14）

按 §2.12 的第 2 条做了一次完整实现，接口是真的走 IR：

| 层 | 改动 |
|---|---|
| AST | `VarDecl::held_in_eval: bool`（契约写在字段注释里） |
| SSA | `plan_inlined_temps` 产出 `held_bases`：地址类临时量 + 单次使用 + 消费方是紧邻的访存 + 非 volatile |
| 重建 | 声明时写 `held_in_eval: held_bases.contains(name)` |
| 发射 | `bind_decl_home` 登记；`mov_to_stack` 整条不发；`mov_from_stack` 只读求值基址 |

`int f(struct Cur*p){return p->info.nSize;}` 从 5 条降到 2 条
（`mov 48(%rbx),%eax`），`sqlite3.o` `.text` **1 692 095 → 1 672 399 B（−1.16%）**，
t3 的取值与 gcc 一致。

**但产物不过**：`speedtest1 --verify`（`main,cte,orm,fp`）**段错误 rc=139**。
把消费方从「`MemberLoad`/`MemberStore`/`Load`/`Store`」收窄到只剩 `MemberLoad`
之后仍然 139 —— 说明「生产者把值留在 `EVAL_BASE`、消费方是紧邻指令且先读它」
这条前提在真实语料上不成立，至少有一个形状会先把基址寄存器覆盖掉。

已整体回退（`git checkout -- src`）：`--verify` 恢复 rc=0、哈希逐位一致。

**结论**：判据不能靠 IR「结构上紧邻」来担保，必须由**发射器自己**证明
「从定义到最后一次读之间，一条字节都没发」——也就是 §2.12 末尾说的「持有约定」，
但实现形态应该是发射侧的**延迟落槽 + 下一条指令前冲刷**（可本地验证），
不是重建侧的一个布尔位。这条留给下一轮，且必须先用调试构建把那个覆盖点抓出来。

### 2.14 帧槽指令表的替代实现：数组成员的排除条件（2026-12-14，已落地）

§2.13 的结论是「删一条已发指令只有位置漂移或 NOP 两条路」。先按建议评估了
**编码前的帧槽指令表**，确认它在现有架构下不是「有界增量」：

* `emit_insn` 不是纯发射：块内事实、位移折叠、`peep_last` 回撤（会 `truncate`
  已发字节）、尾跳删除、`stack_shift` 账本全在它里面；
* 位置在发射前就被取用（`float.rs` 的 `float_refs`、`dispatch.rs` 的重定位登记、
  `emit_insn_head` 的 `before`），缓冲后再编码会让这些 `at` 全部作废；
* 死存储要判「整函数没人读」，缓冲粒度必须是整个函数体 —— 那就是 §8.3 的
  Machine IR，不是一张只覆盖存取的子表。

所以改走 §2.12 里被 `arrow2` 否决的那条（内联地址临时量），把否决条件修对：

* `MemberAddr` 的字段类型是**数组**时不折（`dp->a->z` 的 `dp->a` 要先做数组退化，
  内联会把退化点搬走 —— 失败读数 `z=600000011` / 期望 `700000013`）；
* 消费方只收 `MemberLoad`（发射顺序确定是先读基址）；`MemberStore`/普通 `Store`
  不收（实测段错误）。

结果（`sqlite3.c -O2`，同一棵源码）：

| 指标 | 改前 | 改后 |
|---|---:|---:|
| `.text` | 1 692 095 B | 1 684 991 B（−7 104 B，−0.42%） |
| 动态 Ir（`--testset main`） | 38 797.3 M | **38 610.4 M（−186.9 M，−0.48%）** |
| 其中 FRAME_STORE | 4 299.5 M | 4 208.7 M（−90.8 M） |
| 其中 FRAME_LOAD | 5 853.2 M | 5 808.7 M（−44.5 M） |
| 其中 REG_COPY | 4 686.6 M | 4 641.9 M（−44.7 M） |
| 其中 ALU | 5 642.0 M | 5 605.8 M（−36.2 M） |
| 运行时（25 轮轮内配对） | — | **0.9945**（19/25 更快，符号检验 p=0.0146） |
| `--verify` 结果哈希 | `65386787 …` | 同左 |

门禁：`cargo test --release` 全绿（含 `arrow_on_array_member`）、`make opt-eq`
（0 OPT-DIFF）、`make rex-hygiene`、`check_asm_text_parity`、`check_fixtures`、
`cargo fmt --check`。

**剩下的**：整函数内从未被装载的帧槽仍有 3 528 条（静态），它们不是「单次使用的
地址临时量」，而是**值临时量**（`_tmem_*`）—— 那类要走 §2.13 的 Machine IR，或者
在值模型层让临时值不落槽。本节的收益只吃到这一类的一个子集。

### 2.15 `-S` 整 TU 闭环（2026-12-14）

把 `sqlite3.c` 的 `-S` 产物真喂 GAS 后补掉四类缺口（都是「字节有、文本没有」，
逐类补文本/标号，不重写渲染器）：

| 缺陷 | 根因 | 修法 |
|---|---|---|
| 手写 Raw 指令整条消失 | `op.render()` 对无 mnemonic 的 Raw 返回占位符 `/* raw */`，被当成有效文本；同时阻断反汇编兜底（sqlite 986 条，含 va_arg 的 `cmp $48,%eax`） | 占位符按失败处理；已有非空文本的 pc 不被回填覆盖 |
| `lock cmpxchg16b` 消失 | lock/rep/段前缀单独 emit，`asm_insn_log` 只从正文 pc 记；反汇编从前缀字节解完整条，跳过正文原文 | `emit_asm_line` 把前缀+正文合成一条日志，起点提前到前缀 pc |
| switch 跳进指令中点 | 静态跳表是 `.quad .Ldcc_text+原布局偏移`；`-S` 经 GAS 重排后指令长度会变（短编码、省对齐 nop），偏移失效 | `render_data_section` 对 `.text+off` 若该偏移有标号则直接引用标号 |
| `setne dh` 误写高字节 | 类型化 `Setcc` 的 4..7 统一表示 `%spl/%bpl/%sil/%dil`，却只在 ≥8 发 REX；4..7 被编成 `%ah/%ch/%dh/%bh` | 4..15 发 `0x40` REX；唯一要 `%ah` 的 int128 相等合并改 `raw_bytes` + 原文（字节不变） |

验证：`sqlite3.c -S` → `gcc -c` → 与 `speedtest1.o` 链接 → `--verify --testset
main --memdb :memory:` 通过，Verification Hash 与 `-c` 同对象一致
（`23674002 573a4409…`）；与 `-c` 对象逐函数反汇编只差 `[r12+0x0]`/`[r12]` 等
文本别名；`.data`/`.rodata` 逐字节相同；`bootstrap_selftest.c` `-S`→汇编→链接→
运行 `ALL 14 TEST GROUPS PASSED`。回归：
`tests/integration/c_asm.rs::s_output_variadic_va_arg_round_trip`、
`…::s_output_switch_jump_table_uses_labels`、`opcode.rs::setcc_low_byte_regs_emit_rex`。

### 2.16 L1 整函数帧槽死存储消除 + 跨块前递（2026-12-14）

旧计划想先把整个函数缓成「编码前指令表」，但 §2.14 已说明直接缓冲会作废
`float_refs` / 补丁台账 / `peep_last` 回撤等位置副作用。实际落地的是**预演 → 建表 →
重放**，不改位置语义：

1. 每个顶层函数先在可复用子 `Codegen` 上按原样编译一遍（`l1_dry` 跨函数复用，
   否则逐函数克隆 `string_pool`/`rodata` 会把编译时间从 9 s 拉到 120 s）；
2. 用 `region::frame_use` 对最终指令流按**字节区间**建读写表：写过但与任何读都不相交
   的区间就是死槽。地址逃逸（含 raw `lea [r13+disp]`）、不可定形访问、volatile、
   内联 asm、VLA/alloca、嵌套函数、变参、returns_twice 一律整函数放弃；
3. 重放时在 `emit_insn` 里只停掉落在死区间里的纯存储字节（只认
   `mov [r13+disp], reg/imm`），但照常 `observe_block` 与更新窥孔窗口 —— 后续前递/窥孔
   看到的指令流与预演一致，不会出现「删了存槽、后面却真去读未写过的槽」；
4. 同一个预演还做一遍前向 CFG `BlockState` 数据流（worklist + 前驱取交），对预演里
   仍是帧槽读、且在所有前驱上槽都等于某个号的指令，按 `emit_insn` 调用序号重放成
   寄存器搬运。回边/间接跳转由 CFG 本身处理；间接派发函数（`sqlite3VdbeExec`）的
   目标集不可见，整体跳过前递。`DCC_L1=0` 是总回退开关。

顺带修 `blockopt::raw_frame`：`0F` 双字节族/x87 现在先看 ModRM —— 纯寄存器形报
`NoMem`、非 r13 基址报 `Foreign`，只有真正 `[r13+disp]` 的不可定形访问才是 `Opaque`。
旧版整族 `Opaque` 会把任意一条 `movzx` 当「可能碰所有帧槽」，死槽表在 sqlite 上只剩
450/3526 条机会；修后是 3149 条实际删除。

SQLite `-O2` 同批读数：

| 指标 | L1 前 | L1 后 | 变化 |
|---|---:|---:|---:|
| 删除的整函数死槽存储 | — | 3 149 条 | — |
| `dead_value_scan.sh deadslot` 剩余存槽 | 3 526 | **378** | −89.3% |
| 静态指令数（`sqlite3.o`） | 386 947 | **383 721** | −3 226（−0.83%） |
| `.text` 段大小 | 1 684 999 B | **1 669 999 B** | −15 000 B（−0.89%） |
| 动态 Ir（`--testset main`） | 38 610 475 578 | **38 328 721 327** | **−281 754 251（−0.73%）** |
| `--verify` 哈希（`-c` 与 `-S`） | `23674002 573a…` | 同左 | 一致 |
| `sqlite3.c -c` 编译时间 | 9.1 s | 10.8 s | 预演开销约 +1.7 s |

动态收益低于 2.3% 上界的根因已定位：L1 吃掉了 89% 的整函数死槽（只剩 378 条），
而 `RELOAD_LIVE` 的热点集中在 `sqlite3VdbeExec` 的**间接跳转派发环**上，前向数据流
无法枚举其目标集；RMW 机器三连里 99% 的结果寄存器并非下一条立即覆盖，不能像
`add [mem],imm` 那样无条件删寄存器写（试做过一版，3 个站点就触发 `sqlite3_stricmp`
错值，已回退）。这两类属于 L2 的派发感知分配/指令选择；其中**结果寄存器已死**的
RMW 已由 §2.17.1 收掉（活的那条仍留给 L3 的分配）。

门禁：`cargo test --release` 全绿；`make opt-eq` 0 OPT-DIFF；`check_fixtures`；
`check_asm_text_parity`；`make rex-hygiene`；`scripts/build/bootstrap.sh` 全段通过。
快照 8 个用例只删了 `mov …, -off(%r13)` 与对齐 `<nop padding>`（已人工核对），
新增 `tests/integration/c_asm.rs::l1_drops_whole_function_dead_frame_stores`；
`opt.rs::const_evaluable_shift_count_does_not_spill_the_base` 显式 `DCC_L1=0` 以继续量
发射点本身。

### 2.17 L2：死值 RMW 与派发选择（2026-12-14）

L1 之后剩下的帧流量分成两类：块内还能判定的「值没人要」形态，和必须重建 IR 才能
分配的形态。本层只吃前者，两片都落在 §2.8 归因的热点上：

1. `nVmStep++` / `p->pc++` 这类**结果没人要**的自增自减仍是
   `mov 槽→rax; add rax,n; mov rax→槽`。`Assign` 的复合赋值早有 `try_frame_rmw`，
   但 `Expr::PostInc/PreInc` 走 `gen_inc_dec` 独立路径；`dead` 只用来省 `push/pop`，
   没把「读-改-写」折成内存目标 ALU。VdbeExec 的每步 `nVmStep++` 就是这里最热的站点
   （§2.8 在同一负载上记到 83.36 M 次/轮）。
2. switch 跳表的界检被发成「逆条件跳过一条无条件跳」：
   `cmp $n-1,%rax; jbe Lskip; jmp 默认臂; Lskip: mov idx槽→rcx; jmp *表(,rcx,8)`。
   每个派发步多付一条**总是 taken** 的 `jmp`；`Lskip` 还切断 blockopt 的槽事实，
   使紧接的下标装载无法用刚才那个号前递。

#### 2.17.1 死值 `++/--` 折成内存目标 ALU

`emit/expr/increment.rs::try_frame_incdec`。判据收在同一处，命中即发一条
`add[lq] $step, 目标` / `sub[lq] $step, 目标`：

- 只收 `dead`（`Stmt::Expr` 与 `for` step 两个入口）且 `!trapv`；int/枚举/指针，
  4/8 字节；指针步长在调用方已按元素大小缩放，且落在 i8 内；
- `Bool`/`Atomic`/`volatile`/全局/upvar/VLA/聚合一律不收：它们各有自己的交付契约
  （归一化、内存序、名空间、栈恢复）；
- 目标是 `Stack`/`Spill`（`%r13+disp`）或 `Reg(Gp)` 家；显式拒绝带 index/seg 的
  内存操作数，不做完整寻址模式。

等价性：栈槽/溢出槽的终值与原「mov;add;mov」逐位相同，且 `dead` 保证没有读者；
C 里标志位不跨语句可观察。32 位目标发 `addl/subl`（目的即清高 32 位），正是
`mov_from_stack`/`mov_to_stack` 约定的规范形态，后续按声明宽度的读不受影响。
**结果仍活**的 `++/--` 不在此列：旧值要交付，寄存器写有读者。

#### 2.17.2 `if (c) goto L;` 直发条件跳转

`emit/stmt.rs::if_goto_target_impl` + `Stmt::If` 非恒定条件分支。旧形态是
`j!c Lskip; jmp L; Lskip:`，新形态是 `j<c> L`。判据三条：无 else、then 是**裸
`Stmt::Goto`**（块或含标签的体可能被别的 goto 进入）、函数无 VLA/alloca 且非嵌套
函数 —— `Stmt::Goto` 臂的 `emit_vla_restore` 与非局部跳转的静态链恢复因此不会丢。
VLA 一项必须看 `cur_func_has_vla`：`emit_vla_restore` 只认这个标记，
`cur_func_has_alloca` 只表示调用过 `alloca()`；两者混用会丢掉
`int x[n]; … goto lab;` 跳转前的 `lea 帧底,%rsp`（gcc.c-torture 的
`20040811-1.c` / `vla-dealloc-1.c` 回跳循环泄漏栈至段错误，已由门禁拦下）。
目标标号仍走 `c_label_to_asm`，命名空间不变。

去掉 `Lskip` 后，跳表下标装载与刚才的存槽落在同一段直线代码里，blockopt 的
`R_LOADSLOT` 事实得以存活。VdbeExec 的派发前缀因此从 8 条降到 6 条：

```
movzbq (%rbx),%rax          movzbq (%rbx),%rax
mov %al,-672(%r13)          mov %al,-672(%r13)
mov %rax,-680(%r13)         mov %rax,-680(%r13)
cmp $185,%rax               cmp $185,%rax
jbe .Lskip                  ja  __swd          ; 条件为真才跳（不再经中转）
jmp __swd               →   movq %rax,%rcx     ; 槽装载前递成寄存器搬运
.Lskip: mov -680(%r13),%rcx
jmp *(%rbp,%rcx,8)          jmp *(%rbp,%rcx,8)
```

#### 读数（SQLite `-O2`，同批配对）

| 指标 | L1（`3df95160`） | L2 | 变化 |
|---|---:|---:|---:|
| 静态指令数（`objdump -d --no-show-raw-insn`） | 383 721 | **381 246** | −2 475（−0.65%） |
| `.text` 段大小 | 1 669 999 B | **1 657 255 B** | −12 744 B（−0.76%） |
| 动态 Ir（`--testset main`，callgrind 总 refs） | 38 329 495 743 | **37 805 566 078** | **−523 929 665（−1.37%）** |
| `sqlite3VdbeExec` 静态指令 | 11 786 | **11 570** | −216（−1.8%） |
| `sqlite3VdbeExec` 自身 Ir（annotate） | 9 818 438 091 | **9 484 211 808** | −334 226 283（−3.4%） |
| 墙钟中位数（5 轮交错，`--verify --testset main`） | 2 785 ms | **2 769 ms** | −0.6%（4/5 同向，噪声内） |
| `--verify` 哈希（`-c` 与 `-S` 重汇编） | `23674002 573a…` | 同左 | 一致 |

L1 列是本批重测（`--testset main` 的 Ir 与 §2.16 的 38 328 721 327 差 0.002%，
callgrind/环境噪声）；静态与 `.text` 与 §2.16 逐字节同值。

形态计数：整份 `sqlite3.s` 的「立即数到帧槽 ALU」326 → **1 211**、「立即数到寄存器
ALU」95 → **218**（约 1 000 个折叠站点，每站省两条）；`dead_value_scan.sh slots`
在 VdbeExec 里的 `RMW` 候选 42 → **3**，`RELOAD_LIVE` 动态权重 17.2 M。

回退：`DCC_INCDEC_RMW=0`、`DCC_IFGOTO=0`。两者同时关闭时，`sqlite3.o` 与 L1 对象
**逐字节相同**（已验证），可整对象 A/B；默认开启。两块都没有新增编译期 pass，
`-c` 时间与 L1 同一量级。

门禁：`cargo test --release` 全绿；`make opt-eq` 0 OPT-DIFF；`check_fixtures`；
`check_asm_text_parity`（4 条既有 GAS alias WARN，无 FAIL）；`make rex-hygiene` 0；
`scripts/build/bootstrap.sh` 8/8。快照改动只有三处语义等价形态：`loop-8`（`je`+`jmp`
合成 `jne`，`mov/add/mov` 合成 `add`）、`o0_basic`、`va_arg_simple`（`addl` 折叠与
对齐 `<nop padding>`）；`g10_string_const.sha256` 因 `while (s[n]) n++;` 的折叠
重录（`.text` 仅这三类变化）。

### 2.18 L3 第一刀：间接派发目标集识别（2026-12-14）

L3 的路线是先「间接派发目标集识别（跳转表 / 符号边）」，再把严格通道扩到
非结构化函数。本轮落地了前半（收窄目标集），并把后半的每一道闸门逐一实测过，
结论是**当前重建器承接不了派发函数**，详见下文的否决读数。

#### 2.18.1 落地：收窄 `Dispatch.targets` 到跳表表项

`build.rs` 让 `goto *expr` 的 `Dispatch` 后继等于**全部** label BB
（VdbeExec 85 个 opcode ⇒ 每个派发点都有一条到每个 case 的边，O(85²) 个前驱）。
`ast_dispatch` 现在一次遍历额外收两份事实：`label_addrs`（所有 `&&label` 表项）
与 `all_indirect_gotos_are_tables`（每一处 `goto *` 是否都是 `goto *表[idx]`）。
只要后者为真且每个 `&&label` 都有对应 label BB，`precise_dispatch_targets`
就把后继收窄到表项标号；任一前提不成立（例如 `goto *p` 运行期指针）就回退到
全标号的保守集。`DCC_DISPATCH_TARGETS=0` 完全回退。

`DispatchFacts` 新增两字段不另起 walker：与 `tables`/`labels` 出自同一遍历，
避免两份事实漂移。`tests/ast_dispatch.rs` 的两个新用例钉住「表读⇒可枚举」与
「运行期指针⇒回退」两侧。

**产物级读数**（`sqlite3.c -O2`，开关 on/off 同批，off 与 `2e421c2c` 基线
**逐字节相同** `26987857…`）：

| 指标 | off（基线） | on |
|---|---:|---:|
| `sqlite3.o` `.text` | 1 762 067 B | **1 761 867 B**（−200 B） |
| 静态指令 | 381 246 | **381 204**（−42） |
| `sqlite3VdbeExec` 静态指令 | 11 571 | 11 572（+1） |
| 动态 Ir（`--testset main`，callgrind） | 37 802 809 447 | 37 802 809 526（**+79，噪声内**） |
| `--verify` 结果哈希 | `65386787 …` | 同左（逐位一致） |

Lua 5.5.1 `lvm.c` 的 computed-goto 是 `vmdispatch(p)`（宏展开后 `goto *p`，
不是 `goto *表[idx]`），`all_indirect_gotos_are_tables=false` ⇒ 回退全标号，
`lvm.o` 两臂**逐字节相同** `9c28c099…`（11 181 条指令）。

**诚实结论**：这一刀买到了**更精确的 IR 后继**和 42 条静态指令，但没有可测的
运行期收益（Ir 两边逐位相同的量级）。它是 L3 的前置条件，不是性能抓手；
本仓「3% 以下要 25 轮」的判据下，79 条动态指令的差不可判，收益按中性记。

#### 2.18.2 否决：严格通道 + `force_flat` 重建派发函数

把后半的闸门逐一放开做了完整实验（全部由 `DCC_L3_DISPATCH=1` 门控，实验后
**已整体回退**），按遇到的顺序：

1. `opt.rs` 的两处 `has_multi_exit_cycle`（严格重建前、passes 后）——
   `force_flat` 走逐块直译，不调 `rebuild_cycle`，这两道结构化约束与它无关。
2. `opt.rs` 的 `MAX_SSA_BLOCKS=2048` —— VdbeExec 2 417 块；平坦重建不经
   结构化路径，块数预算挡的是 `rebuild_cycle` 的超线性代价（4005 块=82s）。
3. `build.rs` 的严格通道拒收语句位置 `switch` —— 放开到与 analysis-only 同一
   `SwitchTable` 通道（fallthrough 的 switch 没被降级，仍留在 AST 上）。
4. `build.rs` 的同名遮蔽类型冲突 —— VdbeExec 有 `const char*`/`char*`、`int`/`u32`、
   `int`/`u64` 三组（兄弟 case 块各声明一次，parser 只重命名嵌套遮蔽）。
   临时放宽到「同尺寸同对齐即视为可重建」后，下一处是 `&&`/`||` 右操作数带
   副作用的急切求值 bail；再放开 cond-cfg 重试（平坦重建下循环不路径展开）。

四道全开后 VdbeExec **确实进了完整管线**（`family=rebuildable-promoted-flat`，
strict IR 2 689 块），但产物被 `force_flat` 的逐边 phi 拷贝撑爆：

| 指标 | 基线（analysis-only） | 全开（strict + flat） | 变化 |
|---|---:|---:|---:|
| `sqlite3VdbeExec` 静态指令 | 11 571 | **17 096** | **+47.7%** |
| `sqlite3.o` `.text`（仅放行 VdbeExec） | 1 762 067 B | **3 063 187 B** | **+73.8%** |
| `sqlite3.c -c` 编译时间 | 10.4 s | **63.7 s** | 6.1× |

（全局放行所有非结构化函数时 `.text` 3 300 765 B、静态 703 683 条；隔离到
`DCC_SSA_UNSTRUCT_ONLY=sqlite3VdbeExec` 后仍是上表数字，证明膨胀来自 VdbeExec
自身的平坦重建，不是其它被顺带放行的函数。）

**结论**：这不是「再多调一道闸门」能解决的 —— 2 689 块的派发环有太多同时活跃
的值，平坦重建每条边都发真 phi 拷贝，码尺寸先于收益爆炸。严格通道的正确方向
是**派发感知的结构化重建**（把 `Dispatch` 的目标集当成已知的多路分支，逐边安排
phi 拷贝而不是无条件全发），那是重建器一级的工作，不是准入判据的放宽。
本轮把四道改动全部回退，只留下 §2.18.1 的目标集收窄作为它的输入。

### 2.19 L3 第二刀：重建器级派发感知重建（2026-12-15）

在 §2.18 收窄后的 `Dispatch.targets` 上把严格通道真正接到派发函数：

* **派发感知重建**：`src/ssa/rebuild.rs::rebuild_dispatch_linear` 按 CFG 深度优先
  布局块，后继紧邻时物理落入、真跨边才发 `goto`；`Dispatch` 按目标标签落块，
  逐目标安排 phi 拷贝（同基名版本塌缩后为 no-op；混合基名用合成前驱选择变量
  在目标入口分流）。`opt.rs` 放行 `Dispatch` 函数的多出口、块数预算与严格重试，
  `DCC_DISPATCH_STRUCT=0` 回到旧路径。
* **严格准入补洞**：严格通道不再拿 `switch_analysis` 近似重建 fallthrough switch
  （VdbeExec 的 `switch(len)` 会静默丢贯穿）。剩余 switch 在严格 AST 克隆上由
  `structure::lower_fallthrough_switches_for_ssa_in_func` 降成标签 + 显式 goto；
  `build.rs` 的 `Dispatch` 入边提前到 phi 插入前，label phi 不再漏派发前驱。
* **同名异型局部**：`ssa/scope_rename.rs` 在严格克隆上按词法作用域把冲突名字的
  每个自动存储声明改成唯一名并同步改写引用，替代原来放宽 `decl_type_conflict`
  闸门的错法（VdbeExec 的 `int i` / `i64 i`、`int n` / `u32 n`）。

产物级读数：`sqlite3.c -O2` 全部 speedtest testsets `--verify` 哈希
`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39` 与基线逐位一致；
`lvm.c -O2` 的 `luaV_execute` 链接进 Lua 后 `luafull.lua` 输出与基线逐字节一致；
新增 `dispatch_structured_handles_loops_labels_fallthrough_and_shadow_types` 钉住
循环内派发 / 跨标签 / fallthrough switch / 兄弟块同名异型四档与 gcc 一致。
`sqlite3.o` 2 396 632 B（基线 2 367 760 B，+1.2%），speedtest 总耗时 8.87 s
（基线 8.61 s，噪声内）；编译时间仍显著高于旧 analysis-only 路径（~35 s vs
~10 s），后续可在超大派发 IR 的 pass 选择上继续收敛。

### 2.20 重新编译 SQLite：派发感知路径把编译期与运行时都推回去了（2026-12-15）
在 §2.19 落地后的 HEAD（`2da05b61`，`target/release/dcc` sha256
`f86a4f7321d6d3084f7e7949860fba2792815441df5cd92b67897e45ad977e24`）上，
用 `/root/sqlite-src-3540100/sqlite3.c`（3.54.1，sha256 `0c657666…`，
`-O2 -DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS`）重新编译，
并与 `docs/reports/dcc-gcc-bench-report.md` §7 的编译期报告及同机 gcc 13.3.0 对照。
**结论：`DCC_DISPATCH_STRUCT` 默认开不是收益，而是三线回退；下一刀必须先修
派发重建本身，不能把全局寄存器分配叠在它上面。**

| 项 | 报告（2026-12-10 旧 dcc） | 本轮 dcc 默认（开） | 本轮 `DCC_DISPATCH_STRUCT=0` | 本轮 gcc |
|---|---:|---:|---:|---:|
| `sqlite3.c -O2` 编译墙钟 | 11.59 s | **38.09 s** | 10.74 s | 18.31 s |
| dcc / gcc 编译比 | 0.55×（dcc 快） | **2.08×（dcc 慢）** | 0.59×（dcc 快） | 1.00× |
| `sqlite3.o .text` | — | **1 793 445 B** | 1 761 867 B | 1 073 648 B |
| 链接产物 `speedtest1` 5 轮中位 | 8 958 ms | **8 563 ms** | 8 015 ms | 4 184 ms |
| dcc / gcc 运行时比 | 2.26× | **2.05×** | 1.92× | 1.00× |
| callgrind `--testset main` Ir | — | **40.020 B** | 37.630 B | — |

- **编译期**：`DBGPHASE` 显示两者前置阶段几乎相同（≈1.1 s），差全在
  `opt-passes`：开 35.72 s vs 关 8.17 s；关档的 10.74 s 与报告里的旧 dcc 11.59 s
  同量级，因此 **+27.4 s 全部来自 VdbeExec 走严格 SSA 通道**。`DCC_MEMDBG=1`
  单函数读数为 `sqlite3VdbeExec` 25.49 s（总 38.09 s 的 67%）。只让该函数进管线
  （`DCC_SSA_ONLY_FN=sqlite3VdbeExec DCC_PASS_STATS=1`）的 26.48 s 里：
  严格通道 `build_from_func` **12.31 s**（双重探测构建 + AST 克隆 / fallthrough
  降级 / `scope_rename`），`inner_passes` 6.09 s（含 `ssa.pipe` 3.65 s），
  `rebuild` 5.41 s，`regalloc_plan` 1.70 s，analysis 侧首次 build 仅 0.54 s。
  也就是说编译时间的大头甚至不在优化 pass，而在**严格构建本身**。
- **静态码尺寸**：同批同旗标下，开关切换使 `.text` 1 761 867 → 1 793 445 B
  （+31 578 B，+1.79%；与 §2.19 记录的对象 +1.2% 一致），整对象 2 497 088 →
  2 528 608 B（+31 520 B，+1.26%）。问题集中在 `sqlite3VdbeExec`：静态指令
  11 571 → 14 866（**+3 295，+28.5%**），其中 `mov` 5 736 → 8 157（+2 421）、
  `jmp` 507 → 771（+264）、`add` 819 → 922。
- **运行时**：绑核 CPU 3、同批交错 5 轮（`--verify --testset main,cte,orm,fp`），
  开/关两臂每轮同向：开 8 563 ms vs 关 8 015 ms（**+6.8%，5/5 更慢**），
  gcc 参照 4 184 ms；全部哈希相同 `65386787 199446be…`。callgrind `main` 的
  Ir 也同向：37.630 B → 40.020 B（**+2.390 B，+6.35%**），按函数差分 97.8% 的
  增量落在 `sqlite3VdbeExec`（9.484 B → 11.824 B，**+24.7%**），其余函数基本不动。
  §2.19 的「8.87 vs 8.61 s，噪声内」是单批隔轮样本，本轮同批 A/B + Ir 把它坐实为
  真实回退，不能作为接受 L3 重建路径的依据。

**下一步方向（按序，先止损再谈大分配）**：
1. **默认路径先回到可对照基线**：`DCC_DISPATCH_STRUCT=0` 现在同时是编译期
   （0.59× gcc）与运行时（1.92× gcc）的最好点；L3 派发重建在修好前保持 opt-in，
   并把它当「必须打败 37.63 B Ir / 10.74 s / 1.762 MB `.text`」的候选门。
2. **修派发重建的混合基名 phi 物化**：`rebuild_dispatch_linear` 对每个派发目标
   标签按前驱选择变量 `__dcc_dispatch_pred` 发一串 `if (pred == id) copies` /
   归零赋值；VdbeExec 的派发目标多，入口热路径被插入比较 + 额外 `mov`
   （`src/ssa/rebuild.rs` 2314–2375）。下一步应把逐目标多路前驱判断改成逐边
   拷贝（或只在真正的混合版本边做、能复用寄存器家的目标直接消掉），并以
   `sqlite3VdbeExec` 静态指令 ≤11 571、动态 Ir ≤37.63 B 为回归门；这一步的
   收益上限直接是当前 +2.39 B Ir 的回退消除。
3. **修严格构建的 12.3 s**：`build_from_func_mode` 先探针后全量跑两遍，且
   `build_ssa_once` 每次重新做 `ast_dispatch::collect` / `collect_local_decls` /
   `structured_reject` / 整棵 AST 克隆与降级；VdbeExec 的 analysis-only 首次
   build 只要 0.54 s，严格 build 却是 12.31 s。先复用已有事实与单次构建，
   只对真正有冲突的子树做克隆改名，目标把编译期从 38.09 s 拉回 ≤11 s（gcc 同档
  18.31 s），再看 `inner_passes` 6.09 s 与 `rebuild` 5.41 s 是否还需按 pass
  选择裁剪；**不要**在回退消除前用「跳过 pass」把错误产物变快。
4. **之后才回到 L3 的主线（全局寄存器分配 / 目标感知指令选择）**：它要吃的仍是
   帧流量与 `%rax` 物化；但派发函数只有先做到「重写后不慢于 `DCC_DISPATCH_STRUCT=0`」
   才值得把它们纳入新分配器，否则等于给回退再叠一层噪音。结果寄存器仍活的
   `++/--`/RMW 同属这一步，不在块内继续加窥孔。
复现要点：编译期 `TIMEFORMAT='elapsed=%R user=%U sys=%S'; time dcc -O2 ... -c
sqlite3.c`；分阶段 `DCC_DBG_MEM=1`、`DCC_PASS_STATS=1`、`DCC_MEMDBG=1`；
运行时把默认对象与 `DCC_DISPATCH_STRUCT=0` 对象分别与同一个 gcc 编出的
`speedtest1.o` 链接，`taskset -c 3` 同批交替跑 5 轮；Ir 用
`valgrind --tool=callgrind --testset main` + `scripts/perf/cg_func_diff.sh`。

### 2.21 按序落地 §2.20 的三刀并复测 SQLite（2026-12-15）
先修正 §2.20 的一项归因：`sqlite3VdbeExec` 的 197 个派发目标块几乎**没有** mixed-base
phi（全函数目标块仅 1 个 phi），`__dcc_dispatch_pred` 不是主因。实测根因是
(1) 965 个未内联的地址临时值（`MemberAddr` 547、`IndexAddr` 98、`AddrOf` 74…）
被声明成真实局部，把 VdbeExec 帧从 0x380 撑到 0x2db0；以及 (2) 严格构建里的
二次方扫描（`insert_loop_phis` 5.3 s、`plan_inlined_temps` 重建 5.4 s）与
`build_from_func_mode` 的探针 + 全量双重构建。按序落地的改动：
1. **止损**：`dispatch_struct_rebuild_enabled()` 默认关，`DCC_DISPATCH_STRUCT=1`
   显式 opt-in；`dispatch_structured_handles_loops_labels_fallthrough_and_shadow_types`
   额外显式打开 `DCC_DISPATCH_STRUCT=1` 跑 -O0/-O2，覆盖不丢。
2. **重建/内联质量**（`src/ssa/inline_temps.rs`、`expr_rebuild.rs`）：
   `plan_inlined_temps` 一次扫描建 `use_sites`/`phi_reads`（去掉 O(定义×指令)）；
   新增 `addr_temp_folds_at_mem_uses`，把地址临时值限量内联到直接访存/箭头成员基址/
   数组下标/实参等位置并在重建端折回 `p->f` / `arr[i]`；非箭头成员 obj、数组字段
   的 `MemberAddr` 箭头 obj 仍拒绝（C++ 字段夹具与 `arrow_on_array_member` 实测）。
   严格 VdbeExec 帧 **0x2db0 → 0x1ae0**、静态指令 **14 866 → 13 984**。
3. **编译期**：`build_from_func_mode` 直接从 AST/事实集算取址集合（补 volatile 局部），
   不再先整遍建探针 IR；`insert_loop_phis` 预计算块序 / 每块最后定义 / 全局最大版本 /
   `undefined_reads` 表（VdbeExec 5.3 s → 0.12 s），`plan_inlined_temps` 重建
   5.41 s → 0.15 s。严格构建不再双重跑，编译期从 38.09 s 降到 18.93 s（gcc 18.28 s，
   从 2.08× 回到 1.04×）。
4. **L3 全局寄存器分配 / 目标感知指令选择**：按 §2.20 自己定的门，严格派发路径仍
   未达到「不慢于 `DCC_DISPATCH_STRUCT=0`」（见下表），因此**不启动**这一步，先把
   默认路径固定在 analysis-only 基线并继续观察残余条件 CFG / 临时槽开销。
本批同机复测（SQLite 3.54.1，`-O2 -DSQLITE_ENABLE_RTREE
-DSQLITE_ENABLE_MATH_FUNCTIONS`；运行时 5 轮同批交错、绑 CPU 3）：
| 项 | 旧 HEAD 默认(开) | 旧 HEAD off | 本轮默认(off) | 本轮 opt-in=1 | 本轮 gcc |
|---|---:|---:|---:|---:|---:|
| 编译墙钟 | 38.09 s | 10.74 s | **8.66 s** | 18.93 s | 18.28 s |
| dcc / gcc 编译比 | 2.08× | 0.59× | **0.47×** | 1.04× | 1.00× |
| `.text` | 1 793 445 B | 1 761 867 B | **1 735 251 B** | 1 757 397 B | 1 073 648 B |
| VdbeExec 静态指令 | 14 866 | 11 571 | **11 571** | 13 984 | — |
| speedtest1 5 轮中位 | 8 563 ms† | 7 861 ms | **7 592 ms** | 8 202 ms | 4 162 ms |
| callgrind `main` Ir | — | 37.630 B | **37.042 B** | 38.818 B | — |
† 上一批（§2.20）读数；本轮同批复测的是三条臂（旧 off / 本轮 off / 本轮 on / gcc）。
- 默认路径相对旧 HEAD 默认开：编译 **38.09 → 8.66 s（4.4× 快）**，`.text`
  **−3.24%**，运行时相对旧 off 同批中位 **7 861 → 7 592 ms（−3.4%）**，Ir
  **37.630 → 37.042 B（−1.56%，−588 M）**；相对 gcc 的运行时比从 1.89× 降到
  **1.82×**（编译比 0.47×，dcc 快 2.11×）。所有验证哈希仍为
  `65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`。
- 严格派发 opt-in 相对旧 HEAD 默认开也已大幅改善（编译 2.0× 快、Ir −1.20 B、静态
  −882 条），但它的回归门（VdbeExec 静态 ≤11 571、`main` Ir ≤37.630 B）仍红，故保持
  opt-in；下一步仍是先消掉 `if_cond_cfg` 展开后的额外块/临时槽（或给严格派发加
  IR 规模门），过了门再做全局寄存器分配。
- 回归证据：`make test` 6252 passed / 0 failed（6 个既有 ignore）；`make opt-eq`
  **0 OPT-DIFF**；两份反汇编快照（`struct_passing`、`pr28982b`）因真实删掉地址临时
  存/取而同步更新；C++ 交叉对拍 9 组全绿。

### 2.22 首要任务收口 + L3 第一片：派发规模门 + 目标感知 ALU/cmp 内存操作数（2026-12-15）
**首要任务（严格派发质量门）已绿**：
- §2.21 的三刀把严格派发从 +20.9% 静态压到 +20% 量级，但 VdbeExec 仍有
  13 984 条 / 38.818 B 的残余（主因是 `if_cond_cfg` 展开出的条件 CFG 与剩余临时槽）。
  本轮在 `opt.rs` 加 IR 规模门 `MAX_DISPATCH_STRICT_IR_BLOCKS = 1024`：
  `sqlite3VdbeExec` 的 analysis IR 实测 **2 417 块**（`sqlite3_db_status64` 1 107 块）
  超过预算，即使 `DCC_DISPATCH_STRUCT=1` 也跳过严格构建、保持 analysis-only；
  小派发夹具（`dispatch_structured_...`）仍走严格重建并被测试显式钉住。
- 复测：严格 opt-in 的 VdbeExec 静态指令 **11 504**（= 默认 off 路径，门 ≤11 571）、
  `main` Ir **36.701 B**（门 ≤37.630 B）、完整 `-O2` 编译 **9.59 s**（§2.21 的
  18.93 s / §2.20 的 38.09 s）；验证哈希不变。质量门由红转绿。
**L3 主线第一片（目标感知指令选择）已落地**：
- `src/codegen/x86_64/emit/expr/{dispatch.rs,utils.rs}`：当整数
  `Add/Sub/And/Or/Xor/Cmp` 的右操作数是简单整型局部变量（4/8 字节同宽、非位域、
  非指针缩放/非 volatile/非全局/非 upvar，old-int 模型下排除有符号 4B）时，不再先
  `gen_expr_decay(r, stage)` 搬进暂存号，而是直接发寄存器或帧内存源：
  `add/sub/and/or/xor [r13+off], dst` / `cmp [r13+off], dst`（含 disp8/disp32
  与 REX/SIB；条件直生仍交给 `last_cmp`）。左值求值顺序与通用路径一致。
- 产物读数（SQLite 3.54.1 `-O2`，同旗标）：`sqlite3.o` 静态指令
  **375 445 → 373 450（−1 995，−0.53%）**，`.text` **1 735 251 → 1 731 675 B
  （−3 576 B，−0.21%）**；`sqlite3VdbeExec` 静态指令 **11 571 → 11 504（−67）**；
  callgrind `--testset main` 动态 Ir **37.042 B → 36.703 B（−339 M，−0.92%）**。
  5 轮同批墙钟落在机器 ±10% 漂移内（中位 8 749 → 8 880 ms），**不声称墙钟收益**；
  以低噪声 Ir 与静态指令为准。验证哈希仍为 `65386787 199446be…`。
- 累计相对本轮起始 HEAD（默认开派发、`-O2`）：编译 **38.09 → 9.04 s**（约 4.2×），
  `main` Ir **40.020 → 36.703 B（−8.29%）**，`.text` **1 793 445 → 1 731 675 B
  （−3.44%）**，VdbeExec 静态 **14 866 → 11 504（−22.6%）**。
- 回归证据：`make test` **6252 passed / 0 failed**（6 既有 ignore）；`make opt-eq`
  **0 OPT-DIFF**；15 个反汇编快照与 2 份 g10 基线哈希随真实指令选择变化同步更新。
- 下一步（L3 继续）：把全局分配从「具名局部 + 4 个 callee-saved 家」推进到
  **SSA 值/临时量**与**结果寄存器仍活的 `++/--`/RMW**；本轮曾试做「caller-saved
  r8/r9 仅给不跨 call 的值并在 call 点免存取」，但会挤占右操作数暂存、静态指令反而
  +0.9% 且产物出现运行期崩溃，已回退，不重走。

### 2.23 L3 第二片：结果仍活的 `++/--` 原地 ALU + 对临时量家候选的否决（2026-12-15）
**落地**：`src/codegen/x86_64/emit/expr/increment.rs` 的 `try_frame_incdec` 原先只收
「结果没人要」的 `++/--`；本轮扩到**结果寄存器仍活**的前/后缀形态（4/8 字节整型、
指针、枚举；非 volatile/atomic/全局/upvar/VLA/trapv；步长 i8；`dst == 寄存器家`
保守退回旧路）：
- 后缀 `y = x++`：先按声明宽度 `mov_from_stack(dst)` 取旧值，再对栈槽/家发
  `add[lq] $step, target`，不再 `push dst` / 读出 / 写回 / `pop` 五条；
- 前缀 `y = ++x`：先原地 ALU 更新槽/家，再按同一读入口读回新值；
- `dst` 与 4 字节家重合、窄读符号扩展与 `DCC_INT32` 关闭档的截断全部沿用原读入口。
**读数**（相对 §2.22，SQLite 3.54.1 `-O2` 同旗标）：
- `sqlite3.o` 静态指令 **373 450 → 372 287（−1 163，−0.31%）**；`.text`
  **1 731 675 → 1 728 251 B（−3 424 B，−0.20%）**；`sqlite3VdbeExec` 静态指令
  **11 504 → 11 485（−19）**。
- callgrind `--testset main` 动态 Ir **36.703 B → 36.574 B（−129 M，−0.35%）**；
  验证哈希仍为 `65386787 199446be…`。
- 5 轮同批墙钟（前/当前/§2.21 三臂）中位：前 7 716 ms、当前 7 786 ms、§2.21 7 830 ms，
  全部落在机器噪声内；不声称墙钟收益，以静态与 Ir 为准。编译 `-O2` 8.95 s
  （gcc 18.28 s，dcc 快约 2.04×）。
- 累计相对本轮起始 HEAD 默认路径：`.text` **1 793 445 → 1 728 251 B（−3.64%）**、
  `main` Ir **40.020 → 36.574 B（−8.61%）**、VdbeExec 静态 **14 866 → 11 485（−22.7%）**。
**同批试过并否决**：给重建后的 SSA 合成临时值追加寄存器家候选（`DCC_TEMP_HOME=1`，
排在用户局部后、池满不换 spill 家）：`sqlite3.o` 静态指令反增 **+1 131**、`.text`
**+1 216 B**（临时值抢走寄存器/暂存使周围代码变长），已整段回退；说明「临时量进家」
不能只靠加候选，必须与版本分裂/活性重叠和 spill 成本一起做全局决策。
**门禁**：`make test` 6252 passed / 0 failed（6 既有 ignore）；`make opt-eq` 0 OPT-DIFF；
15 份反汇编快照与 g10 基线哈希同步更新。

### 2.24 L3 第三片：内存 lvalue 的 `++/--` 原地 ALU + 指针比较内存源 + 临时量家候选复核（2026-12-15）
**落地（目标感知指令选择续）**：
- `increment.rs` 的内存 lvalue 分支（`(*p)++` / `a[i]--` / `s->f++`）：结果仍活或
  结果已死时，对 4/8 字节整型/指针/枚举不再展开
  `push 地址 → 读旧值 → push 旧值 → 寄存器加减 → pop 两次 → 写回`，而是把地址留在
  `%rax` 后直接 `add[lq] $step, (%rax)`；后缀先把旧值按声明宽度读到 `dst`，前缀在
  原地更新后按同一读入口取新值（`dst==rax` 的后缀保守退回旧路；volatile/atomic/
  trapv/段前缀/非 4/8 宽度/大步长全部拒收）。
- `emit/expr/dispatch.rs` 目标感知快路径补上**指针比较**（`p == q` 等同样宽 8 字节
  `Ptr` 局部）：`cmp [r13+off], dst` / 寄存器源，沿用无符号指针条件码。
**读数（相对 §2.23，SQLite 3.54.1 `-O2` 同旗标）**：
- `sqlite3.o` 静态指令 **372 287 → 370 354（−1 933，−0.52%）**；`.text`
  **1 728 251 → 1 723 675 B（−4 576 B，−0.26%）**；`sqlite3VdbeExec` 静态指令
  **11 485 → 11 387（−98）**。
- callgrind `--testset main` 动态 Ir **36.574 B → 36.200 B（−374 M，−1.02%）**；
  验证哈希仍为 `65386787 199446be…`。
- 5 轮同批墙钟（§2.23 前 / 本轮增量）中位 **7 905 → 7 888 ms**（4/5 配对更快，
  幅度在噪声内）；不单独声称墙钟收益，以静态与 Ir 为准。`-O2` 编译约 **9.08 s**
  （gcc 18.28 s，dcc 快约 2.01×）。
- 累计相对本轮起始 HEAD 默认路径：`.text` **1 793 445 → 1 723 675 B（−3.89%）**、
  `main` Ir **40.020 → 36.200 B（−9.55%）**、VdbeExec 静态 **14 866 → 11 387
  （−23.4%）**。
**SSA 临时值家候选（下一阶段核心）的复核结论**：
- 朴素加入重建器落地的合成临时值（含 `__dcc_sc*`）：`sqlite3.o` 静态 **+1 131**、
  `.text` +1 216 B，已回退。
- 随后按「联合成本」收紧：临时值只**复用用户局部已经占用的号槽**（两两不干涉才复用，
  不新增 `RegBank::claim`、不占空闲号槽、池满不换 spill 家），结果静态仍 **+149 条**、
  `main` Ir **+42 M**（`.text` 仅 −640 B），同样回退。
- 再按成本模型排除 **Call/Invoke 实参 + 跨 call 基名**（临时值住寄存器参与调用实参
  暂存会把整组实参逼到栈上，实测 `errlogFunc` 一例就多 9 条）：静态基本持平
  **+10 条**、`.text` **−912 B**，但 `main` Ir 仍 **+23 M**（36.200→36.224 B），
  第三次回退。三次实验说明：在当前「变量读写都经求值寄存器」的发射模型下，
  仅改候选准入/成本门前置筛选无法让临时值级分配转正。
- 原因：当前后端每个变量读写都要经求值寄存器搬运，寄存器家主要省的是内存延迟而不是
  指令数/字节；临时值的活跃区间短、又与代码生成暂存池竞争，只有把 **spill 成本、
  版本分裂、活性重叠**放进同一个代价模型（或做到发射期直接读写家）才有正收益。
  因此本阶段把可证收益的 RMW/指令选择切片收完，SSA 值级全局分配保留为下一阶段，
  不再用「候选列表加名字」冒充全局分配。
**门禁**：`make test` 6252 passed / 0 failed（6 既有 ignore）；`make opt-eq`
0 OPT-DIFF；反汇编快照与 g10 基线哈希同步更新。

### 2.25 L3 第四片：发射侧家/帧槽直接读改写（复合赋值 RMW）与 spill 目标（2026-12-15）
**落地**：把 `dispatch.rs::try_frame_rmw` 从「结果死值 + 立即数 + 仅 Stack 目标」扩成
发射侧直接读写家/槽的统一窄形：
- 目标覆盖 `Stack` / `Spill` / GP 寄存器家；结果无论死值还是活值（活值按声明宽度从
  目标读回 `dst`，`dst` 恰是寄存器家时零搬运）。
- 右操作数覆盖整型立即数，或同宽简单整型局部（`Reg` 家 / `Stack` / `Spill`）；
  pointer 仍排除（`+=` 缩放不在本层），volatile/atomic/global/upvar/VLA/trapv/
  bool/非 4·8 宽度/old-int 关闭档全部拒收。
- 组合发射：`mem op= imm`、`reg op= imm/reg`、`reg op= mem`（复用 `binop_mem`）、
  `mem op= reg`（新增反向编码 `binop_reg_to_mem`: `op r/m, r`）、`mem op= mem`
  （先把右值载入 `dst` 再 `op r/m, r`）。
- 过程中抓到并修掉一个发射缺陷：`AluRm` 的 `Mem ← Reg` 形态编码器不支持，最初返回
  `None` 导致 `p->x += ...` 静默漏指令（SQLite main 首条 INSERT 死循环 OOM）；
  改走 `binop_reg_to_mem` 后验证哈希与运行恢复。`c_asm` 的 clobber 家断言同步接受
  `addq $1, %rbx` 这种直接写家形态（仍要求序言保存 %rbx 且确实写 %rbx）。
**读数（相对 §2.24，SQLite 3.54.1 `-O2` 同旗标）**：
- `sqlite3.o` 静态指令 **370 354 → 369 895（−459，−0.12%）**；`.text`
  **1 723 675 → 1 721 923 B（−1 752 B，−0.10%）**；`sqlite3VdbeExec` 静态指令
  **11 387 → 11 381（−6）**。
- callgrind `--testset main` 动态 Ir **36.200 B → 36.183 B（−17 M，−0.05%）**；
  验证哈希仍为 `65386787 199446be…`。
- `-O2` 编译约 **9.02 s**（gcc 18.28 s）；墙钟同批噪声较大，不单独声称墙钟收益，
  以静态与 Ir 为准。
- 累计相对本轮起始 HEAD 默认路径：`.text` **1 793 445 → 1 721 923 B（−4.0%）**、
  `main` Ir **40.020 → 36.183 B（−9.59%）**、VdbeExec 静态 **14 866 → 11 381
  （−23.4%）**。
**门禁**：`make test` **6252 passed / 0 failed**（6 既有 ignore）；`make opt-eq`
**0 OPT-DIFF**；反汇编快照/g10 基线哈希同步更新。

### 2.26 状态机/大 switch：稠密 switch 进 SSA + 循环内局部汇聚（2026-12-16）

**根因**：`lower_switch_stmt` 把所有无 fallthrough 的 switch 都摊成 if-else 链，
稠密状态机（128 臂）因此退化成 O(臂数) 比较链；即使保留 `Stmt::Switch`，结构化
重建的 `rebuild_cycle` 也把 `SwitchTable` 头当普通块顺序展开，且分支重建在循环体内
不找汇聚点，每条臂都把循环尾巴各复制一份。跳表改写则只给「非结构化」函数开，
重建后的 `Stmt::Switch` 落不到跳表；`continue` 绑定外层的 switch 也会被拒收，
`break` 只能靠 `do{}while(0)` 兜住，反过来误绑 `continue`。

**落地**：

- `ssa/structure.rs`：`switch_ssa_dense_kept` 判据（密度/类型/无 prelude/无区间/
  无重复/无 fallthrough/无绑定 continue）把可忠实表达的稠密 switch 留在 AST 进
  `SwitchTable`；`structured_reject` 放行这类 switch。跳表改写不再拒收含
  `continue` 的 switch，switch 绑定的 `break` 改为 `goto end`（不套伪循环），且
  简单局部 selector/min==0 时不再物化 `__swv`/`__swi` 两个栈槽临时量。
- `ssa/rebuild.rs`：`rebuild_cycle` / `rebuild_bb` 支持循环头为 `SwitchTable`
  （真正发射分派、按 `ipdom` 取公共续体只发一次、循环出口用专属标签，避免
  `break` 误绑 switch）；`Terminator::Branch` 在循环体内也做 loop-local merge，
  两条臂停在循环体内汇聚点后共享一份循环尾巴。
- `opt.rs`：新增 `lower_switch_tables` 模块 pass，统一处理 SSA 重建/严格构建退避/
  被其它门跳过路径留下的稠密 `Stmt::Switch`（PIC 仍保持比较链）；`fold_expr`
  补上 `Cast` 递归，并做无符号 `x / 2^N`→`shr`、`x % 2^N`→`and` 的 AST 强度削减
  （SSA `strength_reduction` 同步补 `Mod`），严格构建退避的 analysis-only 函数
  也能吃到。

**读数（同机）**：128 臂状态机循环夹具（dense switch + if/else/三元）`-O2`：
`dcc` 从约 0.52 s 降到 0.26–0.29 s（gcc 约 0.19 s），跳表分派从 8 条（含两对
栈槽写读）降到 6 条；`cmpsf-1` 反汇编快照减少 **1578 行**重复循环尾巴；
SQLite 3.54.1 `-O2` 对象 2,419,584 B（较基线 2,524,992 B **−4.2%**），
`--verify` 哈希仍为 `65386787 199446be…`。
**门禁**：`cargo test --release` 全绿（4204 lib + 1929 integration 等）；
`opt_equivalence.sh` **0 OPT-DIFF**；`check.sh` 全过；
`reproducible_output.sh` 14610 组合全部可复现。

### 2.27 P2/P3/P4 收口：非结构化基名活性复用、生产搬运合并与页数 off-by-one（2026-12-16）

**P4（正确性债务：SQLite 剩余 6 条 off-by-one）已定位并修复**（提交 `0479ec79`）。
根因在 `Expr::Binop` 的 `rhs_in_rcx` 帧槽路径：条件直生时 `cmp` 只把条件码写进
`last_cmp`，随后归还借用的 `%rcx` 的 `pop` 不改 CPU flags，却经 `emit_bytes` 把
`last_cmp` 元数据清成 `None`。条件分支于是退回 `emit_truth_flags` 去 `test` 左操作数
本身，`i == k - 1 ? 0 : 2` 被编成按 `i == 0` 选支，SQLite `balance_nonroot` 因此
多拆一页。修法是 `pop` 前保存 `last_cmp`、`pop` 后原样放回并在条件直生时返回。
最小复现 `min.c`/`min2.c` 在 `-O0/-O1/-O2` 全部与 gcc 同值；回归夹具
`tests/fixtures/opt/conditional_rhs_rcx_flags.c` 放进 `tests/integration/opt.rs`。
SQLite `test/temptable2.test`（257/257）与 `test/walckptnoop.test`（12/12）用重编的
`testfixture` 与 gcc 参照逐项一致（此前两条各自报页数/帧数偏差）；`speedtest1 --verify`
哈希与 gcc 一致。

**P2（寄存器家数量）：非结构化 analysis-only 函数启用安全的基名活性复用。**
旧默认下 224 个非结构化函数有 6 134 个候选，只绑 891 个家（每函数最多独占 4 个
callee-saved 号，余下全落 `pool-full`）。现成的 `DCC_SHARED_SLOTS_ALL=1` 走 SSA
版本活性，但 analysis-only IR 可能省掉 phi / 未重命名使用点，而且同一基名可多次定义
甚至同一条指令既读又写（`x = x + 1`），版本级干涉会漏算旧/新值重叠。新实现
`ssa::liveness::compute_bases` 把每个 phi/指令/终结子的读写都映射到**基名**，按经典
非 SSA 活性做块级向上暴露 `gen`/`kill`、工作队列求 `live_out`、逆序按
`live_before = uses ∪ (live_out - def)` 建冲突位图；`plan_for` 默认在非结构化函数上
用这张表做号复用（`DCC_UNSTRUCT_SHARE=0` 回退），仍不产 `Spill` 家（池满继续退普通
栈局部），并跳过 `Dispatch`/`SwitchTable` 形状（switch 分析通道的隐式 fallthrough
语义不足以支撑复用；P0 已补齐该通道的 CFG/prelude 后放行，见 §2.28）。SQLite 实测基名下非结构化候选 6 134 不变，绑定家数
**891 → 2 675**（`pool-full` 拒绑 5 243 → 3 459）。同轮被 `check_opt_equivalence` 逼出的配套正确性修复：若干
浮点谓词（SSE/x87/float128 的 `iseqsig`/`isinf`/`isnan` 展开）把 `%rbx/%bl` 当 PF
暂存，非结构化函数多绑家后命中「静默盖掉 `%rbx` 家」；统一改成 `%ah` 暂存
（`setnp %ah; and %ah, %al`），不再踩 callee-saved 家。

**P3（生产搬运合并）：`mov %src,%dst; add $imm,%dst` ⇒ `lea imm(%src),%dst`。**
地址计算常把家/基址先搬进求值号再立刻加成员偏移。`instructions.rs` 新增
`fold_mov_add_to_lea` 在 `add` 发射点回撤前一条 64 位搬运并合成单条 `lea`；紧随自反
装载时由 `fold_lea_self_load` 再把 `lea` 折进装载位移（类型化 `MovRm`/`MovExt` 与
手写字节 `mov/movsx/movzx` 都覆盖，字节侧按新基址重算 REX.B、SIB 与 disp8/disp32），
因此原有 addr-fold + copy-fold 的三条合一结果不丢，非自反装载则额外少一条搬运。
回撤同步弹出 `insn_records` 与 L1 预演 trace，保持 `-S`/L1 同源；`DCC_MOV_ADD_LEA=0`
与改前产物逐字节相同（sha256 `ec24ccee…`）。两处 `disasm_snapshots_x86_64`
（`struct_passing`、`pr28982b`）与 G10 基线 `builtin_lowlevel` 的 `.text` 哈希按新
形状重录，逐行只有 `lea + mov (%rax),%rax` ⇒ `mov -off(%r13),%rax`（少一条指令）。

SQLite 3.54.1 `sqlite3.c -O2`（`-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS
-DSQLITE_THREADSAFE=1`，同 `speedtest1` 驱动）：

| 配置 | `sqlite3.o` | 静态指令 | 相对基线的变化 |
|---|---:|---:|---|
| P4 基线（P0/P1 + P4） | 2,419,584 B | 353,497 | — |
| + P2（基名活性复用） | 2,401,304 B | 352,663 | −18,280 B / −834 |
| + P3（`mov+add→lea`） | 2,413,824 B | 352,275 | −5,760 B / −1,222 |
| **P2 + P3 合并** | **2,394,776 B** | **351,269** | **−24,808 B（−1.03%）/ −2,228（−0.63%）** |
| gcc 13.3.0 参照 | 1,499,064 B | 227,335 | — |

`speedtest1 --verify --testset main --memdb :memory:` 哈希
`23674002 573a4409d3d2efb9a2072aff97c6cefa6111b1b90cc7a0ef` 与 gcc 相同；
`main,cte,orm,fp` 三轮交错中位 7.258 → 7.224 s（−0.47%），`main` 五轮 2.540 → 2.530 s
（–0.39%，在噪声内但方向一致）。门禁：`cargo test --release` 全绿（含重录快照）、
`opt_equivalence.sh` 0 OPT-DIFF、`check.sh` 全过。

### 2.28 P0 收口：switch/dispatch 分析通道补齐精确 CFG 与 prelude，解锁主解释器基名活性复用（2026-12-16）

**问题**：P2 的基名活性复用对 `Dispatch`/`SwitchTable` 形状留了独占家闸门，理由是
「switch 分析通道的 IR 近似」。SQLite 的 `sqlite3VdbeExec`（最大热点）正是 disp+switch：
290 个候选只绑 4 个家（`pool-full` 拒 286），帧 912 B。基名活性需要的不是 SSA 闭合，
而是「def/use 完整 + CFG 边完整」，逐条检查后发现只有两处近似，且都能精确补上：

1. **`Stmt::Switch` 的 `prelude` 被分析 IR 丢掉**：`lower_stmt` 的 switch 臂原本只
   `lower_switch(expr, cases, span)`。`prelude` 按 C 语义在分派链**之外**（分派直接跳到
   命中 case，只有 `goto` 命中 prelude 里的标签才执行），但 codegen 确实发射它
   （`emit/stmt.rs` 在分派链后、第一个 case 前）。IR 里完全看不见它的读写，`goto` 进
   prelude 的路径活性对不上；直接把 prelude 降进 dispatch 块又会把其中的声明当成
   dispatch 前的定义，提前 kill 同名外层变量的活性。修法：单独建 `sw.prelude` 块，
   块尾（仍 `Unreachable` 时）贯穿到源码顺序第一支，只有标签边能进入它。
2. **非空 case 落空边被接到 `sw.exit`**：`lower_switch` 旧逻辑对非空体落空一律
   `Jump(sw.exit)`。严格通道看不到这种形态（`lower_switches_in_func` /
   `switch_ssa_dense_kept` 都拒收），但 analysis-only 通道会为它算基名活性：落空边
   丢后上一支定版不在下一支 `live-in` 上，号会被别的局部复用。修法：落空边一律接
   源码顺序的下一支（最后一支接 `sw.exit`）；空体贯入语义不变，最后非空支多出的
   空标签链在语义上等价。analysis-only 不重建（名字只用基名），不会出现未定义版本。

**放行**：`plan_for` 的 `switch_ir` 闸门默认放行（`DCC_UNSTRUCT_SHARE_SWITCH=0`
回退独占家通道）。`SwitchTable` 只由稠密、无贯穿、无 prelude 的 `switch` 建成
（`switch_ssa_dense_kept` 前置判据），`Dispatch` 后继是全部 label BB（保守超集），
空体标签本来就有显式块边。回归夹具 `tests/fixtures/opt/switch_fallthrough_homes.c`
（4 分段、12 候选挤 4 个 callee-saved 号，实测 `bound=8, reuse_ok=4`）进
`tests/integration/opt.rs`，四档输出 `619902912 sink=33` 与 gcc 一致。

**SQLite 实测**：`sqlite3VdbeExec` 绑定家数 **4 → 85**（`reuse_ok=81`，
`pool-full` 拒 286 → 205），帧 **912 → 864 B**；全 TU 非结构化绑定家数
**2 675 → 3 060**（`pool-full` 拒 3 459 → 3 074）。`sqlite3.c -O2` 对象
2,394,776 → **2,387,864 B**（−6,912 B，相对 P4 基线累计 −31,720 B / −1.31%），
静态指令 351,269 → **350,802**（−467，累计 −2,695 / −0.76%）。`speedtest1 --verify`
哈希不变（`23674002 573a4409…`，与 gcc 相同）。门禁：`cargo test --release` 全绿、
`opt_equivalence.sh` 619 个夹具 **0 OPT-DIFF**、`check.sh` 全过、
重编 `testfixture` 的 `temptable2`（257/257）与 `walckptnoop`（12/12）保持 0 errors。

### 2.29 P3 链式收口：成员偏移多段合并与已有位移自反装载（2026-12-16）

**问题**：成员访问（`db->lookaside.pInit` 这种嵌套点号链）在发射层留下
`mov %base,%tmp; add $A,%tmp; add $B,%tmp; mov (%tmp),%tmp` 的形状，P3 只合并了
第一段：

1. `fold_addr_add_into_load` / `fold_typed_self_load` 对自反装载要求 `disp == 0`；
   `add $416; mov 32(%rdi),%rdi` 直接拒折。
2. 发射入口串行调用各折叠规则，但只在 `fold_holder.is_none()` 时试下一条。
   `add $B` 被折进装载后 `peep_last` 已退回更早的 `add $A`/`lea`，链却没继续，
   于是 `lea A(%base),%tmp; add $B,%tmp; mov (%tmp),%tmp` 停在“一条 lea + 一条
   带位移装载”，没有并成 `mov A+B(%base),%tmp`。

**修法**：`fold_typed_self_load` 与 raw 装载路径都接受已有位移，与 `add` 的立即数
按 i32 `checked_add` 合并（溢出放弃）；`fold_lea_self_load` 同样合并两段位移；发射
入口把四类折叠放进循环，每轮吃当前形态、回撤前置指令并把 `peep_last` 退到更早，
直到无可折。`DCC_ADDR_FOLD=0` / `DCC_MOV_ADD_LEA=0` 仍是各自回退臂。回归夹具
`tests/fixtures/opt/member_offset_chain_fold.c` 覆盖两段 `add`、`mov+add→lea` 后
折装载与直接单段 `add`，`-O0..-O3` 输出 `825502172 sink=9264` 与 gcc 一致，已加入
`tests/integration/opt.rs`。反汇编快照 `struct_passing`（`sum_pair` 的第二个字段
直接 `mov -0x10(%r13),%r8`）与 G10 `stmt_expr.c` 文本哈希随之更新，差异已逐条核对为
`lea+自反装载` 合并。

**SQLite 实测**：`sqlite3.c -O2` 对象自 P0 的 2,387,864 B 降到 **2,375,064 B**
（−12,800 B；相对 P4 基线 2,419,584 B 累计 **−44,520 B / −1.84%**），静态指令
350,802 → **348,269**（−2,533；相对 P4 基线 353,497 累计 **−5,228 / −1.48%**）。
`speedtest1 --verify` 哈希不变且与 gcc 相同。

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

# 动态指令（Ir）。**两种 testset 必须分开记**：Ir 只能和同一 testset 的 Ir 比；
# 拿 `--testset main` 的 Ir 去和 `main,cte,orm,fp` 的墙钟算 IPC / 单位指令成本，
# 得到的是两套负载的混合量，没有意义（§0 的 2.42× 就是这么来的）。
for ts in main main,cte,orm,fp; do
  valgrind --tool=callgrind --callgrind-out-file=/tmp/cg-${ts//,/_}.out \
      ./speedtest1 --testset "$ts" --memdb :memory: 2>&1 | grep 'refs:'
done
callgrind_annotate --auto=no --threshold=99 /tmp/cg-main.out | head -20

# 按函数的动态差（Top-N）：不用 annotate 的文本手动 diff，脚本自己配对
scripts/perf/cg_func_diff.sh /tmp/cg-gcc.out /tmp/cg-dcc.out 30
# gcc 的特化符号（.isra/.constprop/.part/.cold）另外给一份并到基名的视图
scripts/perf/cg_func_diff.sh /tmp/cg-gcc.out /tmp/cg-dcc.out 30 --group

# 动态指令**分类**（需要指令地址：--dump-instr=yes）
valgrind --tool=callgrind --dump-instr=yes --callgrind-out-file=/tmp/cg-i-gcc.out \
    ./bin/gcc --testset main --memdb :memory:
valgrind --tool=callgrind --dump-instr=yes --callgrind-out-file=/tmp/cg-i-dcc.out \
    ./bin/cur  --testset main --memdb :memory:
scripts/perf/ir_category.sh --pair /tmp/cg-i-gcc.out=./bin/gcc /tmp/cg-i-dcc.out=./bin/cur
# 只看一个函数（例：opcode dispatch 所在的 VdbeExec）
scripts/perf/ir_category.sh --pair /tmp/cg-i-gcc.out=./bin/gcc /tmp/cg-i-dcc.out=./bin/cur \
    --func sqlite3VdbeExec

# 局部槽冗余：静态形态 + 动态覆盖（不改产物；只读反汇编和上面的 --dump-instr 剖面）
scripts/probes/dead_value_scan.sh slots ./bin/gcc --cg /tmp/cg-i-gcc.out --top 10
scripts/probes/dead_value_scan.sh slots ./bin/cur --cg /tmp/cg-i-dcc.out --top 10
# 只要一个函数（例：VdbeExec）
scripts/probes/dead_value_scan.sh slots ./bin/cur --cg /tmp/cg-i-dcc.out --func sqlite3VdbeExec
# 编译器内的独立校验（影子表：静态候选 + 屏障分布）
DCC_SLOT_SHADOW=1 target/release/dcc -O2 -c sqlite3.c -o /tmp/s.o 2>&1 | grep slotshadow

# 机器层活性：调用后恢复装载 / push-pop 配对 / 从未被装载的帧槽
scripts/probes/dead_value_scan.sh deadslot ./bin/cur --cg /tmp/cg-i-dcc.out --top 10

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

# 交错运行时 A/B：用统一脚本，别在文档里手写循环。
# 历史版本这里写着 `awk '/^real/'`，但那条 TIMEFORMAT 的三列输出**没有 real 前缀**
# （`time` 内建在自定义 TIMEFORMAT 下只打印格式串里的字段），所以那个片段永远是空的；
# 实际读数来自 /tmp/sqlbench/interleave.sh，它用 `read -r real user sys` 接三列。
d=bench-results/gap-p0
scripts/perf/bench_gap_baseline.sh build "$d" gcc=gcc old=/tmp/dcc-c9fb/target/release/dcc \
                                    cur=target/release/dcc
PIN=3 scripts/perf/bench_gap_baseline.sh run    "$d" 25 main,cte,orm,fp
scripts/perf/bench_gap_baseline.sh report "$d" gcc

# memcpy 内联阈值的 A/B（同一个 dcc 二进制，只换环境变量；四步都要做全）
S=/root/sqlite-src-3540100
DEFS="-DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS"
for m in 0 16 32 64 128; do
  o=/tmp/sqlbench/obj/mc$m; mkdir -p "$o"
  DCC_INLINE_MEMCPY_MAX=$m target/release/dcc -O2 $DEFS -I"$S" -c "$S/sqlite3.c" -o "$o/sqlite3.o"
  target/release/dcc -O2 $DEFS -I"$S" -c "$S/test/speedtest1.c" -o "$o/speedtest1.o"
  gcc -no-pie -o /tmp/sqlbench/bin/mc$m "$o/sqlite3.o" "$o/speedtest1.o" -lm -lpthread -ldl
done
PIN=3 /tmp/sqlbench/interleave.sh 15 /tmp/sqlbench/bin/mc{0,16,32,64,128}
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
`check.sh` 173 扫描全过；`opt_equivalence.sh` **0 OPT-DIFF**；
`asm_text_parity.sh` 无 PARITY-FAIL；`rex_hygiene.sh` 零违规；
SQLite `--verify` 的**运行结果哈希**与 gcc 一致
（`65386787 199446be4f62d73f91240c50190f13d92702ca1a3a208e39`；
这是 speedtest1 跑完算出的结果哈希，**不是**目标文件或链接产物逐字节相同 ——
后两者按定义不可能相同，这里的「逐字节」只适用于 §2.3 里那种同一份源码
换一个 flag 前后的自比）。

**INT32 回退臂未被破坏**（`sqlite3.o -O2`，帧内存 ALU 折叠命中点计数
`addl/subl/orl/andl/xorl $imm, -off(%r13)`）：

| 环境 | 折叠命中点 | 判据 |
|---|---:|---|
| 默认 | 439 | 折叠开着 |
| `DCC_INT32_RMW=0` | 74 | 折叠关掉（74 是别的发射点，与折叠无关） |
| `DCC_INT32=0` | 74 | 同上：RMW 折叠随整条值模型一起失效 |

`DCC_INT32=0` 与 `DCC_INT32=0 DCC_INT32_RMW=0` 的产物**逐字节一致**
（实测），即「RMW 折叠在值模型回退时自动失效」这条契约仍然成立。

§2.9 加进来的 64 位折叠同样挂在这条契约下（`frame_rmw64()` 先看 `int32_model()`）：
`DCC_INT32=0` 时 `[rmw]` 追踪命中 **0**（与 `DCC_INT32=0 DCC_RMW64=0` 相同），
所以上面的逐字节回退不变。只想关 64 位那一档用 `DCC_RMW64=0`。

## 5. 第二轮落地的代码改动（§2.5）

| 文件 | 改动 | 性质 |
|---|---|---|
| `src/ssa/build.rs` | `build_ssa_once` 在 **analysis-only** 通道接受「第一处拒收原因就是 switch」的函数；这类函数跳过 loop/label phi 插入（唯一用途是逐点活性，本通道的家按基名独占）。`DCC_SSA_SWITCH_ANALYSIS=0` / `DCC_ANALYSIS_PHIS=1` 关闭/回退 | **性能**（VdbeExec 寄存器家；编译时间 +13% 而非 +100%） |
| `src/codegen/x86_64/instructions.rs` | 新增 `fold_copy_base_into_load`：`mov rA,rB` + 自反装载 ⇒ 带位移装载；新增 `raw_load_rebase` 处理手写字节形态（含 SIB 补建）；`peep_prev` 两级回撤。`DCC_COPY_FOLD=0` 关闭 | **性能**（基址搬运） |
| `src/codegen/x86_64/codegen.rs` | 新增 `peep_prev` 字段与初始化（失效点与 `peep_last` 相同） | 基础设施 |
| `src/codegen/x86_64/emit/functions.rs`、`abi/call.rs` | 函数边界/用例重置同时清 `peep_prev` | 基础设施 |
| `tests/disasm_snapshots_x86_64/{bitfield_shl,bitfield_shr,direct_cond_branch}/expected.s` | 重录：逐条 diff 只有「删一条 `mov` + 装载基址从 `%rax` 换成 `%rbx`」 | 快照（已人工 review） |

## 6. 收口：最新基线、问题状态与路线（2026-12-14）

### 6.1 三方基线（同批，25 轮轮内配对）

| 配置 | `.text` | 中位墙钟 | 相对 gcc | 配对 CI95 |
|---|---:|---:|---:|---:|
| gcc 13.3.0 | 912 129 B | 4 093 ms | 1.0000 | — |
| dcc 前一轮 | 1 692 351 B | 8 112 ms | 1.9819 | [1.9663, 1.9956] |
| dcc 当前 | 1 684 991 B | 8 100 ms | **1.9787** | [1.9688, 1.9873] |

`cur/prev` = **0.9941** [0.9866, 1.0058]，14/25 更快；与独立 25 轮 A/B 的
0.9945/p=0.0146 一致。动态 Ir（`main`）38 797.3 M → **38 610.4 M（−0.48%）**。

一句话：**这一轮是「方向对、量小」**。1.98× 的差距没有被 ±0.5% 的块内改动推动；
批次间比值本身有 ±1.5% 漂移（历史批次 1.94 / 1.96 / 1.98），所以只有**同批配对**的
差值可信。

### 6.2 问题状态

| 根因 | 状态 | 依据 |
|---|---|---|
| A 地址逸出按名字并集 | 已修 | §2.1、§2.6 |
| B 成员访问「先算地址再访存」 | **部分**：单用地址临时量已折；值临时量仍落槽 | §2.14（−0.48%） |
| C 内联/克隆缺失 | 未动 | 内联预算放开⇒误编译；克隆缺收益模型（§1.3） |
| D 局部槽流量（占差距 44.6%） | **部分**：L1 已删 3 149 条整函数死槽（动态 −0.73%），剩余在热环/分配 | §2.8、§2.11、§2.14、§2.16 |
| E SSA 重建质量（`add $0x0`、movslq 串、jmp 链） | 未动 | 历史读数 |
| F Dispatch 族不可重建 ⇒ analysis-only | 未动 | §2.5 |

### 6.3 路线（按层推进，不再加块内判据）

**L0 收尾（低风险，1–2 天）**

1. `-S` 常量池标号：**已完成**（§2.10）。`resolve()` 不再在渲染模式搬空引用表，
   `output.rs` 按表印 `.LC<off>(%rip)` 并补标号，全局浮点写直接带符号名；
   语料抽样 80/80 可汇编。后续已补齐数据节、手写 Raw 兜底、内联汇编前缀、
   switch 跳表标号与 `Setcc` 4..7 REX：`sqlite3.c` 整 TU `-S` 重汇编链接后
   `--verify` 哈希与 `-c` 一致（§2.15）。
2. 死存储第二半的**判据**已落地：`scripts/probes/dead_value_scan.sh deadslot` 把
   「整函数内从未被装载的帧槽」变成可复算的机器层读数（当前 3 787 条 /
   342.6 M Ir）。剩下一半（值临时量只被求值寄存器消费）还没有独立判据，
   那是 L1 的输入。

**L1 换层（已完成，§2.16）**

- **预演 → 建表 → 重放**：在子 `Codegen` 上跑一遍真实发射，按帧槽字节区间找整函数
  死存储，再重放时只跳过死存储字节并保留槽事实/窥孔状态；同一套预演按前向 CFG 数据流
  做跨块槽前递。上界中能落地的整函数死槽吃掉 **3 149 条 / −282 M Ir（−0.73%）**，
  `.text` −0.89%；间接派发热环与结果寄存器仍活的 RMW 留给 L2。

**L2 分配与指令选择（第一刀已落地，§2.17）**

- 块内可判定的两片已收：死值 `++/--` 折成内存目标 ALU、`if (c) goto L` 直发条件
  跳转（并让跳表下标装载重新可前递）。sqlite `.text` −12.7 KB、静态 −2 475、
  Ir −524 M（−1.37%），VdbeExec 自身 −3.4%。这确认块内判据仍有约 1.4% 的余量，
  但也到此为止。
- 全局寄存器分配 + 目标感知的指令选择：吃 11.25 G 帧流量和 `%rax` 物化。两个 2×
  热核（`luaV_execute`/`sqlite3VdbeExec`）仍卡在 `analysis-only`，必须先给含
  goto/间接跳转的函数建可分配的 IR，块内窥孔到不了这里 ⇒ 归入下一层（L3）。

**不做**（已有实测否决）：扩寄存器池（活性化只省 12% 的新增流量）、
memset 内联、继续加窥孔规则、函数克隆。

### 6.4 验收口径（保持）

同一台机器、同批轮内配对、≥25 轮；动态 Ir 报总量 + 热点函数变化；
`.text` 与链接产物分别记；正确性以 `--verify` 哈希 + `make test` +
`make opt-eq` 为门。

## 7. 阶段进展看板（L0 / L1 / L2 / L3）

> 每次收尾更新本表；「状态」只认产物或门禁读数，不认计划。

### L0 收尾（文本与判据，不动产物字节）

| 项 | 状态 | 证据 / 提交 |
|---|---|---|
| `-S` 常量池标号（浮点 / x87 / 字符串） | **完成** | `sqlite3.s` 汇编错误 2→0；`a4f4a659` |
| 死存储判据固化为工具 | **完成** | `scripts/probes/dead_value_scan.sh deadslot`；3 787 条 / 342.6 M |
| `-S` 数据节（`.data`/`.bss`/`.tdata`/`.tbss` + 数据内重定位） | **对象级完成** | 与 `-c` 对象逐字节相同；小程序 `-S`→汇编→链接→运行与 `-c` 一致；`0ae55503` |
| `-S` 文本与字节同源（宽度 / 位移符号 / SIMD 助记符 / 符号名 / 手写 Raw / 前缀 / 跳表 / Setcc） | **完成** | `0ae55503`、`e17bc43f`、§2.15；`sqlite3.c -S` 重汇编 `--verify` 与 `-c` 一致 |
| `-S` 整 TU 重汇编可运行 | **完成** | `sqlite3.c -S`→GAS→链接→`--verify` 哈希与 `-c` 一致；§2.15 |
| 手写 Raw / 内联汇编前缀 / switch 跳表标号 | **完成** | 986 条 `/* raw */` 清零；`lock cmpxchg16b` 保留；跳表改用标号；§2.15 |
| `Setcc` 的 4..7 号字节寄存器 | **完成** | 4..15 统一发 REX；int128 的 `%ah` 路径改 raw_bytes；§2.15 |

### L1 换层（预演指令表 / 重放编码）

| 项 | 状态 | 说明 |
|---|---|---|
| 整函数帧槽字节表 + 死存储删除 | **完成** | 预演→建表→重放，保留槽事实/窥孔状态；`sqlite3.o` 删 3 149 条，deadslot 3 526→378；§2.16 |
| 跨块 store→load 前递 | **完成（直接 CFG）** | 前向 worklist + 前驱取交；间接派发热环跳过；sqlite 12 条重放站点；§2.16 |
| 前置条件 | **已满足** | `-S`/`-c` 等价基线闭环；`cargo test`、`opt-eq`、fixtures、parity、rex、bootstrap 全绿 |
| 回退开关 | **`DCC_L1=0`** | 单函数/整 TU 可二分；-O0/-O1/-g/消毒器默认不启用 |

### L2 分配与指令选择

| 项 | 状态 | 说明 |
|---|---|---|
| 死值 `++/--` 的帧/家 RMW 折叠 | **完成** | `try_frame_incdec`；约 1 000 站点，VdbeExec RMW 候选 42→3；§2.17.1 |
| `if (c) goto L` 直发条件跳转 + 下标前递 | **完成** | `if_goto_target_impl`；派发前缀 8→6 条；§2.17.2 |
| 整层读数 | **完成** | `.text` −12 744 B、静态 −2 475、Ir −524 M（−1.37%）；§2.17 |
| 回退开关 | **`DCC_INCDEC_RMW=0` / `DCC_IFGOTO=0`** | 同时关闭时 `sqlite3.o` 与 L1 逐字节相同 |
| 全局寄存器分配 / 目标感知指令选择 | **下一层（L3）** | 吃 11.25 G 帧流量；需先给非结构化派发函数建 IR |
| Dispatch 族可重建 IR | **下一层（L3）** | `luaV_execute` / `sqlite3VdbeExec` 两个 2× 热核卡在 analysis-only |

### L3 分配（第一刀落地，重建路径实测否决）

| 项 | 状态 | 说明 |
|---|---|---|
| 间接派发目标集识别（跳表 / 符号边） | **完成** | `Dispatch.targets` 收窄到 `&&label` 表项；运行期指针回退全标号；`DCC_DISPATCH_TARGETS=0` A/B。§2.18.1 |
| 严格通道 + `force_flat` 承接派发函数 | **实测否决（已回退）** | 四道闸门全开后 VdbeExec 进管线，但 `.text` +73.8%、静态指令 +47.7%、编译 6.1×；平坦重建的逐边 phi 拷贝撑爆派发环。§2.18.2 |
| 非结构化派发函数的可分配 IR | **功能完成，性能仍待修（opt-in）** | 严格通道 + 派发感知重建；默认已关（`DCC_DISPATCH_STRUCT=1` 显式开）；默认路径编译 38.09→8.66 s、`.text` −3.24%、Ir 37.630→37.042 B；严格 opt-in 立减 14 866→13 984 条但仍未过门；§2.19–§2.21 |
| 同名遮蔽类型冲突 / 剩余 fallthrough switch | **完成** | 严格克隆上词法域唯一化 + 标签化 switch 降级；§2.19 |
| 派发重建质量门（编译期 / 静态 / Ir） | **完成（门绿，超大函数保持分析通道）** | §2.21 三刀 + §2.22 IR 规模门（>1024 块跳过严格构建）：严格 opt-in VdbeExec **11 504 条 / 36.701 B / 编译 9.59 s**（门 11 571 / 37.630 B）；小派发夹具仍走严格重建并显式测试；§2.20–§2.22 |
| 全局寄存器分配 / 目标感知指令选择 | **本阶段四片完成（目标感知内存源 + RMW 系列 + 发射侧家/槽直接复合赋值）** | §2.22–§2.24 目标感知 ALU/cmp/指针比较 + 栈/家/内存 `++/--`；§2.25 发射侧 `Stack/Spill/GP 家` 复合赋值直接 RMW（imm/局部 Reg/Mem 右值、结果死活）；累计静态 375 445→369 895（−1.48%）、`.text` 1 735 251→1 721 923 B、`main` Ir 37.042→36.183 B（−2.32%）；SSA 临时值候选三版已实测否决，需真正 spill/版本/活性联合成本模型 |

### 下一批动作（按序）

1. ~~重建器一级：`Dispatch` 多路分支 + 逐边 phi + VdbeExec 可重建~~（§2.19 完成）。
2. ~~同名遮蔽类型冲突唯一化~~（§2.19 完成）。
3. ~~**先止损**：默认关 `DCC_DISPATCH_STRUCT`（`=1` opt-in），回归门固化~~（§2.21 完成）。
4. ~~**修派发重建（续）**：IR 规模门收口，严格 opt-in VdbeExec 过门~~（§2.22 完成）。
5. ~~**修严格构建**：去掉探针双重构建 + 预计算 phi/内联 O(N)~~（§2.21 完成）。
6. ~~**L3 本阶段三片**：目标感知 ALU/cmp 内存源 + 栈/家与内存 lvalue 结果活
   `++/--` 原地 ALU + 指针比较~~（§2.22–§2.24 完成）。
7. **下一阶段（SSA 值级全局分配）**：需要真正的代价模型——把 spill 槽成本、版本
   分裂、活性重叠与发射期「家直接读写」同账结算；临时值只复用已被占用的号槽仍实测
   −640 B / +149 条 / Ir +42 M 否决。先做模型与代表性热函数，不先撒候选。
