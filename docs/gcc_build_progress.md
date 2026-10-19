# GCC 15.3.0 Build Progress with dcc

## Status

> **2026-10-16 00:41 实测口径刷新（以下三组数字是当前唯一权威快照，均用当天二进制
> `target/release/dcc`（00:07 构建）跑出的）**：
>
> - **D198 已闭合**（下文 2026-10-15 的记录就此作废）：`/tmp/w2.cpp` 经
>   `scripts/repro_cpp_run.sh` 输出 `sev=1 v=3 sz=8`，与 g++ 真值逐字节一致。
>   首错排行里 `identifier '__dcc_template_generic_wide_int_wide_int_storage' is not a value`
>   已消失。
> - **当前单点墙 = 「函数按值返回模板特化」不要求完整类型**：
>   `generator` **8/34**，其中 **24/26 同一条首错**
>   `invalid use of incomplete type '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'`。
>   **两行复现 `/tmp/f2.cpp`**：
>   `template<int N> struct answer{…}; answer<1> g(){ return answer<1>(); }`
>   ⇒ `invalid use of incomplete type '__dcc_template_answer_n1'`；`/tmp/f5.cpp`
>   （类型实参版 `W<int> g(){…}`）同错。**即 D184 与这 24/26 是同一个缺陷**，
>   不是两条债（D184 的原症状 `undeclared identifier: __dcc_tplfn_*` 已被换掉，未闭合）。
>   疑似机理：D195 把「仅声明的返回类型」正确判成 `Need::Deferred`，但 [temp.inst]/2
>   只豁免**未定义**的函数——**定义**按值返回必须要求完整类型。
>   另有两条独立单点：`genhooks`（`if` 条件里的逗号表达式 OpaqueStmt）、
>   `generic-match-head`（`maybe_ne(poly_uint16, ushort)` 重载决议）。
> - **configure 的 C++14 门禁 `scripts/configure_cxx14_probe.sh`：12/18 PASS（原 8/18）**。
>   剩余 6 块：`11__test_rvalue_references`（**= 上面那条按值返回墙**，一处修复即消）、
>   `11__test_lambdas` / `14__test_lambda_init_capture` / `14__test_polymorphic_lambdas`
>   （D176-C lambda 家族）、`11__test_constexpr`（`constexpr` 后置限定 + 递归 constexpr
>   模板函数求值）、`11__test_variadic_templates`（`sum<>` 空实参特化）。
>   ⇒ **configure 门 = lambda 是主墙**，而 D176-C 同时挡住 `gcc/` 75 只、`gcc/cp` 8 只。
> - **链接与真值面 `scripts/dcc_link_gate.sh`：G1/G4/G5 PASS，G2/G3/G6 FAIL**
>   （G2=D175 函数链接强度：`static` 仍是外部 `T`；G3=D181 `__asm__("strchr")` 声明别名
>   被丢弃 ⇒ `U strchr_PKci`；**G6=D190 跨 TU 全局变量被发成本 TU 的 `d`/`b`，
>   引用侧外部引用数 0 ⇒ 读值恒 0 且链接器一声不响**）。
>   G6 是「编出来的 cc1plus 到底能不能跑」的决定性一条，比任何编译墙都阴险。
>
> 真实构建路径（`scripts/cc1plus_bootstrap.sh`，`DCC_NO_PARALLEL=1` 已内置以守住
> CPU 上限）仍停在 configure：`A compiler with support for C++14 language features is required`。

> 口径修正：下表凡标 `via-host-cc` 的项，都是 legacy 路径把降级出的 C 文本交给**宿主
> `cc`** 编出来的（`E0504`），不是 dcc 自己的产物，因此**不能作为后端能力证据**。
> 权威判据是 `scripts/gcc_tree_cpp_probe.sh` 的 native 通过数 + 与 g++ 逐行一致
> （见 `docs/cpp_native_gcc_convergence_plan.md` §0.1/§0.3-D1、§4）。

- libcpp: 🟡 native **15/16**（唯一剩余阻塞 `lex.cc`，**D178 已修**：`lex.cc:279` 的
  `static const char repl_chars[4][16] __attribute__((aligned(16))) = {…}` 现在能被正确收下；
  首错因此推进到下一墙 = GCC 向量类型 `typedef char v16qi __attribute__((__vector_size__(16)))`
  （`lex.cc:301-304`，债务 **D187**，其后是 SSE2/SSE4.2 快速扫描实现）。修完 D187 即 **16/16**。
  `pch.cc` 由 D174 站的 `goto`/标签控制流修复首次编过。权威口径 = `scripts/gcc_tree_cpp_probe.sh
  --component=libcpp` 的 `pass.txt` 行数，见 `docs/cpp_native_gcc_convergence_plan.md` §0.1/§0.3-D1）
- generator（2026-10-15 20:34 复测）：native **8/34** 不变，但挡住的**成因换了三墙**，
  每一墙都是 24/26 只 TU 的同一条首错：
  1. `base class 'storage' not found` → **D179 已修**（模板类型形参当基类：定义期按
     依赖名跳过、实例化时把实参代进 `BaseSpec::name`，见 `template.rs::substitute_base_specs`）；
  2. `base class 'wide_int_storage' is incomplete` → **D195 已修**（[temp.inst]/2：typedef
     目标 / 指针 / 引用 / 仅声明的返回类型**不要求完整类型**，不该强开实例化；
     真源 `gcc/wide-int.h:336` 只前向声明 `wide_int_storage`、`:343` 就是
     `typedef generic_wide_int <wide_int_storage> wide_int;`、定义要到 `:1125`）；
  3. `identifier '__dcc_template_generic_wide_int_wide_int_storage' is not a value` →
     这一条来自 **D196（部分修）**：类内 `static const` 初值引用另一个类的编译期常量
     折不出（`gcc/wide-int.h:835` 的 `wi::int_traits<generic_wide_int<storage>>::…`）。
     折叠机制 + 命名空间限定名的实例权威已落地，**真源剩余的是 D198** ——
     `wi::int_traits` 的偏特（`wide-int.h:1026`，声明晚于使用点、实参本身是模板特化）
     既没被实例化也没被选中；14 行复现 `/tmp/w2.cpp`：g++ `sev=1`，dcc 报该错；把偏特
     提前（`/tmp/w3.cpp`）则 dcc **静默取主模板的值** `sev=0`。⇒ **D198 是当前单点收益
     最高的修复**，它同时挡 gcc/cp 与 `gcc/` 主体（`tree.h → wide-int.h` 无条件吃到）。
  另有两条与 wide-int 无关的单点：`generic-match-head` = `no matching function for call to
  'maybe_ne(poly_uint16, ushort)'`（重载/模板决议），`genhooks` = `OpaqueStmt`（`if` 条件里的
  逗号表达式）。
- gcc/cp（2026-10-15 16:18 首测跑完，41 只 TU 全量）：**native 0/41**，首错排行只有三条：
  **37 只 `base class 'storage' not found`（D179）**、4 只 `include file not found: cody.hh`、
  1 只 `include file not found: list`。cody.hh 已查明是**探测参数缺口**
  （`gcc/Makefile.in:453 CODYINC = -I$(srcdir)/../libcody` 没进 `gcc_tree_cpp_probe.sh`，
  本站已补，下次排行里它会消失）；`list` 是真缺口（D180：全树只有 4 只 TU 自己
  真值对照已补齐：`--compiler=g++` 跑同一套 flags **40/41 过**，唯一失败 `module.cc` 是
  per-TU CFLAGS（`-DTARGET_MACHINE`/`-DHOST_MACHINE`，`gcc/Makefile.in:2566-2610`）没建模，
  不是 dcc 缺陷（已在 `gcc_tree_cpp_probe.sh` 记为已知参数缺口）。⇒ **gcc/cp 层 dcc 的
  40 只可编 TU 全部是 dcc 自己的缺口**，其中 37 只同因 D179。
  `#define INCLUDE_LIST` 要 `std::list`，面可枚举）。`gcc/` 主体 526 只经
  `tree.h → wide-int.h` 同样吃到 D179，**它仍是单点收益最大的修复**。
- gcc/cp + gcc/ 复测（2026-10-15 21:16，D179/D195/D196/D199 全部落地之后）：**gcc/cp native
  0/24**，其中 **23 只首错是同一条** `identifier '__dcc_template_generic_wide_int_wide_int_storage'
  is not a value`；此前记录的 `include file not found: cody.hh`（参数缺口）与
  `include file not found: list`（D180）**都已从排行里消失**。`gcc/` 主体抽样 15 只
  **15/15 同错**（JOBS=1 跑全量 526 只要 ≈11 小时，为重复证据烧 CPU 不值得，已中止）。
  ⇒ **今天之后整个 C++ 面（generator 24 + gcc/cp 23 + gcc/ 抽样 15）实际只剩一条墙**：
  wide-int 的 `wi::int_traits` 依赖链 = **D196 残留 + D198（偏特化匹配/实例化）**。
  这条一闭，cc1plus 的编译面才第一次真正打开。
- 边界与 `sizeof` 真值面（2026-10-15 22:25，**D197 落地 + D200**）：D197 把「显式数组边界折不出」
  从静默排小翻成硬诊断之后，两类**真实**写法立刻挡门：glibc 的
  `1024 / (8 * (int) sizeof (__fd_mask))`（`struct_fd_set.h`，经 `system.h` 进入**每一个** GCC TU）
  与 `ARRAY_SIZE (defs)`（`gcc/gengenrtl.cc:40`，元素是类）。D200 的修法是给常量折叠接上
  **既有**真源而不是新表：别名穿透走 `resolve_type_symbol_by_name`，数字走
  `IrLowerer::size_of_cxx_type`/`offset_of_class_member`，类尺寸走 native 同一个
  `build_class_abis` 的按需快照（符号表长度为版本键），形状闸门拒绝未定边界数组与正在定义的
  包围类。附带按 GNU 扩展接受零长度数组（`struct file_handle` = 8 = g++；负边界仍硬错）。
  **实测收益**：`gengenrtl.cc` 重新编过且折出的 204/4896/24 与 g++ 诊断里的 `char [204]`/
  `char [4896]` 逐字节吻合；`genversion.cc` ⇒ **链接门 G5 由 SKIP 回到 PASS**；layout 门回到
  **108/108**。generator 层排行首次出现「非 wide-int」的独立小墙（`genhooks` 逗号表达式
  OpaqueStmt、`generic-match-head` 的 `maybe_ne(poly_uint16, ushort)` 重载），但 **24/26 那条
  wide-int 墙 (D198) 未动**。
- 真实构建路径（`scripts/cc1plus_bootstrap.sh`）复测：configure 在 C++14 门禁**之前**的检查
  全过，唯一致命项是 `config/ax_cxx_compile_stdcxx.m4` 探针 ⇒ **D176 一闭合 configure 就过**。
  新增可复跑仪器 `scripts/configure_cxx14_probe.sh`（g++ 真值 18/18 证明抽取忠实；
  dcc 8/18 过，归并成 6 条根因 A–F，详见 `docs/gcc_build_guide.md`）。
- 第二只生成器程序 `gengenrtl`：**已由 dcc 编出 .o**（69616 B，来源指纹干净），卡在链接：
  `fancy_abort`（要多只 dcc `.o` 相链 ⇒ D175）与 `strchr_PKci`（glibc 写在 C 头里的
  `__asm ("strchr")` 声明别名被 dcc 丢弃 ⇒ 新登记 **D181**，覆盖面是整个 libc 互操作）。
- 构建树事实（2026-10-15 实测）：`/root/gcc-15.3.0/build` 里 2391 个 `.o` **全部**是宿主 gcc 的产物
  （每只都带 `GCC:` `.comment` 或 `.note.gnu.property`，即 `scripts/libcpp_native_archive.sh` 的
  反作弊判据），dcc 产物 0 个。该树的价值是**真值 oracle**（`g++ --compiler=g++` 对照、
  `scripts/dcc_gcc_diff.sh` 单 TU 差分），不是 dcc 的构建进度；`make_r10.log`/`install_r10.log`
  零 `error:`，即 r10 是一次成功的宿主构建，不是 dcc 构建。
- **ABI 布局真值面（2026-10-15 19:12 首次全绿）**: 新仪器 `scripts/cpp_abi_layout_gcc_diff.sh`
  （**免链接**：把 `sizeof`/`offsetof` 发射成一张 `unsigned long LP[]` 常量表，直接从对象段里按
  符号偏移读出并与 g++ 逐条对拍）对 libcpp `cpplib.h`/`line-map.h`/`internal.h` 抽出的
  **18 个真实类型 / 108 条** 达到 **PASS 逐条一致**；位域探针头 10 个形状 / 22 条同样 PASS。
  这条面是**首次**存在的（此前只有人造夹具），它一建立就量出并修掉了三个静默错布局：
  **D192**（链接期常量初值折不出 `sizeof(类)`/`offsetof`）、**D193**（C++ 侧完全不建模位域，
  `cpp_buffer.sysp` g++=105 / 旧 dcc=108、`cpp_reader` sizeof g++=1712 / 旧 dcc=1736，
  修法是 C 前端与 Itanium 布局层**共用同一份** `src/bitfield_layout.rs` 算法）、
  **D194**（namespace 作用域「原型+定义」落两个符号 ⇒ 链接性合并无从发生）。
  全套 `cargo test` **3287 passed / 0 failed**，`cpp_abi_gcc_cross_check` 136 例 0 失败。
- gcc/build (generator programs): 3/4 compiled（**同为 via-host-cc，待按 native 口径复测**）
  - genhooks.o
  - gengenrtl.o
  - genchecksum.o (compiles, link errors remain)
  - sort.o (parser bug: function body leak)

## 判据覆盖面审计（2026-10-16 01:10 新增，**这条改变「编译成功」的定义**）

`scripts/gcc_tree_cpp_probe.sh` 的五个组件合计只覆盖 **628** 只 TU
(`gcc/*.cc` 526 + `gcc/cp` 41 + `gcc/c` 11 + `gen*.cc` 34 + `libcpp` 16)，
而**宿主真值树 `build/gcc/` 里实际进入 cc1/cc1plus 的 `.o` 是 729 只**
（top 575 含 14 只 `i386*.o`、analyzer 52、cp 41、c-family 23、c 11、text-art 10、
lto 7、rtl-ssa 6、sym-exec 3、common 1）。⇒ **有 123 只 TU 从来没被测过**，
全部在 `gcc/config/i386`、`gcc/analyzer`、`gcc/c-family`、`gcc/common`、`gcc/lto`、
`gcc/rtl-ssa`、`gcc/text-art`、`gcc/sym-exec`。
（`gcc/rust` 180 / `gcc/m2` 138 / `gcc/fortran` 47 / go / d / cobol / jit 不在
`--enable-languages=c,c++` 的构建集里，不必计入。）

对这 123 只里可取样到的 **30 只**做了实测（`.work_tmp/unmeasured/probe2.sh`+`probe3.sh`，
用冻结二进制 `/tmp/dcc_snap_r11`，**必须 `cd /root/dcc` 再跑**——替身 stdlib 头按
CWD 相对解析，我第一次在 `gcc/` 目录下跑，36/39 全报 `include file not found: memory`，
那是**取样器自己的错**，不是 dcc 缺陷，已重跑纠正）：

- **25/28 的真实失败是同一条** `invalid use of incomplete type
  '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'` —— 即上面那条按值返回墙。
  `gcc/config/i386/*.cc`（含 `i386-builtins.cc`/`i386-c.cc`/`driver-i386.cc` 这些
  GCC 向量扩展最密集的 TU）**全部**先死在这条上，还没走到向量类型那一面。
  ⇒ **本条修复的收益比账面上更大**：它同时挡住已测的 24 只 generator 与未测面的绝大多数。
- 顺带查出**替身头缺件**（新独立缺口，与模板无关）：`gcc/config/i386`+analyzer+c-family+common
  实际 `#include` 的 C++ 标准头是 `memory queue sstream vector`，而
  `src/cpp/stdlib/headers/` 里**没有 `queue`/`sstream`**；`analyzer/access-diagram.cc`
  另报 `include file not found: set`（该头存在，需查的是它的**自包含性**），
  加上此前 `gcc/cp` 的 `include file not found: list`（D180）。
  ⇒ 需补的替身头集合 = **`queue`、`sstream`、`list`** + 复核 `set` 的可包含性。
- `driver-mingw32.cc`/`sym-mingw32.cc`/`lto/common.cc` 已 OK（前者依赖 `windows.h` 的
  `host-mingw32.cc` 在 Linux 构建集外，排行时剔除）。

**判据口径结论**：`gcc_tree_cpp_probe.sh` 全绿 ≠ gcc 编译成功。下一轮该组件要么加
`--component=cc1plus-objects`（从 `build/gcc/**/*.o` 反推源文件，天然覆盖真值集），
要么把这四个目录并入现有组件。**先修仪器，再按仪器报的数收敛**，否则会对着一个
漏了 123 只 TU 的分母做优化。

### cc1plus 的真实链接闭包（2026-10-16 01:13，从宿主成功构建日志反推）

真源是 `build/make_r10.log:2742-2744` 那条把 `cc1plus` 链起来的命令，它给出的**依赖闭包
比探针覆盖面大得多**：

```
cp/*.o(41) + c-family/*.o(23) + i386-c.o + glibc-c.o + cc1plus-checksum.o
+ simple-diagnostic-path.o + lazy-diagnostic-path.o
+ libbackend.a            ← gcc/ 主体 + gcc/config/i386 的全部 .o
+ main.o + libcommon-target.a + libcommon.a
+ ../libcpp/libcpp.a      ← 16 只 (现 15/16)
+ ../libdecnumber/libdecnumber.a   (21 只 .c)
+ ../libcody/libcody.a             (8 只 .cc)  ★ 探针从未覆盖
+ ../libbacktrace/.libs/libbacktrace.a (31 只 .c)
+ ../libiberty/libiberty.a        (129 只 .c，已测 126/129)
+ -lmpc -lmpfr -lgmp -lz -lzstd   ← zlib 也在树内构建
```

**探针从未测过的必需组件，现已实测**：

- **libcody：0/8，八只 TU 的首错一模一样** ——
  `unsupported opaque declaration:  __attribute__ ((__may_alias__))`。
  取证链：`fatal.cc → internal.hh:5 → cody.hh:33 → <sys/socket.h>`，
  `dcc -E` 落盘 `/tmp/sk.i:2624` 看到 glibc 的真身是
  `struct __attribute__ ((__may_alias__)) sockaddr`（`:2634` 是 `sockaddr_storage`），
  即**属性写在 class-key 与名字之间**。三行复现 `/tmp/d202.cpp`（struct+union 两种写法）：
  g++ 打印 `1 2 7`，dcc 直接拒绝。三行都不包含 GCC 的任何东西，所以这是一条
  **纯前端语法缺口**，且 C 前端早已建模 `may_alias`（`src/parser.rs:1637-1638`），
  全局修法是让 C/C++ 共用同一套「声明属性位置」文法，而不是给 libcody 开后门。
  逐个包含测过：`<memory> <string> <vector> <cstddef> <errno.h> <sys/types.h>` 全 OK，
  只有 `<sys/socket.h>` 红 ⇒ 与替身头无关。
- 另有 4 只 cc1plus/c-family/analyzer TU 需要探针未建模的**目录级 `-I`**
  （`libdecnumber`、`libbacktrace`），集成 `--component=cc1plus-objects` 时要按
  `make_r10.log` 的原样补进 flags，否则又会把「参数缺口」误记成「dcc 缺陷」。

⇒ **目标口径就此收紧为可数的五段**：① gcc 主体 729 只 TU 编过；② libcpp 16 只编过；
③ libcody 8 只编过；④ libiberty/libdecnumber/libbacktrace/zlib 这些 C 件编过并链得上；
⑤ `build/` 下 44 只生成器程序必须**编过+链上+跑对**（它们生成 `*.x86_64`/`insn-*.c`，
跑错就没有 cc1plus）——第 ⑤ 段才是 D175/D181/D190 那条链接面的真正判据。

### 类/枚举定义上的 GNU 属性：九位矩阵实测（2026-10-16 01:17，二进制 01:08）

不是 libcody 的边角，是**一整族 GNU 扩展没建模**。dcc 的 C++ 前端只认
「属性写在 class-key **之前**」这一种位置，其余全部降级成 `CppDecl::Opaque`，
由 sema 硬报 `unsupported opaque declaration`（复现文件 `/tmp/ap/{1..9}.cpp`）：

| 写法 | 结果 |
|---|---|
| `__attribute__((packed)) struct D {..};` | **OK**（唯一被接受的形态） |
| `struct __attribute__((packed)) A {..};` | ✗ glibc `sockaddr`/`sockaddr_storage` 就是这么写的 |
| `struct C __attribute__((packed)) {..};` | ✗ |
| `struct B {..} __attribute__((packed));` | ✗ |
| `struct {..} __attribute__((packed)) v;` | ✗ |
| `typedef struct {..} __attribute__((packed)) T;` | ✗ **glibc 里最常见的那一种** |
| `struct S {..} __attribute__((packed)) var;` | ✗ |
| `typedef struct __attribute__((may_alias)) E {..} Ea;` | ✗ |
| `enum __attribute__((__flag_enum__)) E {A=1,B=2};` | ✗ |

**暴露面计量**：`/usr/include` 里 **121** 只头文件用了 `} __attribute__`
（即 pos6/7/8 那一族），4 只用了 class-key 位；GCC 树内 3 + 10 只。
**libcody 0/8 只 TU 全部栽在 pos1**（`cody.hh:33 → <sys/socket.h>`，
`dcc -E` 落盘 `/tmp/sk.i:2624`），而 `libcody.a` 是 cc1plus 的链接输入。

记账要点：D178 修的是**声明符后缀**属性（`static const char x[4][16] __attribute__((aligned(16)))`），
**从未覆盖类/枚举定义**这一支。C 前端早已建模 `may_alias`/`packed`
（`src/parser.rs:1637-1638`），所以全局修法是让 C++ 前端共用同一套属性文法并把它接到
布局层（`packed` 影响对齐与尺寸，正是 `src/bitfield_layout.rs`/`build_class_abis` 的输入），
不是给 libcody 开特例。**预计它是任务 #1（按值返回墙）闭合之后的新头号墙**——
现在先死在模板那一条上的 TU，往前一步就会撞上这条。

### 专家站交接事实（2026-10-16 01:26，务必按此口径读上面的墙排行）

**第一件**: 前一个专家站被 subagent 轮次上限 (150) 截断在编辑中途，把树**编译不过**
留给了我 —— `src/cpp/native.rs:2446` 有一句落单的 `},`（它要加的臂的开头行从未写出）。
我删掉那句之后 `cargo build --release -j3` 干净通过 (58 s)。**教训：给专家站派活必须
要求它「退出前 cargo check 必须过」**，否则交接成本比它省下的时间贵。

**第二件（重要，别被我早先的乐观判断带偏）**: 它只修掉了这条墙的**玩具形态**。
下面 5 个复现在 01:22 的二进制上**全部编过**（我逐个亲测）：
`/tmp/f2.cpp`（`answer<1> g(){…}`）、`/tmp/f5.cpp`（`W<int> g(){…}`）、
`/tmp/d201.cpp`（默认非类型实参）、`/tmp/m2.cpp`（**真 `wide-int.h` 形状**：别名 +
`inline wide_int_ref get_range(int)` 按值返回定义 + `sizeof`）、
`/tmp/m3.cpp`（非类型实参是依赖限定常量 `traits<int>::is_sign_extended`）。
⇒ 「函数按值返回模板特化不要求完整类型」这条假设**已经被穷举掉了**，
而 `--component=generator` **仍是 8/34、24/26 同一条**
`invalid use of incomplete type '__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'`。
**真正的触发点还没找到**——我连续的假设全部落空，所以交接给下一个专家站的指令是
**不要再猜，用 `g++ -E` 预处理真 TU 再二分**（真 flags 由
`.work_tmp/replay/extract.py` 从 `make_r10.log` 抽出来的 759 条真实命令里拿）。

**第三件**: 那个「早读信号」（01:16 的二进制上 f2/f5 过了）当时被我写成进展；
上面这段就是更正——**玩具复现过了 ≠ 墙退了**。判据只认 probe 的排行与通过数。

### 「替身头」这条路本身 nearing end：dcc 已能啃**真 libstdc++**，只差一条语法规则

2026-10-16 01:27 做一个战略性实验：把替身层**关掉**再编真标准库。关法是
`src/cpp/driver.rs:17 default_stdlib_include()` 的两级查找（CWD 相对 → 二进制相对）都落空 ——
即在 `/tmp` 下用 `/tmp` 里的二进制跑，再 `-isystem /usr/include/c++/15` 等路径。

结果：`#include <vector> + <string>` **一路进到 `bits/type_traits.h`** 才停，
首错是一个具体得不能再具体的构造：

```cpp
template <typename _Tp, typename _Up, bool = sizeof(_Tp) == sizeof(_Up)>
struct __is_memcmp_ordered_with { … };
```

用差分测试把它的边界钉死（`/tmp/n1/n2/n3.cpp`，每条都带 g++ 真值）：

| 写法 | dcc |
|---|---|
| `template <typename T, bool = sizeof(T)==8>` 用 `A<long>::v` | ✗ `unsupported opaque declaration`（g++ `A=1`） |
| `template <typename T, int = 4>` 用 `B<char>::v` | ✗ 同错（g++ `B=7`） |
| `template <typename T, bool Big = sizeof(T)==8>`（**具名**） | ✓ |
| `template <typename T, typename U = T>`（无名但**是类型参**） | ✓ |

⇒ **缺口精确到一格**：「**无名**的非类型模板参数**且带默认实参**」。具名带默认、
无名类型参带默认，两条都是好的。整条模板声明因此降级成 `CppDecl::Opaque`。

**为什么这条值得单独记账**：替身层是类型擦除的 C 运行件（`std::vector` 背后是
`dccpp_vector`），按项目自己的红线（静默错值不可接受）它**不可能**是 ABI 忠实的终态；
而 libstdc++ 才是真值。现在实测下来 dcc 与「能直接吃 libstdc++」之间只剩这种
单点语法缺口，所以**修一条语法，就可能整层退役**——这比继续给替身头补
`queue`/`sstream`/`list`（任务 #8）的收益高一个量级，#8 的优先级应排在它后面。
口径提醒：任何「用真系统头」的实验都必须让 CWD 里没有 `src/cpp/stdlib/headers`，
否则测的仍是替身层，两种模式的结果不可混报。

### ★ 更正上一条结论：真 libstdc++ **不是**「只差一条语法」，实测 0/29

上一条写「dcc 与直接吃 libstdc++ 之间只剩单点语法缺口」——**那是我从一只头文件的
第一条错误外推出来的，错了**。这次把口径做成可数的：对 GCC 源码实际包含的
**29 只标准头**逐只单独编译（同一个二进制 `target/release/dcc` 01:22，
同一份测试文件，只换 include 模式），结果 **0/29 通过**。

**对照实验证明换模式是真的**（这是这类测量最容易被自己骗过去的地方）：
同一二进制、同一份 `#include <vector> <string>`：CWD=/root/dcc（替身层可见）→ **过**；
CWD=/tmp + `-isystem /usr/include/c++/15 …`（替身层两级查找都落空）→ **红**。
所以失败不是取样器造的。

首错归并出**至少四类互不相干的缺口**，不是一条：

| 族 | 症状 | 命中头文件 | 真身 |
|---|---|---|---|
| A | `opaque declaration: <typename... _Bn>` | 11 (string/memory/type_traits/functional/unordered_map/tuple/utility/iterator/array/algorithm…) | ~~基类是 pack 展开~~ **诊断已更正**：`template<typename... B> struct S : and_<B...>{}` 这条复现**能编过**，所以不是 pack 当基类。真身 = **函数模板上的尾置返回类型** `auto f() -> …`，源头 `/usr/include/c++/15/type_traits:180-201`（`auto __or_fn(int) -> __first_t<…>…`），见任务 #13 |
| B | `opaque declaration: <typename _Tp, typename _Up, bool = sizeof(_Tp)==sizeof(_Up)>` | vector/algorithm/map/set/list/queue | **无名非类型参数带默认实参**（= 任务 #10，真实但**只是其中一族**） |
| C | `indirect call target is not a function pointer: Void` | cstdint/new/optional/compare/iosfwd/variant/span/string_view | `bits/c++config.h` + `bits/gthr-default.h` 里的函数指针调用 |
| D | `statement kind: OpaqueStmt(" !operator==(__…")` | sstream/exception/fstream/iostream | 比较运算符声明的某种形态 |
| E | `#error "the <coroutine> header requires -fcoroutines"` | coroutine | 缺 `-fcoroutines` 开关 |

**判据含义（推翻上一条的排序）**：替身层**今天仍是唯一可行路径**，
任务 #8（补 `queue`/`sstream`/`list`）的优先级**恢复**，不是 #10 的下游；
#10 从「一修就能退役整层」降级为「A–E 五族里的 B 族，必要而不充分」。
口径提醒仍然成立：替身层开关是 `src/cpp/driver.rs:17` 的两级查找，
两种模式的数字**不可混报**，且「单只头文件的首错」不足以推断全局差距。

### ★ 今天最基础的发现：`operator()` 与「临时对象上调成员」两条 C++98 老功能根本没实现

两行文件 + g++ 真值即可复现（`/tmp/op1.cpp`、`/tmp/op2.cpp`）：

```cpp
struct A { int operator()(int x) const { return x+1; } };
int main(){ A a; return a(5); }          // dcc: indirect call target is not a function pointer
                                         // g++: 6
struct B { int m() const { return 2; } };
int main(){ return B().m(); }            // dcc: address of complex expression
                                         // g++: 2
```

**边界我划清楚了**（避免下一个人误判成「函数指针不会调」）：普通函数指针调用是**好的** ——
`/tmp/fc1.cpp`（结构体里的 fn-pointer 字段调用）、`/tmp/fc2.cpp`（全局函数指针）、
`/tmp/fcb.cpp`（函数名到指针的隐式衰减）三例全过。所以缺的具体是
「**对象当被调者** → 走该类的 `operator()` 重载集」这一条，以及
「**临时对象做 this** → 先物化再取成员」这一条（链式的也坏：`F()().v` 报
`member access on non-class`，`/tmp/fcd.cpp`）。

**为什么这条排在前面**（三条独立证据在这里汇合）：
1. **lambda（任务 #5 / D176-C）是它的下游** —— lambda 降成带 `operator()` 的闭包类，
   而 `14__test_polymorphic_lambdas` 的首错就是
   `indirect call target is not a function pointer: Void`，**与 #14 同一缺陷**，
   不是 lambda 独有的。先修 #14，configure 门会自动少一块。
2. **真 libstdc++ 的 C 族就是它** —— cstdint/new/optional/compare/iosfwd/variant/span/
   string_view 这 8 只头文件的首错全是这一条。
3. **GCC 自己用得很多** —— cc1plus 构建集里 **28** 只 TU 定义 `operator()`
   （含头文件与 libcpp 共 47），**22** 只用 `std::function`（不调 `operator()` 就用不了）。

⇒ 记账顺序就此调整：**#14 前置于 #5**（已在任务里写成硬依赖），
修的是「被调者是类类型」与「临时对象物化」两条通用规则，不给 lambda 或某个头文件开特例。

### 墙又换了一面（2026-10-16 01:45 实测，任务 #1 的 mechanism #2 落地之后）

`generator` 首错排行里 **`invalid use of incomplete type
'__dcc_template_generic_wide_int_t_wide_int_ref_storage_n0'` 已经消失**，
换成的新头号墙是（同一份排行里 24 只同错，通过数**仍是 8/34** ——
所以这是「墙换了」而不是「墙退了」，口径要分清）：

```
base class '__dcc_template_wi_int_traits_t_wide_int_ref_storage_n0' not found
  = wi::int_traits<wide_int_ref_storage<false>>  作为基类找不到
```

真源在 `gcc/wide-int.h` 的**三行组合**里：

- `:427` `template <typename T> struct int_traits;` —— 主模板**只有前向声明**；
- `:1026-1007` 偏特 `struct int_traits < generic_wide_int <storage> > : public wi::int_traits <storage>`
  —— **它的基类本身又是一个依赖的 `int_traits` 实例化**；当 `storage = wide_int_ref_storage<false>`，
  这个基类必须选中
- `:1106` `struct int_traits <wide_int_ref_storage <SE, HDP> >` —— **另一个偏特，且声明在使用点之后**。

⇒ 这条恰好是项目里三套机制的**交点**，各自都已有机器、但没人把它们接在一起：
D179 的依赖基类（`resolve_base_class`/`substitute_base_specs`）、D198 的偏特选择
（实参本身是特化的模板 id）、以及「声明晚于使用」。
**全局修法**：基位是依赖模板 id 时，先把外层实参代入、再走**与非基类位置同一个**偏特选择器；
**不许**拿主模板的空壳当答案（那会把基类布局排错 = 静默错值，本项目的红线）。
已开任务 #16，并明确写「#1 未收口前不要动」——同一个 `native.rs`/`sema.rs` 区域。

顺带今天做掉的三项**排除性**结论（省得后人重复查）：
① E 族（`-fcoroutines`）在 cc1plus 构建集里只影响 **1** 只 TU（`gcc/cp/coroutines.cc`），不必先投资；
② 真实构建传的 `-f` 开关 dcc **全部认识**（`-fno-exceptions/-fno-rtti/
`-fasynchronous-unwind-tables/-fno-PIE/-fcf-protection`），只有 `-fcoroutines` 会 warn+忽略，
不存在「静默吞开关导致产物不对」这一类隐患；
③ dcc 默认 `__cplusplus` 是 C++17，而探针钉的是 `-std=gnu++14`——实测同一批 TU 两种档位
结果一致，所以**探针目前没有因为档位偏松而漏报**。

⇒ 上面那段「三套机制的交点」的推测**已被差分实验推翻**，真因只有一条，见下。

### ★★ 本轮最值钱的结论：默认模板实参没有被补齐到完整元数（任务 #16 的真因）

两个文件只差一处写法，g++ 真值都是 `v=7`：

```cpp
template <bool B, bool D = true> struct S { long x; };
template <typename T> struct tr;
template <bool B, bool D> struct tr< S<B,D> > { static const int v = 7; };
template <typename X> struct box : tr<X> { };

box<S<false>     > b;   // /tmp/t16d.cpp  默认实参**省略**  ⇒ dcc FAIL
box<S<false,true> > b;  // /tmp/t16e.cpp  默认实参**写全**  ⇒ dcc PASS
```

⇒ **默认模板实参在进入「偏特匹配 / 实例键计算」之前没有被补到完整元数**：
`S<false>` 在键里仍是 1 个实参，而偏特模式 `S<B,D>` 要 2 个，于是**没有任何特化匹配**，
基类解析为空。

**范围已证（不只是基类位）**：同一套声明下，`/tmp/t16f.cpp` 里
`tr<S<false> >::v` **不当基类、直接访问** 也红（g++ `direct=7`），
`/tmp/t16h.cpp` 写全默认实参就过。同一条缺陷在两种使用位置**打印成两种不同的错误**：

| 使用位置 | 症状文本 |
|---|---|
| 当基类（`box<S<false>>`） | `base class '..._wi_int_traits_t_wide_int_ref_storage_n0' not found` |
| 直接访问（`tr<S<false>>::v`） | `undeclared identifier …` |

**对排期的直接含义**：`gcc_tree_cpp_probe.sh` 的排行是按**首错文本**分桶的，
所以这一条缺陷大概率被计进了**不止一墙**。修它应当一次性让多行错误同时消失，
而不只是消掉 24/26 那条基类行——复核时按「消失的错误行数」而不是「通过数 +1」来判收益。
修法收口在**匹配器**（补齐到完整元数，含 `bool HDP = SE` 这种引用前参的默认值），
不要只补 `resolve_base_class`，也不要只补键打印。

这条正好闭合了我在本次会话一开始就看到、却**两次误判**的线索：真墙里的键
`__dcc_template_wi_int_traits_t_wide_int_ref_storage_n0` 只带**一个**非类型实参（`n0`），
而 `wide-int.h:350` 是 `template <bool SE, bool HDP = true> class wide_int_ref_storage;`，
`:1106` 的特化写的是 `int_traits<wide_int_ref_storage<SE, HDP> >` —— **两个**。
与 t16d/t16e 的差异完全同构。

**两条我自己提过、现已证伪的猜测（记下来免得重走）**：
- 「特化声明晚于使用」**不是**触发条件：`/tmp/t16_reordered.cpp` 把晚声明搬到前面，照样红。
- 「基类是依赖模板 id」**也不是**充分条件：`/tmp/t16b.cpp`（具体特化当基类）与
  `/tmp/t16c.cpp`（依赖基类 `tr<S>`，无默认实参）**都能编过**且与 g++ 一致。

**全局修法的形状**（用户要的「从全局出发」）：在**一个**收口处把模板实参表补齐到完整元数
（含 `bool HDP = SE` 这种**引用前一个参数**的默认值），位置在算实例键与偏特匹配**之前**。
**不要只补 `resolve_base_class` 一条路** —— 省略默认实参在**任何**实参位置都会出现，
只修基位等于把缺陷留在别处。且很可能与任务 #10（无名带默认的非类型参数）、
#13（`W_T` 未被替换的键）是同一条归一化缺口的三个面，**排期前先验证三者是否一修同消**。

### 独立复核（2026-10-16 02:01，用冻结二进制 `/tmp/dcc_r15` = 01:47 产物，不与专家站共用日志目录）

用 `SKIP_BUILD=1 SKIP_MATRIX=1 WORK_DIR=.work_tmp/gate-r15` 跑现成的
`scripts/cpp_native_feature_gap_report.sh`（它自带「二进制陈旧就硬错退出」的防呆，
正是我今晚踩过两次的坑应有的仪器化形态）。**独立确认**了专家站之外的数字：

- **libcpp 15 / 16**，唯一失败仍是 `lex.cc` 的
  `char v16qi __attribute__ ((__vector_size__ (16)))` ⇒ **D187**（GCC 向量类型）。
- **generator 8 / 34**，其中 **24/26 同一条** = 上面 ★★ 段那条
  **默认模板实参未补齐元数** 的基类墙 ⇒ **任务 #16 就是当前单点收益最高的修复**，
  与专家站自己的读数一致（不是采信它的报告，是同一二进制上另跑一遍得到的相同结论）。
- **gcc-cp / gcc-c：本轮作废，不是结果。** 跑这两组时 load 冲到 6.7/8，逼近用户
  「不许 CPU 100% 否则 SSH 掉线」的红线，我主动把它们杀了；报告里那两行
  `0 / 41`、`0 / 11` 后面都跟着 **「完整性: 队列不完整（只落 4 条 / 1 条）」** ——
  这是我自己打断的产物，**绝不能读成「gcc-cp 0/41」**。gcc-cp 的真实数字待专家站或下一轮
  在有余量时重跑。
- 操作教训（已付过代价）：`pkill -f <模式>` 在 Qoder 的 `bash -c` 包裹下会
  **匹配到执行命令的那个 shell 自己**，我两次把自己杀掉（exit 143）。
  要停自己的负载就用 `ps` 拿到 PID 后 `kill -TERM <pid>`，且必须同时杀**父进程**，
  否则 `xargs` 层会立刻重 spawn 工人进程（我第一次只杀了工人，负载没降）。

### 特性需求普查（2026-10-16 02:20，分母=cc1plus/cc1 真实构建集 725 只 .cc）

文件清单 `/tmp/buildset.txt`：`gcc/*.cc` + `cp c c-family common analyzer lto rtl-ssa text-art
sym-exec config/i386` + `libcpp` + `libcody`（`gcc/rust`/`m2`/`fortran`/`go`/`d`/`cobol`/`jit`
不在 `--enable-languages=c,c++` 里，不计）。

| 缺失特性 | 命中的 TU 数 | 占构建集 |
|---|---|---|
| **range-based for（任务 #6）** | **161** | **22%** ← 最大的单一特性缺口 |
| `constexpr` 关键字 | 44 | 6% |
| lambda 捕获 / `noexcept` | 各 27 | 各 4% |
| `operator()` 定义（#14） | 10 | 1% |
| `decltype` | 19 | 3% |
| GCC 向量类型 `__vector_size__`（D187） | 1 | 0%（就是 `libcpp/lex.cc`） |
| 类/枚举定义上的 GNU 属性（#9） | 1 | 0% |
| 空特化 `X<>::` | 2 | 0% |
| **真·尾置返回类型 `auto f(..) -> T`（#13）** | **≈0** | 2 只命中**都在注释里** |

**普查过程里我自己抓出并纠正了三处错账**（都记下来，防止再被引用）：

1. **`#13 尾置返回类型被高估到 55%**：我第一版正则 `\)[[:space:]]*->` 把 C 的
   `l->loc)->locs` 也算进去了。改成要求 `auto 名字(...) ->` 之后，构建集里**只有 2 处、
   且都在注释里**。⇒ **#13 对「用 dcc 编 GCC」这件事几乎不重要**，它只挡住
   真 libstdc++ 的 A 族（11 只头文件）。排期上应降到 libstdc++ 专项里，不要占 GCC 构建主线。
2. **`#14` 里「22 只 TU 用 std::function」是错的**：那 22 是 `gcc/` 递归含头文件的文件数；
   按真实构建集的 .cc 算，**std::function 命中 0**。`operator()` 定义是 10 只 TU（含头文件
   递归才是 47）。⇒ #14 的**真实收益面比我写的窄**，但它同时是 configure 门
   `14__test_polymorphic_lambdas` 与 libstdc++ C 族（8 只头文件）的真因，仍然该做，
   只是**别再用那个 22 去论证优先级**。
3. **`#6 range-for 被低估了 6 倍**：先前我按 `gcc/*.cc` 一个较严的正则数出 26，
   这次在完整构建集数出 **161**（抽查命中行确为
   `for (auto offset : m_all_offsets)` 这类真代码；分布 gcc 顶层 107、analyzer 22、cp 21、
   text-art 6、rtl-ssa 2、lto 1）。⇒ **模板墙清掉之后，range-for 是最该做的特性**。

普查口径提醒：这类 grep 数出来的都是**上界**（关键字出现 ≠ 该 TU 真用到未实现的那条），
所以引用时必须带「命中 TU 数」而不是「缺陷数」；且模式一定要抽查样本行，
否则就会像我这次一样把 `->` 的成员访问算成尾置返回类型。

### 02:24–02:53 实测块（协调者本人复核，二进制 md5 前缀 9c5c3145 → 5fd322ab → cebfa02b）

**默认实参元数墙：先确认「没落地」，再确认「落地了」。** 02:24 用 9c5c3145 重跑全套差异，
`t16d/t16f/t16/t16_reordered` 全部仍 FAIL —— 上一个专家站死在中途，改动并未进树。
根因这次定位到行：`src/cpp/template.rs:1777`（`PatternArg::Spec` 分支里
`concrete.len() != args.len()` 直接判不匹配）＋ `:1691` `destructure_specialization`
把实参表**按书写形态**原样交出（不补默认）＋ `:1495` `fill_default_args_for_matching`
（D113 旧物）只在 `instantiate_class` 顶层调用一次，因此**嵌套**实参永远走不到它，
且它照抄 `td.defaults`，无法表达「默认值引用同表更早形参」（`bool HDP = SE`）。
修复口径 = 在 `fold_arg` 的 `MangleType::Template` 分支（`:2502`，本来就递归下钻）
做**唯一一处**元数归一，让 `X<false>` 与 `X<false,true>` 塌成同一个类型键、同一个实例。

02:35 用 5fd322ab 复核：`t16d/t16f/t16` 转 PASS，`t16e/t16h/t16b/t16c/t16_same` 无一退绿。
**真 TU 验证**（不是替身夹具）：`gimple-match-1.cc`（725 KB，用 `build/gcc` 的真实 flags、
正确 cwd）越过了原先那条 `base class '__dcc_template_wi_int_traits_t_wide_int_ref_storage_n0'`，
新首错换成
`out-of-line member 'get_precision': unknown class 'wi::int_traits<wi :: hwi_with_prec>'`
—— 即 `gcc/wide-int.h:2061`（偏特化里**只声明**成员）＋ `:2079`（命名空间外
`wi::int_traits <wi::hwi_with_prec>::get_precision` 行外定义）这条「显式特化的行外成员定义」
通道，错误串里那个多出来的空格（`wi :: hwi_with_prec`）说明限定型 id 的类限定符
没有归一到注册特化时用的同一个键。任务 #20。最小复现 `/tmp/xs2.cpp`（g++ 接受、dcc 拒绝）；
**警告**：我最早写的 `/tmp/xs1.cpp` 是错误形状，g++ 自己也拒绝（`invalid use of incomplete type`），
别照它去修。

**从元数墙里分裂出来的另一条独立缺陷（#19）**：`template <typename X> using K = tr<X>; K<int*>::v`
在**完全不含默认实参**的情况下也报 `undeclared tpl static access`，而 g++ 两个形态都接受
（`/tmp/t16_alias_plain.cpp` 期望 5、`/tmp/t16_alias_full.cpp` 期望 7，均实测）。
建集里的需求普查（`X_traits<...>::` 之类命中 22 只文件）全是**类模板**、本来就能过，
所以 #19 不该插到 range-for/#17 前面 —— 数字说了算。

**专家站本轮自测里两条未闭合项（我读它 02:46 的 `tests_current.txt` 得到的，不是它报的）**：
① `test result: FAILED. 2209 passed; 1 failed`，唯一失败是
`cpp::sema::tests::member_access_on_reference_param_drives_instantiation`，
panic 于 `src/cpp/sema.rs:15083`（`member 'len' not found`）—— 它自己 D199 期的护栏被这次
sema 改动打掉了；② `cpp_abi_gcc_cross_check` 套 `8 passed; 1 failed`，夹具
`d199_member_access_use_point_via_alias_ref` 是**静默错值**：g++ `via_ref=7`，dcc `via_ref=2`，
而 `size/off` 全对（2=主模板值，7=特化值）—— 比硬错更危险，因为对象文件会带着错答案出厂。
证据可信度提醒：现在全库 grep `via_alias_ref` **一无所获**，而 `before_tests.txt` 根本不是基线
（它是一段 E0425 编译失败日志），所以 02:46 那次跑的是**正在变动的树**，前后差值一律作废，
#16 必须等一次「树已落定 + 基线真实」的干净门禁跑，且「删夹具」不能当修复。

**第一次把真实库编出来（#17 的 zlib 半边）**：`cp -a` 出 `build/zlib` 的隔离副本，
只删 `*.o`/`libz.a`、**保留 `.deps/`**（删了 make 就报 `No rule to make target .deps/…Po`），
`nice -n 19 ionice -c3 make CC=dcc AR=ar RANLIB=ranlib -j1` → **rc=0**，13 只 TU 全过、
`ar cru libz.a` + `ranlib` 成功（宿主 `libz.a` 447356 B 一字未动，作真值）。
但产物**运行即段错误**：`adler32_z` 里 `movzbq (%rax),%rax`，`rax=[r13-0x78]+6`，
由 `adler32` 在 `zlib/adler32.c:6287` 调入；宿主真值 `adler=29db0446 crc=5a82fcc4`、
`compress2 rc=0 len=24`、`match=1`。任务 #21。同一批产物还暴露两条系统性缺陷：
③ **ELF 符号表过量发射** —— `nm -u` dcc 的 `libz_a-adler32.o` 列出 `_Exit/__environ/
__getpgid/__memcmpeq/__mempcpy/__stpcpy/__stpncpy/__strtok_r/__xpg_strerror_r/a64l` 等源码
根本没用到的 UNDEF（宿主那只**一个都没有**），链接时被 glibc 的过时符号告警桩接走，
污染**每一次**真实链接；④ **DWARF 坏** —— `DW_FORM_strp pointing outside of .debug_str`，
gdb 因此无法在 dcc 自己的产物里映射源码行（用户明确要用 gdb，这条必须修）。

**基线地面事实（省得下次再查）**：宿主参考构建是**完整**的 —— `build/gcc/cc1`、
`build/gcc/cc1plus`、`build/libcpp/libcpp.a` 都在，`build/gcc` 有 575 只宿主 `.o`，
所以下游任何比对都有真 g++ 产物作参照。反过来，**整棵树里没有宿主链接好的 `fixincludes`
可执行文件**（`find build* -name 'fixincludes*' -type f -executable` 为空，
`build/fixincludes/` 只有 7 只 `.o`＋`fixinc.sh`＋生成的 `fixincl`），要运行时真值必须
先自己用宿主 gcc 链一份。`commands.jsonl` 的 `cwd` 字段对这些条目不可靠（同一行
fixincludes 命令挂在 libcody/lto-plugin 目录下），所以 #17 一律走真实目录里的 `make`。
构建总盘：759 条编译命令 = 731 只 `.cc` + 28 只 `.c`；纯 C 最早就绪的两块是
zlib 13 只、fixincludes 7 只（`commands.jsonl` 里 14 条 fixincludes 即这 7 只文件跨多个
make 目录的重复）。

**range-for 的真实状态（纠正「只差降级」的说法）**：`src/cpp/*.rs` 与 `src/ast.rs` 里
`RangeFor/range_for/RangeBasedFor` **零命中**，`parse_for_stmt`（`src/cpp/parser.rs:14823`）
根本没有 `TokKind::Colon` 分支 —— 也就是说 range-for **连解析都没有**，是前端到后端的整条
缺失，不是 codegen 缺一条降级。GCC 侧形态普查：`auto &X`/`const auto &X`/`auto X` 之外还有
**显式类型声明符**（`edge e :` 33、`use_info *use :` 27、`tree arg :` 17 等），被遍历对象既
有成员 `begin()/end()` 也有 `path.get_segments()` 这类返回容器，还包含 C 数组那条
[stmt.for]/1.4 特例。

### CPU 闸门事故与强制手段（2026-10-16 03:02–03:05，用户硬约束：编译过程中注意cpu占用，不要让cpu100%，ssh断开）

03:02 我查 `ps` 时发现**六个**并发编译在跑（`target/release/dcc` ×4 + `./v3_dcc` + `/tmp/lb_gcc`），
1 分钟 load 从 6.70 爬到 **7.12/8** —— 两个专家站都**没有遵守**简报里的 `JOBS<=3`。
处理方式（不破坏任何在跑的工作）：① `renice -n 19` 把 ni=0 的两个编译压到最低优先级；
② `renice -n -20` 把 `sshd-session`(650100) 与其 node 宿主(650150) 提到实时优先级，
先把用户的会话保下来；③ 对三个**最新**的 worker 做 `kill -STOP`（约 45 秒）再 `kill -CONT`，
把并发从 6 压到 3 —— 用 STOP/CONT 而不是 kill，因为 kill 会让父进程重生成子进程并污染探针数据。
结果：load 7.12 → 4.77 → 3.83。**教训：只在简报里写数字约束是无效的。**

**今后强制手段（本机已实测可用）**：`systemd-run`（systemd 259）支持 cgroup 级硬上限，
所有探针/构建命令必须包在配额里，而不是指望 agent 自觉：

```bash
systemd-run --scope -p CPUQuota=250% nice -n 19 ionice -c3 env DCC_NO_PARALLEL=1 \
    bash -c 'JOBS=2 scripts/gcc_tree_cpp_probe.sh gcc-cp'
```

`--scope` 会把整棵子进程树放进同一 cgroup，因此 `make -j` 与 dcc 自带的每 TU 线程池
**一起**被限死在配额内（`--user --scope` 亦可用，两条路径 03:05 都实测过）。
每个专家站最多分 250%（2.5 核）；两个站同时跑时总和不超 500%，给系统与 ssh 留出余量。
协调者的职责包括**主动查 `uptime`**：load 越 6 就 STOP 多余 worker，别等它自己降下来。

### 完成度审计（2026-10-16 03:08，逐条对照目标，**结论：远未达成**）

目标原文：「目标是 gcc 15.3.0 编译成功 / 继续用 dcc 编译 gcc-15.3.0，发现并解决编译中的问题 /
/root/gcc-15.3.0 / 补充缺失特性要从全局出发彻底解决 / 可用 gdb 与 diff_test /
注意 cpu 占用，不要让 cpu 100%、ssh 断开」。把它拆成可核对的交付物，逐条摆证据：

| # | 交付物 | 现有**证据** | 缺口 |
|---|---|---|---|
| 1 | dcc 能把 gcc-15.3.0 的源码**编成 .o** | 真实构建集 = **759 条编译命令（731 `.cc` + 28 `.c`）**。已实测的只有：`libcpp` ~15/16、`generator` 8/34、`gcc/cp` 0/41（在跑）、纯 C 侧 fixincludes 3 只 TU 通过、zlib 13 只 TU **编译全部通过** | cc1plus 闭包 731 只 `.cc` 里，**绝大多数从未被真实测过**；已测组件的通过数**没有一个是全部通过** |
| 2 | 归档成库（`.a`） | zlib：`ar cru libz.a` + `ranlib` 成功（rc=0） | `libcpp.a`/`libbackend.a`/`libiberty.a` 等尚未走过 dcc 归档路径 |
| 3 | **链接**出可执行文件 | 无。链接门禁 G2/G3/G6 仍 FAIL（D175/D181/**D190 跨 TU 全局静默零值**） | 一次真实的「dcc 编译→dcc 链接」都还没发生过（#17 的 fixincludes 半边就是为补这一格） |
| 4 | 产物**跑对** | **零**。zlib 13 只 TU 编出来的 `libz.a` 链接后在 `adler32_z` 段错误（#21） | 至少要有两个真实程序（zlib 往返 + fixincludes 输出）与宿主真值逐字节一致 |
| 5 | 「从全局出发彻底解决」 | 本轮所有修复都是**机理级**：#16 元数归一（`template.rs:1777`/`:2502` 一处闸口）、#19 别名展开漏查 `alias_templates`（`parser.rs:17004`）、#20 行外特化成员定义的键归一、#21 C 后端 codegen + ELF UNDEF 过发射 + DWARF `.debug_str` | 没有一处是 wide-int/libcody/某头文件的特例；但 #16 留下两条**未闭合**（`sema.rs:15083` 断言、`via_ref=2` 静默错值），且 generator 通过数**没涨**（8/34 → 8/34） |
| 6 | 用 gdb / diff_test | 用了：#21 的段错误就是 `gdb -batch` 打到 `movzbq (%rax)` + 回溯定位的；`repro_cpp_run.sh`/`cpp_abi_layout_gcc_diff.sh` 提供 g++ 真值差分 | gdb 被 dcc 自己的坏 DWARF 拖累（见 #21 第 2 条） |
| 7 | CPU 约束 | 全程 `nice/ionice/-j` 控制；03:02 越线（load 7.12/8）后已 STOP/CONT 压回并 `renice` 保护 sshd；改用 `systemd-run --scope -p CPUQuota` 硬配额 | 简报里的数字约束被两个专家站实际违反过，**必须**换成 cgroup 配额 |

**诚实距离**：目标要求的是「整棵 gcc 编出来」，当前实测是「单组件里 8–15 只 TU 能编，
且编出来的 C 产物跑错、C++ 产物还过不了 #20 这面墙；一个程序都没链起来跑对」。
因此下面这些**不能**当作达成：测试数 3309 通过、zlib rc=0、探针绿了多少、修了多少债号。
唯一算数的终态是 `make` 在 dcc 下把 cc1plus 走到链接并跑对，或退一步：
#17 的两个真实程序（zlib 往返 + fixincludes）输出与宿主逐字节一致。

### 探针基线快照（2026-10-16 03:19，**全部是子集口径**，用于 #20 修复后的对照）

仪器覆盖面（`scripts/gcc_tree_cpp_probe.sh` 只认 5 个组件，无 `--files=`，无
analyzer/config/text-art/lto/rtl-ssa/sym-exec/common）—— 所以以下每个数字都必须读成
「该子集」，**不是** cc1plus 真实闭包（725 只 `.cc`）：

- `generator`：**8 通过 / 26 失败（共 34）**，26 条首错**全是** #20
  `out-of-line member 'get_precision': unknown class 'wi::int_traits<wi :: hwi_with_prec>'`；
  另有 2 条 `OpaqueStmt(" (fsca…` 混在其中（同一排行里）。
  对照 00:41 那次：当时也是 **8/34**，只是 24/26 的首错是
  `invalid use of incomplete type`。**通过数没涨，墙换了一层。**
- `libcpp`：~**15 通过 / 1 失败（共 16）**，唯一失败仍是 `lex.cc`（D187 `__vector_size__`）。与 00:41 持平。
- `gcc-cp`：跑到 12/41 时 **0 通过 / 10 失败（另 2 在跑）**，10 条首错**同样全是 #20**。
  这条很有说服力：`class/call/constraint/constexpr/contracts/coroutines` 六个先完成的 TU
  无一例外死在同一行 `wide-int.h:2079`，因为几乎所有 GCC C++ TU 都经
  `tree.h`/`coretypes.h` 把 `wide-int.h` 拖进来。
- 此前被我自己判为 **VOID** 的数（`gcc-cp 0/41`、`gcc-c 0/11`）不要与本轮混用：
  那两组是我 00:5x 用 `kill` 掐断队列留下的半截记录，**不是测量**。

结论（写死，防下轮自欺）：**#20 目前是唯一能把「通过数」而不是「首错」推动的 C++ 修复**，
因为它站在公共 include 链上；但 [temp.expl.spec] 那面墙之后还有什么，**现有仪器看不见**
（lowering 遇第一个硬错即返回，探针又只 `grep -m1`，见任务 #23）。所以 #20 落地后
必须重新排行并**明说**是「墙退了」还是「墙又换了一层」——上一轮我把后者写成前者一次，
这一轮不许再犯。

### 第一次真实端到端「编出来而且跑起来」（2026-10-16 03:40，我本人实测，非专家站汇报）

链条：`dcc_licm`（03:32 的产物，含 03:29 `src/loop_opt.rs` 的 LICM 重写）用
`make -j1 CC=… AR=ar RANLIB=ranlib` 编完 **zlib 13 只 TU** → `libz.a`；
再用 **dcc 自己的内置链接器**：`dcc -o ztest_selflink ztest_self.o zlib-dcc/libz_a-*.o`
→ rc=0，产出 **717352 字节 `ELF 64-bit LSB pie executable, x86-64, dynamically linked`**；
运行 **rc=0 且打印 `adler=a89914aa`（与宿主逐位相同）**、`ver=1.2.11`。

**为什么这条证据关键**：dcc 链出来的程序，与用宿主 `gcc` 链同一批 dcc 目标文件的程序
**行为完全一致**（两边都是 `crc=7a16bb03 compr_rc=-2`）。于是两件事被干净切开：
- **链接这一步在此工作负载上是可信的** —— dcc 能把 14 只 dcc 目标文件 + libc
  解成可运行的 PIE，没有链接期损坏。G2/G3/G6 那些门禁只是这件事的模拟，此前
  **从未有真实程序验证过**。
- 剩下的错值是**编译器**缺陷（`crc32.c` 的 crc32 错、`deflate.c` 的 `compress2=Z_STREAM_ERROR`），
  **不是**链接器问题 → 记在 #21，**不要去 `src/link/` 里找 crc32**。

顺带发现一条真实驱动缺陷：`dcc -o out prog.c *.o` 报
`mixed input types; compile sources with -c first, then link .o files`。
gcc/clang 都接受源码+目标文件混写，构建系统也确实这么发命令，这是驱动要补的一小格
（我是因为先按最自然的命令行试才撞上的）。

**这条里程碑不能当成目标达成**：只有一个程序、一种工作负载；
`--whole-archive`/`-l`、D175 linkage、D181 `__asm__` 别名、D190 跨 TU 全局静默零值
都还没有被真实程序验证过（#4 仍开着）；#17 的完成条件仍是
`diff <(./ztest_host) <(./ztest_selflink)` 为空，再加 fixincludes 半边
（注意：整棵树里没有宿主链好的 fixincludes 可执行文件，得先用宿主 gcc 自己链一份真值）。

### LICM 重写就是 zlib 崩溃的真因（03:36 我读工作树看到的，不是听来的）

`src/loop_opt.rs`（+872/-92）把旧的「无依赖分析的 `licm_block`」重写成 fail-closed 三前置条件：
候选不得读循环会写的东西（循环里只要有任何无法归因到「不取地址的 auto 标量」的写 ——
指针/数组/成员/全局/static/调用/asm —— 候选就不许读全局、static、被取址的局部）；
循环不得读写候选所写者，且候选必须幂等（`v = rhs` 的 rhs 不读 `v`，这正是
`v += 1`/`v++`/`v = v+1` 永不外提的依据，判据是展开后的自读赋值而非 op 字段）；
循环必须可证明至少执行一次（do-while 天然满足，while/for 要首次为真），
外加 `#pragma STDC FENV_ACCESS ON` 时整趟不外提。落点是**该循环自身的 preheader**。
不可见控制流（goto/label/switch/return/本层 break|continue/volatile/asm/受保护调用/
语句表达式/复合字面量）整环不参与；遮蔽用 `seen != 1` 判不可靠；
`_Atomic`/`static`/`_Thread_local`/`__seg_gs|fs`/`register asm`/`cleanup` 各有独立事实位。

**意义超出 zlib**：GCC 本身是 `-g -O2` 构建的，所以在此之前 **dcc 发出的每一只 -O2 目标文件**
都可能带着被错误外提的代码 —— 这直接威胁「编译成功」四个字的含义，也值得回头重查
D190（跨 TU 全局静默零值）是否本就是同一个病根。我自己早先的两条猜测
（K&R 定义、`OF((...))` 原型）都找错了层；崩溃签名 `movzbq (%rax)` 且
`rax = [栈槽] + 6` 正是「指针前进量被提到循环外、环内归纳变量再没更新」的样子。
另：我此前说「C 侧基本就绪」是**凭编译成功说的**，没验证产物正确性 —— 那句话现在作废。

## 07:47 实测块 (D204 / D206 / D207, 协调者亲测, 非 agent 转述)

二进制 `target/release/dcc` md5 **3faafcf0** (07:46:40)。全部数字都在这一枚二进制上重测。

- **D204 (限定 template-id 按已走作用域解析) 已闭环**。`/tmp/t20{a,b,c,g,h}.cpp` 五例
  编译**且运行**到 g++ 同一退出码 7/7 (`t20c/h` = 命名空间内声明的显式特化 + 类外定义,
  `t20g` = 跨命名空间书写的 `template<> struct ns::tr<ns::X>` 声明)。负例 `xs4`
  (主模板成员不带 `template<>` 的类外定义) **仍然是硬错** —— [temp.expl.spec]/1 守住。
  05:57 那次权威扫描 (md5 a1b40e9f) 里 generator 的 25 例
  `out-of-line member 'get_precision': unknown class 'wi::int_traits<wi :: hwi_with_prec>'`
  **一条都不剩**, 墙确实换了层, 不是只换了文本。
- **D206 (unnamed NTTP 带默认实参的解析) 由 nttp-default-expert 落在 parser.rs**;
  他隔离验证 7/7 个 generator TU 从 `wi::precision_type` Opaque 上移开, 后继首错是
  `poly-int.h:446` 的 `<unsigned int N, typename C>` Opaque (嵌套模板头 + 类外
  `inline constexpr` 变参构造 + `typename poly_int_fullness<sizeof...(Cs) >= N>::type ()` 成员初始化)。
- **D207 (我修的回归)**: range-for 的「声明先行、冒号定夺」识别在冒号落空时直接 `Err`
  出去, 顶层容错把**每一条带声明初始化的经典 for** (`for (int i = 0; i < n; ++i)`) 降级成
  `OpaqueStmt` —— 这就是 generator 从台账里的 8/34 掉到 5/34 的原因, 不是「新墙变多了」。
  修法: 声明认下来之后, 冒号不在就把这条声明当作 for-init-statement 继续走经典路径
  ([stmt.for]/1 两种形态共享语法前缀, GCC 同法), 不再报错。`/tmp/rf1.cpp` 现在编得过。
- **D205 range-for 展开 (`Sema::build_range_for`) 落地**: `__range`/`__begin`/`__end` 全部
  声明成 `decltype(auto)` 交回 `CppStmt::LocalVar` 臂推导, 成员优先 ([iterator.range]/1)、
  自由函数回退、数组走 [stmt.for]/1.2 的 `T (&)[N]` 形态。`/tmp/rf2.cpp` (类内
  `begin()/end()`) 编译+运行与 g++ 逐位一致 (6/6)。
  两处仍开: 数组情形报 `multi-index on non-array/pointer` (task #24, 我的解引用修正还没生效,
  说明 `__range` 的实际类型既不是数组也不是引用 —— 需要 trace 才能定位);
  `std::vector` 替身缺 `begin/end` 的事我已补 (task #25), 但 `scripts/repro_cpp_run.sh`
  在链接期拿不到 `dccpp_vector_*` 运行时符号, 所以 rf1 的**运行**等价还没证 (工具缺口, 不是编译器)。

诚实记录: 本台机器上 `cargo build --release` 从 dirty 树出发 5 次全绿 (05:50 那次除 range-for
lane 的 5 个缺失函数外无其他错误), 但 **`cargo test` 全量回归在 D206 之后还没跑过** ——
arity-expert 的 3310/2 基线不能当作当前树的数字。

## 22:56 实测块 (D212/D213/D214 + ELF 引用修复, 协调者亲测)

HEAD 序列: `93e406c` D212 → `a631d52` D213 → `5ac2509`/`424b5a2` D214 → `baf9bb4` ELF 引用。
当前二进制 `target/release/dcc` md5 **d48859e5** (22:55)。

**今天第一次拿到可复现的全量回归基线**: `cargo test --release --lib -- --test-threads=1`
= **2233 passed / 2 failed** (残留两条: `cpp::sema::tests::member_access_on_reference_param_drives_instantiation`、
`ssa_gvn::tests::gvn_reuses_prior_add`)。台账此前引用的 3310/2 口径已经不适用 ——
`mod tests` 在 D212 之后根本编不过 (26 个 E0559: 测试还在按 `TplMember{member, member_args}`
的扁平三槽构造), 是我这轮把 12 处字面量与 1 处 pattern 迁到 `tpl_member(...) + TplSegment` 才恢复的。
**教训已落地为流程**: 没有可运行的回归套件时, fixture 电池给不出「无回归」这句话。

D214 的**自我纠正**值得单独记: 第一版在 decl-specifier 循环里无条件调用
`skip_attribute_specifier_seq`, 而那个函数的判据是「IDENT 紧跟 LPAREN」—— 任意
`ident (args)` 都命中, 于是把 D68 护栏要求**必须留硬错**的声明静默收成 FreeFn。
fixture 电池 18/18 全绿, 完全看不出这个回归; 是 `cargo test` 的
`d68_non_attribute_ident_call_is_not_eaten` 把它抓出来的。改成只认 `__attribute__` / `[[`
之后 2233/2 且 `/tmp/t36.cpp` 仍然通过。

墙的位置 (逐层推进, 每层都有 A/B 证据):
- D213 (`a631d52`): `poly_coeff_traits<C>::template init_cast<Cs>::type` 的**消歧关键字**
  在取 token 边界归一 → generator 里那条 `unknown class 'wi::int_traits<wi :: hwi_with_prec>'`
  式的外层头 Opaque 从 25 例清零。
- D214 (`424b5a2`): `inline __attribute__((always_inline)) opt_mode<T>::opt_mode (...)`
  (`gcc/machmode.h`, GCC 头里这个模式重复数百次) 之前不进 D11 类外成员分流, 整条构造器
  定义降级 Opaque。A/B: `/tmp/t36.cpp` 失败 vs `/tmp/t37.cpp` (只删这个属性) 通过。
- 下一个首错已定位成**类型表示缺口**, 不是解析小修: `machmode.h` 的
  `template<typename T, T *(T::*Next) () const> class list_iterator` —— 指针成员函数作
  非类型模板参数。最小 g++-干净复现 `/tmp/t38.cpp`。`MangleType` 今天**完全没有**
  「指向成员的指针」这一族, 所以这是一次表示层改动 (编码/尺寸/`->*` 取值), 不是补丁。
- ELF: 引用驱动的 `SHN_UNDEF` 发射 (同一 `und.c`: gcc 2 条 / 修前 **152** 条 / 修后 3 条)。
  这直接改变内置链接器的判定面 (以前对 80 多个从未调用的 libc 函数报 E0302)。

仍然开着的、别再自欺的点:
- `dcc` 直出可执行文件仍是**设计边界** (`ET_EXEC mode cannot resolve external symbols`,
  hint 让宿主 cc 链接), 不是我今天能"修掉"的 bug; 所有端到端证据都按 `dcc -c` + 宿主链接 +
  `dccpp_runtime.o` 的口径给 (例: `/tmp/rf1.cpp` 编链跑 19 == g++ 19)。
- `std::string` 替身 `s = s + "abc"` 直接段错误 (`/tmp/sf2.cpp`, 与 range-for 无关, g++=3/dcc=segv)。
- range-for 的数组形态今天**宁可硬错**也不发死循环 (`/tmp/rf3.cpp`, task #24)。
- 我写脚本批量改测试字面量时把 `template.rs` 的注释边界吃掉了两处, 靠 `git checkout --`
  回退到已提交状态再手工改 —— 批量正则改生产代码这件事, 没有逐处 diff 复核就不该做。

## 23:50–00:05 实测块 (D215 成员指针 + D216 块作用域 extern, 协调者亲测)

二进制: 修复前 `target/release/dcc` md5 `d48859e5` (22:55), 修复后 `be30f8f89e28b9736f5efd2500a16271` (00:06)。
回归套件: `cargo test --release --lib -- --test-threads=1` = **2238 passed / 2 failed**
(= 22:56 基线 2233/2 + 本块新增 5 条测试; 残留两条仍是
`member_access_on_reference_param_drives_instantiation`、`gvn_reuses_prior_add`, 同一对名字, 不是新的)。

### 先纠正一条我自己的错误归因 (重要)

22:56 块里我记的「`t39` vs `t40` 证明 pointer-to-member NTTP 是 `mode_size` 那堵墙的根因」**不成立**:
`t39` 是我自己手写的极简复刻, 里面 `mode_size` 的元素类型是 `typedef unsigned short pu16` —— 而真实的
`poly_uint16` 是 `poly_int<1, unsigned short>` **类类型**, 且那条声明在真实语料里位于**函数体内**。
证据是 `g++ -E genconditions.cc` 的第 39768 行:

```
# 10 "…/build/gcc/insn-modes-inline.h"
inline … poly_uint16 mode_size_inline (machine_mode mode) {
  extern poly_uint16 mode_size[NUM_MACHINE_MODES];   <- 块作用域
```

即 `CONST_MODE_SIZE` 在 `build/gcc/insn-modes.h:1010` **定义成空宏**, 而 `NUM_MACHINE_MODES` 不是宏而是
`enum machine_mode` 的枚举量 (所以 -E 里它保持原样)。真正的墙是**块作用域的 `extern` 声明**, 与成员指针无关。
教训: A/B 复刻必须包含原语的**每一条**上下文性质 (此处是「声明所在的作用域」), 否则测的是自己的复刻而不是语料。

### D216 — 块作用域 `extern` 声明 (真正的 25/34 generator 首错)

`is_local_var_decl_start` 不认 storage-class-specifier `extern` → 整条声明落进表达式路径 →
连同**下一条**语句一起降级 `OpaqueStmt(" poly_uint16 mode_size[…];\n  (")`。

- `src/cpp/parser.rs`: 新增 `CppStmt::ExternDecl(Box<CppStmt>)`、`at_extern_storage()`;
  `is_local_var_decl_start_impl` 跳过前导 `extern`; `parse_local_var_decl` 消费它;
  语句派发点把整条声明包成 `ExternDecl` (声明符解析仍只有**一座**真源)。
- `src/cpp/sema.rs`: 新臂按 [dcl.stor.spec]/6 + [basic.scope.pdecl] + [basic.link]/4 实现 ——
  **不**在块作用域引入实体、不分配栈槽、不构造/析构、不产出任何声明语句;
  外层找不到实体时由本条声明在 `global_scope` 登记 (仍是声明不是定义);
  类型不一致 → 硬错 (`redeclares an entity of a different type`);
  带初始化式 (`extern int x = 5;` 是定义) → 硬错, **绝不**静默丢掉初始化式。
  数组只比元素类型 (`extern int a[];` 与 `int a[10];` 是同一实体的合法再声明, 比边界只会造假诊断)。
- 五个语句遍历点 (`sub_exprs_mut` / `stmt_terminates` / `check_fallthrough_stmt` /
  C 降级 `emit_stmt` / 协程 `stmt_kind`) 全部补齐, 其中 C 降级路径**不产出**并留可见注释
  (按 `LocalVar` 打印会把它变成定义, 语义正好相反)。

实测: `/tmp/t41.cpp` (块作用域 extern + 枚举量边界) 由 `OpaqueStmt` 硬错 → 编译通过;
`/tmp/t44.cpp` 运行值 **19 == g++ 19** —— 这条才是关键: 函数体内 `extern int g; g = 7;` 改的是
**同一个全局对象**, main 里读到 `g == 7`, 证明没有偷偷分配局部存储。
`/tmp/t45.cpp` (`extern` 一个全新名字) 编译通过 (在外层作用域登记实体)。
generator 探针 (JOBS=3, `DCC_BIN` 指向新二进制): 25 例的首错**整层换人** ——
`mode_size` 从排行里消失, 全部 25 例前进到下一条墙
`identifier 'mode_class' is not a value (它登记的类别是 enum; 使用点: includes_p)`
(枚举类型名与同名变量并存, 使用点按类型解析了 —— 下一档)。
**通过数不变**: `pass.txt` 8 / `fail.txt` 26, 与 22:56 基线同数 (`genchecksum gengenrtl gengtype-lex
gengtype-parse gengtype-state gengtype genmodes genversion`) —— 这是本项目一贯的「清一层墙就露出
下一层」形态; 变化在于 25 例的首错文本可复现地整体前移了一格, 而 `mode_size` 那一格已被彻底填掉。

### D215 — 成员指针类型建模 (`iterator-utils.h` 的 `list_iterator`)

`template<typename T, T *(T::*Next) () const>` (`gcc/iterator-utils.h:174/186/194`, rtl-ssa 全系用
`list_iterator<X, &X::next_y>`) 此前整条模板声明降级 Opaque。按**文法**而不是按那条写法实现:

- `src/cpp/mangle.rs`: `MangleType::MemberPointer { class, pointee, fn_cv }` (数据成员 / 成员函数两种
  pointee, `fn_cv` 是参数表**左侧**的 cv —— 它限定隐式对象参数, 不能塞进 `Function`) 与
  `MemberPtrConst { class, member, pointee: Option<..>, fn_cv }` (实参 `&C::m`, 签名可待解析)。
- `src/cpp/parser.rs`: `try_parse_member_ptr_declarator` + `parse_member_ptr_class` (在 `::*` 前必停) +
  `parse_declarator_cv`; 括号形态是 `( C::* p )` **不是** `( * C::* p )` —— 第一版写反, 实测才纠正;
  前导 `*` 归**返回类型** ([dcl.fct]/1), 所以 `parse_mangle_type` 交回来的 `base` 已是 `T *`。
  失败一律回滚词法, 普通函数指针 `(*fp)()` 原样留给既有路径。
- 编码按 `nm` 实测钉住: `int A::*` → `M1AiE`, `int (A::*)() const` → `M1AKFivE` (cv 在 `F` **前**),
  实参 `&B::nxt` → `XadL_ZNKS1_3nxtEvE`。签名未解析时编码留可见毒标记
  `__member_ptr_unresolved__` (与 `Auto` 臂同一约定), 不编「少一段」的名字。
  偏差只来自本文件既有的 `Class`/`Function` 两臂写法, 已在测试注释里写明。
- 大小实测 (g++ x86-64): 数据成员指针 **8**, 成员函数指针 **16** (虚/非虚都 16) —— 与普通指针不可互换。
- `type_key` / `template_arg_to_c` / `mangle_type_to_text` / `mangle_to_c` 四个全序遍历点补齐;
  C 降级路径明确「无表示」并留注释毒标记。

实测: `/tmp/t38.cpp` 的模板头已干净 parse (`DCC_PARSE_TRACE` 里第 2 行零诊断), 但**使用点**
`iter<MM, &MM::nxt>` 仍失败 → `MemberPtrConst` 的**实参折叠与 `->*` 降级**是未完成的一半
(task #27 保持 in_progress, 不许把它说成已闭合)。
另: `CppExpr::MemberPtr` (`&Class::method`) 今天在 sema 里降级成 `IntLiteral(0)` 占位
(`src/cpp/sema.rs` `MemberPtr { .. }` 臂), 那是**静默错值**, 属于同一档未完成部分, 已随本次记录点名。

### 电池复核 (无回归)

`t20c` run 7 == g++ 7; `t28c` 7 == 7; `rf2` 6 == 6; `t36` rc=0; `xs4` **仍是硬错** (负向闸门)。
CPU 全程 `nice 19 + ionice -c2 + systemd-run -p CPUQuota=170%`, `load average` 0.05–0.86, sshd/node 未被挤压。

## 00:10–00:25 实测块 (D217 [basic.name]/1 类型名与同名对象并存, 协调者亲测)

二进制: D216 后 `be30f8f8` → D217 后 `bca377c60d5ed4143d2adab616a22342`。
回归套件: **2240 passed / 2 failed** (= 23:50 块 2238/2 + 本块新增 2 条; 残留仍是同一对
`member_access_on_reference_param_drives_instantiation`、`gvn_reuses_prior_add`)。

D216 把 `mode_size` 那一格填掉之后, 25 例的首错是
`identifier 'mode_class' is not a value (它登记的类别是 enum; 使用点: includes_p)`, 根因是
`machmode.h:97 + 104` 的**同名并存**:

```cpp
enum mode_class { MODE_CLASSES, MAX_MODE_CLASS };              // 类型名
extern const unsigned char mode_class[NUM_MACHINE_MODES];      // 同名的对象
#define GET_MODE_CLASS(MODE)  ((enum mode_class) mode_class[MODE])
```

值解析 (`src/cpp/sema.rs` 的 `Ident` 臂) 取的是 `syms[0]` —— 「先登记的那一个」, 于是**类型名把
同名对象遮住**。登记顺序是实现细节, 拿它当名字解析规则就会让「先写类型」与「先写对象」两种书写
得到两种结果, 而 C++ 对两者给同一个答案 ([basic.name]/1 允许同一标识符同时是类型与对象)。

- 修复 = 值上下文的选择器 `Sema::select_value_symbol`: 在候选里取第一个**能当值用**的实体
  (Variable / Function / Method / EnumConstant / Field); 一个都没有时**保留** `syms[0]`,
  让「纯类型名当值用」那条点名类别的硬错照旧生效 (新增反向护栏测试
  `pure_type_name_used_as_value_is_still_rejected` 钉住这一点, 不许静默放过)。
- 实测: `/tmp/t46.cpp`/`t48.cpp` (3 行复刻, g++ 零诊断) 由硬错 → 编过;
  `/tmp/t49.cpp` 运行值 **23 == g++ 23** (经 `mode_class[2]` 读到 7, 证明取的是对象而不是类型)。
- generator 探针 (JOBS=3): 首错**再前移一层** —— `mode_class` 从排行里消失, 25 例现在报
  `'T' not found in qualified name` (依赖限定名 `T::…` 在未实例化的模板定义体里被按具体类解析,
  下一档, task #29)。通过数仍 8/26。

顺手记下两个**没有**跟着修的观察 (诚实边界, 不是新缺陷):
* 镜像方向 (类型上下文用同名对象) 在本形状下 g++ **自己也拒绝** (`mode_class m = A;` 报
  `expected ';' before 'm'`), 而 dcc 接受 —— 这是「过度宽容」的诊断差, 且该书写不在语料里,
  与真实代码生成无关。
* `D215` 的成员指针**实参折叠与 `->*` 降级**仍未完成 (task #27 保持 in_progress),
  `CppExpr::MemberPtr` 现在静默折成 `IntLiteral(0)` 那一位必须在同一档里清掉。

## 00:27–00:40 实测块 (D219 单态化代入限定名首段, 协调者亲测)

二进制: D217 `bca377c6` → D219 `a8210d931cd21f89c0e49ccc2aa81713`。
回归套件: **2241 passed / 2 failed** (= 00:25 块 2240/2 + 本块 1 条; 残留仍是同一对旧失败)。

D217 之后的首错 `'T' not found in qualified name` 根因在**单态化**这一侧:
`substitute_expr` (`src/cpp/template.rs:4274`) 有 `Ident` / `TplStaticAccess` / `TemplateIdent` /
`Member` 等臂, 却**没有 `QualifiedAccess` 臂** —— 于是 `T::includes_p (m)`
(GCC `machmode.h:375` `template<typename T> inline bool is_a (machine_mode m)`) 替换后留下裸 `T`,
sema 的限定名解析在第一段就失败。补的是**同一条代入规则** ([temp.dep.type]) 的漏臂, 不是新机制。

实测 (`/tmp/t53.cpp`, g++ 零诊断 + 运行 19): dcc 由硬错 → 编过并**运行 19 == g++ 19**。
generator 探针: 排行文本再前移一格 —— 25 例现在报
`'includes_p' not found in qualified name`, 即限定名的**首段已代入**, 剩下的是**成员查找**:

- `/tmp/t54.cpp` (`struct S { static bool includes_p(int); } … S::includes_p(m)`): dcc **过**
- `/tmp/t55.cpp` (`pod : base` 继承 `includes_p`, 模板里 `T::includes_p(m)` 以 `T = pod` 实例化):
  g++ 运行 11, dcc 报 `'includes_p' not found in qualified name`

⇒ 下一档精确定位为: **限定静态成员查找不走基类链** ([class.member.lookup]/1-2,
`lookup_qualifier_segment` 之后的成员段只在**本类**符号表里找)。真实语料里
`scalar_int_mode : pod_mode<…>` 一系全靠继承拿到 `includes_p`, 所以这一格填掉之前
generator 不会有任何 TU 通过。已记为 task #29 (描述已按这条 A/B 改写)。

同一块里顺手确认的**未完成**部分 (不外扩成「已解决」):
* D215 的成员指针**实参折叠 + `->*` 降级**还没做 (`/tmp/t38.cpp` 使用点仍失败;
  `CppExpr::MemberPtr` 今天静默折成 `IntLiteral(0)`, 那位必须清)。
* 三层墙连续前移, 但 generator 通过数仍是 8/26 —— 每一层都是同一批 25 例的**下一个**首错,
  这是本项目的常态而不是异常; 判据始终是「首错文本可复现地前移 + 复刻用例的运行值对上 g++」。

## 01:00–01:08 实测块 (D220 限定静态成员沿基类链 + 诊断补全, 协调者亲测)

二进制: D219 `a8210d93` → 本块 `5b4813398aefdf47a5afcd62cddf0862` (+诊断改动后重编)。
回归套件: **2243 passed / 2 failed** (= 00:40 块 2241/2 + 本块 2 条)。

D219 之后首错文本变成 `'includes_p' not found in qualified name`。本块做了两件事:

1. **D220**: 限定名的成员段原先只查该类**自己的**成员表 (`lookup_qualified(scope, name)`),
   补成「本类为空时走基类链」, 且复用非限定名**已有**的唯一真源 [`Sema::lookup_in_class`]
   (它已实现「先本类, 再全部基类, 含虚基逐层」), 不另写第二份 BFS/歧义判定。
   A/B 实测 (`/tmp/t57.cpp`, 无模板的最小式):
   `target/release/dcc` (只到 D219) 报 `'includes_p' not found`, 加 D220 后编过;
   `/tmp/t55.cpp`/`t56.cpp` (模板式) 运行 **11 == g++ 11**。
2. **诊断补全**: 那条错误过去只给成员名, 排查只能整文件二分。现在带
   **完整限定路径 + 限定符解析到的类别名**。

结果要如实记: generator 探针**没有**因为 D220 前进 —— 25 例仍报同一条, 但新诊断把目标钉死了:

```
'includes_p' not found in qualified name (完整路径 scalar_int_mode::, 限定符解析为类别名 'scalar_int_mode')
```

⇒ **不是继承问题**: `machmode.h:448` 的 `static bool includes_p (machine_mode);` 就声明在
`scalar_int_mode` **自己**的类体里。也就是说 dcc 手里那个 `scalar_int_mode` 的**成员表本身就是缺的**
(类体注册被某处降级/截断), 而不是查不到基类。下一档因此是「类体成员登记」这一层
(task #29 描述已按这条改写; `struct GTY(())` 前缀属性与类内 `ALWAYS_INLINE` ctor 是首批嫌疑,
与 task #9「GNU 属性建模」相连)。

同时记下一条**路线分歧** (不在本档内修, 也不在测试里掩盖): 同一份带模板的源码在
`hir_of_src` (纯 sema 路线) 上仍报 `'T' not found in qualified name`, 而 driver 路线替换正确
—— 函数模板实参表在两条路线上代入的节点集不同, 那是 [temp.dep.type] 的第二个落点。

## D221 (2026-10-17 01:28–01:54): 类内转换函数从未被认领 + 容错越界

上一档把目标钉在「`scalar_int_mode` 自己的成员表就是缺的」。今天把它读到底, 结论是
**两个各自独立的缺陷叠在一起**, 都不是 GNU 属性、也不是 ctor:

### 1. 类体内裸 `operator` 起手的成员声明没有任何分支认领它

`is_operator_fn_start_at` 的形式 D 写作 `Some(p) if p > j`, 注释的理由是「裸 `operator`
开头的那条由 `parse_member_decl` 自己的显式分支分流」。**这个前提是假的**:
`parse_member_decl` 里三条 operator 调用点 (7837 / 8106 / 8241) 全部经由同一个判据,
没有任何分支认领 `CppTok::Kw(CppKw::Operator)` 起始的成员声明 —— 于是整条落到
`Err(Unsupported("class member"))`。

这不是「GCC 恰好踩到的生僻写法」, 而是 [class.conv.fct]/1 的核心形态: **转型函数没有
书写出来的返回类型**, 转换目标属于 operator-function-id 本身, 所以它在类体里**必然**以
`operator` 起手 (`operator machine_mode () const`)。同理 `explicit operator bool ()`
这一 C++11 智能布尔惯用法 (前导 `explicit` 已被判据跳过, 仍是 `p == j`) 今天也全部降级。

修法改判据本身 (`p >= j`)。词法上能作为成员声明首 token 的 `operator` 只有
operator-function-id 一种来源 ([over.oper]/1), 不与 ctor / 成员变量 / 函数指针分支争抢。

### 2. 容错恢复把「下一条成员」一起吃掉 (放大器, 也是误导源)

`skip_to_member_end` 只把 `;` 当边界。带函数体的成员失败时, 它会越过自己的 `}`,
沿 `(` `)` `{` `}` 的平衡计数一路走到**下一条**声明的 `;` 才停 —— 一次降级损失两条成员。
这正是我此前反复二分不出「为什么只丢紧跟其后的那一个」的原因: 丢的从来不止一个,
而诊断只报第一个被引用的。

边界按 [class.mem]/1 的两种成员形态取先到者: 无体声明止于 `;`, **带函数体的定义止于
闭合其最外层 `{…}` 的 `}`** (其后 C++11 允许的空声明符 `;` 一并消费)。

### 实测

| 判据 | 修前 | 修后 |
| --- | --- | --- |
| `/tmp/y2_body_two_statics.cpp` (转换函数带体, 类内首位) | `'a' not found` | 干净 |
| `/tmp/t58.cpp`, `/tmp/v4_convop.cpp` (GCC machmode 原形) | `'includes_p' not found` | 干净 |
| `explicit operator bool ()` (`/tmp` 新夹具) | 降级 Opaque | 登记为 OperatorFn |
| lib 测试 | 2243 passed / 2 failed | **2247 passed / 2 failed** (新增 4 条, 2 条既有失败不变) |
| generator 探针 (`JOBS=3`, 01:53) | 8 pass / 26 fail, 25 例同报 `includes_p` | 8 pass / 26 fail, **错误面全换**: 19 例 `no matching function for call to 'safe_as_a(p_rtx_expr_list)'`, 6 例 `__dcc_template_mode_traits_scalar_int_mode is not a value`, 1 例 `fscanf` OpaqueStmt |

通过数没动 (墙从来不是靠通过数排队的), 但 qualified-name / 类体成员这一整层**已经清空**:
没有任何一例还报「成员找不到」。新榜首 `safe_as_a` 是重载决议/模板候选排除
(`gcc/gensupport.h`、`rtx.h` 一族, 19/26), 下一档从它开始。
次要的 `__dcc_template_mode_traits_scalar_int_mode is not a value` (6 例) 是本档那条
转换函数的**下游**: `mode_traits<scalar_int_mode>` 的 `dyn_cast` 桩里把类别名当值用,
待 `safe_as_a` 之后一起复测。

## D222 + D223 (2026-10-17 02:00–02:35): `[temp.arg.explicit]/3` 部分显式实参 + typedef 在推导中的透明性

D221 清空类体那一层后, generator 榜首换成一条 19/26 的统一错误:

```
no matching function for call to 'safe_as_a(p_rtx_expr_list)': all template candidates
were excluded by substitution failure or unsatisfied constraints
```

`p_rtx_expr_list` 是 dcc 内部键 (`lower.rs:1104` 把 `MangleType::Pointer` 印成 `p_{}`),
不是 GCC 的名字 —— 这条消息里带的是**显式实参表**, 不是实参类型, 排查时不能当证据读。
它是**两个**各自独立的缺陷叠出来的:

### D222 显式模板实参表可以只给前缀

`gcc/is-a.h:262` 的 `template <typename T, typename U> inline T safe_as_a (U *p)`
在 `gcc/rtl.h:1409` 以 `safe_as_a <rtx_expr_list *> (tmp)` 被调用: 只写第一个形参,
`U` 由调用实参推导 ([temp.arg.explicit]/3)。**整族 `is_a` / `as_a` / `dyn_cast` /
`safe_dyn_cast` / `XCT` 都是这个写法。**

`native.rs` 的显式实参分支只调 `normalize_args` → `resolve_args`, 而后者对
「实参不足且无默认」直接 `return None` → 候选全灭 → `note_no_match`。

修在推导机本身: `deduce_args` 拆出 `deduce_args_with_prefix`, 把显式前缀**作为已知绑定
注入**同一条 `collect_bindings` → 默认值 → `resolve_args` 之路。于是
「显式已给出的形参不再推导」与「推导结果与显式值不同即 deduction fails」
([temp.arg.explicit]/3 原文) 都由既有的 `deduced_for` 冲突判定给出, 不新增第二份推导机。
`normalize_args_partial` 只在显式表**短于**形参表时尝试, 全元数与默认实参路径不互抢。

### D223 typedef 名在类型身份层面是**同义词**, 推导看不见

`typedef struct rtx_def * rtx;` 声明的 `rtx tmp`, dcc 的 `infer_expr_ty` 给出的类型是
`Class("rtx")` —— 裸别名, 而不是 `Pointer(rtx_def)`。`U *` 与 `Class("rtx")` 永不合一,
于是纯隐式调用 (`dyn_cast <T> (rtx)`) 与带前缀的调用都推不出 `U`。
[test.deduct.call] 比的是**类型**, 而 [difflib]/1 规定 typedef-name 就是其所命名类型的
同义词, 不是一个新类型 —— 别名在推导前必须折开。

D114 的 `resolve_member_aliases` 正是这条折叠路, 但它只认**成员**别名 (`C::x`),
TU 级 typedef 一律原样返回; 而 D195 早就为引用走查器建了作用域别名表
(`collect_scope_typedefs` → `TplResolver::aliases`), 只是推导这条路没接。
修法是把两处接上: (1) `resolve_member_aliases` 的 `Class(n)` 支在成员别名查不到时
下钻 TU 级别名表; (2) D222 新加的显式实参分支**同样**先折别名再推导 ——
隐式支在 `deduce_for_call` 前就折, 新写的支路一开始漏了, 实测同一份夹具
(`sa11.cpp`) 折前失败、折后通过。
表只收「目标 != 自身名字」的 typedef (`collect_scope_typedefs` 既有约束), 加上
`ALIAS_RESOLVE_DEPTH` 预算递进, 无环。

### 实测

| 判据 | D222 前 | D222 | D222+D223 |
| --- | --- | --- | --- |
| `/tmp/sa` 夹具族 (agent 复现, 全部 g++ 干净) | 13 例报 no matching | 8 例通过 | **12/13 通过** (剩 `sa1` 是另一条墙: `unsupported opaque declaration: template <> inline …` 函数模板显式特化) |
| 运行时对拍 `/tmp/w/sa_rt2.cpp` (`safe_as_a <A*>` + 虚析构基类) | 不可编译 | — | **dcc 运行 `1 42` == g++ `1 42`** |
| lib 测试 | 2247/2 | 2249/2 | 2249 passed / 2 failed (新增 2 条, 既有 2 条不变) |
| generator 探针 (02:34, `JOBS=3`) | 19 例 `safe_as_a(p_rtx_expr_list)` | 同一行不变 (见下) | 8 pass / 26 fail, **18 例键变成 `safe_as_a(p_rtx_insn)`**, 另出现 1 例 `maybe_ne(t_poly_int_n1_ushort, ushort)` |

两条如实记:

1. **D222 单独跑探针没有动排行** —— 因为 D223 才是那条调用实参的类型来源。这提醒:
   显式实参前缀与实参类型推导是**同一条**判定的两半, 只修一半不会有任何外部信号。
2. 探针的 `-fsyntax-only` 手工复现**不算证据**: `genconditions.cc` 在 `-fsyntax-only`
   下静默通过 (native 后端不跑), `-c` 才复现。此前我据此把「最小夹具编过」当成
   D222 前就正常的证据, 是同一类误判 (g++ 也拒绝那份夹具, 见 D221 档同条教训)。

剩下的 18 例: 同一条 `safe_as_a`, 但**实参表达式**的类型推不出 (`infer_expr_ty` → None,
保守拦下不实例化)。榜首因此是「宏展开后的表达式类型推断」而非重载/推导规则, 下一步从
`XEXP` / `JUMP_LABEL` 这一类宏的实际形态查起。

## D224 定位 (2026-10-17 02:36–02:42): 剩下 18 例 —— 一条**确实存在**的数组声明符缺陷, 但**不是**这 18 例的根因

D222/D223 之后 18 例仍报同一条 `safe_as_a(p_rtx_insn)`。给显式实参分支补上
`DCC_TPL_DEBUG` 的两个出口 (实参类型推不出 / 推得出但无候选) 后, 实测:

```
[tpl] safe_as_a: 显式前缀分支实参类型推导失败 (targs=[Pointer { .. to: Class("rtx_insn") }])
[tpl] safe_as_a: 显式实参表无候选 (targs=p_rtx_insn 实参=)
```

⇒ 这 18 例卡在「调用实参表达式的类型推不出」这一保守门上, 不是推导规则问题。
该表达式形态是 `(((insn)->u.fld[7]).rt_rtx)` (`genconditions.i:69677` 等), 其中
`u` 是 `union u { rtunion fld[1]; ... } u;` 这一**内联聚合定义 + 尾随实例名**成员。

### 一条已被夹具证实的独立缺陷 (与本档错误**无关**, 另立任务)

最小夹具 (三条都 g++ 干净):

| 夹具 | 成员写法 | dcc |
| --- | --- | --- |
| `/tmp/sa/v3.cpp` | `Inner in[4];` (已命名类型 + 数组) | 通过 |
| `/tmp/sa/v2.cpp` | `struct Inner {…} in[4];` (内联具 tag 定义 + 数组) | `subscripted value is not an array or pointer` |
| `/tmp/sa/v1.cpp` | `union {…} u[12];` (内联匿名定义 + 数组) | 同上 |

⇒ 类体内「内联聚合定义后跟实例名」这条支路 (D20 分支与匿名聚合支) 只取回**实例名**,
丢掉声明符上的 `[…]` (同族的 `*` / `&` 层级同病), 成员类型退化成标量 `Class(…)`。
这是**一条真实的、独立的**缺陷, 已单列任务; 但见下条, 它不是这 18 例的根因。

### 自我更正: 上面那条被误当成了 18 例的根因

按 GCC 原形写出的忠实夹具 `/tmp/sa/v4.cpp` ——

```cpp
union rtunion { struct rtx_def *rt_rtx; long rtl_int; };
struct rtx_def {
  int code;
  union u { rtunion fld[1]; long hwint[1]; } u;
};
rtunion f(rtx_def *x) { return x->u.fld[0]; }
```

**dcc 编过** (`-c` 成功)。也就是说 `union u { rtunion fld[1]; … } u;` 这一形态
(内联聚合定义 + 标量实例名, 数组在**内层**成员上) 是好的; v1/v2 的失败形态是数组
挂在**外层实例名**上, 与 GCC 这里的写法不同。本档先前把 v1/v2 直接写成 18 例的根因,
是没做忠实性检查就下的结论 (与 D215 档、D221 档记过的同一条教训: 夹具必须逐项保留
原构造的上下文属性, 否则它不是证据)。

18 例的真实卡点**已复现**。忠实最小夹具 `/tmp/sa/v7.cpp` (g++ `-fsyntax-only` 干净,
`dcc -c` 失败, 且带与真机逐字一致的两行 `[tpl]` 出口):

```cpp
union rtunion { struct rtx_def *rt_rtx; long rtl_int; };
struct rtx_def { int code; union u { rtunion fld[8]; long hwint[8]; } u; };
struct rtx_insn : public rtx_def { int iid; };
template <typename T, typename U> inline T safe_as_a (U *p) { return p ? (T) p : (T) 0; }
struct B : rtx_def {};
B *g(const rtx_insn *insn) { return safe_as_a <B *> (((insn)->u.fld[7]).rt_rtx); }
B *h(const rtx_insn *insn) { rtunion t = ((insn)->u.fld[7]); return safe_as_a <B *> (t.rt_rtx); }
```

排除法已做掉三条嫌疑 (都 g++ 干净 + dcc **通过**, 因此都不是根因):
`union u {…} u;` 内联聚合 + 标量实例名 (v4)、`const` 限定指针上的同一条链 (v5)、
数组成员本身 (`rtunion fld[8]` 具名类型 + 数组, v3)。剩下三条同时成立才失败的特征是:

1. 被链的对象 `u` 是**继承来**的成员 (`rtx_insn : public rtx_def`), 不是本类直接成员;
2. 指针是 `const` 限定的 (与 1 的组合未单独验证 —— v5 无继承、v6/v7 有继承);
3. 表达式**直接**作调用实参 (`g`), 而 `h` 这条经由一个具名中间量也同样失败,
   说明 `t.rt_rtx` (结构体成员的指针字段) 这一条也在同一门上。

⇒ 下一步查 `infer_expr_ty` 的 `Member`/`Index` 链在「基类成员 + const 对象」下的解析
(`env.lookup` / `class_fields` 那条), 以及 `rtunion` 这类**联合体别名**字段取出 `rt_rtx`
时的类型归属。判据现成: v7 的两行 `[tpl]` 出口 + `note_no_match`。

## D224 (2026-10-17 02:44–03:12): 字段查找的两个键不合一 —— elaborated tag 与基类链

上一档把 18 例的嫌疑错挂在「内联聚合 + 数组声明符」上 (v1/v2 夹具不忠实, 已在该档更正)。
按调用点逐层重建夹具做排除法 (每条都先确认 g++ `-fsyntax-only` 干净):

| 夹具 | 形态 | 修前 |
| --- | --- | --- |
| v3 `rtunion arr[8];` / G 顶层具名 union + 数组 | 具名类型成员 | 通过 |
| v18 同样的链写在 **return** 位置 | 同链不同语境 | 通过 (假信号: `-fsyntax-only` 不跑 native 后端, 而 return 语境也不走 `infer_expr_ty`) |
| v19 / H 顶层具名 union 的链写在**调用实参**位置 | 具名类型 | 通过 |
| I / K `struct H6 { union nested {…} u; };` 链写在调用实参位置 | **内联嵌套定义**的成员 | 失败 |

给 `field_of` / `Index` 两个推断出口补上 `DCC_TPL_DEBUG` 打印后, 一句话定死:

```
[tpl] field_of miss: bt=union nested owner=Some("union nested") field=fld
```

### 根因 A: 同一个类的两个书写形态用了两个键

声明子写成 elaborated-type-specifier (`union nested` / `struct S`) 时,
`parse_mangle_type` **有意**把 tag 前缀带进 `Class` 的键 (B4: 下游要靠它区分
「首次引入的不完整 tag」与「未声明的名字」); 而 `TplEnv::class_fields` 由
`index_class` 按 `ClassDecl.name` (裸名) 建键。`class_owner_of` 原样返回带前缀的键,
两者永不合一 → 字段查不到 → 整条表达式类型推不出 → 该调用点候选全灭。
修法: `class_owner_of` 用既有真源 `sema::elaborated_tag_name` 归一 (与 D114 的
`resolve_member_aliases` 同一处用法), **不改** parser 的编码 (那是 B4 的输入)。

### 根因 B: 成员只在基类里时不上溯

修 A 之后 v7/v9 仍失败, 出口打印变成 `field_of miss: bt=rtx_insn field=u` ——
`struct rtx_insn : public rtx_def` 一个自有成员都没有, `insn->u` 全靠继承
([class.member.lookup]/1)。`field_of` 过去只查本类键。修法: 沿 `TplEnv::class_bases`
(与 D114 `current_class_chain` 同一张表) 遍历, `seen` 防环; 同一字段在两条路径上
类型不一致判为歧义 → **返回推不出**, 不猜 (与本站「宁可保守拒绝也不静默错值」一致)。

### 实测

- 夹具族 (`/tmp/sa`): 修前 10 通过 / 6 失败 → 修后 **16 夹具全部 g++ 干净且 dcc 通过**
  (I K v19 v7 v9 v5 v4 v3 G H v12 v20 sa2 sa11 t2 t4)。
- lib 测试: 2249 → **2251 passed / 2 failed** (新增 2 条 D224 判据, 既有 2 条不变)。
- generator 探针 (03:07, `JOBS=3`): 8 pass / 26 fail 不变, 18 例的首错键从
  `safe_as_a(p_rtx_insn)` 推进到 `safe_as_a(p_rtx_code_label)` —— 同一族调用点又清掉一层,
  且 `field_of miss` 打印**已消失**, 说明这两条根因确实被覆盖, 剩下的是新形态:
  `opt_mode(...) (实参=)` (0 实参的调用) 与 `traverse_noresize(Argument,Callback) (实参=Argument)`
  (显式 2 个形参、只有 1 个实参键) —— 都带上了同一套出口打印, 下一步直接可读。

方法论记一条: 这轮的进展**全部**来自给保守出口加打印。此前 25 例的错误消息里只有
显式实参表 (`note_no_match` 打的是 `targs`), 看不到实参类型, 更看不到断在哪一步;
`DCC_TPL_DEBUG` 的两个新出口把「推不出」和「推得出但无候选」分开, 才第一次拿到可操作的证据。

## D225 (2026-10-17 03:12–03:33): `this` 是指针 —— 成员函数里的 `this->…` 链整族清空

D224 之后 18 例的首错键推进到 `safe_as_a(p_rtx_code_label)`, 而 `field_of miss` 打印
**已经消失** —— 说明断点不在字段表, 而在链的更上游。给「实参类型推不出」这条出口补上
**实参表达式的 Debug 原文**后, 一条就钉死了:

```
[tpl] safe_as_a: 显式前缀分支实参类型推导失败
      (targs=[Pointer { .. to: Class("rtx_code_label") }]
       实参=Member(BinOp(Index, Member(PtrMember(This, "u"), "fld"), IntLit(7)), "rt_rtx"))
```

即 `this->u.fld[7].rt_rtx`。`CppExpr::This` 那一支过去返回**按值**的
`MangleType::Class(当前类)`, 而 [class.this] 规定 `this` 是 "pointer to cv T" 的 prvalue。
`CppExpr::PtrMember` 的匹配是 `match bt { Pointer { to } => field_of(..), _ => None }` ——
按值的类类型落在 `_` 上, 于是**类体内内联成员函数**里凡是 `this->x` 进模板调用实参位置的
都推不出类型。GCC 的 `rtx_jump_insn::jump_target ()` / `rtx_insn_list::next ()` 一族
(`is-a.h` 全部调用点都在成员函数里) 因此整族候选全灭。

修法一处: `This` 返回 `Pointer(Class(当前类))`。`ThisMember` (非限定 `x` 直接命中成员名)
是另一支, 不经这个类型, 不受影响; cv 位不在这里补 (`TplEnv::class` 只记类名)。

### 实测

- 新判据 `/tmp/sa/v22.cpp` (成员函数里 `this->u.fld[7].rt_rtx` 作模板调用实参): g++ 干净, dcc 通过。
- lib 测试: 2251 → **2252 passed / 2 failed** (新增 1 条, 既有 2 条不变; 无回归)。
- generator 探针 (03:32, `JOBS=3`): 8 pass / 26 fail 总数未变, 但 **`safe_as_a` 一族 19 例全部消失**,
  榜首换成 18 例的

  ```
  identifier '__dcc_template_mode_traits_scalar_int_mode' is not a value
  (它登记的类别是 class; 使用点: __dcc_tplfn_dyn_cast_280_scalar_int_mode)
  ```

  其余: `vec_safe_space(...)` 5 例 (各不相同的 `r_p_t_vec_*` 实参键)、`maybe_ne` 1 例、
  `fscanf` 逗号式 OpaqueStmt 1 例。

`__dcc_template_*` / `__dcc_tplfn_*` 是 dcc 单态化后的 C 链接名, 这条错误的意思是:
`dyn_cast<T>` 的实例体里把「类」身份的名字当**值**用 —— 即 `mode_traits<X>::…` 这类
依赖名的**取值**路径没走通 (task #19/#28 的近亲)。下一档从 `genconstants.cc` 的最小式起。

## D232 (2026-10-17 03:35–03:56): 嵌套 enum 是**成员类型名** —— `typename C<T>::E (x)` 是函数式转换

D225 之后榜首 18 例换成
`identifier '__dcc_template_mode_traits_scalar_int_mode' is not a value (它登记的类别是 class; 使用点: __dcc_tplfn_dyn_cast_280_scalar_int_mode)`。

忠实复现 `/tmp/sa/m3.cpp` (逐字照 `gcc/machmode.h` 抄: 主模板里 `enum from_int { dummy = MAX_MACHINE_MODE };`
+ `machine_mode` 特化 + `scalar_int_mode::from_int` typedef + `dyn_cast` 体里的
`return T (typename mode_traits<T>::from_int (m));`) —— g++ `-fsyntax-only` 干净,
dcc 报错与真机**逐字一致**。排除法钉死到 enum 这一位:

| 夹具 | `mode_traits<T>` 里的 `from_int` | g++ | dcc |
| --- | --- | --- | --- |
| `/tmp/sa/m5.cpp` | `typedef machine_mode from_int;` | 干净 | **通过** |
| `/tmp/sa/m3.cpp` | `enum from_int { dummy = … };` | 干净 | `… is not a value` |

⇒ 根因只有一处: 取「类作用域里的类型成员」的**唯一真源**
[`TemplateRegistry::class_alias_target`](../src/cpp/template.rs) 只认 `CppDecl::Typedef`
(以及成员别名模板), 完全不看 `CppDecl::Enum`。而 [dcl.enum]/2 规定带标识符的
enum-specifier 把该标识符引入为**类型名** —— 写在类体里它就是成员类型名, 与 typedef 同
一地位。[expr.type.conv] 的函数式转换 `typename C<T>::E (x)` 因此取不到目标类型,
调用点退化成品名当值用的硬错。

修法: `class_alias_target` 的空实参分支加一条 `CppDecl::Enum` → `MangleType::Class(名字)`,
键的书写沿用 [`resolve_links`] 对嵌套类同一约定 (嵌套类型按自己的名字登记)。
`instance_typedef` 与链式解析都走这条真源, 所以一处改动同时覆盖两段与多段形态。

### 实测

- `/tmp/sa/m3.cpp`: 修前报错 → 修后 `-c` 通过。
- 运行时对拍 `/tmp/sa/m6.cpp` (带 `main`, 打印 `dyn_cast` 结果的 mode): **dcc `0` == g++ `0`**。
- lib 测试: 2252 → 2253 passed / 2 failed (新增 1 条 `d232_…`, 既有 2 条不变; 无回归)。
- generator 探针 (03:55): 8 pass / 26 fail 总数不变, 但 18 例的
  `__dcc_template_mode_traits_… is not a value` **全部消失**; 新榜首 19 例是同族的另一张表:

  ```
  'from_int' not found in qualified name (完整路径 scalar_mode::, 限定符解析为类别名 'scalar_mode')
  ```

  即 `machmode.h:495` 的 `class scalar_mode { typedef mode_traits<scalar_mode>::from_int from_int; … }`
  —— 普通类 (非实例) 的**限定成员查表**这一侧还没有同样的类型成员口径 (sema 的类成员符号表,
  与刚修的注册表是两张表)。次席: `vec_safe_space(…)` 5 例 (GCC 自己 `vec.h` 的
  变参模板调用) 与 `maybe_ne` / `fscanf` 逗号式各 1 例。

## D232 后续 (2026-10-17 03:55–03:58): 新榜首 19 例 = **模板-id 打头的限定类型 id 在 sema 符号表里无处可解**

D232 之后榜首换成 (19/26)

```
'from_int' not found in qualified name (完整路径 scalar_mode::, 限定符解析为类别名 'scalar_mode')
```

来源 `gcc/machmode.h:495` 的 `class scalar_mode { typedef mode_traits<scalar_mode>::from_int from_int; … }`
被 `:604/:608` 以 `return scalar_mode::from_int (mode_inner[mode]);` ([expr.type.conv] 函数式转换) 使用。

用两条**只差一层别名**的 g++ 干净夹具把它钉死 (实测命令与结果):

| 夹具 | 写法 | g++ | dcc |
| --- | --- | --- | --- |
| `/tmp/sa/m8a.cpp` | `mode_traits<scalar_mode>::from_int (v)` (直接用模板-id 的类型成员) | 干净 | **通过** (D232 的注册表链解析) |
| `/tmp/sa/m8b.cpp` | `scalar_mode::from_int (v)` (经类内 typedef 转一手) | 干净 | `not found in qualified name` |

⇒ 断点不在 [expr.type.conv] 的出口, 而在**成员 typedef 的登记**:
`sema.rs:12063` 的 `CppDecl::Typedef` 臂先 `convert_type(target)`, 失败时**只**对
`MangleType::Class(t)` 且 `t` 含 `::` 的形态补一个 `CxxType::Dependent(t)` 占位。
本例的 target 是「模板-id + 成员」形状 (`TplMember` / `Template{..}` + tail), 既过不了
`convert_type`, 也不属于那条 `Class(t)` 兜底 → **这条成员别名根本没进符号表**, 于是
`scalar_mode::from_int` 查无此名。

引用侧的链式展开 (`sema.rs:4560-4578`) 本身是能吃的: 它把 `qname` 在最后一个 `::` 处
拆开再问 `resolve_nested_type_name(owner, member)` —— 但对
`resolve_nested_type_name("mode_traits<scalar_mode>", "from_int")` 它只按
`s.name == "mode_traits<scalar_mode>" && kind == Class` 找符号, 而实例类的符号名是
`__dcc_template_mode_traits_…` (在 native 的 `inst_cache` 里), **sema 这一侧没有
「模板-id → 实例」的换算**。

因此这是两处、且只有两处的工作 (顺序不能反, 缺任何一处都不会有外部信号):

1. `sema.rs:12078` 的兜底从「只有 `Class(t)` 带 `::`」放宽到「任何解不出的 target 都按
   原文存 `Dependent(mangle_type_to_text(target))`」—— 不新增静默丢失这一类。
2. `resolve_nested_type_name` 在**限定符是 template-id** 时改问注册表链解析真源
   (`TemplateRegistry::resolve_type_chain` / `instance_typedef`, 即 D212+D232 那一条),
   这是 sema 符号表与 native 实例表之间缺的那座桥。

`m8a`/`m8b` 这对夹具是现成判据 (改完必须两条形都绿, 且 `/tmp/sa/m3.cpp` 与
`/tmp/sa/m6.cpp` 运行时 `0` == g++ 不许退化)。

## D233 (2026-10-17 04:16–04:53): 「自指 typedef」的判据是**作用域同一性**, 不是拼写相同

### 先纠正上一条 (D232 后续) 我自己的归因

上一块断言「这是两处、且只有两处的工作」—— **两处都不成立**, 现按实测撤回:

1. 我把 `DCC_D233_TRACE` 打出来的 `Typedef(from_int<-Class("from_int"))` 读成了
   「parser 把嵌套名限定符截掉了」。用一个临时单测直接打印 `parse_top_level()` 的
   类体成员, 真相是 parser **完全正确**:
   `Typedef { target: TplMember{ name:"mode_traits", args:[Class("scalar_mode")],
   tail:[TplSegment{"from_int"}] }, name:"from_int" }`。
   那个 `Class("from_int")` 是**展开器/`convert_type` 走完
   `TemplateRegistry::resolve_type_chain` 之后的结果** (D212/D232 的登记约定:
   嵌套 enum/嵌套类按**自己的名字**作键), 不是解析产物。
2. 因此「sema 符号表缺 template-id → 实例的桥」也不成立 —— 链解析在 sema 问
   `convert_type` 之前就已经把目标交出来了。上一轮照这条假设改的
   `resolve_nested_type_name` 实测**墙纹丝不动**, 已整体 revert。

### 真根因 (一行判据)

`sema.rs` 类体成员 `CppDecl::Typedef` 臂里的
`self_forward_decl = matches!(target, Class(t) if !t.contains("::") && t == name)`
只比**拼写**。GCC `gcc/machmode.h:486` 的
`class scalar_mode { typedef mode_traits<scalar_mode>::from_int from_int; }`
其链解析结果恰好就是 `Class("from_int")` —— 别名名与目标名同拼写, 于是这条**真实**
的成员别名被当成 `typedef struct X X;` 那样的空声明**静默丢掉**, 引用点
`scalar_mode::from_int (v)` ([expr.type.conv]) 在类作用域查无此名。

C++ 侧的判据本来就不是拼写: `typedef struct X X;` 之所以什么也不声明, 是因为
限定符为空、`X` 在**同一个作用域**里就是本类自己 (injected-class-name); g++ 对
`class X { typedef struct X X; }` 直接报 `‘X::X’ has the same name as the class in
which it is declared` (实测 `/tmp/d233/q1.cpp`)。所以把守卫改成
「目标不带 `::` ∧ 与别名同名 ∧ **该名字就是本类自己**」, 两条语义各归其位:

| 夹具 | 写法 | g++ | dcc |
| --- | --- | --- | --- |
| `/tmp/sa/m8a.cpp` | `mode_traits<scalar_mode>::from_int (v)` | 干净 | 通过 (改前也通过) |
| `/tmp/sa/m8b.cpp` | `scalar_mode::from_int (v)` 经成员别名转一手 | 干净 | **改后通过** |
| `/tmp/d233/p3.cpp` | 非模板版 `typedef Outer::E E;` + `Use::E(0)` | 干净 | 通过 (说明丢的只是链式那一支) |
| `/tmp/d233/q1.cpp` | `class X { typedef struct X X; }` | **报错** (C++ 本就禁止) | 仍按空声明跳过 |

判据落点 [src/cpp/sema.rs:12063](file:///root/dcc/src/cpp/sema.rs#L12063),
回归测试 `cpp::native::tests::d233_member_typedef_named_like_its_target_is_registered`
与 `…self_forward_declaring_member_typedef_is_still_skipped` (一正一反, 后者锁住守卫
不被整条删掉)。

### 度量 (二进制 md5 前缀 2873bc90, 共享 `target/release/dcc`)

- 单测 `cargo test --release --lib -- --test-threads=1`: **2255 passed / 2 failed**
  = 基线 2253/2 + 本次新增 2, 两条失败仍是老的
  (`cpp::sema::tests::member_access_on_reference_param_drives_instantiation`、
  `ssa_gvn::tests::gvn_reuses_prior_add`) —— **零回归**。
- `/tmp/sa/m6.cpp` 运行时输出 `0` == g++ 的 `0`; m3/m5 编译干净。
- generator 探针 (JOBS=3, 34 只): 仍 **8 通过 / 26 失败**, 但**墙换了一整面** ——
  `from_int` 那条首错**归零** (原 19 例)。降级在首个硬错即止 (任务 #23), 所以清掉
  一面墙表现为「这些 TU 露出下一面墙」而不是计数上涨。新榜首:
  14 × `unsupported opaque declaration: 4];` (即任务 #31: 内联聚合/实例声明符上的
  数组层被丢)、6 × `no matching function for call to 'vec_safe_space(…)'`、
  5 × `unsupported opaque declaration:  vnull vNULL{ };`、1 × `maybe_ne(…)`、
  1 × `fscanf` 逗号表达式 OpaqueStmt。

## D234 (2026-10-17 05:00–05:25): 内联聚合定义之后是 **init-declarator-list**, 不是一个裸名字

D233 之后 generator 榜首换成 14 例
`unsupported opaque declaration: 4];`。用 `DCC_PARSE_TRACE` 直接钉到源位置
(`genmddump` 的展平流 34893:10), 真身是 `gcc/optabs-tree.h` 的

```cpp
struct stringop_algs {
  const enum stringop_alg unknown_size;
  const struct stringop_strategy { constexpr stringop_strategy (...) : … {} …; } size [4];
};
```

先用 g++ 干净的夹具把范围量出来 (`/tmp/d233/h*.cpp`, `g*.cpp`) —— 墙比「数组层」宽得多:

| 形态 | g++ | dcc (改前) |
| --- | --- | --- |
| `struct i {…} gs;` (全局, 标量) | 干净 | 通过 |
| `struct i {…} gv[4];` (全局 + 数组) | 干净 | **Opaque `4];`** |
| `struct i {…} a, b;` (全局 + 逗号续列) | 干净 | **Opaque ` b;`** |
| `struct inner {…} size;` (类内 + `const`) | 干净 | **Opaque `;`** |
| `struct inner {…} size [4];` (类内 + 数组) | 干净 | **Opaque `4];`** |
| `struct i {…} v{};` (全局 + 花括号初值) | 干净 | **Opaque `{};`** |

三条各自独立、又都指向**同一个缺失概念**: 「聚合定义后面那一段是声明符列表」。
落点 (全部复用既有真源, 没有新写第二份声明符语法):

1. [src/cpp/parser.rs:14082](file:///root/dcc/src/cpp/parser.rs#L14082)
   `parse_global_var_decl` 的 D32 支早就把内联定义后的列表交给
   `finish_global_var`; 顶层分流入口
   [`emit_top_aggr`](file:///root/dcc/src/cpp/parser.rs#L7351) 却没有 (它只取
   `parse_aggr_decl_impl` 的第三返回值 = 一个裸 Ident)。现在名字后面若还有
   `[`/`,`/`=`/`{`, 整条交回 `finish_global_var`。
2. [src/cpp/parser.rs:11003](file:///root/dcc/src/cpp/parser.rs#L11003)
   `parse_member_var` 的类型主体现在认内联聚合定义 (含 `*` 层), 类定义与字段
   **并列返回** 且排在前面; 没有声明符时 (`struct T {…};`) 只发类。`parse_member_decl`
   里 D18/D20 那条「只吃第一个名字」的支路删除, 交回这一真源。
3. [src/cpp/sema.rs:11131](file:///root/dcc/src/cpp/sema.rs#L11131) 新增
   `collect_byval_class_names`: 第 0 遍「被按值引用的嵌套类要前置构建」必须**穿过数组层**
   ([dcl.array]/2 数组只有元素类型完整时才完整), 否则字段类型 `Array(Class("nested"),4)`
   的 `nested` 不被 hoist, 报 `invalid use of incomplete type 'nested'` —— 这是修完
   parser 之后立刻露出的第二层, 属同一语义 (D20 的判据写窄了)。
4. `finish_global_var` 的 declarator 现在接受名字后**直接**跟 braced-init-list
   ([dcl.init]/16, `T v{…};` 与 `T v = {…};` 同义) —— 这就是 5 例
   `unsupported opaque declaration:  vnull vNULL{ };`。仍复用 `parse_init_list`。

**语义判据 (不只是「能编过」)**: `/tmp/d233/lay1.cpp` 同时打印
`sizeof(nested)/sizeof(outer)/sizeof(pair)` 与每个字段的**实际偏移**再加一次下标求值,
g++ 与 dcc (dcc 出 .o + 宿主链) 逐字节一致:

```
gcc = 4 8 56 0 4 20 44 52 0
dcc = 4 8 56 0 4 20 44 52 0
```

度量: 单测 **2258 passed / 2 failed** = 基线 2253 + 本次 5 条新判据
(2 条 D233 + 3 条 D234), 两条失败仍是老的
(`cpp::sema::tests::member_access_on_reference_param_drives_instantiation`、
`ssa_gvn::tests::gvn_reuses_prior_add`) —— 零回归。

generator 探针 (二进制 md5 前缀 ac6f62dd, JOBS=3, 34 只): 仍 **8 通过 / 26 失败**,
但 `unsupported opaque declaration: 4];` (14 例) 与
`unsupported opaque declaration:  vnull vNULL{ };` (5 例) **双双归零**, 榜首换成
16 例 `base class '__dcc_template_vec_p_char_va_heap_va_heap_default_layout' is incomplete`
(`gcc/vector.h` 的 `vec<T, VA_heap, VA_heap_default_layout>` 三元组: 作基类的
**成员类模板实例**没有被实例化/标完整), 加 2 例 `member 'iterate' not found`、
6 例各自的 `no matching function` (`vec_safe_space` / `maybe_ne` 实参推导) 等。
(降级在首个硬错即止 —— 任务 #23; 所以清掉一面墙表现为「露出下一面」而非计数上涨。)

## D235 (2026-10-17 05:38–05:52): 成员 typedef 的限定名必须折成**它的目标类型**再算模板身份

D234 之后榜首 16 例:

```
base class '__dcc_template_vec_p_char_va_heap_va_heap_default_layout' is incomplete
```

`DCC_NTF_TRACE=1` 一眼定死 (夹具 `/tmp/d233/v1.cpp`, g++ 干净):

```
[ntf] default_at vec slot=2 bound=[p_char,va_heap] raw=A_default_layout sub=va_heap_default_layout -> folded=va_heap_default_layout (UNCHANGED)
[ntf] fill_template_id vec written=[p_char] -> normalized=[p_char,va_heap,va_heap_default_layout]
[ntf] pick_partial vec written=[p_char,va_heap,va_heap_default_layout] -> matched=[p_char,va_heap,va_heap_default_layout]
[ntf]   partial vec params=[T] patterns=[formal(T),concrete(va_heap),concrete(vl_ptr)]
```

真源 `fill_template_id` 把**形参名**代入了 (`A` → `va_heap`), 却没有把代入后得到的
**限定成员 typedef** 还原成它的目标: `gcc/vec.h:286` 的
`struct va_heap { typedef vl_ptr default_layout; }` 说明 `va_heap::default_layout`
**就是** `vl_ptr` ([difflib]/1 同义性, [temp.arg.type] 实参身份)。于是
`vec<char*>` 的第三段停在别名上, 而偏特化按 `vl_ptr` 书写 ⇒ `concrete(vl_ptr)` ≠
`concrete(va_heap_default_layout)` ⇒ **偏特化永不匹配**, 实例名与实体各成一份:
一处报 `base class … is incomplete` (16 TU 首错), 一处报 `member not found`
(`ptr_only` 退到主模板外壳)。

修在三处, 全部落在既有唯一真源上, 没有新增第二条口径:

1. `TemplateRegistry` 新增 `member_typedefs: HashMap<限定名, 目标>`
   ([src/cpp/template.rs:573](file:///root/dcc/src/cpp/template.rs#L573))。它与
   `type_aliases` **分开记账**: 后者的键是命名空间作用域别名并带短名回退, 而不同包围类
   里的同名成员 typedef 是两个不同的名字, 不能共用那条回退。
2. `index_plain_class_rec` 登记普通类时顺手记下类体内每个 `Typedef`, 键形与
   `plain_classes` 同规 (全限定 + `Owner::member` 两种), 先登记者赢。
3. `fold_arg` 的 `Class(n)` 臂: `n` 含 `::` 且命中这张表时**回到本函数**再折目标
   (`depth+1`, 环由 `MAX_FOLD_DEPTH` 兜)。放在 `fold_arg` 而不是 `default_at`, 是因为
   折叠是「key / 特化匹配 / 实例命名 / typedef 展开」共用的唯一入口 —— 使用点手写
   `vec<char*, va_heap, va_heap::default_layout>` 与省略式必须是同一个类。

判据: `cpp::native::tests::d235_member_typedef_default_argument_is_resolved_before_spec_matching`
(端到端, 改前 `base class … is incomplete`, 改后通过)。
`[ntf] normalized=[p_char,va_heap,vl_ptr]` 且 `pick_partial` 命中偏特化 —— 这两行是
本修复的直接证据。

**顺带查清但与本缺陷无关的一条** (实测 `/tmp/d233/v3.cpp`: 默认实参写成裸 `vl_ptr`,
不含任何 typedef, 因此与 D235 无因果关系, 改前改后同错):

```
base class '__dcc_template___dcc_template_vec_p_char_va_heap_vl_ptr_p_char_va_heap_vl_embed' not found
```

偏特化体里的基类 `vec<T, va_heap, vl_embed>` 被再实例化时, **模板名**用的是那份偏特化
自己的实例名 (`__dcc_template_vec_…`), 于是前缀叠了两层。这是「实例的基类子句要按
*原模板* 名重新求实例」这一条独立空缺 (任务 #34)。

度量: 单测 **2259 passed / 2 failed** (基线 2258 + 本次 1 条新判据, 两条失败仍是老的);
`/tmp/d233/lay1.cpp` 布局差分不变 (`4 8 56 0 4 20 44 52 0`);
m8a/m8b/m3 夹具不退化。generator 探针 (二进制 md5 前缀 8b2f3041, JOBS=3, 34 只):
计数仍 **8 通过 / 26 失败** (降级在首个硬错即止), 但
`base class '… va_heap_default_layout' is incomplete` 的 **16 例全部消失** (归零),
`member 'iterate' not found` 的 2 例也一并归零; 榜首整合成一族
**22 例 `no matching function for call to
'vec_safe_space(r_p_t_vec_p_char_va_heap_vl_embed, uint)'`** (+1 例 `vec<int,…>`) ——
即 `vec` 的实例身份修对之后, 下一步卡在「`vec_safe_space` 对一个 `vec<char*>` 的
**基类实例** (`vl_embed`) 做模板实参推导」。这一族与任务 #34 (实例基类子句按
*原模板* 名重新求实例, 现在叠成 `__dcc_template___dcc_template_…`) 是同一片阵地。

## D236 (2026-10-17 06:01–06:13): 注入类名只指**本特化**, 且仅在不带实参表时

D235 之后 `/tmp/d233/v1.cpp` 露出下一层:

```
base class '__dcc_template___dcc_template_vec_p_char_va_heap_vl_ptr_p_char_va_heap_vl_embed' not found
```

`substitute_base_specs` (真源) 把基类**模板名** `vec` 也过了一遍替换表, 而 M51 往表尾
追加的正是「注入类名 → 本特化实例名」。于是偏特化体里的
`struct vec<T, va_heap, vl_ptr> : public vec<T, va_heap, vl_embed>` 的基类名被换成
*本特化自己* 的实例名, 下游 `instantiated_class_name` 再按实参表加一层前缀 ⇒
双层前缀的幽灵实体。C++ 的界线是现成的: [temp.names]/1 写成 `vec<…>` 的是
**template-id**, 指主模板; [class.name]/2 的注入类名**只在不带实参表时**指本特化。
修法即把这条界线写进替换 (只有裸名基类才允许被换成绑定的类名),
判据 `/tmp/d233/v3.cpp` (默认实参写成裸 `vl_ptr`, 不含任何 typedef ⇒ 与 D235 无因果)。

夹具 v1/v2/v3 全绿, 端到端测试
`cpp::native::tests::d236_base_template_id_is_not_renamed_to_the_derived_instance_name`
还顺带要求「经两层基类拿到继承成员」(`this->embed_only`) 成立。
单测 **2260 passed / 2 failed** (同一批老失败, 零回归); 探针 (二进制 003c3f6f)
仍 8/26 通过, 榜首 22 例不变 —— 本修复解掉的是**实例继承链的名字**, 而那 22 例卡在
另一处: 调用点把 `auto_vec<char*>` 这个**声明类型**算成了它的基类实例
(`vec_safe_space(r_p_t_vec_p_char_va_heap_vl_embed, uint)` 里的 `vl_embed` 应当是
`vl_ptr`), 记为任务 #35。

## D237 (2026-10-17 06:14–06:26): 推导用的是**表达式的类型**, 引用实参要先剥一层

D236 之后榜首 22 例:

```
no matching function for call to 'vec_safe_space(r_p_t_vec_p_char_heap_vl_embed, uint)':
all template candidates were excluded by substitution failure or unsatisfied constraints
```

先按 GCC 源码把形状读准 (`gcc/vec.h`): 被调 `:676` 是
`template<typename T, typename A> bool vec_safe_space (const vec<T, A, vl_embed> *v, unsigned)`,
调用点 `:715` 在 `vec_safe_reserve (vec<T, A, vl_embed> *&v, …)` 的体里 ——
**实参的声明类型是「指针的引用」, 形参是「指针」**。

两条候选原因用**只差一个限定符**的夹具分开 (都先过 g++):

| 夹具 | 形参 | 实参 | dcc (改前) |
| --- | --- | --- | --- |
| `/tmp/d233/cv5.cpp` | `vec<T,A,vl_embed> *` (无 const) | `… *&` | **no matching function** |
| `/tmp/d233/cv4.cpp` | `const vec<T,A,vl_embed> *` | `… *&` | no matching function |

⇒ 与 `const` 无关, 缺的就是 [temp.deduct.call]/1-2 那条: 参与推导的是表达式的类型,
而左值的那是**它所指对象**的类型, 引用只是别名。`collect_bindings` (P↔A 的唯一真源)
过去只有「形参是引用」的两个方向 (`Reference`↔`Reference`、`Reference`↔值),
「值形参 ← 引用实参」这一支落进 `_ => {}` **什么都不绑** ⇒ 推不出 T/A ⇒ 候选全体被
当成替换失败剔除。修在该函数入口: 形参不是引用时剥掉实参的首层引用再比结构;
形参是引用 (`T&`/`const T&`/`T&&`) 时原样保留 (转发引用要让 `T` 吃掉引用那一层)。

判据 `cpp::native::tests::d237_deduction_strips_argument_reference_for_non_reference_parameter`
(g++ 干净的同形夹具 `/tmp/d233/cv7.cpp` 手工对测亦通过)。
**纠正任务 #35 最初的假设**: 这不是「派生实例被当成基类实例」—— 报错里出现的
`vl_embed` 恰恰是 `vec_safe_space` 形参**本该**有的类型 (调用点传的就是 `…vl_embed>*&`),
真正的缺陷在推导侧。剥掉引用后 cv4/cv5 一起前进到下一层:
`invalid use of incomplete type '__dcc_template_vec_p_char_heap_vl_embed'` ——
即「穿过指针引用实例成员」时那个实例从未被要求实例化 (D195 把指针使用一律判成
`Need::Deferred`, 而 [temp.point]/8 要求**需要完整类型的使用点**触发实例化),
记为任务 #36。

度量: 单测 **2261 passed / 2 failed** (基线 2260 + 本次 1 条, 两条老失败不变, 零回归)。
generator 探针 (二进制 md5 前缀 52e05729, JOBS=3, 34 只): 计数仍 8/26 (首错即止), 但
`no matching function for call to 'vec_safe_space(…)'` 一族 **22 例 → 2 例**;
新榜首 21 例
`base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete` —— 即
`class auto_vec : public vec<T, va_heap>` (`gcc/vec.h:1655`) 的**基类实例本身**没有被
建成完整类型 (D235 之后这个基类的键已经正确归一到 `…_vl_ptr`)。连同上面那 2 例
`invalid use of incomplete type '…_vl_embed'`, 现在整片阵地是同一个问题:
**「需要完整类型的使用点」没有触发实例化** —— D195 把指针/别名/基类之类的位置一律
判成 `Need::Deferred` (那一侧的语义是对的: 声明指针不要求完整), 但要求完整的使用点
([temp.point]/8) 必须把实例**建出来**, 而 `resolve_type_chain`/`instance_class_of`
明写「只查不造」(template.rs:2735 一带)。记为任务 #36/#37。

## D238 (2026-10-17 06:38–06:44): 「基类不完整」的诊断必须点出**派生类**

新榜首 21 例只有半句话: `base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete`
—— 不说是**谁**在派生它。手写夹具两轮都没命中 (`/tmp/d233/inc1.cpp`、`inc3.cpp` 都绿,
分别试了「基类在前/在后」与「非类型形参 N 带默认」), 说明触发条件在真实语料的某个细节上,
而只看这一行无法二分。改成

```
base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete (派生类 '__dcc_template_auto_vec_p_char_n0')
```

(`sema.rs:4869` `parse_base_specs` 多收一个 `derived`, 两个调用点都传 `class_decl.name`)。
一句诊断直接把问题钉成可下手的形状:

* 派生者 = `auto_vec<char*, 0>` 的实例 (`gcc/vec.h:1655`, 其前置声明 `:1534` 带
  `size_t N = 0` 而定义处把默认注释掉了 —— 与 D208 的「默认只写在声明上」同一形态);
* 被派生者 = `vec<char*, va_heap, vl_ptr>` 的实例, 且 `DCC_NTF_TRACE` 证明它**确实被
  实例化过** (`instantiate_class vec wrote=[p_char,va_heap,vl_ptr]` → `-> PARTIAL SPEC`),
  所以这不是「没造」而是「造了却没在该派生点被登记成完整类型」—— 发射序/完整性
  传递的问题 (任务 #37), 不是名字计算的问题。

单测 **2261 passed / 2 failed** 不变 (没有任何测试断言这条旧文案)。

## D239 (2026-10-17 06:45–06:56): 已存在的实例也要记**依赖边**, 否则发射序把派生类排在基类之前

D238 的诊断给出成对的实体名之后, 手写夹具 (`inc1`/`inc3`) 仍不复现, 于是直接在展开器里
加一条发射序 trace (`DCC_TPL_DEBUG` 的 `[tpl] emit#…`) 看真实语料:

```
out#56  anchor=2556  __dcc_template_auto_vec_p_char_n0   bases=[vec]
out#117 anchor=4802  __dcc_template_vec_p_char_va_heap_vl_embed
out#120 anchor=4802  __dcc_template_vec_p_char_va_heap_vl_ptr
```

派生类比它的基类**早发出** 64 个位置。根因不在名字计算 (`instance_class_name` 与 sema
算出的名字一致), 而在**依赖边**: `collect_template_refs_from_*` 对已经入过表的 key
整棵子树跳过 (M51 为 899 层 `Wrap<…>` 加的复杂度短路), 这一跳过同时省掉了
「把它记成本项的依赖」—— 而 `emit_order` 唯一的排序依据就是 `deps`。
「基类指向一个早已实例化好的类」因此没有任何边, 拓扑序就按创建先后把派生类排在前面,
sema 按声明序构建到派生类时基类还只有前置符号 ⇒
`base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete`
(generator 21/26 TU 首错)。

修在展开器主循环 (取完 refs 并实例化之后): 若本项是实例化的类体, 逐个基类用
`instance_class_name` 真源算出它该指向的实例, 在 `out` 里找到下标记入 `pending`
(自环与重复边都不加)。这条边只补依赖关系, 不改任何名字、不额外实例化, 所以对既有
路径零语义变化。trace 复核新序:

```
emit#61 __dcc_template_vec_p_char_va_heap_vl_embed
emit#64 __dcc_template_vec_p_char_va_heap_vl_ptr
emit#65 __dcc_template_auto_vec_p_char_n0   bases=[vec]
```

`genattr.cc` 因此越过了这一面墙, 首错前进到
`base class '__dcc_template_int_traits_wide_int_storage' not found`
(`gcc/wide-int.h` 的另一条基类链, 任务 #38)。

诚实记录两点: (1) 本修复**没有**最小复现夹具 —— 我按「基类实例晚于派生类被创建」构造的
两份手写样例 (`/tmp/d233/inc1.cpp`、`inc3.cpp`) 在改前改后都通过, 说明触发还需要真实
语料里的队列交错; 因此这里的证据是真实 TU 的首错移动 + 上面那三行 trace,
判据面是探针排行。(2) 常驻 trace 只在 `DCC_TPL_DEBUG` 下打印, 默认零开销。

度量: 单测 **2261 passed / 2 failed** (与 D238 同基线, 零回归)。
generator 探针 (二进制 md5 前缀 32e0a045, JOBS=3, 34 只): 仍 8 通过 / 26 失败, 但
`base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete` 的 21 例与
`invalid use of incomplete type '…_vl_embed'` 的 2 例**全部归零**; 新榜首 24 例
`base class '__dcc_template_int_traits_wide_int_storage' not found` —— 另一条基类链
(gcc/wide-int.h), 说明「发射序/完整性」这一面已整片让开, 前进到「基类实例根本没被
创建」那一类 (任务 #38)。

## D240 (2026-10-17 07:12–07:46): 实例的**作用域归属**不得被锚点上收抹掉

D239 之后榜首 24 例 `base class '__dcc_template_int_traits_wide_int_storage' not found`
(来源 `gcc/wide-int.h:1163` 与 `:1745` 两条显式特化, 后者派生自前者)。手写夹具
`/tmp/d233/it1.cpp` (无命名空间) 与 `it2.cpp` (单个 `namespace wi` 块) **都过**, 说明触发
条件不在「特化派生自特化」本身。

真判据来自把 D239 的发射序诊断补全 (① 无基类的实例也要打, ② 基类打印实参
`name<args>`, ③ 打印**落位作用域链** `top=`/`ns=`), 再用 D238 的「报错必须点名派生类」
推广到 `not found` 这一支:

```
emit#0  anchor=394 top=394 ns=[wi@0] __dcc_template_int_traits_wide_int_storage        bases=[]
emit#8  anchor=394 top=411 ns=[]     __dcc_template_int_traits_trailing_wide_int_storage bases=[int_traits<wide_int_storage>]
```

基类实例**明明发出了**, 且在派生类之前 —— 但它的链让它沉进 `namespace wi` 体内,
而派生实例因为 `emit_order` 把锚点从 411 上收到 394 (`p.top != eff[n]`), 按当时的规则
**整条链作废**、落到顶层。顶层的非限定查找命中不了 `wi` 体内的类 ⇒ `not found`。
顺序没错、名字没错, 错的是**两个实体的可见作用域被拆开了**。

夹具 `it4.cpp` (= 三条分别重开的 `namespace wi` 块 + 远一点的全局使用点) 精确复现,
`g++ rc=0` / `dcc` 同一条 24-TU 错误。

真源在 `native.rs::finalize_out` 那条 `if p.top != eff[n] { p.ns.clear() }`。链记录的
是 [basic.scope.namespace] 的事实 —— **显式特化是它所限定的那个命名空间的成员**,
与实例落在哪个顶层下标无关; 而「按链下沉是否安全」早已由 `merge_instantiated` 的闸门
`is_named_namespace_at` **逐段**校验 (落位槽必须是同名命名空间声明, 否则退回顶层落位,
即清链后的旧行为)。所以清链是**多余的保守**, 它抹掉的正是 C++ 要求保持的东西。
改成保留链、体内下标与 `top` 同构地按依赖收紧 (`eff_local`, 同桶内靠稳定排序保持
被依赖者在前)。

判据 (全部实跑):

| 项 | 结果 |
| --- | --- |
| `it4.cpp` | `g++ rc=0`; dcc 修前 `base class '…' not found`, 修后 `wrote it4.o` |
| `it5.cpp` 端到端语义 | g++ 与 dcc 同为 `256 1 7 42 4 0` (继承来的 `precision`、`is_sign_extended`、基类字段 `base_field` 偏移 0、`sizeof` 4) —— 不是「编过了」而是继承真的成立 |
| 发射序牙齿 | `emit#1 anchor=114 top=115 ns=[wi@0]` ⇒ 夹具里上收确实发生且链被保住 |
| 单测 | `d240_hoisted_anchor_keeps_the_instance_namespace_chain`; 全量 `2262 passed / 2 failed` (那两条是既有失败, 零回归) |
| generator 探针 | 榜首 24 → **18**; 6 个 TU 的首墙清掉, 露出下一墙: 3 × `base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete (派生类 '__dcc_template_auto_vec_p_char_n0')` + 2 × `invalid use of incomplete type '…_vl_embed'` (任务 #36)。通过数仍 8/34, 因为降级在首个硬错就停 (任务 #23) |

## 新墙 (2026-10-17 07:46): 同一个特化被**两种书写**实例化成两个实体 (18 TU)

剩下的 18 例首错是

```
base class '__dcc_template_int_traits_wide_int_storage' not found
  (派生类 '__dcc_template_wi_int_traits_trailing_wide_int_storage')
```

发射序里同一条特化有**两个**实例类:

```
emit#8  ns=[wi@0] __dcc_template_int_traits_trailing_wide_int_storage     bases=[int_traits<wide_int_storage>]
emit#73 ns=[]     __dcc_template_wi_int_traits_trailing_wide_int_storage  bases=[int_traits<wide_int_storage>]
```

即命名空间内的书写 `int_traits<…>` (`:1745` 的基类子句) 与命名空间外的书写
`wi::int_traits<…>` (`:1028` 的限定基类、`:835` 一类的全局引用) 各造了一个实体 ——
`collect_templates_from_decl` 的文档把这当成设计: 「模板名按源码书写形态登记
(`std::vector` 与 `vector` 是两个键, 使用点写哪个就查哪个)」, 而 `canonical_name`
只在**登记名本身带前缀**时才能把短名折上去; 主模板在这里既留下了短名键也留下了
带前缀键, 于是两键并存。后果有两层, 都是真缺陷:

1. **可见性**: 限定书写造的实体落在顶层 (`ns=[]`, 因为使用点在 `wi` 之外), 它要派的
   基类实体在 `wi` 体内 —— D240 只能救「链存在但被抹掉」那种, 救不了「链从来就没记」。
2. **类型同一性** (更危险): 同一特化两个类名 ⇒ 两套 ABI/成员表, 靠不同书写走到的
   代码互不兼容。这不是报错而是静默错值的温床。

正解是把模板登记改成**命名空间精确** (`namespace wi` 体内的模板一律登记成 `wi::int_traits`),
让 `canonical_name` 既有的 `[only]` 前缀分支把短名折上去, 实例名与落位作用域都由
模板的**归属命名空间**决定, 与使用点书写无关。改动跨 `collect_templates_from_decl` /
`canonical_name` / `key_for` / `instance_class_name`, 且要防「全局 `Foo` 与 `ns::Foo`
被误判同一个」这种静默错绑 —— 单独一轮做, 顺序不能压缩。

## D241 尝试与结论 (2026-10-17 07:51–08:01): 身份归一的真源找到了, 但它会撞开第二道墙

按「同一个特化只能有一个类实体」([temp.spec]/5) 直接动手, 三处改动 (完整补丁留在
`.work_tmp/D241_identity_fix.patch`, 未提交):

1. `template.rs::canonical_name` 的前缀扫描**只看 `templates` 一张表**。主模板只有前置
   声明、全部实体是特化的模板 (`gcc/wide-int.h:427` 的 `int_traits`, 前置声明按 D204
   **从不** `register`) 在 `templates` 里一枚都没有 ⇒ 扫不到前缀 ⇒ 短名原样返回 ⇒
   `int_traits<X>` 与 `wi::int_traits<X>` 两种书写各走各的键。改成同时扫
   `templates` / `partials` / `full_specs` / `fwd_class_templates.prefixes`
   (后者本来就按「裸名 -> 前缀集」记账, 且空串=全局, 按既有歧义规则**不猜**)。
2. `native.rs::collect_templates_from_decl` 的 `PartialSpec`/`FullSpec` 臂原本按
   **书写形态登记两枚** (短名 + `前缀::短名`) —— 这正是两种书写能各命中一枚的原因。
   改成命名空间内只登记限定名一枚 (全局仍登记裸名)。

实测 (仅迭代 target, 未污染共享二进制):

- **双实体确实塌成一个**: genattr-common 的发射序里
  `__dcc_template_int_traits_trailing_wide_int_storage` 与
  `__dcc_template_wi_int_traits_trailing_wide_int_storage` 两行合成一行 (旧 emit#8 +
  #73 → 新 emit#7)。
- 既有夹具 `it1`/`it2`/`it4` 全绿, `it5` 端到端仍与 g++ 同为 `256 1 7 42 4 0`。
- **两条 D204 单测转红** (2260 passed / 4 failed, 多出的两条正是这两条):
  1. `d204_bare_and_qualified_type_argument_are_the_same_entity` 的
     `prefix_of` 在函数名里找 `__dcc_template_tr_` 这个**旧形状的针**; 实例名归一到
     限定形 (`__dcc_template_ns_tr_…`) 后两侧都取不到前缀 ⇒ 报 `前缀 "" vs ""`。
     这是**测试的针过时**, 不是两侧不一致 —— 但把它改针之前必须先确认真的是同一实体。
  2. `d204_specialization_redeclared_with_qualified_head_is_parsed` 是**真缺口**:
     `out-of-line member 'f': unknown class 'ns::tr<ns :: X>'` —— 类头文本是 parser 的
     token 拼接 (`ns :: X` 带空白), 原本走短名那条路时被绕过, 归一之后这条文本进了
     「按字面类名查 sema」的路径。`normalize_written_arg_text` 目前只在
     `register_partial`/模式匹配那几处跑 (template.rs:1179/3060/3635/3897),
     **类外定义的类头这一侧没有**。

⇒ 结论: 归一方向是对的, 但它下面压着**两个**独立缺口 (过时的测试针 + 类头书写态未
归一), 必须一起补完再落地, 否则就是把 18 个 TU 的墙换成 2 条回归。已回退到 D240,
共享二进制仍是 D240 那次测过的 `990cf69c…`。任务 #39 保留完整现场与顺序要求。

### 08:09 复跑把那两条钉成了**一条** (同一补丁, 只跑 `d204_` 子集: 12 passed / 2 failed)

- `d204_bare_and_qualified_type_argument_are_the_same_entity` 只是**测试针过时**:
  它在函数名里找 `__dcc_template_tr_`, 而实例名归一到限定形之后是
  `__dcc_template_ns_tr_…`, 两侧都取空 ⇒ 报 `前缀 "" vs ""`。把它改成形状无关的取法
  (含 `__dcc_template_` 且含 `_tr_` 的名字, 取 `__f` 之前那段) 后仍要求
  「非空且两侧相等」, 判据不削弱。
- `d204_specialization_redeclared_with_qualified_head_is_parsed` 才是**真缺口**, 而且
  根因比 07:57 那次记的更清楚: 模板键改成命名空间精确之后, 查询侧的实参是
  `ns::X` (类外书写), 而 `full_specs` 里存的 `specific_args` 是登记时**类内书写**的
  裸名 `X` —— `type_key` 一个是 `ns_X` 一个是 `X`, `get_best_match` 落 `NotFound` ⇒
  `explicit_spec_class_name` 返回 None ⇒ `unknown class 'ns::tr<…>'`。旧实现之所以不报,
  是因为短名键 `tr` 本身也并存, 查询用短名就撞上了同一枚 (正是这次要消灭的双枚)。
  补它需要**新增一条注册事实**: 普通类 (`struct X`) 的归属命名空间也要记下,
  于是 `canonical_name("X")` 能在无歧义时折成 `ns::X` ([temp.type]/1: 类内写的 `X`
  与类外写的 `ns::X` 是同一个类型实参)。歧义 (两个命名空间各有一个 `X`) 沿用现有
  「不猜」闸门。改动点: `collect_templates_from_decl` 记普通类归属 + `canonical_name`
  扫这张表 + 测试针改形。三者一起才成立, 缺任何一条都会把 18 TU 的墙换成 2 条回归。

### 08:16 再试: 「普通类归属」这条**不该新造**, 现成的那条才对 (仍 red, 已再次回退)

把 08:09 记的「补一条普通类归属表」先按最省事的写法试了一版 (在 `canonical_name`
的前缀扫描里再串上 `plain_classes.keys()`), 结果**更坏**: `d204_` 子集从 12/2 变成
11/3 —— 多红的 `d204_elided_and_written_default_args_resolve_to_same_class_id`
(`undeclared tpl static access: get`) 是因为 `plain_classes` 里除了源码作用域的普通类
还装着**实例化出来的类 / 嵌套类**, 它们的短名把主模板名 `A` 顶成了
「带前缀的名字」, 类头解析随即落空。该臂已撤回。

正确的现成真源是 D204 自己留下的两件事:

1. `type_name_prefixes` + `canonical_type_arg_name` (template.rs:3258) —— 只记
   **命名空间作用域**的类型名 (`index_plain_class_rec` 里 `is_nested` 为假才
   `note_type_name_prefix`), 歧义 / 形参名 / 已限定一律不折; `fold_arg` 的 `Class`
   臂已经在用它把裸名实参折成 `ns::X` (那段代码的注释写的就是本例
   `tr<X>` / `ns::tr<ns::X>`)。
2. `find_full_spec` 的**兜底**比较 (template.rs:2986) 两侧都过
   `fold_args` + 默认实参补齐, 口径对称; 但它的**快路** (2968) 拿
   `full.specific_args` 的**原始**形态去比已经折过的查询实参 —— 非对称。
   旧实现里这条非对称被短名键 `tr` 掩盖 (查询与存储两侧都写裸名), 模板键改成
   命名空间精确之后掩盖消失。

⇒ 下一版 (1)+(2) 落地时的**第三件事**因此不是造新表, 而是把快路也改成两侧同折
(与兜底同一口径), 并复跑 `d204_` 子集确认 `unknown class 'ns::tr<…>'` 这条真消失。
本轮未验证到那一步, 已整体回退到 D240 (共享二进制 `990cf69c…` 不变, 工作树
`src/` 干净), 判据留在任务 #39。

## D242 (2026-10-17 08:18–08:32): 锚点上传的方向错了, 一整片 int_traits 墙随之消失

`emit_order` 的收紧只做**下调** (`eff[n] = min(eff[n], 被依赖者的最小锚点)`)。这一半
保证「依赖者不会排到被依赖者之后」, 但对**另一半无能为力**: 依赖者自己的锚点比被依赖者
更早时, 按锚点排序就把派生类放到了基类前面。现场 (D240 扩好的发射序诊断):

```
[tpl] emit#63 anchor=611 __dcc_template_vec_p_char_va_heap_vl_ptr   bases=[]
[tpl] emit#64 anchor=602 __dcc_template_auto_vec_p_char_n0          bases=[vec<char*,va_heap>]
error: base class '__dcc_template_vec_p_char_va_heap_vl_ptr' is incomplete
       (派生类 '__dcc_template_auto_vec_p_char_n0')
```

[class.derived]/1 要的是「基类在派生类登记处已完整」⇒ 边只能靠
**依赖者 ≥ 被依赖者** 成立, 于是把上传改成 `max` (后序遍历保证被依赖者已定稿)。
体内下标同构处理, 但 `usize::MAX` 那枚含义是「这个实例落**顶层**、没有体内下标」,
不能当成一个很大的体内下标传上来 (加了这条守卫)。

实测 (全量 + 真语料, 不是只看单测):

| 项 | 结果 |
| --- | --- |
| 单测 | `2262 passed / 2 failed` (那两条既有失败原样, **零回归**) |
| 夹具 | `it1`/`it2`/`it4` 全绿; `it5` 端到端仍 `256 1 7 42 4 0` == g++ |
| generator 探针 | **24 TU 的 int_traits 墙 (`base class '…' not found`) 整族消失**, 排行榜 26 个失败里一条不剩; 首墙换成下面这条新暴露的 |

⇒ 顺带的结论要如实记下: 任务 #39 那条「同一个特化被两种书写实例化成两个实体」**仍在**
(发射序里两枚同名异写实的实例还在), 但它**不再是拦路的那一条** —— 之前把它当成 18/24 TU
的首因, 是因为降级在首个硬错就停 (任务 #23), 排序一修, 真正的首墙换成了别的。身份问题
仍然要修 (两套 ABI/成员表是静默错值的温床), 判据与下一步见 #39。

## 新榜首 (2026-10-17 08:32): 21 TU `auto_vec<char*,0>` 作为基类不完整 (任务 #41)

```
base class '__dcc_template_auto_vec_p_char_n0' is incomplete
  (派生类 'auto_string_vec')
```

来源 `gcc/vec.h:1782` `class auto_string_vec : public auto_vec <char *>` (`N` 省略,
补成 0)。基类的实例**已存在** (发射序里有 `__dcc_template_auto_vec_p_char_n0`), 但到
`auto_string_vec` 登记时仍不完整 —— 这是 D239 那一族 (已实例化的基类还差一条边/一次
完成), 不是 D242 的锚点方向问题。2 个 TU 的另一条
`invalid use of incomplete type '__dcc_template_vec_p_char_va_heap_vl_embed'` 同源 (任务 #36)。

## D243 (2026-10-17 08:37–09:00): 诊断补齐后, #41 那堵墙被排除掉了**三种**成因

榜首 21 TU `base class '__dcc_template_auto_vec_p_char_n0' is incomplete (派生类 'auto_string_vec')`
(源 `gcc/vec.h:1782` `class auto_string_vec : public auto_vec <char *>`, `N` 省略补成 0)。
本轮把三件诊断补齐 (`cargo test --release --lib` 全程 2262 passed / 2 failed 不变, 纯仪表):

1. `parse_base_specs` 的不完整分支现在报**同名类符号有几枚、各自完整与否**
   (`sema.rs` `same_named_class_report`)。实测
   `[同名类符号 1 枚: __dcc_template_auto_vec_p_char_n0#190 complete=false]`
   ⇒ 排除「同一个名字两枚 ClassId、查到了旧的占位那枚」这一类。
2. 发射序诊断加了 `members=` 与 `anchor=<下标>@<那条声明是什么>`, 以及
   `DCC_TPL_NAMES` 过滤下打印**原生**顶层声明的下标 (`native.rs::finalize_out`)。
   实测 `emit#64 … members=10` ⇒ 排除「发出来的是空壳 (前置声明被当成模板体)」;
   实测 `top#968 class auto_string_vec` 而实例锚点 611 ⇒ 排除「锚点算到了派生类之后」。
   注意口径: `anchor@` 打的是**未过滤**的 `rewritten` 下标, 插入用的是
   `filter_template_decls` 之后的口径, 这一列只能认「那大概是什么」, 不能当落位坐标读。
3. `sema.rs` 顶层 `build_decl::Class` 在标 `is_complete` 处加了
   `[sema] complete <名>` 过滤打印。实测: 三枚实例 (vl_embed / vl_ptr / auto_vec)
   **一条 complete 都没打**, 而墙照旧 ⇒ 结论: 不是顺序问题, 是这些实例类声明**根本没走到
   这个完成点** (而 D242 之后 `vl_ptr` 那条墙确实消失了 ⇒ 别处还有另一条把它标完整的
   路径, 只是 `auto_vec<char*,0>` 没走到)。

试过的两个**不落地**的方向 (都实测无效, 已回退, 别重复):
- 手写夹具 `/tmp/d233/av1.cpp` (前置声明 + 定义 + 普通类派生自 `auto_vec<char*>`) 直接绿,
  复现不出来 ⇒ 触发条件在真实语料里 (与 D239/D240 同款教训: 先修真语料, 别造玩具)。
- `out.sort_by_key(anchor)` (想让 `merge_instantiated` 的「只看队首」出队不再堵塞):
  genmddeps 的墙与 `[sema] complete` 输出**完全没变** ⇒ 堵塞不是本墙成因; 该排序未落地。

⇒ #41 的下一步因此非常具体: 找出 `is_complete` 的**其他**赋值点 (以及
`Need::Complete`/D195 那条「按需完成」通道), 弄清为什么 `vec<T,va_heap,vl_ptr>` 的实例
走到了、而 `auto_vec<char*,0>` 的实例没走到。`auto_vec` 的差别特征: 主模板**先前置声明
再定义** (vec.h:1534 / :1655) 且存在 `auto_vec<T, 0>` 的**偏特化** (vec.h:1746 区),
实例成员数 10 而不是主模板的全量。

## D244 (2026-10-17 09:03–09:24): 原生类的基类子句要的是「落位上界」, 不是依赖边

D243 的三件仪表把 #41 收窄成一句话就能验证的形状。实测 (`DCC_DECL_ORDER` 打合并后的声明流):

```
Class(auto_string_vec)                       ← 合并后位置 637 (派生类)
Class(__dcc_template_vec_p_char_va_heap_vl_ptr)  ← 654
Class(__dcc_template_auto_vec_p_char_n0)     ← 655 (它要的基类)
```

即**派生类排在基类实例之前**。`[sema-trace]` 也证实 `auto_vec_p_char_n0` 那条在
`auto_string_vec` 之前根本没被走到 (不是「没发出」, 也不是「发出但体是空的」——
D243 已经排除了这两条)。坐标系是对齐的 (`instantiate_templates_from_decls` 的工作表初值
与 `collect_templates` 的 `live` 同一口径, 代码注释明写), 所以这不是下标算错, 而是:

> 一个**原生**(非模板)类以模板实例作基类时, 那条「基类必须在这条声明之前完成」
> ([class.derived]/1) 在发射层**没有任何承载**。

实例的锚点只由「模板定义锚点 / 首个请求点」决定 (M51 的 `max`), 而这两者都可能晚于
消费它的原生类; `deps` 图里也没有原生类的节点可挂 (D239 那条边只在
`item.out_index.is_some()` 时加)。于是 D239/D240/D242 一直在搬动**实例之间**的顺序,
而这堵墙要的是**实例对原生声明**的位置关系 —— 这就是为什么前面三次都只把墙往上挪。

修法 (`native.rs`): 给 `TplResolver` 加一条 `caps: Vec<(实例下标, 落位上界)>`,
原生类声明的基类子句命中已发出实例时记下 `item.point.top`;
`finalize_out` 里先把上界沿 `deps` **下传给被依赖者** (逆后序, 否则只压派生实例会把它
自己的基类留在后面, 等于把同一堵墙抬高一级), 再 `eff = min(eff, cap)`。
`seen_class` 的短路丢掉更早/更晚使用点这一事实, 由这条 cap 补偿。

实测:

| 项 | 结果 |
| --- | --- |
| generator 首错排行 | D243 前的 `21 × auto_string_vec` + 若干零散墙 ⇒ **只剩 1 条主墙 `23 × invalid use of incomplete type '__dcc_template_vec_p_char_va_heap_vl_embed'`** + 3 条零散 |
| 单测 | `2262 passed / 2 failed` (两条既有失败原样, 零回归) |
| 通过数 | 仍 8/34 (降级在首个硬错就停, 任务 #23) |

试过**不落地**的一条: 把同样的 cap 记在 `instantiate_class_ref` 的 `seen_class` 短路里
(想让所有「要求完整类型的使用点」都受用, 直接对上 #36 那条 23-TU 墙) —— 实测
genmddeps / genattr / genmatch 的首错**一字未变**, 说明 `vl_embed` 那条不完整另有成因
(不在这条短路路径上), 该 hunk 已回退, 不留没证据的复杂度。

## D246 (2026-10-17 09:26–09:45): `done`/`seen_class` 两级短路各丢了一次「落位次序」

D244 之后只剩一条主墙 (`invalid use of incomplete type '…vl_embed'`, 23 TU)。
`DCC_SEMA_TRACE` 把触发声明直接点名了:

```
[sema-trace] FreeFn(__dcc_tplfn_vec_safe_space_321_p_char_va_heap)   ← 报错就发生在这一条
error: invalid use of incomplete type '__dcc_template_vec_p_char_va_heap_vl_embed'
```

即**实例化出来的函数模板**的体里要求那枚 `vec<char*,va_heap,vl_embed>` 是完整类型。
为什么它不完整: 收集引用时 `collect_template_refs_from_type` 的 `done` 短路 (M51 为了
避免深嵌套实参树被反复全量展开) 直接 `return`, 连这条引用都不推 —— 所以
`instantiate_class_ref` 根本没被叫到, 更谈不上挂约束。D245 当时只想在
`seen_class` 的短路里补 cap, 因此**一字无效** (实测首错完全没变), 这就是那条死路的根。

修法分两处配套:

1. `collect_template_refs_from_type`: `done` 命中时**仍然推这一层引用** (只一层,
   不递归内层子树 ⇒ M51 的复杂度初衷不受影响), 且把 `Need::Deferred` 的判**挪到前面**
   —— 否则「不要求完整的指针目标」也会因这条补推而多出落位约束。
2. `instantiate_class_ref` 的去重分支: 记下 (实例下标, 使用点) 的 cap (复用 D244 的
   `finalize_out` 上提), **并且**当消费者自己也是实例化产物时补一条 `deps` 边。
   两条都要: 实测只做 (1)+cap 时, `vl_embed` 的锚点确实被压到 602, 但使用它的函数
   实例与之**同锚点**, 同桶内的先后由 `deps` + 后序稳定排序决定, cap 压不动那一层。

实测:

| 项 | 结果 |
| --- | --- |
| generator 首错 | `23 × vl_embed` + `1 × member access on non-class type` ⇒ **0**; 换成 `24 × invalid use of incomplete type '__dcc_template_poly_int_n1_ushort'` (+ `maybe_ne(t_poly_int_n1_ushort, ushort)` 1 条 + OpaqueStmt 1 条) ⇒ 26 个失败里 25 个现在同源于 poly-int.h 的一条类型 |
| 单测 | `2262 passed / 2 failed` (两条既有失败原样, 零回归) |
| 通过数 | 仍 8/34 (降级在首个硬错就停, #23) |

D239 / D244 / D246 是同一件事的三个侧面: **去重短路只该省掉重复劳动, 不该把顺序约束
一起丢掉** —— 基类子句、原生类对实例的使用、实例函数体对实例的使用, 三个入口此前各自
丢过一次。

## Key Fixes Applied

### Parser Fixes
- const prefix handling in qualified types
- Function pointer member detection
- Elaborated type class Name disambiguation
- Class member parse error recovery

### AST Lower Fixes
- Typedef alias tracking (typedef_aliases map)
- Nested class emission before enclosing struct
- Aggregate initialization (InitList) direct brace emission
- Dynamic global initializer conversion with brace depth tracking
- C function demangling (_ZN6strlenEv -> strlen)
- Attribute stripping (__attribute__)

### Type System Fixes
- GCC builtin types injection with duplicate detection
- Forward declarations: cpp_reader, htab_t, rlim_t, etc.
- Conditional cookie_io_functions_t injection
- Struct typedef duplicate detection (} type; pattern)

## Remaining Issues
1. sort.cc: Parser fails to parse gcc_qsort/gcc_sort_r function bodies
   - Function parameters all named `_`
   - Body statements leaked to global scope
   - Root cause: Under investigation - likely related to function typedef handling
2. genchecksum: Link errors for missing runtime functions
   - dccpp_make_shared, dccpp_shared_ptr_inc/dec
   - dccpp_swap_bytes, strlen, strncmp, memcmp (C library name mangling)

## D247 (07efe5e) 实例落位缺的上界: 首次请求点 (poly_int 家族 24 TU -> 0)

判据: 落位锚点原先只有**下界** `max(模板定义锚点, 使用点)`。D242 会按依赖边把锚点**上抬**
(依赖者不得早于被依赖者)。工作表先把源声明扫完、之后才回头处理实例, 所以「被依赖者被
一条更晚的源声明首次请求」是常态 —— 上抬于是可以把依赖者抬到它自己的第一个消费者之后,
违反 [class]/2 (成员类型在类定义处须已完整), 报 `invalid use of incomplete type`。

实测 (`gcc/insn-modes.h` + `gcc/machmode.h`, genmddeps.cc):
`mode_size_inline` 在过滤后顶层 472, 它按值用 `poly_uint16` = `poly_int<1, unsigned short>`。
该实例首次请求 472 → 被抬到 527 (其成员 `poly_int<1, unsigned long>` 首次请求 517,
再往下 `poly_int<1, long>` 527) → 被第二个消费者 `mode_nunits_inline` (473) 的 D246 cap
拉回 **473** —— 差一格, 落在自己的第一个消费者之后。generator 24/34 TU 卡在这条上。

修法 (`push_out` 一处, 不挑模板种类): 首次请求同时记成**上界** `caps.push((idx, point.top))`;
上界照旧沿依赖边下传, 所以「依赖者不早于被依赖者」不被破坏, 父子一起提前到同一桶内按后序排。

诊断同步修好三处会误导人的地方 (都进 `DCC_TPL_DEBUG`):
* 锚点列原先索引**未过滤**的 `rewritten`, 打的「这条锚点是什么」全是错位的那一条 (现在按
  `filter_template_decls` 同判据过滤后取, 与 `collect_templates` 的 `live` 同源);
* 发射项只打 `Class` —— 而上抬的父项常是**函数模板实例**, 筛掉等于把那条边藏起来
  (`DCC_TPL_DEBUG_ALL=1` 现在连 `fn/typedef/namespace` 一起打);
* 新增 `raise#<slot> eff a->b by child#<slot> <kind> <name>` 与 `slot=` 列:
  `emit#` 是排序后的**终序**, `raise#` 用的是 `out` 的**槽号**, 两者不同源, 不对齐就会把
  「谁抬我」读到完全不相干的一项上。

新夹具 (判别式): `d247_first_request_point_caps_the_raised_anchor` —— `C1{P<int>}` 在 472
那一类位置首次请求 `P<int>`, `C2{Q<int>}` 更晚请求 `P<int>` 的成员类型 `Q<int>`;
把 cap 那一行注掉即翻红 `invalid use of incomplete type '__dcc_template_P_int'`。

测量: generator 8/34 (未变, 因为 lowering 在第一条硬错就停 = #23), 榜首从
`poly_int_n1_ushort` (24 TU) 换成 `vec_p_char_va_heap_vl_embed` (23 TU)。后者是**另一条**
根因 (同锚点桶内缺依赖边, 不是 cap 缺失), 记账为 #43。套件 2262 passed / 2 既有失败,
零回归; `/tmp/d233/it1 it2 it4` 通过, `it5` 端到端 `256 1 7 42 4 0` 与 g++ 一致。

## D247 之后的两条弯路 + #43 的真缺口 (诊断 commit 79e89bd 与其后)

写下来是为了别让下一轮再走一遍:

1. **「去重支按名字回查 `out` 落空」是假线索。** 我先前据此说 `dedge` 计数为 0 —— 那次跑的是
   **过期二进制**: `cargo build --release --bin dcc` 落在 `target/release`, 而我 index 的是
   `.work_tmp/tgt_d215/release/dcc` (早一个版本, 里面根本没有那段打点)。换成正确二进制重测:
   genattr 里去重支进了 **226 次**, 只有 6 次定位不到 (`int_traits<wide_int>` /
   `Allocator<value_type>` 这类本来就不在 `out` 里的键)。教训: 打点改动之后先
   `strings -a <bin> | grep -c "<新串>"` 验一遍, 便宜且挡住一整类假证据。
2. **身份键表 (key → `out` 槽号, 替掉按名字回查) 无测量效果**: generator 榜首 23 TU 一个没变、
   pass 8/34 不变 ⇒ 已回滚, 不留无据的复杂度 (#39 那条拼写依赖键仍然挂着, 但它是**身份**问题,
   不是这堵墙的成因)。

真缺口 (新打点 `refs item#<槽> <种类> <名> n=<收集到几条>` 给出):

```
[tpl] refs item#139 fn __dcc_tplfn_vec_safe_space_321_p_char_va_heap n=0
```

即**函数模板实例一项都不贡献类引用**, 而它的体正是 `return v ? v->space (nelems) : nelems == 0;`
(`gcc/vec.h:676`) —— `v` 是 `const vec<T, A, vl_embed> *` 形参, 按 `CppExpr::PtrMember` 那条臂
应当剥一层指针、按 `Complete` 收 `vec<char*, va_heap, vl_embed>`。`vec<p_char,va_heap,vl_embed>`
的三次去重全部来自别的项 (slot 63 的 `vl_ptr` 实例 + 它自己), 所以 139 → 105 这条边根本不存在;
而 D247 之后两者锚点同桶 (2556), 同桶先后**只**由 `deps` + 后序稳定排序决定 —— 边缺了就必然倒。
下一轮的第一个动作也只有一个: 查清 n=0 是在哪一层断的 (函数实例的 `item.decl` 有没有体 /
有没有走到 `enter_fn_scope(params)` / `lookup_var("v")` 命中没有)。

## D249 + D250 (441252d): n=0 断在收集端的缺臂, 榜首 23 TU -> 0

那条「查清 n=0 断在哪一层」的动作一次就到位了。把打点补成
`refs item#<槽> <种类> <名> n=<条数> is_decl=<> stmts=<>` 之后:

```
[tpl] refs item#139 fn __dcc_tplfn_vec_safe_space_321_p_char_va_heap n=0 is_decl=false stmts=1
```

体带着 (`stmts=1`)、也不是纯声明 (`is_decl=false`), 却一条引用都不长 ——
`collect_template_refs_from_expr` 的 `match` **缺 `CppExpr::Ternary` 这一臂**, 而
`gcc/vec.h:676` 整个函数体就是一条三元 `return v ? v->space (nelems) : nelems == 0;`。
缺臂的后果不是「少一条边」而是「这条完整性使用点静默不存在」: 既不开实例化也不长落位边。

D249 = 把收集端补齐到「凡承载子表达式的构造都下钻」: `Ternary`(三操作数)、
`DynamicCast`(两侧类都须完整)、`ConstCast`/`ReinterpretCast`(目标按 `Deferred` ——
[expr.const.cast] 只改指针/引用的 cv, 不动对象尺寸, 操作数照走)、`InitList`、`MultiIndex`、
`MemberStar`/`PtrMemberStar`、`Noexcept`/`Typeid`(表达式形式)、`OpCall`、
`PlacementNew`(目标 `Complete`, [expr.new]/9)、`Delete`/`DeleteArr`(所指类只能从被删**名字**
的声明取, 与 `->` 那条臂同法, [expr.delete]/7)。同一轮把 D246 那条规则补在
`TplStaticAccess` 臂上 —— 原先的 `!done.contains(key)` 守卫连引用本身一起短路。
反面也要记: `TemplateIdent` (被调名 `f<Args>(...)`) **不是**类模板, 硬推进类引用工作表会撞
M52「已知模板名却实例化不出类」, 实测把 genattr/genconditions 的首错换成
`template argument deduction/substitution failed` ⇒ 只按 `Deferred` 下钻实参类型。

D250 = 另一半。引用补齐后 139→105 的边**确实长出来了**, 顺序照旧倒: 这张图里类与函数互相依赖
(`vec<…,vl_embed>` 自己的成员函数又调 `vec_safe_space`), `emit_order` 遇回边只能任选一边。
这一边其实有确定的对错, 不是权衡: 函数实例的体在 sema pass 3 才检查 (那时全部声明都已登记),
而类定义的成员在它就座那一格就要能量尺寸 ([class]/2)。所以发射序在 `anchor` 主键之下加一桶内
定序「类在前、函数在后」, 第三键保留后序 (deps 拓扑)。

测量 (`systemd-run --scope -p CPUQuota=170%` + `nice -n 19`, `JOBS=3`):
榜首 `invalid use of incomplete type '__dcc_template_vec_p_char_va_heap_vl_embed'`
**23 TU -> 0**; 首错整体推进到 `'reserve' not found in qualified name (限定符解析为类别名
'va_heap')` 23 TU —— 「类实例化 + 落位定序」这一层已过, 下一层是**成员查找** (#44)。
pass 计数仍 8/34 (lowering 首错即停, #23 仍未解)。套件 2264 passed / 2 既有失败, 零回归;
新判据 `d249_member_access_inside_ternary_drives_instantiation`; `it1/it2/it4` 通过,
`it5` 端到端 `256 1 7 42 4 0` 与 g++ 一致。

## D253-D255 (237613c): 成员函数模板是同一个实体, 去重不许丢落位边

榜首换人: `'reserve' not found in qualified name` → `undeclared identifier:
__dcc_tplfn_va_heap_reserve_399_p_char` (24/34 TU)。三层各是一次「同一事实只补了一半」:

- **D253 候选集** (`template.rs`)。`struct va_heap { template<typename T> static void
  reserve (…); }` 的类内声明在 AST 里是 `FreeFn` 形状, 它的类外定义 (`vec.h:304`, 带体)
  是 `MemberFn` 形状; `call_candidates_named` 只收 `FreeFn` ⇒ 定义根本进不了候选集,
  推导命中「只有声明」那枚, 产出**有引用无定义**的符号 (`nm`: `U …`)。放开到
  `FreeFn | MemberFn` ([temp.decls]/1.2), 再用新的 `type_fingerprint` (只看类型,
  [over.load]) 在同类型候选里优先取有体的那条。反例要记住: 上一轮把合并做进
  `fingerprint` 因此**误删**了 `heap::reserve` 与 `wi::neg_p` 两条候选 —— 只改选择、
  不删表项才是对的。
- **D254 层剥离** (`native.rs` 收集端)。[expr.ref]/4 的形态按实际来: GCC 全树把向量句柄
  写成**引用套指针** (`vec<T, va_heap, vl_embed> *&v`), 旧判据只配单层 `Pointer`, 于是
  `v->space (n)` 既不剥引用也不剥指针, 所指类从不被要求完整。改成「剥尽引用层, `->`
  再剥一层指针」。
- **D255 函数侧去重**。`ensure_fn_instance` 的 `seen_fn` 短路整条 `return`, 把 cap 与
  `deps` 边一起丢了 —— 类侧同一事实 D246/D247 已承载, 函数侧此前完全没有。实测
  `genattr.cc` 消费者 slot#147 与被调者 slot#108 **锚点同为 2556**, 少了边就排出
  emit#66(调用方) 早于 emit#70(被调方)。补 `fn_slot: fn_inst_key → out 下标`, 去重时
  照记 cap + 依赖边。

测量: `va_heap_reserve` 家族 **24 TU → 0**; 夹具 `/tmp/d244/mt3.cpp` 实例符号由 `U` 变
`W`, 运行值 `14 3 8` 与 g++ 逐位相同; 按 vec.h 写的 `/tmp/d244/mt4.cpp` (引用套指针 +
`vec<T,va_heap,vl_embed>::embedded_size` 静态成员模板 + 指针成员调用) 运行 rc=6 与 g++
相同。套件 2264/2 既有, 零回归。

诊断仪器补了一条: `scripts/tpl_probe_one.sh` 用探针记录的**真实 flags** 复现单个
generator TU (免手拼 `-I/-D`, 手拼出来的首错不是证据)。踩过的坑: `cargo check` 不编
`#[cfg(test)]`, 加 AST 字段后 13 处测试内构造点要单独 `cargo test` 才暴露。

## D256 (f9db310): `alignas` 从来不在 C++ 词法表里 ⇒ 字段无声消失

新榜首 `member 'm_vecpfx' not found` (23/34 TU)。根因不是模板也不是查找, 是**整条语言
特性缺失**: `grep alignas src/cpp/*.rs` 零命中。`alignas` 按普通 Ident 落进
`is_type_specifier` 的「不是保留字就当类型名」判据, 于是
`alignas (T) alignas (vec_prefix) vec_prefix m_vecpfx;` (`vec.h:655`) 整条成员声明降级成
`CppDecl::Opaque`, sema 的 Opaque 臂直接跳过 ⇒ 字段**凭空消失**, 下游只剩一句看不出
根因的 `member not found`。

按 [dcl.attr.alignment] 逐层补齐: 词法 (`CppKw::Alignas`) → 语法
(`parse_align_specifiers` 吃掉 decl-specifier 位置的全部 `alignas (...)`, 类型实参存
`AlignSpec::Type` / 常量存 `Bytes`; 同时进「能开始一条声明」判据与 `is_reserved_word`) →
语义 (`MemberVar.align` 在三条替换路 (`bind_dependent_names` / `substitute_decl` /
`substitute_template_refs`) 上与字段类型**同步代入**; sema 换算成 `CxxType` 记进
`declared_aligns`) → 布局 (`AlignReq` 进 `ClassDef.field_aligns`, 字段对齐取
max(自然, 声明要求), 只抬升不降级)。

主模板定义点上的依赖实参 (`alignas (T)` 的 `T`) 不报错 —— 要求由代入实参后的实例承载;
其余换算不出的类型名一律硬错 (不许静默按自然对齐排版)。新增
`alignas_decl_specifier_keeps_the_member` 钉住「字段必须进成员表 + 假名字必须硬错」。

实测对拍 (`dcc` 编译 + `g++` 链接运行 vs g++ 直编): `alignas (16)` / `alignas (pfx)` /
`alignas (long double)` / 模板内 `alignas (T)` 四组的 sizeof 与逐字段偏移**完全一致**
(`one 32 16 24 | two 32 4 16 24 | boxD 24 8 16 | boxC 16 4 12`)。榜首下沉到
`undeclared identifier: vec_destruct` (#46, [expr.pseudo] 伪析构调用零支持:
`dst->~T ()`, `vec.h:209`)。套件 2265 passed / 2 既有失败, 零回归。pass 仍 8/34 ——
lowering 首错即停 (#23) 让每个 TU 只露出最浅的一条墙, 计数不是推进的唯一读数,
榜首身份的整体下沉才是。

未覆盖的 `alignas` 位置 (刻意留下, 不是漏): **语句作用域** (`cse.cc:4981`
`alignas (tree_node) unsigned char buf[…]`, `CppStmt::LocalVar` 无处存要求) 与
**记录级** (`vec.h:1387` `struct alignas (T) U {…}`, 需接 `ClassAbi.align`)。这两处今天
仍是响错的 OpaqueStmt, 不是静默错布局。

## D259 (2026-10-17): `::new (p) T ()` 与「引用层数」——成员访问只剥一层类型，推导整条断掉

`va_heap::release` 那面墙下沉到榜首后，症状是一句看不出根因的
`undeclared identifier: vec_destruct`。三段彼此独立的缺口叠在一起：

**(1) `::new` 前缀形态从不被解析。** `vec_construct` 全写 `::new (static_cast<void *> (dst)) T ();`
([expr.new]/7: 前置 `::` = 只用全局分配函数，不查类作用域重载)。词法给得出 `::`、`new`，
但语句/表达式路径只在 `at(CppKw::New)` 上分派，于是整条语句连同下一条一起被吞成
`OpaqueStmt`。修法是消费掉 `::` 后交回同一条 `parse_new` 真源，不另造节点。

**(2) 替换把源码拼写写成了 mangle key。** `CppExpr::New/.NewArr/.PlacementNew` 的 `ty` 是
**拼写**字段 (合同在消费端: `Sema::type_name_to_cxx_type` 认 `char*`、`unsigned char`、类名)。
替换 `T` 成功后若结果不是 `Class`，旧代码退回 `type_key(&other)` —— 那是**身份比较**用的
mangle 串。`T = char *` 于是写成 `p_char`，一条合法的 placement new 报
`unknown type name: p_char`。三处同一形状，收进唯一的 `substitute_type_spelling`，
渲染走 `mangle_type_to_text` (与字段合同同侧)。

**(3) 成员访问只剥**一层**类型。** 这是 `undeclared identifier` 的真根因:
`vec<T, va_heap, vl_embed> *&v` 的引用层与指针层叠在一起，`infer_expr_ty` 的
`Member/PtrMember` 与成员调用臂各只剥一层，于是 `v->address ()` 推不出类型 ⇒
`vec_destruct` 的实参表拿不到 ⇒ [temp.deduct] 判死 ⇒ 调用点不改写 ⇒ sema 只剩一个
找不到的名字。新增 `peel_refs` / `member_object_ty` 两条原语，把「要剥几层」交还给
类型形状 ([expr.ref]/1-2 + [dcl.ref]/1)，`*p` ([expr.unary.op]/1) 与 `p[i]`
([expr.sub]/1，等价 `*(p+i)`) 同批改正 —— 旧的 Deref 臂把 `T *&` 解引用成 `T *`，
是同一个「一层」假设的另一半。诊断补 `owner-miss` (区分「实例没进类表」与「键的
拼法不同」= 任务 #39) 与推导失败的 `arg#` 原文。

实测: `vec.h:342` 最小形状 (`/tmp/d259/r1..r3.cpp`) 三例编译通过且无推导失败；
`genattr.cc` 首错从 `undeclared identifier: vec_destruct` 移到
`unsupported statement kind: OpaqueStmt(" std::pair<mem_location *, mem_usage *> mem_pair_t;…")`
—— 即**块作用域 typedef** (#50, [dcl.typedef]/1)，下一条墙。新增
`reference_to_pointer_param_drives_member_deduction` (钉住「调用点必须被改写成单态化
实体」) 与 `qualified_placement_new_substitutes_a_source_spelling` (钉住拼写合同，
含 `new T` / `new T[n]`)。套件 2268 passed / 2 既有失败，零回归。

未覆盖 (刻意留下，均响错不静默): 类类型 `->` 走 `operator->` 的重载形态 (未实现，
`member_object_ty` 把类类型交回类表判定，行为与旧的一致)；块作用域 `typedef` (#50)。

## D260 (2026-10-17): 块作用域 `typedef` —— C++ 语句文法里根本没有这条产生式

D259 之后 `genattr.cc` 的首错是
`unsupported statement kind: OpaqueStmt(" std::pair<mem_location *, mem_usage *> mem_pair_t;\n const")`。
根因不在这个名字、也不在这个头文件: `grep KwTypedef src/cpp/parser.rs` 在语句路径零命中 ——
**块作用域 typedef 在 C++ 语句文法里不存在**。后果比"少一条语句"更坏: 语句级容错把
`typedef` 之后一路扫到 `;` 再吞掉**下一条**, 于是别名声明和它唯一的**使用点**
(`const mem_pair_t f = *(const mem_pair_t *) first;`) 一起消失 (GCC `gcc/mem-stats.h:193-196`)。

按 [dcl.typedef]/1 补齐, 分叉点选在最小的一处: typedef 的 declarator 文法与普通变量
**逐字相同** ([dcl.dcls]/1 的 init-declarator 列表), 所以 `parse_local_var_decl` 改成
薄壳 —— 命中 `typedef` 就消费掉前缀、调用同一条声明符机器 (`InitDeclarator::full_ty`
把指针层/数组维/函数参数表都折进别名目标, 因此 `typedef int *A, B;` 的两个别名类型
本就不同), 只在出口把「引入对象」换成引入类型名 [`CppStmt::Typedef { names }`]。
不改文法机器, 就不会出现「typedef 的声明符与普通声明符各自漂移」的第二座真源。

语义与替换各站同步: sema 在**当前块作用域**登记 `TypeAlias` 符号 (随块弹出,
[basic.scope.block]), 目标类型当场换算不出即硬错 —— 别名一旦进表, 之后每个使用点都会
安静地拿到错类型; 语句不产出代码 (与 D216 的 `extern` 同一条空 `Compound` 出口)。
三条替换路 (D256 的教训: 漏一条就留下谁也折不回去的 `T`) 与包展开守卫、
`collect_template_refs_from_stmt` (别名目标是**使用点**, `Need::Complete`)、
legacy C 文本路径 (`typedef_aliases` 表) 一并接上。语句表达式块里的 typedef
(`({ … })` 的局部改名只作用于对象名, 不作用于类型名) 直接响错, 不猜。

实测: `/tmp/d260/td2.cpp` (mem-stats.h 的形状) dcc 产物与 g++ **同值 33**;
`/tmp/d260/td1.cpp` (真 `std::pair`) 编译通过, 运行期段错 —— 那是 shim 的
`std::pair`/`std_swap_bytes` 自身的问题 (链接需要 `dccpp_swap_bytes`, 与本站无关, 已登记)。
`genattr.cc` 首错下沉到
`alignas argument of member 'm_vecpfx' is not a complete type: unknown class type: U`
—— D256 刻意未覆盖的**记录级/嵌套类** alignas 位置 (#51)。
新增 `block_scope_typedef_names_the_alias_target` (别名 + 多 declarator + 非法初始化式
必须响错)。套件 2269 passed / 2 既有失败, 零回归。

## D261a (2026-10-17): 记录级 `alignas` 进了 AST, 布局还没吃它 —— 因此**响错**而不是排版

23/34 generator TU 如今钉在同一句话上:
`alignas argument of member 'm_vecpfx' is not a complete type: unknown class type: U`。
链条是 `vec.h:1387-1388`: `embedded_size` 体里的局部类 `struct alignas (T) U { char data[sizeof (T)]; };`
+ `typedef vec<U, A, vl_embed> vec_embedded;`。D260 让那条 typedef 真的被解析之后,
`vec<U, …>` 才第一次进入实例化工作表, 于是 `vec.h:655` 的 `alignas (T)` 代入成 `U` 时
暴露出 `U` **从未被登记**。实测四个形态 (函数体内):

| 写法 | 结果 |
|---|---|
| `struct { int x; } u;` | 通过 (D43 支持的匿名 + 实例) |
| `struct U { int x; };` | OpaqueStmt, 降级从 `struct` **之后**开始 |
| `struct U { int x; } u;` | OpaqueStmt (同上) |
| `struct alignas (8) U { int x; };` | OpaqueStmt (同上) |

本站先落**能自洽的一层**: 记录级 `alignas` 在类头 (`struct alignas (T) U`) 被解析,
存进新的 `ClassDecl.align`, 与字段级 (D256) 同一套 `AlignSpec`; 匿名带实例的聚合体与
`class` 头这两个尚未建模的位置一律**响错** (`sema`: "record-level alignas ... is parsed
but not yet modeled in layout"), 因为按自然对齐排版是一条会一路带到链接期之后的
静默错布局。`sizeof (T)` 作依赖边界 (a3) 现在也浮出水面, 那是 #52 的下一层。

**不掩盖**: 具名块作用域类定义 (`struct U { … };`) 仍然降级 OpaqueStmt —— 语句判据
(`is_local_var_decl_start` / `at_local_inline_aggr_def`) 已放宽到 `tag [alignas] 名 {`,
空 init-declarator-list 也接了 `CppStmt::Decl(CppDecl::Empty)`, 但解析仍从 `struct`
之后被容错吞掉, 说明失败点在 `parse_local_inline_aggr_def` 之前的分派里 (它的三道守卫
是为**匿名**定义设计的, 具名形态没有走过)。这条留作 #52 的第一步, 23/34 的墙要等它 +
依赖 `sizeof` 边界 + 布局消费记录对齐三件都落地才会松开。

套件 2269 passed / 2 既有失败, 零回归。

## D262 (2026-10-17): 具名块作用域类定义被**自己的名字**判成冲突

D261a 留下的表格里三行 `struct U { … }` 全灭、匿名 + 实例通过, 现在有了确证:
新增的 `DCC_PARSE_DEBUG=1` 语句级容错 trace 打出的原始错误是
`Unexpected("inline definition with a fresh name", "名字 U 已被占用…")`。
根因不在文法而在**守卫用错了集合**: `parse_local_inline_aggr_def` 用
`is_known_type_name` 判「名字是否已被占用」, 而 `type_names` 由 `ensure_type_names`
的**全文懒扫描**填充 —— 书写一次 `struct U {`、引用一次 `sizeof (struct U)` 都会把
`U` 记进去。于是每一个具名块作用域类定义都被**它自己**判成重名, 整条声明连同下一条
一起降级 OpaqueStmt (那条测试 `stmt_local_named_inline_def_stays_clean_reject`
当时的注释就写着「`type_names` 判不出定义自身的 tag 名与别处同名类型」—— 这是把
缺陷钉成期望行为, 不是设计)。

修法是把「定义」与「提到」分开: 新增 `ast_defined_type_names`, 只在
`register_type_name` 的**四个定义位**调用点登记 (typedef declarator ×3 + 语句作用域
内联定义), 守卫改看这张表。于是同名**第二次**内联定义仍被拦 (D43 担心的拉平作用域真
冲突逐字保留), 而首次定义不再被自己挡住。

第二处: 空 init-declarator-list 的出口判据。`parse_aggr_decl_impl` 已经吞掉定义结尾
的 `;` (M30.2「声明结尾的 `;` 统一在这里吞掉」), 所以 D261a 里 `if at(Semi)` 永远不
成立, 语句继续走声明符解析、撞上后面的 `return`/`struct` 才失败。判据改成
「下一个 token 不是声明符开头 (Ident) 就结束本条声明」, 产出
`CppStmt::Decl(CppDecl::Empty)`。

实测四个形态全部通过: `struct U { int x; };`、`struct U { int x; } u;`、
`struct { int x; } u;`、以及同一函数里「匿名定义 + 另一个具名定义 + `sizeof(struct U)`」。
测试 `stmt_local_named_inline_def_stays_clean_reject` 改名并重写为
`stmt_local_named_inline_def_is_parsed_and_only_collides_on_redefinition`, 三条断言
分别钉住「具名 + 尾随声明符解析」「空 declarator-list 解析」「同名二次仍拒」。

**仍不达 23/34**: 用局部类名作变量类型 (`int f(){ struct U { int x; }; U u; }`) 还是
`undeclared identifier: u`, 即 `U u;` 没被认成声明 —— 同一个 `type_names` 预扫描在
「定义之后」仍没把 `U` 当已知类型 (`ensure_type_names` 的按名取末 Ident 规则看不到
`struct U {` 里的 tag 名)。这一环 + 依赖 `sizeof (T)` 边界 + 布局消费记录对齐, 才
是 #52/#51 剩下的三步。套件 2269 passed / 2 既有失败, 零回归。

## D263 (2026-10-17): 「声明结束了」是事实, 不是形状猜测 —— 局部类名现在可用

D262 之后 `struct U { … };` 能解析, 但 `int f(){ struct U { int x; }; U u; }` 仍然
`undeclared identifier: u`。原因在 D261a 自己引入的判据: `parse_aggr_decl_impl` 在
**没有尾随声明符**时已经把定义结尾的 `;` 吃掉 (M30.2 的「声明结尾的 `;` 统一在这里吞
掉」), 于是我写的「下一个 token 不是 Ident ⇒ 本条声明结束」永远不成立, 反过来还更糟 ——
下一条语句 `U u;` 的 `U` 被当成本条声明的**实例声明符**吞进上一条。

改法是把这条信息变成**事实**: `parse_aggr_decl_impl` 只有在「体内无实例 + 吃掉 `;`」时
置 `aggr_def_terminated_by_semi`, 局部路径直接读它。这也把 D261a 那个 `if at(Semi)`
的空转判据消掉了 (它对 `;` 已被吃的形态恒假)。

实测 (函数体内, `dcc -c` vs `g++` 对拍): `struct U { int x; };` / `struct U { int x; } u;` /
`struct { int x; } u;` / 匿名+具名混用 + `sizeof(struct U)` 四种形态全通过, 并且
`U u; u.x = 41; return u.x;` 的 dcc 产物与 g++ **同值 41**。
测试 `stmt_local_named_inline_def_is_parsed_and_only_collides_on_redefinition`
加了第四条断言钉住「局部类名可用作后续声明的类型」。

**榜首再次下沉**: `genattr.cc` 的 `unknown class type: U` 已经消失, 现在
23/34 这一面墙只剩一环 —— 前置到 TU 作用域的局部类里
`char data[sizeof (T)];` 的**依赖边界** (`array bound 'sizeof (T)' is not an integer
constant expression`)。诚实登记: 按 [local.classes] + [temp.dep.constexpr], 函数模板
体内的局部类属于**每次实例化**, 而 dcc 的 D43 前置机制把它拉平到 TU 作用域一次成型,
于是 `T` 悬空。彻底解法是「实例化作用域内的局部类」(#52 剩余的第一步),
而不是在这里把边界折成一个猜出来的数。套件 2269 passed / 2 既有失败, 零回归。

## D264 (2026-10-17): 模板体里的块作用域定义属于**实例化**, 不属于 TU 作用域

`[local.classes]` + `[temp.inst]`: 函数模板体里定义的类是**每次实例化各有一份**;
而 dcc 的 D43 机制把「语句作用域内的内联定义」一律前置到顶层声明容器, 于是
`gcc/vec.h:1387`

```cpp
template<typename T, typename A> inline size_t
vec<T, A, vl_embed>::embedded_size (unsigned alloc)
  { struct alignas (T) U { char data[sizeof (T)]; }; ... }
```

里的 `U` 变成一个 **TU 级**类, 它的边界 `sizeof (T)` 与 `alignas (T)` 里的 `T` 不在
它的作用域里 —— `array bound 'sizeof (T)' is not an integer constant expression`
就是这条拉平的产物。实测 `embedded_size` 在 `genattr.cc` **从未被实例化** (整个探针
日志里 0 次出现), 也就是说 g++ 在这里连 `U` 都不生成, 而 dcc 却要给它排版。

改法分三层, 判据只有**一个** (依赖与否):

1. `CppParser::template_depth` + `cur_tpl_param_names` (由 `in_template_scope` 统一
   加/减, 闭包写法保证 `?` 早退也不泄漏): `parse_body` 结束时, 体内**依赖包围模板
   形参**的内联定义 (看基类子句、成员类型、成员/记录级 `alignas` 实参、依赖边界
   表达式、枚举底层类型 —— 即布局输入) 留在体内成为 `CppStmt::Decl`, 于是随
   `CppDecl::Template` 一起被 `filter_template_decls` 挡在语义层之外; **不依赖形参的
   定义照 D43 拉平** —— 判据收窄到依赖性, 是为了不把今天已能编译的代码变成新硬错
   (实测 `template <class T> int f(T*){ struct Loc{int n;}; ... }` 被调用时值仍是 7,
   与 g++ 相同)。
2. `TplResolver` 不再从未实例化的体里**物化依赖实例**: `RefSink` 与 `vars` 同进同出
   地维护 `local_ty_scopes`, 引用收集遇到「实参提到块作用域类型名」就丢弃
   (`[tpl] skip-body-local …`), 调用点推导那条路用同一份展平名单
   (`instantiate_class_ref` / `ensure_fn_instance` 各自的 `refs_body_local_type` 闸口)。
   这一步必须与第 1 层同批落地: 只藏定义不藏引用, 下游会在 `vec<U, va_heap, vl_embed>`
   的实例里要 `U` 的完整类型。
3. `Sema::build_stmt` 对 `CppStmt::Decl(Class|Enum)` 给**点名硬错**
   (`a block-scope definition (class 'Loc') reached statement building: ...`):
   实例化时按实参重造依赖型局部类那条路尚未实现 (#52/#51 剩下的活), 而按主模板拼写
   登记成一个定长类就是静默错布局, 这条红线不能踩。

判据实现只有一份: `template::type_mentions_name` / `expr_mentions_name` (含
`ArrayDyn` 的 `Deferred` 边界表达式 —— `char data[sizeof (T)]` 的依赖只在表达式里,
不在元素类型上)。parser 的依赖性判断与 native 的引用过滤问的是同一个问题, 因此
共用一条走查器。

实测: `genattr.cc` 的 `array bound 'sizeof (T)'` **整族消失** —— 34 只 generator TU 的
首错排行换成了 `unsupported opaque declaration: <typename Descriptor, bool Lazy,`
**20 只**, 即 `gcc/hash-table.h:372` 的**模板模板形参带默认实参**
`template <typename Descriptor, bool Lazy = false, template<typename Type> class Allocator = xcallocator>`
parser 认不下, 整条类声明降级成 Opaque (下一站 D265 的靶子)。
通过数 `pass.txt` 从 8 变成 7: 少的那只是 `gengtype-parse`
(`undeclared identifier: is_gty`, 使用点 `gcc/gengtype-parse.cc:916/950`) —— 已用两个
最小复现 (`enum {…} is_gty = NO_GTY;` 裸函数体 / 同一形状放进 `switch` 的 case 块 +
紧随其后的 `enum typekind kind = …`) 排除 D264: 两者在 dcc 下都正常且与 g++ 同值, 而
该 TU 里**没有任何 C++ 模板** (`template_depth` 恒 0, 第 1 层的搬迁不可能触发)。
**归因已坐实**: 用 `git worktree` 把 D263 (`27dde0e`) 的二进制单独建出来跑同一 TU,
首错逐字相同 (`undeclared identifier: is_gty`) —— 这一只是 D262/D263 那一站带进来的,
不是 D264; 新开台账 #54 追它 (复现比真实文件小, 说明还有第三个上下文因素)。
测试 `d264_dependent_local_class_belongs_to_instantiations_not_tu_scope` 钉住三条契约。
套件 **2270 passed / 2 既有失败** (`member_access_on_reference_param_drives_instantiation`、
`gvn_reuses_prior_add`), 零回归。

**未覆盖 (如实登记)**:
- 实例化体内的依赖型局部类仍硬错 (第 3 层), 彻底解法是把局部类按实参重造并改名
  (#52 剩余), 顺带才能消费记录级 `alignas` (#51)。
- `ArrayBound::Deferred` 依然**不参与**模板替换 (`substitute_type` 的 `ArrayDyn` 臂把
  `Deferred` 原样带着走), 所以 `auto_vec<T, N>` 里的 `unsigned char m_data[sizeof (T) * N];`
  (`gcc/vec.h:1699`) 在实例类里仍是悬空 `T` —— 那是同一条依赖的第二个出口, 归 D266。
- 偏特化**内联类体**那条解析路径 (parse_template_decl 里的 partial-spec 探针) 没有
  套 `in_template_scope`, 那里的体内依赖型定义仍按旧行为拉平 (实测未挡路, 因为
  真实 vec.h 的体内定义都在行外定义里)。

## D265 (2026-10-17): 非类型模板形参可以写成**函数指针 declarator**

D264 之后 generator 榜首换成 `unsupported opaque declaration: <typename Descriptor, bool Lazy,`
**20/34**。`DCC_PARSE_TRACE=1` 把真实失败点定在 `gcc/hash-table.h:463-470` 的迭代器惯用法:

```cpp
template<typename Descriptor, bool Lazy,
	  template<typename Type> class Allocator>
template<typename Argument,
	 int (*Callback) (value_type *slot, Argument argument)>
void hash_table<Descriptor, Lazy, Allocator>::for_each (Argument argument);
```

模板模板形参带默认实参 (`template<typename Type> class Allocator = xcallocator`) 本身是
支持的 (G11 的 `TemplateParam::template_params` + 既有默认值臂, 夹具 `/tmp/d265/a1.cpp`
当场通过), 真正拒收的是**第二条头里的 NNTP 写成 `int (*Callback) (…)`**:
`[temp.param]/1` 的 `parameter-declaration` 在 `decl-specifier-seq` 之后可以跟**任何**
declarator, 而既有三条臂 (无名 pack / D100·D172·D206 无名形参 / M30.1 有名形参) 一律
要求类型词后面直接是标识符, 于是撞上 `(` 即整条 `Err` → 顶层容错把声明吞成
`CppDecl::Opaque` → sema 硬报那句 `unsupported opaque declaration`。

改法 (`src/cpp/parser.rs`): 新增一条只接管「此前必败」形态的臂 +
`try_parse_fn_pointer_nttp` / `parse_fn_pointer_nttp_inner`, 把种类折成
`Pointer { to: Function { ret, params } }`; **参数表复用函数 declarator 的同一台机器**
`parse_param_list`, 所以 `value_type *slot` / `Argument argument` / 引用 / cv / `...`
不必再写第二份规则 (规则重复必然漂移, 这里漂移就是静默错类型)。形态不符时恢复词法位置,
逐字不改任何既有成功路径; `(*name)(params) = 默认值` 显式**不接手** (GCC 树里没有这一
形态), 让旧路径给出它原本的硬错, 而不是把默认值吞成「无默认」。

实测 (`DCC_BIN` 指向新二进制, JOBS=3):
- 夹具 `/tmp/d265/a1.cpp` (模板模板形参带默认) 与 `/tmp/d265/a2.cpp` (hash-table.h:463-470
  的 `for_each` 完整形状, 含 `typedef typename Descriptor::value_type`) 都 `wrote`, g++
  `-fsyntax-only` 同判。
- generator 34 只 TU: 那条 20 枚的墙**整族消失**, 榜首下沉为
  `unsupported opaque declaration: <typename T, T zero = T (0)>` **18 枚** ——
  `gcc/wide-int.h` 的 `template <typename T, T zero = T (0)> class generic_wide_int`,
  即**NNTP 的默认值是函数式转换 `T (0)`** (依赖类型 + 括号常量), 下一站 D266 的靶子。
  同一次排行里新露出的单点: `member access on non-class type` 4 枚、
  `genmatch` 的 `struct { … } args[30];` + 后续语句整条 OpaqueStmt、
  `gencfn-macros` 的 `'Traits' not found in qualified name`。
- 通过数 7/34 不变 (台账 #23: lowering 遇第一个硬错即返回, 计数只看首错)。
- 测试 `d265_fn_pointer_non_type_template_param` 钉住「形参名 / 种类 = 指向函数的指针 /
  参数表逐项留下 / 外层既有臂的默认值不丢 / 两条路径都不降级 Opaque」。
套件 **2271 passed / 2 既有失败** (`member_access_on_reference_param_drives_instantiation`、
`gvn_reuses_prior_add`), 零回归。

**未覆盖 (如实登记)**: 函数指针 NNTP 的**实例化** (以真实函数作实参去推 `Callback`) 没有
建模 —— `for_each` 被真正调用时会在下游硬错, 本轮只保证「声明语法不再整条吞掉」;
`(*name)(params) = 默认值` 形态照旧硬错; 成员模板那层的类外定义并回 (`D11`) 与这条新臂
的相互作用未经端到端验证 (18 枚 TU 走不到那里, 因为更前面的 `T (0)` 先挡)。

另: `gengtype-parse` 的 `undeclared identifier: is_gty` 已用 `git worktree` 建出的
**D263 (27dde0e) 二进制**复核 —— 首错逐字相同, 即这一只不是 D264 造成的, 是 D262/D263
那一站带进来的 (台账 #54)。两个最小复现都能编过, 说明还有第三个上下文因素, 需要拿真实
函数体 shrink。

## D266 (2026-10-17): NNTP 默认值是**函数式转换** —— 目标类型在这里是已知的

D265 之后榜首换成 `unsupported opaque declaration: <typename T, T zero = T (0)>` **18/34**,
即 `gcc/wide-int.h` 的 `template <typename T, T zero = T (0)> class generic_wide_int`。
`DCC_PARSE_TRACE=1` 把拒绝点定在同一处 (`src/cpp/parser.rs` 的
`parse_nt_expr_template_arg`): 表达式按普通调用解析成 `Call(Ident("T"), [IntLit(0)])`,
折叠入口 `eval_cpp_const` 不认 `Call`, `nt_arg_from_expr` 也不认, 于是
`expected constant-expression template argument, got 'Call(Ident("T"), [IntLit(0)])'`
→ 整条声明降级 Opaque。

标准侧 ([expr.type.conv]/1-2): 标量类型 `T` 的 `T(v)` 与 `(T)v` 是**同一个转换**;
([dcl.init]/7.1) 又规定默认实参按**形参自己声明的类型**拷贝初始化。所以默认值位置
的**目标类型是已知的** —— 修法就是把这条信息交给折叠器: `parse_nt_expr_template_arg`
多一个 `cast_target` 形参, 三个默认值臂分别传刚解析出的声明类型
(无名臂 `Some(&ty)` / 有名臂 `non_type.as_ref()`), 而**模板实参位置传 `None`**。
成员指针 declarator 那条臂也传 `None`: 它的目标类型不是 `base` 本身, 归约会张冠李戴。

判据是「被调名逐字等于声明类型的裸名 (含 `A::B` 的末段)」, **不是**「这个名字是不是
类型」—— [basic.name]/1 下同一标识符可以同时是类型名与函数名 (台账 #28 的 `mode_class`
就是实例), 按后者猜会把真实函数调用静默读成转换。测试
`d266_functional_cast_non_type_default_uses_declared_type` 两面都钉: `T zero = T (0)`
折出 `NonType(0)`, 而 `T z = f (0)` (f 是函数) 绝不得留下任何折出的常量。
`eval_cpp_const` 对 `Cast` 本来就是透明的 (`src/cpp/cpp_const_eval.rs:1393`), 所以
这里没有新增第二份求值规则。

实测 (夹具 `/tmp/d266/a1.cpp` = wide-int 那一族的最小形状, dcc `wrote` 且
`generic_wide_int<int>` 实例化成功, g++ `-fsyntax-only` 同判): generator 34 只 TU 的
`T (0)` 墙 **18 枚整族消失**, 榜首下沉为
`unsupported statement kind: OpaqueStmt(" !operator== (other);\n  }")` **18 枚** ——
即台账 #15 早已登记的「operator-id 作被调名」惯用法
(`bool operator!= (const X &o) const { return !operator== (o); }`), 不是新面孔。
其余排行: `member access on non-class type` 4 枚、`genmatch` 的
`struct { … } args[30];` 整条 OpaqueStmt、`gencfn-macros` 的
`'Traits' not found in qualified name`、`gengtype-parse` 的 `is_gty` (#54)。
通过数 7/34 不变 (首错遮蔽, 台账 #23)。套件 **2272 passed / 2 既有失败**, 零回归。

**未覆盖 (如实登记)**: 多操作数 `T (a, b)` (类类型的构造, [expr.type.conv]/3) 与
`T()` 值初始化在 NNTP 默认值位置都不归约 —— 前者本来就不是标量转换, 后者 GCC 树里
没有这一写法; 模板**实参**位置的 `int (3)` 仍按调用处理并落回既有硬错, 本站不触碰。

## D267 (2026-10-17): operator-id 本身可以作**被调名**

D266 之后榜首是 `unsupported statement kind: OpaqueStmt(" !operator== (other);\n  }")`
**18/34**。真源是 GCC 全树的 `operator!=` 转发惯用法 ——
`gcc/function-abi.h:203`、`gcc/hard-reg-set.h:113`、`gcc/tree-vect-slp.cc:5318`:

```cpp
bool operator!= (const function_abi &other) const { return !operator== (other); }
```

`[over.match.oper]/5` 明写「运算符函数也可以用它的 operator-id 直接调用」, 而
`parse_primary` 只认标识符: `operator` 关键字一路落到终端
`Unsupported("expression")`, 语句级容错把整条 `return` 吞成 `OpaqueStmt`
(台账 #15 从探针排行里认出来已有若干轮)。

修法是在 `parse_primary` 的终点之前加一条臂: `operator` + `parse_operator_name()`
(与**声明侧同一个** operator-id 解析器) + `(` 实参表, 被调名折成
`format!("operator{}", op.encode_name())` —— 这一条公式的唯一作者是 `Sema` 的
`CppDecl::OperatorFn` 登记路径, 调用点必须用同一个名字, 否则症状会是「声明登记成功、
调用点 `undeclared identifier`」这种两侧都说自己没错的组合。
转型函数 (`operator T`) 的调用形态**不接手**: 它的身份含转换目标
(`member_decl_name` 那一处已经为此分开), 在这里猜就是把两个不同成员函数当一个用。

实测 (夹具 `/tmp/d267/a1.cpp` = 类内 `operator==` + `operator!=` 转发 + `a != b`):
`dcc -c` 通过、链接后可运行, **产物返回值 7 与 g++ 逐字相同**;
generator 34 只 TU 里那 18 枚的语句墙消失, 榜首下沉为
`base class '__dcc_template_int_traits_wide_int_storage' not found
 (派生类 '__dcc_template_wi_int_traits…')` **18 枚** —— 台账 #34/#37 那一族
(实例的基类子句按主模板名换算), 不是新面孔。
其余: `member access on non-class type` 4 枚、`genmatch` 的 `struct { … } args[30];`、
`gencfn-macros` 的 `'Traits' not found in qualified name`、`gengtype-parse` 的 `is_gty` (#54)。
通过数 7/34 不变 (首错遮蔽, 台账 #23 —— 这也是 #23 值得排站的第 N 条证据: 一只 TU 身上
明明叠着三四层墙, 探针一次只看得见最上面那层)。
测试 `d267_operator_id_as_call_callee_uses_the_declaration_spelling` 钉「不降级」与
「被调名 = 声明侧公式」。套件 **2273 passed / 2 既有失败**, 零回归。

## D268 (2026-10-17): 一条特化只有**一个实体** —— 实例身份来自声明侧, 与使用点书写无关

D267 之后榜首是 `base class '__dcc_template_int_traits_wide_int_storage' not found
(派生类 '__dcc_template_wi_int_traits_trailing_wide_int_storage')` **18/34**, 源头
`gcc/wide-int.h:1744-1746`:

```cpp
namespace wi { template <> struct int_traits <trailing_wide_int_storage>
                 : public int_traits <wide_int_storage> {}; }
```

最小复现 `/tmp/d268/a5.cpp` (g++ 编过且值 7, dcc 硬错)。`DCC_TPL_DEBUG=1` 直接看见分裂:
同一个特化发出了**两枚**类 —— `__dcc_template_int_traits_int` (裸名引用) 与
`__dcc_template_wi_int_traits_int` (限定名引用)。派生实例按其中一枚命名, 基类子句按
另一枚命名 ⇒ 「基类没找到」。这是台账 #39 从「隐患」升级成「堵路的墙」的那一条。

根因在**声明侧对归一不可见**: `canonical_name` 的短名通道只从 `templates` 表取命名
空间前缀, 而 `gcc/wide-int.h:427` 的主模板**只有前置声明** —— parser 把它编成自指
`Typedef` 占位 (D101), 从不 `register`, 于是前缀集合为空, 裸名与限定名谁也不归一到谁,
各成一枚实体。

改法 (三层, 判据只有一份):
1. `TemplateRegistry::declared_prefixes_of`: 前缀集合的来源是**全部四张声明表**
   (`templates` / `partials` / `full_specs` / `fwd_class_templates`, 后者把命名空间链
   单独记在 `prefixes`)。顺序固定, 归一是单调函数 —— 实例名与缓存 key 都吃它, 不能随
   迭代顺序漂移。
2. `canonical_name` 只在「声明侧恰好一枚**非空**前缀」时把裸名归一到它; 两票 (a::T 与
   b::T 同名) **不猜**, 原样返回。带前缀的使用点只承认自己那条前缀, 绝不把 `a::T` 挪到
   `b::T`。全局声明 (唯一前缀是空串) 也不会被凭空加前缀。
   `d268_same_short_name_in_two_namespaces_stays_two_entities` 钉住不合并这一侧 ——
   合并就是静默把两个类型当一个用。
3. `TemplateRegistry::declared_instance_name`: 实例名的**第二条算路**收进同一条真源。
   此前命中缓存走注册表规范名、没命中就走 `instantiated_class_name(使用点书写名, 实参)`
   现算 —— 后者不经规范名, 「同源」只剩巧合。基类子句与引用点现在用同一个函数。
   另外 `register_full` / `register_partial` 改为按 `declared_template_name` 一条声明
   记一条实体 (原来一条声明按书写形态记多条), sema 的基类解析补上类型位置早就有的
   唯一性门控回退 (`resolve_unique_class_by_name`)。

实测 (全部在主工作区自建自跑, 不是转述): `git apply` 后 `cargo build --release` 干净;
`/tmp/d268/a1·a4·a5` 编过, a5 **链接运行 = 7 = g++**, 且 `emit#` 里 int_traits 实例
**只剩一枚** (计数 1); generator 34 只 TU 的 `int_traits_wide_int_storage not found`
**18 → 0**, 通过数 7/34 与失败集合不变 (首错遮蔽 #23); 榜首下沉为
`unsupported opaque declaration: <>` **18 枚** —— 新缺陷: `template <> inline bool
is_a_helper <expr_kind *>::test (...)` 这类**「类模板成员的显式特化」定义**
(`gcc/gimple.h:966` 起一族) 被 parser 降级成 Opaque, 复现 `/tmp/d268/e1.cpp`
(pristine HEAD 二进制同样拒, 即不是本站引入)。套件 **2276 passed / 2 既有失败**。

**未覆盖 / 待验 (如实登记)**:
- 实例类名现在带上声明命名空间段 ⇒ 命名空间作用域模板实例的**内部符号名变了**。同 TU
  自洽已验, **跨 TU 与 g++ 的符号一致性未测** —— 这一条必须在下一次真实链接 (zlib /
  fixincludes, 台账 #17) 时复核, 否则「声明一致」只会表现为链接期 duplicate/undefined。
  既有的 `d204_bare_and_qualified_…` 用例期望值也因此改写 (`ns___dcc_template_ns_tr_…`)。
- 实例类沉在命名空间体内、外层按裸名查它仍要靠这条唯一性回退 —— 落位/查找层的结构
  错配 (b) 还在, 本站没有假装解决。

## D269 [temp.expl.spec]/2 + [basic.def.outside]/2: `template <>` 头后面的那条 declaration 未必要是类定义

**规则**。explicit-specialization 的产生式是 `template < > declaration-seq` ([temp.expl.spec]/2),
而 declaration-seq 完全可以是一条**成员函数定义**。GCC 自己用的正是这条书写:
`gcc/is-a.h:193-196` 主模板 `is_a_helper<T>` 里只给成员原型 `template <typename U> static inline
bool test (U *p);`, `gcc/gimple.h:964` 起 20+ 处
`template <> template <> inline bool is_a_helper <gasm *>::test (gimple *gs) {…}` ——
「类模板特化头 + 成员模板特化头」的双头形式 ([temp.expl.spec]/16 的标准形状)。
另一半: [basic.def.outside]/2 要求定义成员时**它所属的类已经定义**, 所以对
`Tpl<实参>::m` 而言, 那个限定前缀本身就是一条完整性使用点 (g++ 在此隐式实例化)。

**根因 (两处, 同源)**。
1. `parse_template_decl` 的 `is_full_spec` 分支**无条件**进 `parse_full_specialization`,
   而后者只认 `template<> <aggr>`: 于是它在紧随其后的第二个 `template` 或 `inline` 上
   `expect_ident()` 失败, 冒泡到顶层容错把**整条声明**吞成 Opaque →
   `unsupported opaque declaration: <>` (实测 18/34 generator TU 的榜首)。
   现在只在头后面确实是聚合关键字时才走那条路; 其余形态消费掉空形参表后
   **交回普通声明机器** —— 第二个头由 `parse_template_decl` 递归消化, 声明本体由
   D209/D211 那条 `Class<args>::member` 真源own身份 (特化头不改变被定义成员的符号身份,
   所以丢弃头而不新建 AST 形状)。聚合判据抽成 `is_aggr_kw_tok` 一份书写, 主流与前瞻共用
   (同 D213 的教训: 两条各写一遍必漂移)。
2. 解析过去之后, 没有人把限定前缀当使用点: 只有显式特化的**声明**会推引用
   (D204 的 `CppDecl::FullSpec` 臂)。新增 `native::outside_class_prefix_ref` ——
   定义形态 (非 `body.is_decl`) 的 `MemberFn/Ctor/Dtor/OperatorFn` 前缀末段若是
   template-id, 就按注册表真源 `TemplateRegistry::written_spec_args` 换成与使用点
   **同一份**实参编码再 `push_ref` (D170 红线: 换第二份编码会造出第二个实体)。

**实测** (主工作区自建自跑)。
- `/tmp/d269/f1.cpp` (忠实照抄 is-a.h + gimple.h 双头形状, g++ 编过并返回 7):
  `unsupported opaque declaration: <>` **消失**; `DCC_TPL_DEBUG` 的 `d269-probe` 行给出
  `class="is_a_helper<der_s *>" ref=Some("is_a_helper_p_der_s")`, `emit#` 里
  `__dcc_template_is_a_helper_p_der_s` **恰好一枚** (members=1, bases=[reinterpret_is_a_helper<der_s*>])
  —— 前缀驱动实例化生效。
- 套件 `cargo test --release cpp::`: **982 passed / 1 failed**, 唯一失败是既有那条
  `cpp::sema::tests::member_access_on_reference_param_drives_instantiation`。
  新用例 `d269_explicit_specialization_header_is_a_declaration_not_an_opaque` 两条契约都在:
  (a) 双头解析成 `MemberFn` 且产物里零条 Opaque; (b) 已声明类级特化时
  `template <> inline bool box_t<int *>::test (int *p)` 整条编得动且 `box_t` 实例恰一枚。
- generator 34 只 TU 的普查**本站未重跑**: 榜首只会从 Opaque 换成下面这条未覆盖项,
  通过数受首错遮蔽 (#23) 影响不可作为前进指标。

**未覆盖 / 明确拒绝的错法 (如实登记)**。
- 前缀指向**主模板派生**的特化 (没有类级特化声明, 例如 is-a.h 的 `is_a_helper<der_s *>`)
  在 sema 仍硬错 `out-of-line member 'test': unknown class '…'`。本站试过放宽
  `resolve_template_id_class_symbol` 的「只认显式特化」守卫 (放行「注册表里确实存在这一枚
  实例」), 结果打掉两条既有契约 `d204_global_primary_template_member_definition_stays_error`
  与 `d204_out_of_line_member_of_undeclared_specialization_stays_error` —— 那两条钉的是
  「不带 `template<>` 头就特化成员」这种非法书写必须硬错 (g++ 报
  `specializing member … requires 'template<>' syntax`)。**合法书写与非法书写在这条 AST 上
  唯一的差别就是有没有那个头**, 而 `CppDecl::MemberFn` 没有承载它的位 (97 处构造点),
  所以守卫原样回滚, 没有留任何静默回退。正解是把「这条定义带显式特化头」建成 AST 事实
  (台账 #57), 不是在查表处放宽判据。
- `template <> inline bool is_a_helper<int *>::test<int> (int *gs)` —— 成员名**后面**再挂
  实参表 (`<int>`) 的书写仍解析不过 (parser 的声明符不接 template-id 尾); gimple.h 不带这一形,
  是 [temp.expl.spec]/16 的另一半, 记在 #57 同一站。

### D269 普查补测 (HEAD 126c208, JOBS=3 / CPUQuota=300%)

generator 34 只 TU: **通过 7 / 失败 27**, 与 D268 后持平 —— 首错遮蔽 (#23) 之下通过数
不是前进指标, 身份才是。榜首**整体下沉一档**, `unsupported opaque declaration: <>` **18 → 0**:

| 枚数 | 首错 |
|---|---|
| 18 | `out-of-line member 'test': unknown class 'is_a_helper<…>'` (= 台账 #57) |
| 4  | `member access on non-class type` (被上一条遮蔽, 本站才露出来) |
| 1  | `undeclared identifier: is_gty` (#54) |
| 1  | `no matching function for call to 'maybe_ne(t_poly_…)'` |
| 1  | `'Traits' not found in qualified name` |
| 2  | `OpaqueStmt(...)` 两条 |

即本站的解析修复**确实吃掉了那 18 枚 Opaque**, 而它们全部转移到「前缀指向主模板派生的
特化」这一条 —— 也就是说 #57 现在是唯一榜首, 且它后面还排着 is-a 系列的**静态成员调用**
(`undeclared tpl static access: test`, D270)。顺序: 先 D270 (调用点机制, 与 #57 无关也
必须存在), 再 #57 (把头建成 AST 事实), 否则 #57 落地后这 18 只 TU 只会换成第三个错。

### 台账注记: `cargo test cpp::` 的 debug 与 release 基线不同 (实测, 不要混用)

D270 一站的教训, 记下来免得再被误判成回归:
- `cargo test --release cpp::` (HEAD 126c208): **982 passed / 1 failed**
  (唯一失败 `cpp::sema::tests::member_access_on_reference_param_drives_instantiation`)。
- 同一份源码 `cargo test cpp::` (debug): **975 passed / 11 failed** —— 多出来的 10 条
  (`d110_…` / `d168_…` / `d169_…` / `d170_…` / `d232_…` / `d233_…` /
  `sfinae_drops_candidate_whose_nested_name_is_missing` / `d113_…` /
  `qualified_alias_template_return_type_is_not_opaque` /
  `cpp::stdlib::header_parse_tests::header_type_traits_parses`)
  在**回滚全部改动之后仍然一模一样地失败**, 即它们是 debug 配置自身的既有状态
  (疑与 debug 下的模板递归深度/栈水位有关, 未查), 不是任何一站引入的回归。

⇒ 本站之后的判据一律以 `--release` 那份为准; 任何在 debug profile 上做的「回归检查」
必须先立 debug 基线, 否则会把 10 条既有失败当成新伤 (本站就差点为此把一个未被证明有害
的改动直接判死)。

## #54 定位 (本站实测到确定复现, 未修)

`gengtype-parse` 首错 `undeclared identifier: is_gty` 源自 `gcc/gengtype-parse.cc:916` 的
`enum { NO_GTY, GTY_BEFORE_ID, GTY_AFTER_ID } is_gty = NO_GTY;` —— 块作用域「匿名枚举定义
+ 尾随声明符」。此前判据不足 (最小复现全部编得过), 本站把上下文逐一排干, 拿到确定复现
`/tmp/d271/v3.cpp`: **同一个块里, 尾随声明符的枚举定义之前若有带 `case`/`default` 标签的
`switch`, 那条声明的变量就不进符号表**; 没有 switch 的同形写法一律正常。

排除项 (HEAD 126c208 的 release 二进制实测, 四个变体同一份 flags):
- `v1` 前置 typedef 变量 + 枚举前多行注释 → 正常 (rc=2 = `GTY_AFTER_ID`, 与 g++ 同值)
- `v2` 前置普通 int 变量 + 多次赋值 → 正常 (rc=2)
- `v4` 前置空 `if` 块 + `for` 循环内再赋值 → 正常
- `v3` 前置 `switch (k) { case 0: break; default: break; }` → **`undeclared identifier: is_gty`**
- 整个 TU `DCC_PARSE_TRACE=1 / DCC_PARSE_DEBUG=1` 的恢复计数为 **0**: 解析层没有任何降级
  发生, 变量是**静默消失**的 (这正是本项目最忌讳的形状, 所以这条优先于新特性)。

⇒ 修法应从「标签语句之后同一块内的声明语句」这条链找: `case`/`default` 的处理与
`stmt_hoisted_decls` (D43 拉平 + D264 按依赖性分流) 的交界 —— 尾随声明符那条 `GlobalVar`
必须在 hoist 之后仍然落回**同一块的语句序列**, 而不是随定义一起被搬走或被丢弃。

## D272 [dcl.dcls]/1: 「定义后面还有没有声明符」必须是**本条定义**的属性 (找回一只 generator TU)

**症状**。`gengtype-parse.cc` 首错 `undeclared identifier: is_gty`, 而整个 TU 的
`DCC_PARSE_TRACE` / `DCC_PARSE_DEBUG` 恢复计数是 **0** —— 变量不是被降级丢掉的, 是**静默**
丢掉的 (#54 挂了几站, 之前所有最小复现都编得过, 因此一直找不到触发条件)。

**根因**。`CppParser::aggr_def_terminated_by_semi` 是 D263 加的 parser **字段**, 只在
`parse_aggr_decl_impl` 里写 (入口复位 / 定义后紧跟 `;` 时置真), 由语句侧的
`parse_local_inline_aggr_def` 之后的 D261 判据读 (`parser.rs:20847`: 位为真 ⇒ 这条声明只
引入类型名, 发 `CppDecl::Empty`)。但 `parse_local_inline_aggr_def` 的**枚举分支**走
`parse_enum_decl`, 它从不碰这个位 ⇒ 读到的是**上一条聚合定义**留下的值。后果: 文件作用域
只要出现过一次 `struct S { int c; };` (GCC 里到处都是), 这个位就恒真, 之后任何块作用域
`enum {…} v = …;` 都被判成「没有声明符」, 声明符连同变量一起丢弃。

**定位方法** (逐条排除, 全部用 HEAD 的 release 二进制跑, 不做任何猜测性修改):
`switch` + `case`/`default` 在前 → 正常 (我最初的假设, **被证伪**); 匿名枚举在具名 struct
定义之后 → 失败; 具名 `enum E {…} v;` → 同样失败; 匿名 **struct** + 声明符 → 正常 (它走
`parse_aggr_decl_impl`, 自己复位)。⇒ 触发条件是「本 TU 里有聚合定义」∧「块作用域枚举带声明符」。

**修法**。`parse_local_inline_aggr_def` 入口把该位复位 (每条内联定义自己判定), 枚举分支自己
给出结论: `parse_enum_decl` 之后若紧跟 `;` 就吃掉它并置真 —— 与 `parse_aggr_decl_impl`
逐字同口径, 不是给 `is_gty` 这个拼写开后门。

**实测**。`/tmp/d271/{v3,x1,x2,y2,y4}` (带/不带 switch、具名/匿名枚举) 现在都编过且
**运行值与 g++ 相同** (=1); 不相关的 `{y1,y6,w1,w4}` 保持原值; **真实 TU
`gcc/gengtype-parse.cc` 用探针记录的真实 flags 编过** (rc=0, 之前是 126c208 上的首错) ——
即 generator 回到 8/34 (普查留待下一站重跑确认)。
**未覆盖 (如实登记)**: 块作用域「只有定义、没有声明符」的枚举 (`enum {C,D};`) 仍硬错
`unsupported statement kind: …` —— 那是 D261 的 `CppDecl::Empty` 在 sema 侧还没有语句臂,
本站**没有**与 HEAD 对照过这条 (它是我在改动之后才写的夹具), 所以不下「已修好/未弄坏」的结论,
只登记为待查。

## D270 [class.static.mdecl]/1 + [class.member.lookup]/2: `Tpl<实参>::m` 的 m 也可以是**静态成员函数**

**规则与根因**。限定名里的成员**先在类作用域里查** ([class.member.lookup]/2), 而
`Sema::build_expr` 的 `TplStaticAccess` 臂此前只做非限定查找 (`lookup_unqualified`),
类作用域成员不可能出现在非限定作用域链上 —— 于是 `gcc/is-a.h:208/213` 一族
(`is_a_helper<T *>::cast / ::test`, 以及经 `is_a<T>()` 展开的成千上万个调用点) 一律
`undeclared tpl static access: test`。修法不是再写一套查找: 该臂改为问**同一座桥**
`lookup_in_class` (经新增的 `static_member_of_class_scope` / `ClassScopeMember`), 它与
「写类名 `C::m`」「写实例名 `__dcc_template_C_int::m`」两种既有书写用的是同一个函数、同一套
判据, 因此三种书写不可能选中不同符号 (D202/D204 反复要求的单源性)。静态成员函数无 `this`,
所以发 `HirExprKind::Global(sym)` 即普通调用。

**三条绝不猜的边界** (每条都是「静默错值」的形状, 全部落回既有路径保持**如实失败**):
- 重载集: 本臂站在**被调表达式**位置, 手上没有实参类型, 做不了 [over.match.funcs] 的决议;
  而下游 `refine_free_function_overload` 只认 `kind == Function`, 对 Method 原样返回 ——
  在那里取第一个候选就是调错函数体。
- 候选是类型名 (嵌套类 / typedef): 那是 [expr.type.conv] 的另一条语义, 已在
  `native.rs::called_type_member_name` 就地处理。
- `lookup_in_class` 报歧义 (菱形/多基同名): 交回调用方既有诊断。
- **静态数据成员故意不放行**: 类外定义 `int box_t<int*>::counter = 5;` 的存储在 dcc 里还没有
  实体 (连非模板同形 `plain::counter` 也报 `'counter' is not a value`), 发 `Global(sym)` 等于
  把读接到没分配过的槽 —— 实测 `box_t<int*>::counter == 5` 打 3 而 g++ 打 7
  (`/tmp/d270/d2b.cpp`), 正是红线。存储那一半另站处理 ([basic.static.def]/2 + [temp.static]/1)。
  非静态成员被限定名当值用则**如实硬错** (`non_static_member_via_tpl_qualifier`), 绝不落回
  非限定查找去撞一个同名无关实体。

**实测** (release 二进制, 逐条对拍 `/tmp/d270` 全部夹具): **27 条**两边都编过且**运行退出码
相同** (含 a1 = 3 = g++), 7 条两边都拒 (故意负例), 8 条 g++ 过而 dcc 如实失败
(c2/c3 = 链接期 `_Unwind_Resume`, 属台账 #4 的既有链接门; d2/d2b/d2c = 上面故意挡住的静态
数据成员; a4/n2/n4 = 重载集与既有形状, 保持原诊断), 2 条 dcc 过而 g++ 拒 (conv/d1, 记录为
宽松度差异, 非本站引入)。**普查不变**: `genattr.cc` 仍停在
`out-of-line member 'test': unknown class 'is_a_helper<rtx_expr_list *>'` —— 榜首还是 #57,
本站修的是它后面的那一层。套件 `cargo test --release cpp::` = **986 passed / 1 failed** (基线 982/1, 多出的 4 条是本站新增用例),
唯一失败仍是既有的 `cpp::sema::tests::member_access_on_reference_param_drives_instantiation`。

## 普查 (HEAD f3363a7, D269+D270+D272 之后, generator 34 只)

**通过 7 → 8** (`gengtype-parse` 在普查口径下确认恢复, 不只是手工单 TU 复现)。身份:

| 枚数 | 首错 | 台账 |
|---|---|---|
| 18 | `out-of-line member 'test': unknown class 'is_a_helper<rtx_expr_list *>'` | #57 |
| 4  | `member access on non-class type` | 未立账 (D272 后新露) |
| 2  | `OpaqueStmt(...)` (`genhooks` 的逗号表达式组; `genmatch` 的 `enum arg_kind {…} args[30];` 块作用域定义 + 数组声明符) | #59 家族 / 待立账 |
| 1  | `no matching function for call to 'maybe_ne(t_poly_int_n1_ushort, ushort)'` | #48 候选 |
| 1  | `'Traits' not found in qualified name` | #19 |

#57 仍是唯一榜首, 且它的实现路线在本站查清了一件事, 记下来免得下站重走: **不要用
「有没有 `template<>` 头」当判据去放宽 `resolve_template_id_class_symbol`** —— D204 那两条
契约钉的形状 (`template <typename T> struct tr { static int f(const T&); }; int tr<int>::f(...)`
与 `wi::traits<int>::get`) 的**共同点是成员非模板**, 而 rtl.h:476 / is-a.h 的 `test`
是**成员模板** (`template <typename U> static inline bool test (U *p);`)。按 [basic.def.outside]/2
+ [temp.expl.spec]/1, 「为某个特化定义一个成员模板」与「为某个特化定义一个非模板成员」在语言里
本来就是两条不同的规则 (后者才需要 `template<>`), 所以判据应当是**成员是不是成员模板** ——
它直接对应合法性, 而不是对应某一种书写。注意这条路的未知数: 实例类的成员表里到底有没有
`test` 这一枚成员模板 (台账 #44「把类外成员模板定义并回宿主成员表」仍未完成), 下站先查这个。

## D273 未成立 (已回滚, 记录查证结果, 不留死代码)

按上一站定下的判据实现了「成员是不是成员模板」这道闸 (`out_of_line_member_template_class`:
前缀末段是 template-id ⇒ `written_spec_args` 换实参 ⇒ `template_instance_class_symbols_at`
找**已实例化**的那枚类 ⇒ 在 `inst_cache` 里按类名取它的 AST 成员表, 要求存在
`CppDecl::Template { decl: MemberFn { name == m } }`), 编译干净, 但**实测为零进展**:

- `/tmp/d269/f1.cpp` 与 `/tmp/d268/e1.cpp` 仍停在 `out-of-line member 'test': unknown class …`;
- `genattr.cc` 首错不变;
- `cargo test --release cpp::` = 986 passed / 1 failed, 与基线逐字相同,
  两条 D204 契约 (`..._stays_error`) 仍 ok —— 即这道闸**既没修坏东西, 也没走到**。

闸没有命中, 只剩两个候选断点 (下站按这个顺序查, 别再从头猜):
1. **符号侧**: `template_instance_class_symbols_at(&[], "is_a_helper", args)` 给空。D269 的
   `emit#` 已证明 `__dcc_template_is_a_helper_p_der_s` 这枚类**被发出来了**, 所以这里更可能
   是「发出的实例类落在哪个作用域 / 按什么名字可查」(D268 之后实例名带声明命名空间段,
   台账 #12/#37 那条「落位与查找层错配」还没修完)。
2. **成员表侧**: 实例类体里那条 `template <typename U> static inline bool test (U *p);`
   在单态化后**不再是** `CppDecl::Template { decl: MemberFn }` 形状 (D11 把成员定义并回类体、
   `substitute_decl` 代入形参、成员模板也可能被展平掉)。这条一旦成立, 判据就要问
   「主模板声明里 `m` 是不是模板」而不是问实例类体。

**先做一个只读实验再动代码**: 拿 f1.cpp 打印 `inst_cache` 里 `__dcc_template_is_a_helper_p_der_s`
的 `members` 列表 (每条的判别式与名字), 一次就能分辨是 1 还是 2。实现存档:
`/tmp/d273_gate_attempt.patch` (回滚前的 sema.rs)。

## D274 成员模板那道闸命中了 (但榜首只挪动一半)

上一站查到的形状是对的: 成员模板在 dcc 的 AST 里是 `CppDecl::Template { decl: FreeFn }`
(**不是** `MemberFn`), 判据按 `DCC_D196_DEBUG` 的实测输出改正后:

- `/tmp/d269/f1.cpp` (is-a.h + gimple.h 的双头形状, 成员是 `template <typename U> test (U *)`)
  **越过** `unknown class`, 前进到下一层 `tpl static access 'is_a_helper::test' is not a value`
  —— 即限定前缀现在能落到那枚已实例化的类上, 剩下的是「成员模板的定义怎样在实例类上生成
  可调用实体」(台账 #44, 以及 D270 故意挡住的静态数据成员那一半同族)。
- `/tmp/d268/e1.cpp` **仍然** `unknown class`, 这是**正确**行为: 它的 `test (void *gs)` 是
  **非模板**静态成员, 按 [temp.expl.spec]/1 给具体特化定义它必须写 `template<>` 头,
  g++ 同样拒 (`specializing member ... requires 'template<>' syntax`) —— 判据没有把非法书写
  一起放行, 两条 D204 契约实测仍 ok。
- `genattr.cc` (榜首那 18 只的共同首错) **未变**。⇒ 18 只 TU 里的 `is_a_helper` 成员形态与
  is-a.h 的 `test<U>` 不完全一致, 下一站先把 `gcc/rtl.h:476` 处 `is_a_helper` 的**主模板声明**
  打出来 (`DCC_D196_DEBUG` 的 `[d196-src]` 行) 再动判据; 若那里的 `test` 也带 `U` 形参而闸仍
  不命中, 断点就回到候选 1 (实例类的作用域落位与裸名查找错配, 台账 #12/#37)。

套件: 见本次提交说明。

## D274 之后的一次只读诊断 (不改代码, 把 #57 的断点收窄到一条)

对 `genattr.cc` 用**记录的真实 flags** 跑 `DCC_D196_DEBUG`:
- `[d196-src] is_a_helper members=Template { decl: FreeFn { name: "test", params: [("p", Pointer{ to: Class("U") })], is_static: true, is_inline: true } }`
  ⇒ rtl.h 这一族的 `test` **确实是成员模板**, D274 的判据方向没有错;
- `[d196-class] __dcc_template_is_a_helper_p_rtx_expr_list members=Discriminant(12)`
  ⇒ 实例类也确实被建出来了 (D269 的前缀驱动在真实 TU 里生效)。
- 但首错变成 `out-of-line member 'test': unknown class 'is_a_helper<cons…'` —— **const 限定的
  指针实参** (`gcc/rtl.h` 的 `is_a_helper <const gassign *>` 一族)。f1/e1 用的是 `der_s *`
  (无 const) 能通过, 带 `const` 的书写过不了。

⇒ 断点既不是「成员是不是模板」(已排除), 也不是「实例有没有建」(已排除), 而是**书写实参文本
经 `written_spec_args` 编码后与使用点/登记键不一致** (cv 位丢在哪一格:
`Pointer { to_cv, to: Class("const gassign") }` vs `Pointer{ to: Class("gassign") }` +
const 记在 `to_cv`)。下站第一件事: 打印 `written_spec_args("is_a_helper", "const gassign *")`
的 `type_key`, 与实例类登记名 `__dcc_template_is_a_helper_p_rtx_insn_list` 一侧的 key 对齐,
差在哪一格补哪一格 (D170/D268 的同一口径: 两侧必须同一真源, 不许再写第二份编码器)。

## D275 未落地 (已回滚), 但挖出一条**静默错值**级缺陷: 模板实参身份丢掉了所指类型的 cv 限定

**动手动机**: #57 的 18 只 TU 全部停在 `unknown class 'is_a_helper<const …>'`, 而上一站的
只读诊断给出 `written_spec_args("is_a_helper", "const base_t *") -> None`。查下去发现:
文本通道的 `PatternArg` 只有 `Concrete(文本) / Ptr / Ref / Spec / Const`, **没有 cv 位**,
所以带 cv 的书写实参一律编不出来。

**改法** (存档 `/tmp/d275_written_arg_encoder.patch`): 把「身份编码」从模式匹配通道里摘出来,
`written_spec_args` 的具体实参一律交回**使用点同一个编码器** (token 流上的
`parse_mangle_type`, 新增 `parser::parse_written_type_text`), 依赖实参改由真源
`type_mentions_name` 判定。效果实测: `f1`/`c3` 越过 `unknown class`, **`genattr.cc` 首次
离开这 18 只 TU 共同的那堵墙** (变成 `'T' not found in qualified name`), 套件 986/1 不变,
两条 D204 契约仍 ok。

**但这条路本身是错的, 所以我把它退回了** —— 因为 `ref=Some("is_a_helper<p_base_t>")`:
cv 在编码里**整个消失**, `is_a_helper<const base_t *>` 被算成与 `is_a_helper<base_t *>`
同一个键。也就是说改动把一个**响亮失败**换成了**静默绑到另一个实体**。

**顺带查出真缺陷 (HEAD 61b4394 实测, 与本次改动无关)**: cv 丢失不是写入侧独有的,
使用点侧同样丢。两条证据:
1. `template <typename T> struct W { T v; };` 同时用 `W<base_t *>` 与 `W<const base_t *>`
   ⇒ `DCC_TPL_DEBUG` 只发**一枚** `__dcc_template_W_p_base_t` ([/tmp/d275/k1.cpp])。
2. 取值层面 (决定性): `template <> struct tr<const int *> { static const int v = 2; };`
   与主模板 `v = 1` 并存时, `tr<int *>::v` **dcc 给 2, g++ 给 1**; 反过来只特化
   `tr<int *>` 时 `tr<const int *>::v` 同样 **dcc 2 / g++ 1**
   ([/tmp/d275/v1.cpp], [/tmp/d275/v2.cpp]) —— 即「为一个特化写的实现被静默套到另一个类型上」。

**定性**: 这不是「编不过」, 是 [temp.spec]/4 + [diff.typedef]/类型身份层面的**静默错值**:
两个不同的 C++ 类型得到一个实体、一份布局、一组成员。GCC 里 `const T *` 形式的实参极多
(`is_a_helper<const T *>` 偏特化、`int_traits<const …>` 等), 因此这条必须在 #57 之前修,
否则 #57 修完也是错值。修法方向 (下一站): 令类型身份包含 cv —— `MangleType::Pointer.to_cv`
已存在, 但 `type_key` 与实例命名没有把「所指类型的 cv」编进去; 需要
(1) 定出 cv 在 key/实例名里的唯一编码口径, (2) 一次性改真源 (不使用第二份编码器),
(3) 用 v1/v2/k1 + 布局 sizeof/offset 对拍 (g++ 为 oracle) 作为验收, (4) 复核既有全部实例
命名变化后的跨 TU 符号一致性 (台账 #17 那条未验项)。

## D276 + D277 模板实参的身份必须带所指类型的 cv (静默错值修复 + #57 的 const 墙塌了)

**缺陷与症状** (HEAD `61b4394` 实测, 与本站改动无关): dcc 看不见类型模板实参上的 cv。
- 实体层面: `W<base_t *>` 与 `W<const base_t *>` 只发**一枚** `__dcc_template_W_p_base_t`;
- 取值层面 (决定性): 只特化 `tr<const int *>` (v=2) 而问 `tr<int *>::v` ⇒ **dcc 2 / g++ 1**,
  反过来只特化 `tr<int *>` 而问 `tr<const int *>::v` 同样 **dcc 2 / g++ 1**。
  即为一个特化写的实现被静默套到另一个类型上 —— 本项目红线, 不是「编不过」而是「编出错答案」。
夹具: `/tmp/d275/{k1,v1,v2,p3}.cpp`。

**两个缺口, 一条链**:
1. **D276 (编码端)**: `type_key` 当年写的是 `MangleType::Pointer { to: t, .. }` —— D87 把
   `to_cv` 加进类型模型时**没人读它**, cv 在键里根本不存在。修法是给 `CvBits` 加唯一一份
   `key_tag()` (`""` / `"c_"` / `"v_"` / `"cv_"`), `Pointer`/`Reference` 两条臂都接上。
   **无限定返回空串**, 所以既有键与既有实例名逐字不变 —— 只有带 cv 的实参得到新键,
   这条改动的爆炸半径因此是零 (全量套件 2284 passed / 2 既有失败, 与改前同一组失败)。
2. **D277 (书写端)**: 类外定义/查找用的 `written_spec_args` 走的是**偏特化模式通道**
   `PatternArg` (`Concrete/Ptr/Ref/Spec/Const`, 表示「这里是个类型」), 它既没有 cv 位,
   末尾对带空白的书写 (`const base_t`) 还直接判否 ⇒ `is_a_helper<const base_t *>` 一律
   返回 `None`。修法是把**身份编码**从模式匹配里摘出来: 具体实参一律交回使用点同一个
   编码器 (token 流上的 `parse_mangle_type`, 新增 `parser::parse_written_type_text`,
   尾部有剩余 token 就如实 None), 依赖实参改由真源 `type_mentions_name` 判定,
   非类型字面量留在原通道。

**为什么必须两条一起落**: 只做 D277 会把**响亮失败**换成**静默绑错实体** —— 当时实测
`ref=Some("is_a_helper<p_base_t>")` (cv 没了), 所以我先回滚了单独的 D277 存档
(`/tmp/d275_written_arg_encoder.patch`), 补上 D276 之后再一起落。顺序错了就是拿红线换进度。

**实测** (release 二进制, 真实记录 flags):
- `/tmp/d275/v1·v2·p3·k1`: 取值全部与 g++ 一致 (1/1/1/16), k1 现在发**两枚**
  `__dcc_template_W_p_base_t` + `__dcc_template_W_p_c_base_t`;
- `/tmp/d269/f1.cpp`、`/tmp/d275/c3.cpp` (is-a.h + gimple.h 的双头形状) 越过
  `unknown class`, 前进到 `tpl static access 'is_a_helper::test' is not a value` (= 台账 #44);
- **榜首换墙**: `genattr.cc` 不再停 `unknown class 'is_a_helper<…>'`, 变成
  `'T' not found in qualified name`; `/tmp/d268/e1.cpp` 仍 `unknown class` —— 这是**正确**
  的 (它的 `test` 是非模板静态成员, [temp.expl.spec]/1 要求 `template<>` 头, g++ 同样拒),
  两条 `d204_*_stays_error` 契约实测 ok;
- 用例: `d276_type_key_encodes_pointee_cv` (含「无限定键逐字不变」这条守口)、
  `d276_const_and_nonconst_pointer_arguments_are_two_entities` (两枚实体 + 计数 2)、
  `d277_written_cv_qualified_argument_resolves_to_its_own_instance`;
  `cargo test --release cpp::` = 989 passed / 1 既有失败; 全量 = 2284 passed / 2 既有失败。

**仍未覆盖 (登记)**:
- **叶子类型的 cv** 不在身份里: `tr<const int>` 与 `tr<int>` 仍塔 (`/tmp/d275/p1.cpp`:
  dcc 2 / g++ 1), **指针本身的顶层 cv** 同样 (`int *const`, `/tmp/d275/p2.cpp`)。
  根因不同: `MangleType` 的叶子 (`Int`/`Class(名)`) 与 `Pointer` 的**顶层**位置根本没有
  cv 字段 (D87 只给了「所指类型的 cv」)。要修得给类型模型加一份 cv 承载 (新变体或叶子字段),
  并把 `convert_type`/布局/替换各处接上 —— 那是独立一站, 台账 #60 保留这条。
- 实例名现在带 cv 段 ⇒ **跨 TU 符号一致性**仍未测 (台账 #17 的既有未验项, 与 D268 同一格)。
- 普查待跑: 18 只 TU 的 `unknown class 'is_a_helper<…>'` 应当整族消失, 下沉成
  `'T' not found in qualified name` 或 #44 那一层。

### 普查 (HEAD `40da467`, D276+D277 之后)

**通过 8 / 失败 26 (计数不变, 首错遮蔽 #23), 但榜首整族换墙**:

| 枚数 | 首错 | 说明 |
|---|---|---|
| 18 | `'T' not found in qualified name` | **原 `unknown class 'is_a_helper<…>'` 那 18 只全部下沉到这里** |
| 4  | `member access on non-class type` | 不变 |
| 2  | `OpaqueStmt(...)` | 不变 (genhooks / genmatch) |
| 1  | `no matching function for call to 'maybe_ne(t_poly_int_n1_ushort, ushort)'` | 不变 |
| 1  | `'Traits' not found in qualified name` | 不变 (gencfn-macros) |

即 `unknown class` 这一类在 generator 里 **18 → 0**。新榜首是「限定名里的 `T` 找不到」——
形状是成员模板定义体/形参里的**自己那一层形参名** (`template <typename U> … box_t<X>::test(U *)`)
在落到具体特化时没有被代入/绑定, 与 #44 (类外成员模板定义并回宿主成员表) 是同一家族,
`'Traits' not found in qualified name` 很可能是同一处的另一条书写。下一站从这两条一起查。

## D279 [over.match.viable]/1: 显式模板实参的调用必须按**函数形参表**筛候选

**榜首墙**: `'T' not found in qualified name` (18/26 只 generator TU)。上一条普查记录把它的
猜测写在「成员模板那一层的形参名没代入」(=#44 家族) —— **这个猜测是错的**, 实测证明如下。

**真源** (`gcc/machmode.h:371` 与 `gcc/gimple-range-*`/rtl 侧同名的 `is_a`):

```cpp
template <typename T> inline bool is_a (machine_mode mm) { return T::includes_p (mm); }   // A
template <typename T> inline bool is_a (rtx_expr_list *p) { return …; }                   // B
is_a <rtx_expr_list *> (rt);   // 调用点
```

调用点写的是 B 的显式实参, 实参类型也是 `rtx_expr_list *`, 但 dcc 选中了 **A** —— A 的体里
`T::includes_p` 的 `T` 已被代成 `rtx_expr_list *`, 于是报 `path=[T] name=includes_p`
(在 sema 里新加的 `QUALFAIL` 探针实测打印, 随后该探针留在 `sema.rs`)。

**根因**: 候选可行性判定 `normalize_args` 只做两件事 —— `resolve_args` (**模板形参**元数 +
默认实参 + `requires`) 与 `signature_is_viable` (签名里的依赖名 `X<A>::m` 是否存在)。
两者都**与函数声明符的形参表无关**, 所以 [over.match.viable]/1 的「参数个数与类型要能配」
这一步整个缺失。`gcc/is-a.h` 一族 (`is_a / as_a / dyn_cast / safe_as_a`) 恰恰是
**同名、同模板形参表、只差函数形参类型**的重载集, 因此在真树上必然踩中。
这也解释了 `/tmp/d278/o2.cpp` (只有一支候选) 一直是对的、`o1.cpp` (两支) 一直是错的。

**修法** (`template.rs`, 全局机制, 不认名字):
- `TemplateRegistry::normalize_args_for_call(name, args, arg_tys)` = 既有 `normalize_args`
  的两步 + 新第三步 `params_accept_call_args`;
- `params_accept_call_args`: 用**实例化同一份** `substitute_type` 把形参类型代入模板实参,
  再逐位调用 `call_arg_compatible`;
- `call_arg_compatible`: **保守**判据 —— 键相等放行; 两侧都是「类族名 / 恰好一层指向类族的
  指针或引用」时才比较, 值与指针/引用之间没有隐式转换 ⇒ 否决, 类名不同 ⇒ 否决。
  其余形状 (整型↔枚举、数组→指针、`0`→指针、更深一层指针、`Template`/`TplMember`) 一律
  返回 true **不否决**。推不出类型的实参位置 (`None`) 同样不参与否决。
  这是刻意的: 没有完整 [conv] 表时, 宁可不剪也不误剪 (踢光合法候选会比选错更难查)。
- 调用点 (`native.rs` 支 (a)) 只在 `is_call` 时走新函数, 非调用形态 (取地址等) 仍是
  `normalize_args`; D222 的前缀重推支 (`normalize_args_partial`) 原样保留在后面。

**实测** (release 二进制, 真实记录 flags):
- `/tmp/d278/o1.cpp`: dcc 与 g++ 同为 7 (原 FAIL); `/tmp/d278/o2.cpp` 仍 7;
- cv 身份守口未破: `/tmp/d275/{v1,v2,p3,k1}` = 1/1/1/16, 与 g++ 逐值一致;
  `p1/p2` (叶子 cv, #60) 与 `p4` (#48)、`c3/c2` (#44) 停在点**逐字不变** —— 即 D279 没有
  把任何一条已知墙挪位;
- **榜首换墙 (第二次)**: `genattr.cc` / `genopinit.cc` 不再停 `'T' not found in qualified name`,
  前进到 `identifier '__dcc_template_is_a_helper_p_rtx_expr_list' is not a value
  (使用点: __dcc_tplfn_is_a_…_p_rtx_expr_list)`; `gengtype.cc` 用记录 flags **rc=0 通过**;
  `genconstants.cc` 下沉到 `member access on non-class type` (原普查的第 2 类, 4 只)。
  新首错正是台账 **#44** 那一层 (成员模板的实体没进宿主成员表 ⇒ 裸名按类实体登记)。
- 用例: `d279_explicit_arg_call_selects_the_parameter_viable_overload` (恰好实例化一支,
  且是 rtx 那支)、`d279_viable_overload_still_selected_when_argument_matches`
  (实参配得上时不许被筛光); 两条都断在 `__dcc_tplfn_is_a_` 前缀内 —— 第一轮我把断言写成
  「名字里不含 `machine_mode`」, 被无关的普通成员函数
  `scalar_int_mode_includes_p_Cmachine_mode` 误触发, 契约本身没变, 是断言口径错。
- `cargo test --release cpp::` = 991 passed / 1 既有失败; 全量 = 2286 passed / 2 既有失败。

**仍未覆盖 (登记)**: 榜首 `… is not a value` = #44; `'Traits' not found in qualified name`
(gencfn-macros) 待普查确认是否同一条 (现在有两个原因相似的形参表缺口: #48 数组到指针、
#43 变参元数)。`normalize_args_partial` (D222 前缀支) **尚未**接形参表筛选, 若普查显示
仍有选错重载的形状, 下一步把它接同一判据。

### 普查 (HEAD `b7bfd84`, D279 之后)

**通过仍是 8 / 失败 26** —— 但榜首整族再下沉一层 (`'T' not found` 18 → 0):

| 枚数 | 首错 |
|---|---|
| 18 | `identifier '__dcc_template_is_a_helper_p_rtx_expr_list' is not a value (类别 class; 使用点 __dcc_tplfn_is_a_…_p_rtx_expr_list)` |
| 4  | `member access on non-class type` |
| 2  | `OpaqueStmt(...)` |
| 1  | `no matching function for call to 'maybe_ne(...)'` |
| 1  | `'Traits' not found in qualified name` |

那 18 只的停在点正是台账 **#44** (类外成员模板定义并回宿主成员表), 也就是 D279 之前那一墙
的下一层 —— 换墙不换计数是 #23 (首错遮蔽) 的预期形态。

## D281 类外定义的成员模板: 归属与静态性都只在类内声明那一行

**最小复现** `/tmp/d280/r1.cpp` (逐形取自 `gcc/is-a.h:192-197` + `gcc/rtl.h:473-479`,
g++ 运行得 7, dcc 原报榜首那条)。诊断链 (新探针 `DCC_SEMA_TRACE` 的
`TPLSTATIC` / `CLSSCOPE` / `OOLMEMBER` 三行, 加 `DCC_TPL_BODY` 打实例化后的函数体):

1. 实例类符号**找得到**, 但 `lookup_in_class(cls,"test")` 给 `cands=[]`;
2. 同时 `OOLMEMBER … existing=false` —— 类外定义确实到达 sema 并**新建**了实体;
3. 于是根因是**登记位置**: `build_out_of_line_member_fn` 走 `existing=None` 那一支时
   把符号加在**当前 (文件) 作用域**, 而 `lookup_in_class` 读的是宿主类作用域那张表。
   副作用还有一条: 这个名字反倒出现在非限定作用域链上 (榜首那条 `is not a value`
   就是落回 `lookup_unqualified` 捞到 Method 之后的诊断)。
4. 修好 (3) 之后诊断变成 `cannot use member function 'is_a_helper::test' without an
   object` —— 静态性也没了。同一条理由: `static` 只写在类内声明 ([class.static.mdecl]/1,
   类外定义**不得**重复), 而成员模板的类内声明在 sema 没有符号 (`CppDecl::Template =>
   Ok(())` 那一臂), 新建实体时无处继承这一位。这一位不是修饰性的: 非静态走 `this`,
   实参整体错位 ⇒ 静默错值那一类红线。

**修法** (`sema.rs`, 两条都在真源上):
- `build_out_of_line_member_fn`: `existing=None` 且宿主类有作用域时, 把
  `current_scope` 切到类作用域再 `build_function` ([class.member.lookup]/1: 成员名字
  属于类作用域; 体内非限定查找的起点也随之正确, [basic.lookup.classref])。
  Method 的链接名与此无关 (`compute_linkage_name` 对 Method 直接返回 None), 已实测符号
  名逐字不变 (`__dcc_template_is_a_helper_p_rtx_expr_list_test_PCrtx_def`, `T` 不是 `U`)。
- `member_template_decl_is_static(class_id, member)`: 从 `inst_cache` 里那枚实例类体的
  AST 成员表问「同名成员模板声明是否 `static`」, 或进 `FnSym::method` 的静态位。判据
  形状沿用 D274 的实测结论 (成员模板在 AST 里是 `Template{FreeFn}`, 也收 `MemberFn`)。

**实测**: `r1.cpp` 编译+链接+运行 **7 = g++**; `/tmp/d280/r2.cpp` (两个形参 `U *p, int q`,
专门测「有没有多塞一个 this」) 也是 **34→7 = g++**; `cargo test --release` = 2286 passed /
2 既有失败 (零回归); 新用例 `d281_out_of_line_member_template_definition_binds_as_static_class_member`
断言「定义恰好一枚实体」且「调用点的被调目标与定义是**同一个符号名**」。
`genattr.cc` 榜首再下沉: `is_a` 那一处过了, 现在停在 `safe_as_a` 的 `is_a_helper<T>::cast`。

**#44 剩下的另一半 (登记, 本站不假装解决)**: `cast` 定义在**类体内**的成员模板上
(`gcc/is-a.h:177` 的 `reinterpret_is_a_helper::cast`, 以及 `:206-214` 偏特化里那两个
类内定义的成员模板)。sema 不给 `CppDecl::Template` 成员建符号, 于是「类内定义的成员模板」
**完全没有实体** —— 需要真正的成员模板实例化: 调用点按实参类型推导成员模板自己的形参
(这里 `U`), 产出一枚具体的类成员函数实体并排在消费者之前。那是 D282 的站。

## D282 类模板实例的成员模板: 调用点单态化, 实体归属于定义它的类

**榜首**: 18 只 TU 停在 `identifier '__dcc_template_is_a_helper_p_rtx_expr_list' is not a
value` —— D281 修好了 `test` (类外特化定义那一形), `genattr.cc` 前进一格停在
`safe_as_a` 的 `is_a_helper<T>::cast (p)`。同一处 g++ 给 7 (`/tmp/d280/r4.cpp`, 逐形抄
`gcc/is-a.h:172-197` + `:253`)。

**根因**: `cast` 是**类模板实例自己的成员模板**, 而且定义在**依赖基类**
`reinterpret_is_a_helper<T>` 里。dcc 的成员模板实例化只覆盖了两形 (D251 的
`va_heap::reserve` = 普通类的成员模板, D253 的类外定义), 「某一枚实例的成员模板」这一形
整条不存在: 注册表里那条 `is_a_helper::cast` 的函数类型还带着**裸形参 `T`**
(返回类型就是 `T`), 拿它当候选会实例化出一个没代入 `T` 的函数; 而调用点的被调名
`TplStaticAccess` 在 `fn_call_site` 里根本没有分支, 直接 `_ => return` 交回 sema,
sema 那一侧只认「已经有符号的成员」(D270/D281) —— 成员模板没有符号, 于是折出来的
`Member(Ident(实例名), cast)` 在**基表达式**上就死了 (报的是类标识符不是值, 与 `cast`
无关, 这也是这条诊断一直误导人的原因)。

**修法** (三处, 全在通用机制上):
1. `TemplateRegistry::register_instance_member_templates(class_name, c)` —— 实例化产物
   进工作表时 (`instantiate_class_ref`), 把该类**成员表里已定义的成员模板**以
   `实例类名::成员名` 为键补登记一条候选。此时类形参已折成具体类型, 只剩成员模板自己的
   `U` 待推。**只登记有体的** ([temp.inst]/1: 未定义的成员模板声明不触发实例化;
   把 `test` 那种声明也登记进来就是「有引用无定义」, D253 实测过的同一件事)。
   登记必须**幂等** (先 `has_template_named` 再进): `register_with_prefix` 里的指纹去重
   会 `templates.retain(...)`, 真删了元素就让之后所有候选下标错位, 已发出去的 `idx`
   指向别的函数 —— 这是本项目「一处改动动全表下标」的已知雷。
2. `TplResolver::member_template_owner_via_bases` —— [class.member.lookup]/2: 成员可能
   在基类里。广度优先沿 `env.class_bases` 上溯, 基类 (名, 实参) 换算实例名走的是
   D107/D114 `class_scope_chain` 同一座桥; **只认实例名** (理由同上, 源形态带裸 `T`)。
   返回的是**拥有该成员的那个类**, 于是实体仍然只有一枚 —— 不按派生名再登记一份,
   那是 D268 钉住的「一特化一实体」红线。
3. `fn_call_site` 新增 (c) 支: 被调名是 `TplStaticAccess` 时, 归一实参表 → 实例类名 →
   (自己then基类链) 找候选键 → `deduce_for_call` 推 `U` → `ensure_fn_instance` 发射 →
   被调名换成实例 C 名。静态成员无 `this` ([class.static.mdecl]/1), 直调正确, 与 D270
   同一判据。四条出口 (非调用形态 / 实例类未登记 / 候选表没有这个成员 = 只声明不定义 /
   实参推不出类型) 一律原样交回既有路径且**绝不** `note_no_match`。

**实测** (release 二进制):
- `/tmp/d280/r1·r2·r3·r4` = 7/7/7/7, 与 g++ 逐值一致 (r3 是 `cast` 定义在本类,
  r4 是定义在依赖基类 —— 两形各覆盖一条上面的分支); `nm r4.o` 里 `cast` **恰好一枚**;
- `/tmp/d269/f1.cpp` 前进到 **7 = g++** (原来停在 `tpl static access … is not a value`);
- 守口未破: `/tmp/d275/{v1,v2,p3,k1}` = 1/1/1/16, `/tmp/d278/{o1,o2}` = 7/7,
  `/tmp/d268/e1.cpp` 仍如实被拒 ([temp.expl.spec]/1, g++ 同拒);
- 用例 `d282_member_template_of_an_instance_instantiates_at_the_call_site`
  (断言是**计数**: `cast` 一枚 + `test` 不得从这里出实例);
- `cargo test --release` = 2288 passed / 2 既有失败。
- `genattr.cc`: `cast` 那一处过了, 现在又回到 `'T' not found in qualified name` ——
  **同名不同因** (D279 修的是选错重载导致 `T` 代入成指针; 这一处要用
  `DCC_SEMA_TRACE=1` 的 `QUALFAIL` 行重新定位)。

**登记 (没有假装解决)**:
- 新实例的链接性: `nm` 打出的 `cast` 实例是 `t` (本地), 而同一 TU 里命名空间作用域的
  inline 模板实例是 `W`。同一 TU 内引用正常; 跨 TU 是否要弱符号还没测 (台账 #17 的
  cross-TU 符号一致性那一格, 与 D268/cv-in-name 同批)。
- 成员模板的**重载集** (>1 候选) 仍不由 sema 决议: D270 明写不猜, 本支只在「候选表里
  有该键」时实例化, `deduce_for_call` 取首个可行候选 —— 与 (b) 支同一口径, 未新增能力。
- 成员**类模板** (实例里的嵌套模板类) 不走这条路 (登记时按 `_ => continue` 跳过)。

### 普查 (HEAD `7be46fb`, D279+D281+D282 之后)

**通过 8 / 失败 26** (计数仍被 #23 首错遮蔽), 榜首文字回到 `'T' not found in qualified name`
(18 只) —— **同名不同因**: D279 修的是「选错重载导致 `T` 代进指针」, 这一处是**推不出实参
类型**导致筛不动。链路实测 (`DCC_TPL_DEBUG` 的 `d279-blind` 行 + `DCC_SEMA_TRACE` 的
`QUALFAIL … in=<被构建的声明>` 行, 两条都是本站新加的诊断):

```
QUALFAIL path=[T] name=includes_p idx=0 in=__dcc_tplfn_as_a_367_p_rtx_insn
d279-blind name=as_a targs=[p_rtx_insn] 推不出类型的实参=
  Member(BinOp(Index, Member(PtrMember(Ident("ref"), "u"), "fld"), IntLit(0)), "rt_rtx")
```

即 `as_a <rtx_insn *> (…->u.fld[N].rt_rtx)` (GCC `rtl.h` 的 `RTX_FIELD` 展开形状) 选中了
`machmode.h` 的 `as_a (machine_mode)`。候选列表实测 `[367, 368, 545]`, 首命中即 367。

## D284 + D285 实参类型推不出 ⇒ 选错重载 ⇒ 静默错值

**这不是「报错不好看」那一类**。最小复现 `/tmp/d284/s1.cpp` (两支 `as_a`: 一支
`(machine_mode)`, 一支 `(U *p)`, 与 `machmode.h` / `is-a.h` 同形):

| 站点 | 实参 | 修前 | 修后 |
|---|---|---|---|
| `g2 (rtx ref)` | `ref->u.fld[0].rt_rtx` | **dcc 5 / g++ 7** | 7 |
| `g3 (rtx_def *ref)` | `ref->u.fld[1].rt_rtx` | 绑对支 (D284 之后) | 7 |

`g2` 编得过、链接得过、跑出**错值**: 绑到 `as_a (machine_mode)` 那一支, 返回空指针。
根因链两步, 各自独立:

1. **D284 [expr.sub]/1** —— `infer_expr_ty` 没有 `BinOp(Index, base, idx)` 这一臂。
   `a[i]` 就是 `*((a)+(i))`, 元素类型只由 `a` 决定。缺它 ⇒ 凡是「数组下标再取成员」的
   实参整条链推不出类型。补臂: 基类型 `peel_refs` 后是 `Array(T, N)` 取 `T`、是指针取
   `to`; **其它 (重载 `operator[]` 的类) 一律 None**, 与缺臂时同行为, 不猜。
2. **D285 [dcl.typedef]/1** —— typedef 名与目标是**同一个类型**, 但 `TplEnv` 的
   `class_fields` / `class_mfns` 全按**书写名**建键。`typedef struct rtx_def * rtx;`
   让形参 `rtx ref` 的类型登记成 `Class("rtx")`, 于是在 `class_fields` 里查不到 `rtx`
   这个键 —— `g3` 之所以能推、`g2` 不能, 差别就只在**这一个拼写** (实测: 只补 D284 时
   `g2` 仍 blind)。修法: `TplEnv` 补一张 TU/命名空间作用域的 `typedefs` 表
   (`seed` 原先在 `_ => {}` 里把 `CppDecl::Typedef` 整个跳过), `fold_typedef` 沿链折
   (深度上界 `ALIAS_RESOLVE_DEPTH`, 环与超长原样返回 = 推不出), 用在
   `field_of` 与「成员调用求宿主」那两处。两处细则:
   - **类优先**: 名字在类表里有键就不折 (折错等于拿别的类的成员去配, 是静默错值);
   - 折叠**改变了类型**且结果是指针/引用时, 再吃一层对象层 —— 调用方给的
     是别名拼写 (`Class("rtx")`), 它按值那层已剥过, 而别名目标本身可能正是
     指针 (`p->m`)。第一次没做这一步, `class_owner_of(Pointer)` 返回 None, 现象一模一样。

**为什么修的是推断而不是「筛候选」**: D279 的筛在推不出类型的位置**不否决** (宁可不剪也
不误剪, 见该站注释)。这里不是筛选逻辑弱, 而是它拿不到的信息本来就该拿得到。反过来在筛
那里加「machine_mode 那种按值类型先猜」的规则, 就是把「不知道」当「知道」—— 另一条红线。

**实测**: `/tmp/d284/s1.cpp` = **7 = g++** (原 5), `d279-blind` 计数 0;
`/tmp/d280/{r1,r2,r3,r4}` + `/tmp/d269/f1` + `/tmp/d275/{v1,v2,p3,k1}` +
`/tmp/d278/{o1,o2}` 全部与 g++ 逐值一致 (11 只夹具), `/tmp/d268/e1.cpp` 仍如实被拒;
`cargo test --release` = **2289 passed / 2 既有失败**;
新用例 `d284_d285_subscript_and_typedef_keep_the_viable_overload` —— 判据借真源形状
`machmode.h:373` 体里的 `T::includes_p`: 绑错支必然在那个 `T` 上硬错, 绑对支才编得动,
两支分别钉 (具体指针 = D284, typedef 名 = D285)。
`genattr.cc`: `'T' not found` 消失, 前进到
`identifier '__dcc_template_is_a_helper_p_rtx_jump_table_data' is not a value`
(使用点 `__dcc_tplfn_is_a_543_p_rtx_jump_table_data_rtx_insn`)。

**下一墙 (登记, 已定性)**: 同一个实例类里有**两条** `test` 的类外特化定义
(`gcc/rtl.h:963` 的 `is_a_helper<rtx_jump_table_data *>::test (rtx)` 与 `:971` 的
`::test (rtx_insn *)`), 于是 `static_member_of_class_scope` 拿到重载集 ⇒ `Unknown` ⇒
落回「不是值」。这正是 D270 明写**不许猜**的那一格 (被调表达式位置手上没有实参类型)。
修它的正确形状是把这一形下推到 sema 的 `Call` 臂: 先构实参、再按实参类型在类作用域的
候选里做可行性决议 (可复用 D279 的 `call_arg_compatible` 与既有
`rank_candidate_params` / `pick_best_candidate`), 定不下来就如实报歧义。

## D286 类作用域静态成员重载集: 决议挪到实参已经建好的那一格

**榜首**: `identifier '__dcc_template_is_a_helper_p_rtx_jump_table_data' is not a value`。
形状实测在 `gcc/rtl.h:963` 与 `:971` —— 同一枚 `is_a_helper <rtx_jump_table_data *>` 有
**两条** `test` 的类外特化 (`test (rtx)` 与 `test (rtx_insn *)`), 于是
`static_member_of_class_scope` 看到候选数 > 1 ⇒ `Unknown` ⇒ 落回「不是值」。

这一格 D270 是**故意**留白并钉了契约的 (`d270_overloaded_static_member_through_template_id_refuses_to_guess`,
理由写在案: 被调表达式位置上没有实参类型, 而 `refine_free_function_overload` 对 Method
符号原样返回, 于是「取第一个」= 静默调错实现)。本站不是把那条守卫放宽, 而是把决议
**挪到有实参的那一格**: `Call` 臂里实参在 `build_expr(callee)` 之后、ADL 回落之前就已经
全部建好 ([basic.lookup.argdep] 那段注释说的正是这件事: 类型只有建过节点才有)。

**实现** (`sema.rs`):
- `static_member_overload_from_args(callee, hir_args)`: 认两形书写
  (`Member(Ident(实例名), m)` 与 `TplStaticAccess{…, m}`), 候选来自唯一真源
  `lookup_in_class`, 决议复用 `pick_best_candidate` —— **与 ADL 那一支同一个决议器**,
  不新开第二条重载机器;
- 只在「被调表达式解析**已经失败**」那一支里接, 且要求类作用域里**至少两枚静态 Method**
  候选: 单候选仍归 D270, 非静态成员与静态数据成员各自的如实诊断/落回路径**不开门**
  (那两条是 D270 分别钉过的红线: 无对象调用、以及没有存储实体的 `Global` 读数);
- 决议不出来 (0 枚可行 / 平局) 返回 `None` → 原样报既有诊断。**绝不** `unwrap_or(第一个)`
  (ADL 那一支的 `unwrap_or` 是它自己的历史选择, 本站不继承)。

**契约变更 (诚实记录, 不是删守卫)**: 上面那条 D270 用例改写成
`d286_overloaded_static_member_through_template_id_resolves_by_arguments` —— 同一个源,
期望从「如实失败」换成「编得动 **且** 两个调用点各绑各的符号」(`tr<int*>::f(&x)` 与
`tr<int*>::f(5)` 的被调目标必须是两枚不同实体)。只断言「编得过」区分不了「决议正确」与
「固定取第一条」, 所以断言的是符号不同 + 值不同 (`*p` 给 4, `v+100` 给 105)。

**实测** (release 二进制):
- `/tmp/d286/v1.cpp` (上面那个源的可执行版): **7 = g++**;
- `/tmp/d280/r5.cpp` (真源形状: 同一枚特化两条 `test`, 四个调用点要求
  `test(rtx)`/`test(rtx_insn)` 各自成立且不成立的那两支必须给 false): **7 = g++**;
- 回归面: `/tmp/d280/{r1,r2,r3,r4}` 全 7, `/tmp/d269/f1` 7, `/tmp/d275/{v1,v2,p3,k1}`
  1/1/1/16, `/tmp/d278/{o1,o2}` 7/7, `/tmp/d284/s1` 7; `/tmp/d268/e1.cpp` 仍如实被拒;
  另两条 D270 红线守卫 (`non_static_…_stays_error`、`static_data_member_…_refuses_without_storage`)
  实测仍 ok;
- `cargo test --release` = 2289 passed / 2 既有失败。
- **`genattr.cc` 的整族 is-a.h 墙消失**: 首错变成 `undeclared identifier: maybe_ne`
  (`gcc/poly-tree.h`/`wide-int.h` 的 `maybe_ne` 那一族, 与普查里 `generic-match-head`
  原先那条 `no matching function for call to 'maybe_ne(t_poly_int_n1_ushort, ushort)'`
  同一名字 —— 现在两条形态都要看: 声明找不到 vs 候选全被剔)。

**#44 收口情况**: 类外成员模板定义并回宿主类作用域 (D281)、实例自己的成员模板实例化
(D282)、类作用域静态成员重载集决议 (D286) 三块都落了。台账 #44 剩下的已知形状:
成员**类模板** (实例里的嵌套模板类) 与「静态数据成员的类外存储」(D270 那一站的姊妹)。

### 普查 (HEAD `de3a5af`, D286 之后) + 新榜首的定性

**通过 8 / 失败 26** (计数被 #23 首错遮蔽), 但 **is-a.h 那一族整族消失** —— 榜首换成
`undeclared identifier: maybe_ne`, 18 只 TU:

| 枚数 | 首错 |
|---|---|
| 18 | `undeclared identifier: maybe_ne` |
| 4  | `member access on non-class type` |
| 2  | `OpaqueStmt(...)` |
| 1  | `no matching function for call to 'maybe_ne(t_poly_int_n1_ushort, ushort)'` |
| 1  | `'Traits' not found in qualified name` |

本站顺手把 `undeclared identifier` 的诊断补上**使用点** (与 `is not a value` 同一口径:
真实头文件里一个名字可能出现在几十个点, 只给「未声明」就只能整文件二分)。有了这一位,
18 只 TU 的首错立刻可读:

```
undeclared identifier: maybe_ne (使用点: operatoreq)
```

**定性 (最小复现, 不必读 GCC 也能重放)**: `/tmp/d287/m1.cpp` 与 `m2.cpp` ——

```cpp
template <typename Ca, typename Cb> inline bool maybe_ne (const Ca &a, const Cb &b)
  { return a.v != b.v; }
struct wi { int v; bool operator== (const wi &o) const { return !maybe_ne (v, o.v); } };
```

一个**自由函数模板的调用写在普通 (非模板) 类的成员函数体里**时, dcc 完全没有单态化它
(`m2` 的实参是再普通不过的 `int`, 与实参推导无关; `[tpl]` 追踪里也只有收集期的
`refs item#src template maybe_ne n=0`, 没有任何 `fninst`/`fndedup` 行 —— 即
`fn_call_site` 那一步根本没被走到)。g++ 在 `m1` 上给 7, 在 `m2` 上如实报体里的
`a.v` 错误 (说明它至少推导并实例化过), dcc 两条都停在「未声明标识符」。

**真源为什么是 18 只**: `gcc/poly-int.h:1248` 的 `#define known_eq (A, B) (!maybe_ne (A, B))`
被 `poly_int` / `widest_int` 一族**成员函数 `operator==`** 展开使用, 于是每一个带 poly_int
比较的 TU 都撞在这一格上; 它是 `wide-int.h`/`poly-int.h` 比较运算的公共通路。

**下一站 (D287, 台账 #63)**: 让「成员函数体里的自由函数模板调用」进入候选推导与重写
(与 D251 `va_heap::reserve` 同一套 `fn_call_site` 机制, 差别只在**遍历入口**没把普通类
成员体里的调用交给调用点解析)。判据形状: `m1` = 7 (与 g++ 逐值一致), `m2` 必须落到
「体里 `a.v` 不存在」那一类**推导成功之后**的诊断, 而不是「未声明标识符」。

## D287 + D288: 运算符体没人走, 类体里的使用点落错了格

### D287: `TplResolver::decl` 缺 `OperatorFn` 臂

上一站的定性只差最后一步: `fn_call_site` 根本没被走到。读重写侧的走查器就看出原因 ——
[`TplResolver::decl`](../src/cpp/native.rs) 有
FreeFn/MemberFn/Ctor/Dtor/Class/Namespace/`RawExternC`/GlobalVar 臂, **没有
`CppDecl::OperatorFn` 臂**, 运算符体直落 `_ => {}`。收集侧早在 D199 就补了这条臂
(`collect_template_refs_from_decl`), 于是同一个函数**收集得到、重写不到**: 引用进了
工作表, 调用点却没被单态化 —— `[tpl]` 追踪里 `refs item#src template maybe_ne n=0`
却没有一行 `fninst`, 正是这个形状。

修法是照 `MemberFn` 臂走, 差别只在 `class: Option<String>`: 成员运算符 `Some(类名)`,
非成员运算符 `None` —— 后者就是自由函数, 作用域规则同 `FreeFn` (`env.class.take()`,
不是 `replace`)。

### D288: 类体是完整类上下文, 使用点必须落在**包围类之后**

补上 D287 后 `m1` 不再报「未声明」, 却换了一堵新墙:
`invalid use incomplete type 'wi'`。`DCC_DECL_ORDER` 直接指出病因:

```
Class(pair_) | Fn(__dcc_tplfn_maybe_ne_0_wi_wi) | Class(wi) | Fn(main)
[dcc-incomplete] 'wi' <- global :: fn(__dcc_tplfn_maybe_ne_0_wi_wi) :: block()
```

实例排在 `Class(wi)` **之前** —— 因为使用点在 `wi` 体里, 而 `point.top` 记的是使用点
所在的那条**顶层声明**。D247 那条规则 (「实例落在首次请求点」) 对基类子句、按值成员
都对, 但对**成员函数体里的使用**差一格: [class.mem]/7 规定类在它的成员函数体里已算
完整, 所以那次使用要到「包围类之后」才发生 ([temp.point]/1 的 POI 跟着使用点走)。

`/tmp/d287/{m3,m4,m5,m6}.cpp` 把这条判据钉死: 类外成员定义 (m3) 与类模板实例
(m4, 它的成员体本就被 D74 延到 pass 3) 一直是对的, 只有**普通类体内的内联体**
(m1/m5/m6, 成员名不限, 运算符也一样) 落错格 —— 即这不是运算符的问题, 而是一整族
「类体内联成员体 ⇒ 实例化点」的问题, D287 只是让运算符也加入了它。

两条半各守一面:
1. **落位** (`fn_inst_point` / `eff_fn_top`): 走查处在类体里时, 函数特化的实例化点
   取 `point.top + 1` (命名空间链同时作废 —— 链描述的是「类体内第 k 条」, 而本规则
   要的正是「这个类之后」)。只对**函数**特化生效: 类实例在被使用的那一格就要能量
   尺寸 ([class]/2), 延后只会更残缺, 所以 `inst_point` 原样不动。
2. **调用只需要声明**: 定义后移一格后, 类体里的调用点在 sema pass 2 走到该类时符号
   还没登记 ⇒ 会在原使用点补一枚**纯声明孪生体** (`CppBody{is_decl:true}`)。这与
   普通 C++ 的「原型 + 定义」完全同形: `find_fn_redeclaration` 合并同一实体, 符号
   身份与发射记账不变 (不是把定义丢掉, 也不是发两份体)。
3. `ensure_fn_instance` 去重支的 cap 同步改用 `eff_fn_top()` —— 用未后移的 `point.top`
   会把这枚实例再按回包围类**之前**, 等于撤销本条修复。

### 判据 (逐值 oracle)

| 夹具 | 形状 | g++ | dcc |
|---|---|---|---|
| `/tmp/d287/m1.cpp` | 类体内联 `operator==` 调自由模板 | 7 | **7** |
| `/tmp/d287/m2.cpp` | 同上但实参是 `int` (体里 `a.v` 非法) | 拒绝 | **拒绝**: `member access on non-class type` (推导成功**之后**的诊断) |
| `/tmp/d287/m3.cpp` | 类外成员定义 | 7 | 7 |
| `/tmp/d287/m4.cpp` | 类模板实例的成员体 | 7 | 7 |
| `/tmp/d287/m5.cpp` | 类体内联**普通命名**成员函数 | 7 | **7** |
| `/tmp/d287/m6.cpp` | 实参是别的类的**临时量** | 3 | 编得过但**段错误** (⇒ D289, 见下) |
| `/tmp/d287/m7.cpp` | m6 改用具名局部量 | 3 | 3 |
| `/tmp/d287/m10.cpp` | m1 包进 `namespace N` | 7 | **7** (后移落在容器体内下标上) |
| `/tmp/d287/m11.cpp` | m10 的类模板版 (实例类成员体) | 7 | **7** |

回归面: `/tmp/d280/{r1..r5}` 全 7, `/tmp/d275/{v1,v2,p3,k1}` 1/1/1/16,
`/tmp/d278/{o1,o2}` 7/7, `/tmp/d284/s1` 7, `/tmp/d286/v1` 7, `/tmp/d287/t3` 3;
`/tmp/d268/e1.cpp` 仍如实被拒 (`out-of-line member 'test': unknown class
'is_a_helper<int *>'`)。`cargo test --release` = **2289 passed / 2 既有失败**。

### 顺带查出的**既有**错值 (台账 #64, D289)

`m6` 一度显示 dcc 段错误, 二分后与 D287/D288 无关 (`/tmp/d287/t1.cpp` 连模板都没有):

```bash
objdump -d t1.dcc.o   # 传临时量:  mov -0x40(%r13),%rax  -> %rdi   (取值!)
objdump -d t3.dcc.o   # 传具名量:  lea -0x40(%r13),%rax  -> %rdi   (取地址)
```

临时量本身**被正确物化并零初始化**了, 错的是把「绑定到引用形参的类类型右值」按
**值**传了过去。`g (pair_ {})` 直接段错误, 而段错误至少还看得见 —— 同一形状落在
`const T&` + 只读第一个字段的代码里就是静默错值。这是下一站 (D289)。

### 普查 (D287+D288 之后)

**通过 8 / 失败 26** —— 与上一站同数 (`genchecksum gengenrtl gengtype-{lex,parse,state}
genmodes genversion`), 因为 #23 的首错遮蔽: 一堵墙消失只是让**下一堵**显形。榜首整族换人:

| 枚数 | 首错 |
|---|---|
| 18 | `member does not belong to this class hierarchy` |
| 4  | `member access on non-class type` |
| 2  | `OpaqueStmt(...)` |
| 1  | `no matching function for call to 'maybe_ne(t_poly_int_n1_ushort, ushort)'` |
| 1  | `'Traits' not found in qualified name` |

`undeclared identifier: maybe_ne` 那一族 (18 只) 全部走完, `is-a.h` 那一族 (先前 18 只)
也早已走完 —— 十站里第三次看到「同一枚 18」整族换人, 这正是遮蔽效应下唯一的正向指标。

**命名空间那一轴的补修**: 首版只把顶层锚点 +1, 实测在 `namespace N` 里 (m10) 也编得过,
但那会把实例挤出容器 (`is_named_namespace_at` 闸门不命中 → 落回顶层), 而实例形参里
`wi` 的限定拼写只在 `N` 内解析得到。改成**与链同轴后移**: 有链时 `ns[0].local += 1`
(容器还是那个命名空间), 无链时才动 `top`; 孪生声明留在原始请求点 (与定义同容器,
作用域不分叉)。补修前后的普查逐条一致 (8/26, 同一张首错表) —— 这条不是吞吐量,
是**落位作用域的正确性**, 判据是 m10/m11 与新增的两条单测。

单测 (release 套件 2291 passed / 2 既有失败):
* `cpp::native::tests::d287_call_inside_an_operator_body_reaches_deduction`
* `cpp::native::tests::d288_instance_requested_from_a_class_body_is_declared_before_and_defined_after`
  —— 后者钉的是**终序**: 实例定义排在 `struct:wi` 之后、且只发一份体 (前置孪生体不得
  产生第二份体)；「使用点先看到声明」由降低本身担保。

**下一站 (D290)**: `member does not belong to this class hierarchy` —— 该诊断出自
[`src/cpp/sema.rs:3189`](../src/cpp/sema.rs) 的 `adjust_pointer_to_member_base`,
即「按成员所属基类子对象调整指针」这一步找不到成员的 owner。D77 收过一形
(他类**静态**成员被当隐式 this 调用), 这次是另一形。第一步仍是让错误**可定位**
(打出成员名 + 访问类型 + 成员所属类), 再定性。

## D290: 类外成员运算符把符号留在了文件作用域

### 让榜首错误先「可读」

`member does not belong to this class hierarchy` 是 18 只 TU 的榜首, 而这句话里
**一个名字都没有** —— 既不说哪个成员, 也不说从哪个类访问、成员登记在哪个类名下。
先补诊断 ([`src/cpp/sema.rs:3181`](../src/cpp/sema.rs)):

```
member does not belong to this class hierarchy: 'operatoreq' (访问类型 'subreg_shape',
成员登记于 'double_int', 使用点 global :: fn(operatorne) :: block())
```

再在隐式 this 那一条支上加 `DCC_SEMA_TRACE` 的 `implicit-this` 行 (打「书写名 /
选中符号 / 该符号的 owner / 当前类」), 一跑就看见病灶:

```
[sema-trace] implicit-this written=operatoreq sym=operatoreq owner=double_int cur_class=subreg_shape
```

### 定性

`gcc/rtl.h:2132` 声明 `class subreg_shape { bool operator == (...); bool operator != (...); }`,
两个运算符都在**类外**定义 (2152 / 2160), 而 `operator!=` 的体写的是
`return !operator == (other);` —— 非限定的运算符名调用。sema 的
`build_decl` `CppDecl::OperatorFn` 臂里, `class: Some(_)` 那一支 (类外成员运算符定义)
既**不找回类内那条声明**, 也**不换作用域**: 新符号登记在 `current_scope` = 文件作用域。
运算符名在 AST 里是展平的 (`operator==` -> `operatoreq`, 全 TU 只有这一个标识符),
所以这个名字一旦落到文件作用域, **任何**类体里写 `operator == (x)` 都能捞到
**别人家**的运算符 —— 这里捞到了先登记的 `double_int::operator==`
(`gcc/wide-int.h`), 随后 base-adjust 只问「这成员属于这棵树吗」就如实报错。

两条后果 (都由「符号落错作用域」这一个成因导出):
* 同一实体两条符号 (类内声明 + 类外定义各一枚) —— D268 那一族的「一特化一实体」;
* 这个名字出现在**非限定**作用域链上, 于是别的类体里 `operator == (x)` 会捞到它。
  g++ 在这一点上直接拒绝 (`gcc/rtl.h:2160` 那种书写在 g++ 眼里是本类成员查找),
  dcc 则绑到先登记的 `double_int::operator==`。

**「静默错值」这一条已实测排除, 但只在试过的两形上成立**:
* `/tmp/d290/a5.cpp` (A 与 B 的 `operator== (int)` **签名完全兼容**, 非限定调用写在
  `B::probe` 的类外定义里): HEAD 直接如实报错, 没有静默绑错;
* `/tmp/d290/a7.cpp` (`B : A`, 于是 owner 确实在层次里、base-adjust 那一步拦不住):
  HEAD 与修复后都跑 3 = g++ —— 选中的仍是本类那枚。
也就是说这一族的**可见后果目前是报错而不是错值**; 「将来某形会静默绑错」是残留风险
(台账 #66: 非限定查找没有把「Method 只能经类成员查找看见」立成通用闸门), 不是实测结论。

### 修法

照 `build_out_of_line_member_fn` (D281) 逐字同法, 不新增机制:
`find_class_member_symbol` 找回类内声明 → `FnSym::method(...).on_existing(sym)`;
新建的那枚把 `current_scope` 切到 `class_scope(class_id)` 再 `build_function`;
只有 `existing.is_none()` 才 `info.methods.push` (重复 push 会把同一运算符登记成两条虚槽)。
Method 的链接名与此无关 (`compute_linkage_name` 对 Method 返回 None), 符号身份与发射的
符号名都不变 —— 变的只有「登记在哪张作用域表」与「是不是同一枚实体」。

复现 `/tmp/d290/a4.cpp` (rtl.h 那一形, `operator==`/`operator!=` 都类外定义 + 体内
非限定调用): **7 = g++**。前三枚 a1/a2/a3 是二分过程中逐层加的对照 (类内定义 /
类外定义但不写非限定调用 / 非限定调用但 `double_int` 在类内定义), 三枚修复前后都
是 7 —— a3 恰好因为 `double_int::operator==` 留在**类作用域**里才没撞上, 这正是
「运气对才编得过」的那一类, 也说明榜首错误只覆盖了形状的一半。

### 判据与普查

* `/tmp/d290/{a1,a2,a3,a4}` 全 7 = g++; **归因**: 用 `0b57e7d` (本站之前) 在 worktree
  里单独构建的二进制跑 `a4`/`a5`, 两条都停在 `member does not belong to this class
  hierarchy`, 修复后 a4 = 7、a5 仍如实报错 —— 榜首错误确实是被本站消掉的。 `/tmp/d287/{m1,m3,m4,m5,m7,m10,m11,t3}`、
  `/tmp/d280/{r1..r5}`、`/tmp/d275/{v1,v2,p3,k1}`、`/tmp/d278/{o1,o2}`、`/tmp/d284/s1`、
  `/tmp/d286/v1` 逐值一致; `/tmp/d268/e1.cpp` 仍如实被拒。
* 新单测 `cpp::sema::tests::d290_out_of_line_member_operator_is_one_entity_in_the_class_scope`:
  断言终序里 `operatoreq` **恰好两枚** (两类各一, 类外定义不再发第二枚), 且
  `!operator == (o)` 的被调目标是本类那枚、**不是** `double_int` 那枚 —— 后半条才是
  这条墙的真正红线。`cargo test --release` = **2292 passed / 2 既有失败**。
* `genattr.cc` 首错从 `member does not belong…` 前进到
  `undeclared tpl static access: get_precision` (即 `wi::traits<int>::get_precision`,
  台账 #44/#19 那一族)。普查 **8 / 26**, 榜首整族换人:

| 枚数 | 首错 |
|---|---|
| 18 | `undeclared tpl static access: get_precision` |
| 4  | `member access on non-class type` |
| 2  | `OpaqueStmt(...)` |
| 1  | `no matching function for call to 'maybe_ne(…)'` |
| 1  | `'Traits' not found in qualified name` |

**残留 (本站没做完的那一半)**: 根因层面「成员符号只能经类成员查找看见」
([class.member.lookup]) 还没有在 `lookup_unqualified` 里立成通用闸门 —— 只要还有别的
路径把 Method 落进非类作用域, 跨类绑错就仍然可能。现在的防线是那条**已命名**的硬错误
(不静默), 真正的收口应是「非限定查找跳过 owner 不在当前类层次里的 Method」。这一条
单独一站做, 因为它改动的是每个 TU 都会走的作用域链。

## D291: 别名与它的目标是同一个类型 —— 模板实参身份必须按类型算

### 榜首错误怎么读出来的

D290 之后 18 只 TU 停在 `undeclared tpl static access: get_precision`。这条消息本身
说不出「哪个 template-id、什么实参」, 但两条既有仪器就够了:

```
[sema-trace] TPLSTATIC head=int_traits n_args=1 member=get_precision classes=
[tpl] emit#1 … kind=class __dcc_template_wi_int_traits_rtx_mode_t
[tpl-body] __dcc_tplfn_wi_get_precision_1_t_pair_p_rtx_def_machine_mode …
             Call(TplStaticAccess{name:"int_traits", args:[Template{pair,[Pointer{Class("struct rtx_def")}, Class("machine_mode")]}], member:"get_precision"})
```

`classes=` 空 = 这一侧算出的实例名在符号表里不存在, 而 `emit#1` 说明那枚特化**确实
发出来了**, 只是名字叫 `…_rtx_mode_t`。

### 定性 (`/tmp/d291/b2.cpp`, 20 行, g++=7)

```cpp
typedef pair<rtx, machine_mode> rtx_mode_t;              // gcc/rtl.h:2273
template <> struct int_traits <rtx_mode_t> { … };        // gcc/rtl.h:2280 (按别名书写)
template <typename T> unsigned int get_precision (const T &x)
  { return int_traits<T>::get_precision (x); }           // T 代入后是「目标」pair<…>
```

[dcl.typedef]/1: 别名与它命名的是**同一个类型**, 所以 `int_traits<rtx_mode_t>` 与
`int_traits<pair<rtx, machine_mode>>` 必须是同一枚特化。dcc 的实参身份
(`type_key` / 实例类名) 是按**书写**算的 ⇒ 两把键不等 ⇒ 特化永不匹配、落到只有声明的
主模板上, 使用点查不到类。对照探针把这条判据钉死:

| 夹具 | 书写 | 修前 | 修后 |
|---|---|---|---|
| `/tmp/d291/b2.cpp` | 特化写别名, 使用点给目标 | REJECT (本墙) | **7 = g++** |
| `/tmp/d291/b4.cpp` | 特化写目标, 使用点给别名 | REJECT (同一墙) | **7 = g++** |
| `/tmp/d291/b7.cpp` | 同 b2, 别名是 `typedef int` | REJECT (同一墙) | **7 = g++** |
| `/tmp/d291/b6.cpp` | 两侧同书写 | 7 | 7 |
| `/tmp/d291/b1.cpp` | 偏特化 (`int_traits<pair<T1,T2>>`), 无别名 | 7 | 7 |

b6/b1 修前就过 —— 说明缺的正是「别名那一刀」, 不是限定名查找。b2/b4/b7 三条在
`a83ff0a` (本站之前) 实测全部 REJECT, 就是本墙的归因。

### 修法: 折进唯一的实参归一通道, 而不是在某个使用点补一次

身份判定只有一个入口 [`TemplateRegistry::fold_arg`](../src/cpp/template.rs) 的
`MangleType::Class` 臂 —— 那里已经有两次同族归一 (D235 折**成员** typedef、D204 把裸名
归一到唯一限定名), 缺的正是「命名空间作用域 typedef / using」这一刀。补在这一处,
注册侧与使用点侧才可能共用同一把键 (`full_specs` 的匹配本来就走
`fold_args(spec.specific_args)` vs `fold_args(使用点实参)` 的两侧同折兜底) ——
这就是 D170 的「一条编码只用一次」。

两条判据照抄 D204 的口径, 都是「唯一才归一, 歧义一律不动」:
* 裸名只有在 `type_name_prefixes` 里见过**恰好一个**前缀 (含「那就是全局」的 `""`) 时才折 ——
  `type_aliases` 的短名键是先登记者赢, 跨命名空间同名别名拿它折叠就是静默错类型;
* 目标里再次出现这个名字 (`typedef struct S S;`) 时不折: 折了不改变身份, 却把环交给
  深度上界去兜。
(`canonical_type_arg_name` 只认非空前缀, 因为它的任务是「把裸名改写成限定名」, 全局
书写本来就不用改写; 本条的任务是「敢不敢按别名折」, 唯一前缀就够 —— 这个差别在第一版
实现里踩过一次: 直接复用 `canonical_type_arg_name` 的判据, 全局 typedef 永远不折,
b2/b4/b7 三条一动不动。)

### 判据与普查

* `/tmp/d291/{b1,b2,b4,b6,b7}` 全 7 = g++ (逐值 + 运行一致); 回归面
  `/tmp/d290/{a1,a2,a3,a4,a7}`、`/tmp/d287/{m1,m3,m4,m5,m7,m10,m11,t3}`、
  `/tmp/d280/{r1..r5}`、`/tmp/d275/{v1,v2,p3,k1}`、`/tmp/d278/{o1,o2}`、`/tmp/d284/s1`、
  `/tmp/d286/v1` 逐值一致; `/tmp/d268/e1.cpp` 仍如实被拒。
* 新单测 `cpp::native::tests::d291_typedef_and_its_target_name_one_specialization`:
  两种书写各跑一遍, 断言产物里 `int_traits` 的实例类**恰好一枚** —— 断言的是实体数,
  不是「编得过」 (两枚实体照样能编, 那是 D268 红线)。
  `cargo test --release` = **2293 passed / 2 既有失败**。
* 普查 **8 / 26** (通过清单不变), 榜首整族再次换人: 18 只 TU 现在停在
  `'fits_shwi_p' not found in qualified name` —— 还是 `wide-int.h` 的 `wi::` 名字解析,
  与剩下那一枚 `'Traits' not found in qualified name` 同族 (台账 #19/#16)。

| 枚数 | 首错 |
|---|---|
| 18 | `'fits_shwi_p' not found in qualified name` |
| 4  | `member access on non-class type` |
| 2  | `OpaqueStmt(...)` |
| 1  | `no matching function for call to 'maybe_ne(…)'` |
| 1  | `'Traits' not found in qualified name` |

顺带 (同一 TU、同一 flags, `DCC_TPL_DEBUG` 两条 log 对数 `/tmp/ga5.log` vs
`/tmp/ga6.log`): 按别名书写的实例类发射次数从 **`vec_rtx_…` 2 次 + `int_traits_rtx_mode_t`
1 次** 降到 **0 次** —— 它们并进了按目标书写的那一枚实体 (`vec_p_struct rtx_def_…`)。
本 TU 里这条折叠一共触发 9 个别名 (`rtx` / `tree` / `location_t` / `target_unit` /
`wide_int` / `wide_int_ref` / `widest_int` / `offset_int` / `rtx_mode_t`), 打在
`[tpl] d291 fold-alias <名> -> <目标键>` 这一行上。

## D292: 限定 template-id 的命名空间被语法层丢掉了 —— 身份只能在一条编码器里归一

### 榜首错误怎么读出来的

D291 之后 18 只 TU 停在 `'fits_shwi_p' not found in qualified name (完整路径 wi::,
限定符解析为类别名 '<not a class>')`。使用点是 `gcc/rtl.h:2420` 的

```c
if (!wi::fits_shwi_p (CONST_POLY_INT_COEFFS (x)[i]))      /* = x->u.cpi.coeffs[i] */
```

`wi::fits_shwi_p` 是命名空间作用域的函数模板 (`wide-int.h:571` 声明 / `2202` 定义),
调用**不写实参表** ⇒ 唯一的出路是 `TplResolver::fn_call_site` 的隐式推导支 (b):
推出实参类型 → `deduce_for_call` → 把被调名改写成单态化后的 C 名。那条支一旦静默
放弃, sema 拿到的就是裸模板名, 而它的限定查找只认 Function/Variable 符号
(M52 注释钉过) ⇒ 本墙。日志里放弃的那一行:

```
[tpl] fits_shwi_p: 实参类型推导失败 arg#0 BinOp(Index, Member(Member(PtrMember(Ident("x"), "u"), "cpi"), "coeffs"), Ident("i")) got=[]
```

推不出实参类型只是**结果**; 断在哪一层当时看不出来 —— 成员访问链上有三处可能断
(名字查不到 / 类表键求错 / 下标层不是数组), 旧仪器只记第二类
(`owner-miss` / `field_of miss`), 而 `genextract.cc` 整条日志里一类都没命中
(唯一一枚是无关的 `std::pair<rtx, machine_mode>::second`)。于是先补仪器再定性。

### 补的三条永久仪器 (`src/cpp/native.rs`, 全在 `DCC_TPL_DEBUG` 下)

| 行 | 记的是哪一层 |
|---|---|
| `[tpl] mem-miss layer=object field=… obj=…` | 成员访问的**对象表达式**本身推不出类型 (原先这里直接 `?` 静默返回) |
| `[tpl] mem-miss layer=field field=… obj_type=…` | 对象类型有了, 字段查不到 |
| `[tpl] index-miss got=…` | `E[i]` 的被下标对象推得出类型, 但**不是数组/指针** |
| `[tpl] field_of no-class-key: bt=… field=…` | `class_owner_of` 求不出类表键 (Opaque / 未折别名…) |

补完立刻定性, `genextract.cc` 只差一行:

```
5331: [tpl] index-miss got=t_trailing_wide_ints_n1
5332: [tpl] fits_shwi_p: 实参类型推导失败 arg#0 … got=[]
```

`coeffs` 的类型是 `trailing_wide_ints<NUM_POLY_INT_COEFFS>` (`gcc/rtl.h:293`), 它的
元素访问是**成员 `operator[]`** (`gcc/wide-int.h:1782-1783`)。`infer_expr_ty` 的下标臂
按 D284 的口径对类类型一律 `None` (「不猜」), 于是推导跳过、裸名交给 sema。
⇒ 榜首那 18 只 TU 的真实缺口是 **[over.sub] 成员 `operator[]` 整条没建模**
(登记为台账 #69/D293, 与 #14 的 `operator()` 同族但不同物)。本站不动它 ——
那是特性级的一块, 塞进本刀就是把两件事混成一件。

### 本站真正修掉的: 语法层不该丢掉前缀 (`/tmp/d292/c2.cpp`, 12 行, g++=7)

追下标层时同一份仪器把另一条断链也照了出来 (`c2` 把 `coeffs` 换成裸数组绕开
`operator[]`):

```cpp
namespace N { template <typename T> struct poly { T coeffs[2]; };
              template <typename T> inline bool fits (const T &x) { return x < 100; } }
inline bool g (N::poly<long> p, unsigned int i) { return N::fits (p.coeffs[i]); }
```

`parse_mangle_type` 的 template-id 分支取的是 `full_name` 的**末段裸名**
(`let tpl_name = full_name.rsplit("::").next()…`, `60293c3` 留下, 早于注册表按命名空间
登记模板名), 于是

```
[tmp] field_of bt=Template { name: "poly", args: [Long] } owner=__dcc_template_poly_long
[tpl] owner-miss member=coeffs owner=__dcc_template_poly_long alike=[]
```

而实体叫 `__dcc_template_N_poly_long` (`emit#0 … kind=class __dcc_template_N_poly_long`)。
(`[tmp] field_of …` 那行是本站的一次性探针 `DCC_TMP_DEBUG`, 用完已撤 —— 永久仪器是上表那四条。)
同一函数里 `Class` 分支**保留** `full_name`, 两支相反; 更要紧的是这一剥**不可逆**:
前缀没了, 后面谁也分不清 `a::poly<long>` 与 `b::poly<long>` (D268 的
`canonical_name` 靠「声明侧前缀集合唯一」归一, 集合的原料就是书写)。
[temp.names]/1 的 template-id 含 qualified-name, 所以语法层的如实记录是正解,
命名空间拼写的归一交给唯一的身份编码器 —— 这正是 D268/D170 的分工。

修法: `tpl_name = full_name.clone()` (不再取末段)。下游按已知类型名判定的两处改用
`template::short_name` 取末段再比 (`coroutine_lower` 认 `coroutine_handle` 的两处),
`short_name` 的注释同步改掉「AST 里只带短名」这句已经不成立的断言。

### 普查与归因 (HEAD `2e33885` 的 worktree 逐夹具对跑)

* 普查 **8 / 26**, 通过清单与首错清单**逐字不变** —— 本站没有移动任何一只 TU,
  榜首 18 只仍停在同一句 (真因是 #69 的 `operator[]`)。这条如实记下, 不拿
  `c2` 修好冒充「壁已过」。
* 归因表 (`/tmp/d292/*`, 左列 = HEAD):

| 夹具 | HEAD | 本站之后 |
|---|---|---|
| `c2.cpp` 限定 template-id 形参 + `N::fits (p.coeffs[i])` | REJECT (`'fits' not found in qualified name`) | **7 = g++** |
| `c1.cpp` / `c3.cpp` 同上但形参写作 `N::poly2` 别名 | REJECT (`invalid use of incomplete type '__dcc_template_N_poly_long'`) | 同 HEAD (登记 #70/D294) |
| `/tmp/d275/{p1,p2}` (叶上 cv) | dcc=2 / g++=1 | 同 HEAD (台账 #60) |
| `/tmp/d275/p4`、`/tmp/d268/{e1,e2}`、`/tmp/d287/{m6,m8,m9,t1,t2}`、`/tmp/d290/a6` | 各自既有墙 | 同 HEAD, 一条未变差 |
| 回归面 `/tmp/d275/{v1,v2,p3,k1,c2,c3}`、`/tmp/d278/{o1,o2}`、`/tmp/d280/{r1..r5}`、`/tmp/d284/s1`、`/tmp/d286/v1`、`/tmp/d268/{a1,a5,b1,b2,c1,c2,d1,d2,d204}`、`/tmp/d291/{b1,b2,b4,b6,b7}`、`/tmp/d290/{a1,a2,a3,a4,a5,a7}`、`/tmp/d287/{m1,m3,m4,m5,m7,m10,m11,t3}` | 逐值 | 逐值一致 |

* 新单测两条: `cpp::parser::tests::d292_qualified_template_id_keeps_its_namespace_prefix`
  (直接钉 AST 里的书写) 与
  `cpp::native::tests::d292_qualified_template_id_parameter_type_still_drives_deduction`
  (断言实体数: `N::fits` 的单态化恰好一枚 + 实例类恰好一枚且叫**声明身份**那名)。
* `cargo test --release` = **2295 passed / 2 既有失败**
  (`cpp::sema::tests::member_access_on_reference_param_drives_instantiation`、
  `ssa_gvn::tests::gvn_reuses_prior_add`)。第一版全站跑出来是 3 失败:
  多出的 `cpp::coroutine_lower::tests::type_erased_handle_is_reported` 是本改动的
  **真回归** —— 那条「类型擦除句柄必须如实报错」的判定按裸名 `coroutine_handle`
  比, 前缀一保留就再也不命中, 于是 `((void*)0).resume()` 会带着错类型往下走。
  按上表改用 `short_name` 后恢复。

## D293: 成员运算符的 `this` cv 是函数身份的一部分 —— 两枚塌成一枚 + 静默错值

### 怎么撞上的

D292 追 `x->u.cpi.coeffs[i]` 那条链时补的下标仪器 (`index-miss`) 指出: 真源那 18 只
TU 停在**成员 `operator[]`** 上 (`trailing_wide_ints` 的元素访问是
`gcc/wide-int.h:1782-1783` 的两枚 `operator[]`)。写最小夹具探成员运算符的下发时,
第一条就翻车:

```cpp
struct ints { long vals[2];
  long operator[] (unsigned int i)        { return vals[i]; }
  long operator[] (unsigned int i) const  { return vals[i] + 100; } };
int main () { ints s; s.vals[0] = 5; const ints c = s;
              return (c[0u] == 105 && s[0u] == 5) ? 7 : 3; }   // /tmp/d293/d3.cpp
```

g++ = 7, **dcc = 7 编得过、跑出来 3**。产物里更直白:

```
修前 nm:  W ints_operatorix_j  @0x51
          W ints_operatorix_j  @0x51      ← 同名同地址, const 版的体整条丢了
修后 nm:  W ints_operatorix_j  @0x00
          W ints_operatorix_jK @0x51      ← K = const 位
```

「两枚塌成一枚」和「静默错值」两条红线一次占满。

### 定性: 三个位置都缺同一位

[over.load]/1: `f() const` 与 `f()` 是两个不同函数; [conv.qual]/1: 限定转换只能
**加** cv, 不能丢; [over.match.oper]/3.2: 成员运算符的隐式对象实参就是 lhs。
dcc 的普通成员函数线 (`CppDecl::MemberFn::is_const` →
`CxxType::Function::is_const` → 调用点 `*is_const == expr_is_const_object(object)`,
`sema.rs:8746-8756`) 这三条都齐 —— 实测 `/tmp/d293/d6.cpp` (`long f()` / `long f() const`)
一直是 7 = g++。缺的只有**运算符**那条平行线:

1. `parse_operator_fn`: `let _is_const = self.skip_cv_qual();` —— 收了不回录;
   `CppDecl::OperatorFn` 也没有这一位 (`parser.rs:543` 那串字段里只有
   `is_static`/`is_inline`)。
2. 注册侧两处 (`build_decl` 的类外形 + `build_class_member` 的类内形) 写死
   `FnSym::method(access, owner, false, false)`, 复用判据 `find_class_member_symbol`
   最后参也写死 `false` ⇒ const 版那次「复用」直接把非 const 版的符号拿去覆盖。
3. 调用点 `try_binary_operator_overload` / `try_unary_operator_overload` 的成员候选
   筛里只有 arity 与实参等级, 一元支还直接取**第一个** arity 相符者 —— cv 完全不参与。

连 `place_member_in_class_body` (D290 为「类内声明 + 类外定义」写的替换) 也没有 cv
这一项, 类外定义的 const 版会去顶掉**非 const** 版那条声明。

### 修法: 把这一位补进同一条已有通道, 不另起一套

* AST: `CppDecl::OperatorFn` 增 `is_const`, parser 回录 `skip_cv_qual()` 的结果;
  搬运运算符的三处改写 (`inject_class_name`、`place_out_of_class_operators`、
  `template::substitute_decl` 与 `native` 的类型替换) 都按「身份位原样带走」补上,
  `place_member_in_class_body` 的「同一条」判据加上 `c == is_const`。
* 注册: 两处的 `find_class_member_symbol(…, *is_const)` 与
  `FnSym::method(…, *is_const, false)`。符号名由 mangle 层自己带 `K` 后缀区分。
* 调用: 新增单一真源 `Sema::fn_this_is_const`, 两支候选筛统一判据 ——
  `!fn_is_const && obj_is_const` ⇒ 不可行 (不许丢 const); 都可行时按
  `(实参等级, cv 是否相符)` 字典序取 (二元), 一元则先扫 cv 相符者。
  对象 cv 沿用既有 `expr_is_const_object` (识别 Ident/FieldAccess/Dereference/
  BaseCast/`&` 链), 不在运算符支里另写一份取 cv 的规则。

### 判据、普查与残留

* 逐值对 g++: `d1` 非模板成员 `operator[]` = 7; **`d3` 由 3 修成 7**;
  `d4` 只有 const 版 = 7; `d6` 普通成员函数 const 对 (本来就对) = 7;
  `d7` virtual 的 const/非 const 运算符对走虚表分派 = 7 (链接需 `-lstdc++`,
  `__gxx_personality_v0` 是运行库符号, 与 dcc 无关);
  `d8` 两版都类外定义 = 7。
* 反向 `d5` (const 对象只有非 const 版): g++ 硬错
  `passing 'const ints' as 'this' argument discards qualifiers`, dcc 现在也如实拒 ——
  落到内建判据报 `subscripted value is not an array or pointer`。**残留**: 措辞没点到
  cv 头上; 精确报错要在「成员候选全被 cv 筛掉」时留记号, 而记号必须等**自由函数**
  那一支也搜完才成立 ([over.match.oper] 成员与非成员同集竞争), 早报错会把合法程序
  误拒, 故独立成一条 (见下)。
* 新单测两条 (`cpp::sema::tests::d293_*`): 断言的是**实体数与绑定对象**
  (两枚 `operatorix`、符号名可区分、两个调用点各自绑到一枚), 不是「编得过」;
  类外定义那一形另断「不多发也不并枚」。`cargo test --release` =
  **2297 passed / 2 既有失败**。
* 普查 **8 / 26**, 首错排行逐字不变 —— 本站修的是**已经跑出错值**的那条线,
  不动榜首。榜首 18 只要等 #69 (成员 `operator[]` 进推导通道), 它正站在本站这条
  cv 判据上: const 对象该取哪一枚 `operator[]` 的返回类型, 没有这一位就只能猜。

## 探壁记录 (本轮**未落地代码**): D295 的第一里, 以及它必须排在 D289 之后

榜首那 18 只 TU 的下一步已经探明并**实测过一版实现**, 但量到它会把一条红线打开,
所以代码回退、结论留在台账里 (`/tmp/d295_class_ops.patch` 是那份实现的原样, 259 行,
含 `TplEnv::class_ops` 表 + `member_operator_ret` + `class_lookup_chain` 抽取)。

### 实测到的三件事

1. **成员 `operator[]` 的下发本身已经能用**: `/tmp/d293/{d1,d4,d8}` 都是 7 = g++
   (非模板类、只有 const 版、两版类外定义三种形)。缺的只有**类型推导通道** ——
   `infer_expr_ty` 的下标臂对类类型一律 `None` (D284「不猜」), 于是
   `wi::fits_shwi_p (CONST_POLY_INT_COEFFS (x)[i])` 的实参推不出。
2. 补上通道后 (表按 `Operator::encode_name()` 建键, 取回类型按 cv 两版全等才答),
   `/tmp/d293/d9.cpp` (`fits` 形参**按值**) 从「REJECT: undeclared identifier: fits」
   变成 **7 = g++**; 全量单测 2297/2 不变, 普查仍 8/26。
   真源那格的日志停在:
   ```
   [tpl] op-ret ambiguous: op=ix arity=1 owner=__dcc_template_trailing_wide_ints_n1
         已得=t_generic_wide_int_trailing_wide_int_storage
         又得=tm_trailing_wide_ints_n1_const_reference
   ```
   即两版 `operator[]` 的返回类型**书写**不同: `trailing_wide_int` (TU 级 typedef,
   `TplEnv::fold_typedef` 折得动) 与 `const_reference` (实例类的**成员别名**,
   真源是 `TemplateRegistry::resolve_type_chain`, 只有 `TplResolver` 那一层拿得到)。
   ⇒ 最后一里的形状很清楚: 要么把注册表的链解析引进入 `infer_expr_ty`
   (16 个调用点, 其中收集器一侧没有注册表), 要么让下标臂返回「候选集」交回
   `fn_call_site` 折叠后再判等 (两处都是签名级改动, 独立一站)。
3. **为什么不能现在就落**: `/tmp/d293/d2.cpp` 与 d9 只差一处 —— `fits` 的形参是
   `const T &`。通道一通, 这形从「如实报错」变成**编得过且运行段错误**, 因为
   临时量绑引用形参传的是**取到的值而不是地址** (台账 #64 / D289,
   `/tmp/d287/{t1,t2,m6,m8}` 早就栽在同一条上)。把硬错换成错码, 正是本站反复
   划的那条红线; 而 GCC 现场 (`wi::fits_shwi_p (const T &)`) 恰恰全是这一形。
   ⇒ 顺序定了: **先 #64 (D289), 再 #69 (成员 `operator[]` 进推导通道)**。

> 后续订正 (D295 站): 这份实现已接回, 上面记的两条「最后一里」出路 (把注册表引进
> `infer_expr_ty` / 下标臂返回候选集再判等) 都不必走 —— 折别名只需在**注册表还在手边的
> 那一刻** (`index_class` 由 `instantiate_class_ref` 调用时) 问一次已有真源
> `resolve_type_chain`。而折完之后量到的真相是: 真源两版返回的**本来就是两个不同类型**,
> 缺的是「按对象的顶层 cv 选重载」, 另立 #74 (D298)。详见下面 D295 一节。

## D289: 引用形参的实参分拨必须问引用初始化那张表, 不能按节点形态再写一份 (§0.3 D130 闭合)

### 怎么撞上的

上一站的结论是「先修 D289」。D289 不是新号: 它就是 §0.3 **D130** —— D116 站自己登记的
一条 (「把**类 prvalue** 直接绑给引用形参时不物化临时量 → 段错误」), 现场件
`.work_tmp/d116/m9_nested_return.cpp` 就躺在仓里:

```cpp
struct P { int a; };
P copy_ref (const P &o) { return o; }
int main () { P p; p.a = 63; P z = copy_ref (copy_ref (p)); printf ("%d\n", z.a); }
```

g++ `63`, dcc **rc=139** (一行都不打)。同族最小件 `/tmp/d287/t1.cpp`
(`int g (const pair_ &a){ return a.v + 3; } return g (pair_ {});`) 也一样红。

### 定性: 一条真相同时有两份判据, 缺的是两份之间的那道缝

`lower_call_arg` 的引用支原本按**节点形态**三分:

```
named_ref_slot_addr (arg)  →  具名引用变量: 传它存放的那个地址
is_addressable_glvalue      →  Local/Global/FieldAccess/Index/Deref: 传对象地址
其余                        →  当右值: 物化临时量 (只放行标量所指)
最后一支里另有一句整支 punt:  所指是 Class ⇒ 直接 `return self.lower_expr (arg_id)`
```

而「形参是引用时该绑地址还是取值」这条真相**早已存在**, 就是 D116 站为引用初始化写的
纯判定 `ref_init_form (目标类型, 源类型)` —— 它按**两个类型是否带引用**分拨, 三条结论
`ValueContext / BindObjectAddr / BindReferentAddr`, 由唯一入口 `lower_operand_for_target`
服务五个消费点 (引用变量初值、cast 到引用的操作数、条件式两支、逗号式结果、聚合初始化
叶子)。调用点的实参是**第六个**消费点, 却没有接它, 于是两份判据在缝里各自漏一半:

1. **引用型表达式的实参被当成右值**。`read_a (const_cast<S&> (cref))` 与
   `read_z (static_cast<B&> (gd))` 的节点类型是 `S&`/`B&` —— 表会说
   `BindReferentAddr` (绑它持有的地址), 形态分拨却只认「具名引用变量」和「可取址左值」
   两种, 把它送进右值支。当时**没翻车**, 是因为右值支对类所指整支 punt 回
   `lower_expr`, 而 `lower_expr` 对引用型节点给的正是地址形表示 —— 侥幸。
2. **类右值实参根本没物化** (`sum(pair_{40,2})` / `sum(make(3))` / `copy_ref(copy_ref(p))`)
   —— 那句 punt 就是这条, 注释写的理由是「类类型临时量要跑拷贝构造, 不在此跨界」。

两条互为掩护: 撤掉 punt 补物化 (只做第 2 条) 会立刻把第 1 条从「侥幸对」变成
**静默错值**。实测正是这样 —— 只删 punt 那一版跑全量交叉夹具:
`d116_ref_result_context_binds_address` 第 8 号观察 g++ `30` / dcc `-215410088`,
第 25 号 `30 30` / dcc `30 4252260`。**修复必须先撤形态判据本身**。

### 修法: 分拨上收到已有真源, 形态只留「要不要物化」一条

`src/cpp/lower_ir.rs`:

* 新纯判定 `ref_arg_needs_temp (形参类型, 实参类型, 实参节点)`, 定义就是那条缝:
  `ref_init_form (形参, 实参) == BindObjectAddr && !is_addressable_glvalue (节点)`。
  引用型实参 (`BindReferentAddr`) 与具名左值 (`BindObjectAddr` 且形态可取址) 各被一条
  挡住, 都进不了物化支。
* `lower_call_arg` 的引用支改成两句: 不物化 ⇒ **整条交回 `lower_operand_for_target`**
  (与引用初始化同一个函数, 含 `bind_referent_addr` 的派生→基类偏移与目标指针类型记账);
  要物化 ⇒ `materialize_ref_temp`, 其中临时量的**类型**按标准分两种:
  需要转换的右值 (`f (3)` 绑 `const long&`) 按**所指类型**开, 派生类右值绑基类引用
  (`read_z (mkd ())`) 按**实参本体类型**开再走 `bind_referent_addr` 加子对象偏移
  —— 按所指宽度存派生对象就是截断。
* 消费点不需要一个个补: 自由函数、成员函数、构造调用点 (`lower_construct`) 与 `new`
  的实参全部已经走 `lower_call_arg` (D116 R7 收的那条), 一处改全部生效。

D84/D116 留在 `lower_construct` 注释里的那句「右值类实参仍由 `lower_call_arg` 按原样回退
`lower_expr` (那条是 §0.3 D130)」同步订正 —— 它描述的就是本站撤掉的那句 punt。

### 牙

* `tests/fixtures/cpp_abi_lifecycle/temp_bound_to_reference_param.cpp` (新, 十枚观察,
  printf 与 g++ 逐字节): 聚合 brace 临时量 / 按值返回结果 / 临时量再喂引用形参 /
  同一式两枚临时量 / 具名左值反护栏 / **派生右值绑基类引用** / **引用型表达式实参** /
  需转换的标量右值 / 带用户拷贝构造的类 (钉住「物化的是那个**已有的**临时量」—— g++ 在
  `-std=c++14` 与 `-std=c++17` 下都给 `5 0`, 这条不额外造第二份) / D130 原现场
  `copy_ref (copy_ref (q))`。旧二进制 (`d43512d`, 无本站改动) 在这枚夹具上**一行都不打**
  就 rc=139。
* 单测 `cpp::lower_ir::tests::d289_only_a_non_reference_rvalue_argument_needs_a_materialized_temp`
  (直测分拨表四形: 右值要物化、引用型实参不物化、具名左值不物化、非引用形参不进这条路)。
  这条牙的意义在于它不需要跑通整条管线就能拦住「再把引用型表达式当右值」的写法。
* 反护栏 (已存在, 本站必须不动): `d116_ref_result_context_binds_address` 的 8/25 号观察、
  `d116_agg_ref_in_value_context_loads_object`、`d84_ctor_ref_param`、`d82_ref_binds_to_ref`。
  只删 punt 不接真源的那一版正是红在这四条上。

### 量

* `cargo test --release`: 单测 **2298 passed / 2 failed** (仍是那两条已知:
  `member_access_on_reference_param_drives_instantiation`、`gvn_reuses_prior_add`);
  integration **979/1**、交叉夹具 **8/9**。
* **两条红是本站第一次跑「整份交叉夹具 + 全量 integration」暴露出来的既有件, 不是本站引入**:
  用 661effa (D287/D288 之前) 单独构建的二进制复测, `cpp_abi_template_group` 的
  `d115_nested_class_of_class_template_instance.cpp` (`invalid use of incomplete type
  'entry'`) 与 `attr_malloc_family_decls_keep_external_linkage` (`my_alloc 应作为未定义
  引用保留`) 在那个提交上**同样红**。前者已立号 **#72 (D296)** —— 它正是
  `gcc/hash-map.h` 的 `hash_entry` 形状; 后者属 #4 链接门族, 不另立号。
  以前只跑单组 (lifecycle) 看不到它们, 这是量法的一次失守, 记在此处。
* generator 普查 `JOBS=3`: **8/34 不变, `first-errors.txt` 与修前逐行相同**。
  本站修的是**运行期**交付形状, compile-only 探针按构造看不见它 —— 不许拿「没退步」
  冒充「有进步」。真正的产出是: §0.3 **D130 行已标已修**, 且 #69 的红线阻塞解除
  (`/tmp/d293/d2.cpp` 那形 `wi::fits_shwi_p (const T &)` 的实参从此是地址而不是值,
  通道接通时不会再「把硬错换成错码」)。

### 仍开 (不由本站掩盖)

* 临时量的**析构时刻**仍未按 [class.temporary]/6 排到全表达式末尾, 移动构造的选择仍缺
  —— 属 §0.3 D137 / D131 对象模型族, D130 行里已写明「不由本行关闭」。
* 经**静态数据成员**取值 (`Q::n`) 仍是 `'n' is not a value` —— 探 D289 的拷贝构造边界时
  撞上, 与引用绑定无关, 未展开。

## D295: 类类型的下标要能问成员运算符 —— 通道接通了, 榜首还差「按对象的 cv 选重载」

### 怎么撞上的

D289 落了, #69 的前提解除, 于是把探壁记录里那份 `/tmp/d295_class_ops.patch` 接回工作树,
再补它记下的「最后一里」。最小夹具 `/tmp/d295/r1.cpp` 照 GCC
`gcc/wide-int.h:1777+1782-1783` 的形状写: 一枚 `operator[]` 的非 const 版返回 TU typedef
(`trailing_wide_int`), const 版返回**实例自己的成员别名** (`typename ints<N>::const_reference`)。

### 两层根因, 一层半新发现

1. **通道层** (原记的主因, 成立): `CppDecl::OperatorFn` 整条不进 `TplEnv` 的任何表
   (`class_mfns` 只收 `MemberFn`), 于是 `infer_expr_ty` 的下标臂对类类型恒 `None`
   (D284 的「不猜」) ⇒ 模板实参推导静默跳过 ⇒ sema 只剩裸模板名。
   补 `TplEnv::class_ops` (与 `class_mfns` 同层、同按类建键) + 下标臂查它。
2. **身份层** (原记的「最后一里」, 方向对但不完整): 两版返回类型的**书写**不同,
   `fold_typedef` 只认 TU 作用域 typedef, 吃不动成员别名链 ⇒ 同一个类型被当成两个候选
   ⇒ 保守判据整个弃答。痕 (修前):
   ```
   [tpl] op-ret ambiguous: op=ix arity=1 owner=__dcc_template_ints_n2
         已得=storage 又得=tm_ints_n2_const_reference
   ```
   修法**不引入第二份折叠器**: 「沿限定链取类型」的唯一真源是
   [`TemplateRegistry::resolve_type_chain`], 而查询侧 (`member_operator_ret`) 只有
   `TplEnv`, 拿不到注册表 —— 所以把这一次折叠放到**注册表还在手边的那一刻**:
   `index_class` 由 `instantiate_class_ref` 调用时 (实例刚进 `inst_cache`) 折返回类型
   (`fold_operator_ret`), `TplEnv::seed` 那一侧传 `None` (那时根本还没有实例, 链也无处可查)。

### 折完之后量到的新事实: 真源的歧义是**真的**

`/tmp/d295/r1.cpp` 从「`fits` 永不被实例化」变成 7 = g++, `/tmp/d293/{d2,d9}` 同步转绿。
但真源 `genextract.cc` 纹丝不动:

```
[tpl] op-ret ambiguous: op=ix arity=1 owner=__dcc_template_trailing_wide_ints_n1
      已得=t_generic_wide_int_trailing_wide_int_storage
      又得=t_generic_wide_int_t_wide_int_ref_storage_n1_n0
[tpl] index-miss got=t_trailing_wide_ints_n1
[tpl] fits_shwi_p: 实参类型推导失败 arg#0 BinOp(Index, Member(Member(PtrMember(Ident("x"), "u"), "cpi"), "coeffs"), Ident("i"))
```

两版返回的是**两个不同类型** (`gcc/wide-int.h:1777`: `const_reference` =
`WIDE_INT_REF_FOR(trailing_wide_int_storage)` = `generic_wide_int<wide_int_ref_storage<trailing_wide_int_storage,false>>`,
而 1782 行的非 const 版返回 `generic_wide_int<trailing_wide_int_storage>`), 而
`gcc/rtl.h:2420` 的对象是 `const_rtx x` ⇒ 正确解法是**按对象的顶层 cv 选重载**
([over.match.viable]/1), 不是继续折别名。这一层现在整条缺失 (`ClassOpEntry` 的 `is_const`
位被 `_cv` 丢弃, `class_mfns` 按名字建键同样不分 cv), 独立立号 **#74 (D298)**。

### 量

* generator 普查 `JOBS=3`: **8/34, `pass.txt` 与 `first-errors.txt` 与 D289 之后逐行相同**
  —— 本站**移动了 0 只 TU**。通道接通 + 别名折叠是必需的一半, 但不是够的一半;
  把这条写死在这里, 不许用「功能已支持」冒充「墙已塌」。
* 单测 2298/2 (那两条已知)、integration 979/1、交叉夹具 8/9 组 —— 无回归。

### 测量基建返工 (本站顺带抓出三条被遮住的红)

`tests/cpp_abi_gcc_cross_check.rs` 的 `dcc_result` 原本对「编不过 / 链不上」直接
`assert!` panic, 于是**一枚夹具的硬错把同组其余全部检查一起抹掉**。改成
`Result<RunResult, String>` 交回 `check_one` 计入失败汇总 (判据不变: 这一枚仍算红),
`cpp_abi_template` 组立刻从「1 条可见」变成「4 条可见」:

| 夹具 | 现象 | 归因 |
| --- | --- | --- |
| `d115_nested_class_of_class_template_instance` | `invalid use of incomplete type 'entry'` | 先于本站, 立号 **#72 (D296)** |
| `d199_member_access_use_point_via_alias_ref` | **静默错值** `via_ref` g++ 7 / dcc 2 | 先于本站 (d43512d 同样给 2), 立号 **#73 (D297)** |
| `nested_class_type_template_argument` | `undeclared identifier: vpath` | 夹具头自登记旧号 D73 |
| `template_instance_lazy_member_body` | `member 'vpath' not found` | 夹具头自登记旧号 D74 |

四条全部用 d43512d 的二进制逐条复测过, 与修后同形 —— 都不是 D289/D295 引入的。
「只判编不编得过」和「第一枚红抹掉整组」这两条测量口径的漏洞, 是本站真正的收获。

### 牙

* `tests/fixtures/cpp_abi_template/member_operator_subscript_element_type.cpp` (新, 五枚
  printf 观察逐字节): 非 const 对象选非 const 版 / const 对象选 const 版 / 两版各自驱动
  一次按值推导 / 同一推导落在引用形参上 (踩 D289) / 元素类型当值用。旧二进制在这枚上
  硬错 `undeclared identifier: fits_val` ⇒ 牙是有效的。
* 保留 `op-ret ambiguous` / `op-ret miss` / `index-miss` 三条痕 —— 本站的定位全靠它们,
  #74 开工时第一手证据就在这里。

### 仍开

* **按对象 cv 选重载** (#74), 含 D293 留的精度项: const 对象只有非 const 版时, 现在报
  `subscripted value is not an array or pointer` 而不是点名 cv。
* `class_ops` / `class_mfns` 按**短类名**建键 (D107 同族局限): 同短名不同作用域的类给出
  不同返回类型时靠「全等才答」保守弃答 —— 方向安全 (宁可不推), 但不是精确。
## D298: 按**对象的 cv** 选成员运算符 —— 一条通道补一半会造出新的硬错

### 怎么撞上的

D295 站「仍开」的第一项 (#74)。当时留下的痕写得明白: `member_operator_ret` 的判据是
「候选折完必须给同一个返回类型才答」, 而真源那一族 (`gcc/wide-int.h:1777+1782-1783`)
两枚 `operator[]` 折完别名仍然返回**两个不同的类** (非 const 版 `trailing_wide_int`,
const 版 `WIDE_INT_REF_FOR(...)` = `generic_wide_int<wide_int_ref_storage<…,false>>`),
所以 D295 通道的实际产出是 **0 只 TU 前进**。缺的就是「按对象的 cv 丢掉不可行那一枚」。

### 三态实测 (同一组四条形状, 逐值)

`/tmp/d298/{pconst,pnonc,pref,r2}.cpp` + 夹具
`tests/fixtures/cpp_abi_overload/member_operator_cv_selects_element_type.cpp`;
g++ 真值 201 / 101 / 201 / 200。

| 形状 | af901d6 (只有 D295) | 只补 native 筛 (本站前半) | 两侧都补 |
| --- | --- | --- | --- |
| `const box *b → fits (b->u.coeffs[1])` | 硬错 `undeclared identifier: fits` | 201 = g++ | 201 |
| `box *b → fits (b->u.coeffs[1])` | 同上 | 101 | 101 |
| `const box &b → fits (b.u.coeffs[1])` | 同上 | **新硬错** `reference binding a class 9 object to 8, which is not a base class of it` | 201 |
| `const box *b → fits ((b->u).coeffs[0])` | 同上 | 200 | 200 |

中间那一列是本站最重要的一条证据: **只补推导通道会把「编不过」换成「两个通道对同一次
调用给出不同的实体」**。native 按 cv 折出 `ref_res`, sema 按 `is_const` 选了非 const 版
的 `val_res` ⇒ 调用点拿着一个类型的对象去初始化另一个类型的引用形参。这不是「多修了一条
形状」, 而是**同一处语义在两条通道里必须同一口径**, 否则红线从「不剪」变成「剪错」。

### 定性: cv 这一位有两个住处

1. **推导通道** (`src/cpp/native.rs`): `object_is_const(env, obj)` 沿表达式链算「被当成
   隐式对象实参的那个对象是不是 const」—— `p->m` 取所指 cv、`*p` 取所指 cv、`a[i]` 取
   元素 cv、`x.m` 递归到 `x`、标识符只看引用形参的所指。volatile 一律 `None` (不猜)。
   `member_operator_ret` 先按 cv 筛可行集 ([over.match.viable]/1), 再跑既有的「折完必须
   全等才答」门。筛的口径是 [conv.qual]/1: `Some(false)` 时两枚都可行 ⇒ 非 const 版更优
   ([over.match.best]/2), 只剩 const 版 ⇒ 可行 (加 cv 合法)。
2. **sema 重载决议** (`src/cpp/sema.rs:9112+` `expr_is_const_object`): 普通成员函数那条线
   D293 已经齐, 唯一漏的是**引用**。[dcl.ref]/1: 引用不是对象, 它是所指对象的另一个名字 ⇒
   `const M &r; r.f()` 的隐式对象实参是那个 const `M`。符号上 `r` 的 `is_const` 位为空
   (引用的顶层 cv 被 [dcl.ref]/1 忽略), 过去这一支只看它 ⇒ 选中非 const 版。

指针那一层不动: `p->f()` 已由 `Dereference` 支按所指 cv 定夺, 把「指针自身是 const」
(`M *const p`) 也算成 const 对象会越过那一层 —— 实测
`/tmp/d298b/cv_pointer_and_ref.cpp` 六个位置 (含 `M *const pc → 101`) 逐位与 g++ 相同。

### 顺手收的一条: 候选集只取**第一层声明它的作用域**

补 cv 筛的时候发现 `member_operator_ret` 把整条基类链上的同名声明**汇成一个候选集**,
只靠「折完全等才答」挡歧义。这与 [class.member.lookup]/1 不同形: 派生类里的同名声明
**屏蔽**基类里的那些。cv 筛一加, 这个旧写法就有了一个具体的错向 —— 「派生类只有非
const 版 + 基类有 const 版」在 const 对象上会越过屏蔽去答**基类**那一枚, 而 g++ 在那里
是硬错。改成「沿链找到第一层声明 `(op, arity)` 的作用域就停, 候选集只来自这一层, 再按
cv 筛; 筛空了如实弃答 (新痕 `op-ret cv-infeasible`)」。

实测 (`/tmp/d298d/`): 合法形 `derived *d → fits ((*d)[1])` 修前修后都是 205 = g++;
非法形 `const derived *d → fits ((*d)[1])` 与 `const derived c → fits (c[0])` 修前修后
**都由 sema 那层硬错** (消息点名不对, 见「仍开」)。即这一条改的是**规则的形**, 没有
observed 的值变化 —— 不作为推进榜首的证据, 只作为「cv 筛不会引出越过屏蔽的候选」的防线。

### 本站不是 wall-mover

`JOBS=3` 重跑 generator census: **8/34 不变**, 榜首仍是 `'Traits' not found in
qualified name` (19 只), 次位 `member access on non-class type` (4 只)。D295 拆掉
`fits_shwi_p` 那 18 只之后就没有再前进过, 本站补的是**错值/通道分叉**这一类, 不是新的
可达性。这一点要写死在账上, 免得后面把「cv 筛」当成推进了榜首的证据。

### 牙

* `tests/fixtures/cpp_abi_overload/member_operator_cv_selects_element_type.cpp` (新, 四枚
  观察逐字节, 落在 `cpp_abi_overload_group`)。af901d6 的二进制在这枚上硬错
  `undeclared identifier: fits (使用点: via_const_ptr)` ⇒ 牙有效, 且量的正是「cv 选重载」
  而不是「成员运算符可不可见」(后者是 D295 的牙)。
* 刻意**不**写进夹具的一形: `const arr<2> c; fits (c[0])` —— `MangleType` 的顶层 cv 只挂在
  指针/引用上, 「对象自身的 cv」在推导通道里没有表示。此时 `object_is_const` 如实给
  `None`, `member_operator_ret` 退回「折完全等才答」⇒ 整条推不出 (诚实硬错), 绝不猜一边。
  把它写进来只会把「拒绝」固化成期望。这是 **#60 (cv-on-leaves)** 那一站的本体。

### 仍开

* **新榜首 `'Traits' not found in qualified name` (19 只 generator TU)** —— 立号 **#75 (D299)**。
  入口形状在 `gcc/hash-map.h:36-42` / `gcc/hash-set.h:35-39` /
  `gcc/ordered-hash-map.h:33-36,212` / `gcc/bitmap.h:974-1004`: 模板**形参**当限定名的
  限定符用 (`typename Traits::key_type`、`Traits::hash (k)`), 且常与「默认实参引用同模板
  另一个形参」(`typename Traits = default_hash_traits<KeyId>`)、嵌套类的静态成员、
  成员函数模板的非类型实参 (`bool (*f)(const typename Traits::value_type &, Arg)`) 混在一起。
  最小两形 (`/tmp/d299/{a1,a2}.cpp`: 顶层 typedef、嵌套 struct 里静态成员调 `Traits::hash`)
  **都过** ⇒ 洞在更里面的组合, 不能照 D278/D279 的结论猜。
* 精度项 (D293 留, 本站未动): const 对象只有非 const 版时, g++ 报
  `passing 'const box' as 'this' argument discards qualifiers`, dcc 报
  `subscripted value is not an array or pointer` (`/tmp/d298c/`)。**方向一致** (两侧都硬错,
  dcc 没有静默接受), 但点名不对 —— 是诊断口径问题, 不是语义问题。
* `class_ops` / `class_mfns` 按**短类名**建键 (D107 同族局限): cv 筛让「两枚不同返回类型」
  从弃答变成必答, 于是这条保守防线少了一格覆盖 —— 若两个不同作用域的同短名类各有一枚
  `operator[]` 且返回类型不同, 现在会误筛而不是弃答。风险点已在代码注释里点名, 尚无真源
  实例命中。
## D299: 形参绑到 **template-id 实参** 时, 限定名不能只换一个名字

### 怎么撞上的

D298 之后榜首是 `'Traits' not found in qualified name` (**19 只** generator TU)。这条硬错
只给末段名, 看不出整条限定链死在哪个声明里 —— 用既有的两件套直接定位:
`DCC_SEMA_TRACE=1` 的逐条顶层声明打点 (D199 装的) + 限定名解析失败处的 `QUALFAIL` 痕。
`gcc/genopinit.cc` 的最后一条打点与失败痕:

```
[sema-trace] Class(__dcc_template_hash_set_p_struct rtx_def_n0_t_default_hash_traits_p_struct rtx_def)
[sema-trace] QUALFAIL path=[Traits] name=hash idx=0 in=add
```

即 `gcc/hash-set.h:35-39,58` ——
`template<typename KeyId, typename Traits = default_hash_traits<KeyId> > class hash_set`
的 `add` 体里 `Traits::hash (k)`。

### 二分出唯一的因子: 实参是不是 template-id

四只最小探针 (`/tmp/d299/`), 同一形只换实参的写法:

| 探针 | Traits 的实参 | 成员 | af901d6 | D299 后 |
| --- | --- | --- | --- | --- |
| a7 | `tr` (普通类名) | 非 static | 通过 = g++ | 通过 |
| a3 | `tr` | static | 通过 | 通过 |
| a8 | `dflt<int>` (template-id) | static | **`'Traits' not found in qualified name`** | 通过 = g++ |
| a9 | `dflt<int>` | 非 static | 同上 | 通过 |

static / 非 static 与「默认实参」都不是因子 (a4b 显式写出第二枚实参同样翻车), **实参的
写法是 template-id** 才是。

### 定性: 一处代入规则只建模了「实参是一个类名」

`template::substitute_expr` 的 `QualifiedAccess` 臂 (D219 装的那条) 写成
`Some(MangleType::Class(n)) => push(n)`, 其余形态一律 `push(seg.clone())` —— 于是
`Traits = dflt<int>` 时代入**整条不生效**, 段里留下的还是裸形参名 `Traits`, sema 在第一段
就断。这不是「查找少了作用域」, 是**替换后的表达式形状不够**: 限定名的段是一串
`String`, 装不下「带实参表的限定符」。

### 修法: 换成源语法同一形态的节点, 不猜名字

`CppExpr::TplStaticAccess { name, args, member }` 正是 parser 面对源码
`Tpl<Args>::m` 时产的那枚节点 (M29), 而 D270 已经教会 sema 沿它解析静态成员函数。
所以代入规则补一臂: **单段**限定名的那一枚段是形参、且其实参是
`MangleType::Template{…}` 时, 整条换成 `TplStaticAccess{name, args, member}` ——
实参表原样带走, 不在代入点重算实例名 (实例身份只能在 `TemplateRegistry` 那条唯一归一
路径上算, D170; `substitute_expr` 没有 reg, 硬造一份第二编码器正是本项目反复出事的形状)。

**多段**限定名 (`Traits::Inner::x`) 不换: 那一形需要「限定链中间带实参表」的表达式节点,
本层表示不了 ⇒ 原样保留 ⇒ sema 发它既有的硬错。宁可不代入, 不许猜成半个名字。
测试 `substitute_expr_rewrites_qualified_segment_bound_to_a_template_id` 把正反两半都钉住
(反向那半同时钉住「命名空间段不许被动」)。

### 榜首确实前进了 (这是 D298 之后第一条真推进)

`JOBS=3` generator census: 19 只 `'Traits'` **全部消失**, 换成
`unknown class type: __dcc_template_hash_table_t_default_hash_traits_p_struct
rtx_def_n0_xcallocator_xcallocator::iterator` (**18 只** + 1 只 `nofree_string_hash`
变体 = 19 只)。pass 仍 **8/34**。

新榜首的形状是 `hash_table<Traits, Lazy>::iterator` —— **类模板实例的嵌套类**在限定名
里取不到, 与 #72 (D296, 交叉夹具 `d115` 的 `invalid use of incomplete type 'entry'`) 同族,
现在它有 18 只 TU 的权重。立站时把 census 这一条一起带上。

### 顺带查到的另一条 (不属本站)

`/tmp/d299/a2.cpp`: 类模板的**嵌套 struct 的静态成员** `entry::hash` 里写
`Traits::hash (x)`, 实参是普通类名 `tr` (所以与本站无关), 编得过但**值是错的**
(g++ 7, dcc 非 7)。af901d6 与本站修后同样错 ⇒ 先于本站存在, 立号 **#76 (D300)**。
符号表里 `__dcc_template_hash_map_int_int_tr_entry_hash_RKi` 有实体, 同文件的
`tr_hash_RKi` 落在 value=0 —— 这条是静默错值 (红线类), 优先级按 #72/#76 同族一起排。

### 牙

* `tests/fixtures/cpp_abi_template/formal_param_bound_to_template_id_qualifier.cpp` (新,
  四枚 printf 观察逐字节): `tplid=22 named=22 eq=1 ne=0` —— template-id 实参与普通类名
  实参必须给出**同一个值**, 且成员函数模板参数 (`KeyId`) 在同一条链上照常代入。
* `src/cpp/template.rs` 的单测一正一反 (见上)。
* 旧二进制对夹具本身跑不动 (`include file not found: cstdio` —— 那两个引用构建的 shim
  搜索路径指向已删除的 worktree), 所以「修前翻车」的证据取 `/tmp/d299/{a8,a9}.cpp`
  (无 include, 同一条因子), 在 af901d6 上实测硬错。
## D301: 实例体里的嵌套类改了名, 而限定名那条路还在按源短名找

### 怎么撞上的

D299 之后榜首换成 `unknown class type:
__dcc_template_hash_table_t_default_hash_traits_p_struct rtx_def_n0_xcallocator_xcallocator::iterator`
(**18 只** + 1 只 `nofree_string_hash` 变体)。真源写法是 `gcc/hash-set.h:112,135` 的
`typename hash_table<Traits, Lazy>::iterator`。最小复现
`/tmp/d301/n2.cpp` (`table<int,5>::iterator x;` —— 直接在外层写限定名, 与真源同一条链)。

### 定性: 同一个实体有两套名字, 而查找只用了一套

D115 的实例化把实例体里的嵌套类**改名**成
[`nested_instance_name(外层实例名, 源短名)`](../src/cpp/template.rs#L950) =
`__dcc_template_table_int_n5_iterator`, 体内使用点、访问表键、符号登记三处一致用新名
(`class_member_class` 的成员类模板那一臂早就用它算实例名, 见
[src/cpp/template.rs:3204](../src/cpp/template.rs#L3204))。

但**非模板嵌套类**的查找
([`class_member_class`](../src/cpp/template.rs#L3188) 的 `args.is_empty()` 臂) 只按源短名
`iterator` 比 —— 在实例体里必然落空。落空之后调用链没有别的出口,
[`native::replace_template_type`](../src/cpp/native.rs#L5188) 只能走那条「拼文本
`实例名::成员名`」的兜底 (D212 当时把它写成注释里的既有形态), 而那一拼写从来没有对应
的符号 ⇒ `unknown class type`。对照实验: `/tmp/d301/n1.cpp` (体内短名用) 一直是**对的**,
`n4.cpp` (普通类的 `Outer::inner`) 也一直是**对的** —— 只有「实例 + 限定拼写」这一格缺。

### 修法: 把 (owner, 源短名) 再交给同一个编码器问一次

不是新规则, 是把 D115 已有的那一条补到缺的那一臂上: `args.is_empty()` 时先用源短名找,
找不到且**owner 是实例名**时, 按 `nested_instance_name(owner, name)` 再找一次。
[expr.type]/1 与 [temp.local]/1: 嵌套类名在它的外层类作用域中就是那个名字, 两种书写是
同一枚类, 因此这里必须给同一个答案 (D291 同一口径)。

「owner 是实例名」这条判据新立了
[`is_instance_class_name`](../src/cpp/template.rs#L927), 与
`instantiated_class_name` 的前缀**同源** (顺手把那个字面量收成 `INSTANCE_NAME_PREFIX`)。
为什么必须有: 普通类 `struct Outer { struct Outer_inner {}; }` 里, 若无条件再问一次
`Outer_inner`, 那么 `Outer::inner` 会命中一个**不同**的实体 —— 那是「两个实体塌成一条
查找」的红线形状, 与本项目历次静默错值同形。单测
`instance_name_predicate_follows_the_instantiator_prefix` 钉住这一半。

### 实测: 榜首又前进一格, pass 仍 8/34

`JOBS=3` generator census: 19 只 `unknown class type: …::iterator` 全部消失, 新榜首
17 只

```
identifier '__dcc_template_hash_table_t_default_hash_traits_p_struct rtx_def_n0_
xcallocator_xcallocator' is not a value (它登记的类别是 class;
使用点: __dcc_tplfn_need_finalization_p_453___dcc_template_hash_table_…)
```

—— 函数模板 `need_finalization_p` 的实例把一个**类**当值传给形参 (下一站, 立号 **#77**)。
pass 仍 8/34, 但这三连 (D299→D301) 是同一串 `hash_map/hash_set/hash_table` 依赖链上
依次露出的三层, 每层都清掉了全部 19 只 TU 的头错。

### 牙

* `tests/fixtures/cpp_abi_template/nested_class_of_instance_by_qualified_spelling.cpp`
  (新, 逐字节 `direct=5 alias=5 two_instances=5 9 assigned=5`): 限定拼写的嵌套类 /
  别名模板过一条依赖嵌套名 / 两个实例的嵌套类互不串 / 体内短名造的对象能用外面写的
  限定名接住。修前 `/tmp/d301/n2.cpp` 同形硬错。
* 刻意**不**写进夹具的一形: `t5.begin().get()` —— 在右值临时量上调成员函数
  (`address of complex expression`) 是既有的独立缺口, **非模板类同样翻车**
  (`/tmp/d301/b4.cpp`, 在 661effa 的二进制上同一句报错) ⇒ 属 #14 那一族, 写进来只会把
  「拒绝」固化成期望。
* 单测 `instance_name_predicate_follows_the_instantiator_prefix` (前缀判据的反向半边)。

### 仍开

* 新榜首 `identifier '<类>' is not a value` (17 只 TU) —— **#77 (D302)**。
* `/tmp/d301/n6.cpp` (`table<int,7>::begin()` 那形) 报 `member 'begin' not found`,
  与 n2 不是同一格; 先记下, 别当成 D301 没修完。
* 交叉夹具 `d115_nested_class_of_class_template_instance` 仍是
  `invalid use of incomplete type 'entry'` (不是 `unknown class type`) ⇒ #72 那一站的
  本体另有其事, 继续开着。
## D302: 类型谓词 `__has_trivial_destructor (type-id)` —— 括号里写的是类型, 不是值

### 怎么撞上的

D301 之后榜首是 `identifier '<某枚 hash_table 实例类>' is not a value (它登记的类别是
class; 使用点: __dcc_tplfn_need_finalization_p_453_…)` (**17 只** generator TU)。
真源 `gcc/ggc.h:182-186`:

```cpp
template<typename T> inline bool need_finalization_p () { return !__has_trivial_destructor (T); }
```

最小复现 `/tmp/d301/t1.cpp` → `/tmp/d301/t5.cpp` (非模板那一形)。
`grep -ohE '__(has|is)[a-z_]*' gcc/*.h gcc/*.cc` 的普查: **这一条类型谓词是 GCC 自己
C++ 源码里唯一的 `__has_*` / `__is_*` 类型谓词** (其余命中是 `__isl_*` 与预处理器谓词
`__has_builtin` / `__has_attribute`, 只在 `#if` 里有意义)。所以「补这一族」不是把
libstdc++ 的 traits 搬进来, 而是补这条真实依赖。

### 定性: 缺的是**语法形**, 不是某个名字

`Offsetof` / `VaArg` / `Sizeof(Type)` 三条早就有「实参是 type-id」的专用变体, 理由写得
明白: 走 `parse_expr` 会把类型名当值找, `parse_primary` 直接 Err, 冒泡到语句容错后
**整条语句降级成 OpaqueStmt**。类型谓词是同一条形, 却没有变体 ⇒ `T` 进了表达式语境 ⇒
`identifier 'C' is not a value`。

补的是一条通用规则, 不是一个关键字的特判: `TraitKind` + `trait_kind_of` 一张表,
`CppExpr::TypeTrait { k, ty }` 一个变体 (操作数留在 [`MangleType`] 上, 三条代入路才能
把依赖的 `T` 折成实参类型 —— D256/D260 的「漏一条路就留下谁也折不回去的 T」)。
新变体必须过的三处穷尽 match (`sub_exprs_mut` / `expr_can_throw` / 旧 C 文本
`emit_expr`) 都由编译器点名, 不靠 `_ =>` 兜底 —— 旧路径那一条发的是**不存在的函数名**
`__dcc_unsupported_type_trait_*`, 漏网时链接期失败, 而不是折成 `0` 悄悄编过。

### 判据: g++ 实测推翻了标准的措辞

一开始按 [class.dtor] 的「无虚函数、无虚基类」写了 `class_needs_vptr` 那一臂, 实测**错**:

| 类型 | 写法 | g++ | 用 class_needs_vptr |
| --- | --- | --- | --- |
| `Plain` | 无析构 | 1 | 1 |
| `PolyFn` | `virtual int f ();`, 析构非虚 | **1** | 0 ✗ |
| `Der` | `: virtual VB` | **1** | 0 ✗ |
| `VirtualDefaulted` | `virtual ~C () = default;` | **0** | 0 |
| `DeclaredOnly` | `~C ();` 本 TU 无定义 | **0** | — |
| `Holds/Derived/ArrHolder` | 成员/基类/数组元素有不平凡析构 | 0 | 0 |
| `PtrHolder` | `WithDtor *p;` | 1 | 1 |

⇒ GCC 这个内建说的是「**销毁这个对象要不要做任何事**」: 析构 user-provided ⇒ 做事;
析构本身是虚的 ⇒ 做事 (写 vptr + D1/D2 两个体); 类里有别的虚函数、或有虚基类而析构非虚
⇒ 不做任何事。判据最终落成三条: `dtor_written == UserProvided` / `dtor_is_virtual` /
直接基类与非静态成员递归。`ArrHolder` 靠数组那一臂 (`[basic.life]`: 数组的析构 = 逐元素),
`PtrHolder` 靠「指针是标量, 不递归进所指」—— 两条都与 g++ 同值。

`DeclaredOnly = 0` 这一格要求「声明了但没给 `= default`」与「`= default`」分得开, 而
`body.is_decl` 把两者写成同一个形状 ⇒ **`CppDecl::Dtor` 补 `is_defaulted` 位**
(8 处构造 + 3 处 pattern 全机械补齐, `WrittenDtor{NotWritten,Defaulted,UserProvided}`
按「取最严」合进 `ClassInfo`)。顺带一条必须写下来的坑: `ClassInfo.destructor.is_some()`
**不能**当「用户声明过析构」用 —— 隐式析构的合成路径 (`sema.rs` 的「隐式析构」分支) 同样
会填它。同理不复用 `class_needs_destruction`: 那一条问的是「本 TU 要不要发一次析构调用」,
判据里带「体是否已登记」这种发射时机信息, 拿它回答谓词在「声明在头文件、定义在另一个 TU」
的类型上必然给错值。

### 实测: 17 只 TU 的墙整段消失

`JOBS=3` generator census: `need_finalization_p` 那一格 **0 只** (修前 17), 榜首换成
`member access on non-class type` (**14 只**, 修前 4 —— 那 17 只往前拱了一格就撞在原来
那堵墙上)。pass 仍 **8/34**。

### 牙

* `tests/fixtures/cpp_abi_template/type_trait_has_trivial_destructor.cpp` (新, 12 枚观察
  逐字节 `1 0 0 1 1 0 0 0 0 1 1 0`): 六种析构写法 + 成员/基类/数组/指针四形 + 依赖 `T`
  的两枚实例。修前同一枚夹具在第一行就 `identifier 'Plain' is not a value`。
* 旧 C 文本路径那一臂有测试可写之前先靠**链接期**失败兜住 (见上), 不伪装成已支持。

### 仍开

* `/tmp/d301/t3.cpp`: `__has_trivial_destructor (box<int>)` 用在 `main` 里, 报
  `type trait requires a complete type: '__dcc_template_box_int' is incomplete` ——
  为这一枚谓词**当场**实例化的类还没被完成 (D240/D242/D243 那一条「实例落在消费者之后」
  的排序族)。方向是诚实硬错, 不是错值; 真源那一形是从形参代入的, 本站 census 未受影响。
* 普查里另两条与本次相邻的缺口: `undeclared identifier: __builtin_printf`
  (`/tmp/d301/{t6,a2b}.cpp` 都撞它) 属 shim/内建名单; 新榜首 `member access on
  non-class type` (14 只) 另立站。

## D303: 实例化一个类不等于实例化它的成员体 —— [temp.inst]/8 的按需构建

### 怎么撞上的

D302 之后榜首是 `member access on non-class type` (**14 只** generator TU)。这条诊断原先
既不带对象类型也不带使用点, 只能先做一件事: 把「对象是什么类型、要哪个成员、在哪个函数
里」写进错误 (保留旧子串, `contains` 型断言不受影响) —— [`src/cpp/sema.rs`](../src/cpp/sema.rs)
`build_expr` 成员访问那一臂。重跑普查, 墙当场自报:

```
member access on non-class type: 对象是 Integer { bits: 64, signed: true }, 要求成员 'to_uhwi' (使用点: force_uhwi)
```

`Integer { bits: 64, signed: true }` = `HOST_WIDE_INT`, `force_uhwi` 是
`gcc/poly-int.h:675-683` 的那一枚:

```cpp
template<unsigned int N, typename C>
inline poly_int<N, unsigned HOST_WIDE_INT>
poly_int<N, C>::force_uhwi () const
{
  poly_int<N, unsigned HOST_WIDE_INT> r;
  for (unsigned int i = 0; i < N; i++)
    r.coeffs[i] = this->coeffs[i].to_uhwi ();   // ← C = long 时这句不合法
  return r;
}
```

`typedef poly_int<NUM_POLY_INT_COEFFS, HOST_WIDE_INT> poly_int64;`
([`gcc/poly-int-types.h:24`](../../gcc-15.3.0/gcc/poly-int-types.h)) 是每个 include
`tree.h` 的 TU 都会实例化到的类, 而 `coeffs` 的元素类型就是 `long` —— **g++ 从不为
`poly_int64` 生成这个体, 因为没有任何地方调用它**。

### 定性: 缺的是**实例化的粒度**, 不是某个成员名

三探针把这件事钉死 (`/tmp/d303/`):

| 探针 | 源 | g++ | dcc (修前) |
|---|---|---|---|
| p2 | 只有模板定义, 从不实例化 | 接受 | 接受 |
| p1 | 声明一个对象 `poly<1, long> p;`, **不调** `force()` | 接受 | `member access on non-class type` |
| p5 | 同上但真调 `scaled()` (它再调 `helper()`) | 逐值 | 同形错误 |

即: 「类的隐式实例化」在 dcc 里连带把**全部成员定义**一起构建了。标准把这两件事分开 ——
[temp.inst]/8: 隐式实例化类模板特化会实例化其成员的**声明**, 非静态数据成员与静态成员的
定义各自另有触发条件, 而**成员函数的定义要到被使用时才实例化**; [temp.res]/8 更明说:
一组使某个未使用成员体不成立的实参不使程序非法。所以这不是「少了一个名字」, 而是
「多建了不该建的东西」—— 与静默降级相反方向的缺陷: 过度 eagerly。

`gcc/poly-int.h` 的 `to_shwi`/`to_uhwi`/`force_shwi`/`force_uhwi` 四枚全按这条规则写
(体里对 `C` 提要求, 只对 wide-int 系实参成立), `vec.h`/`wide-int.h` 里同形的还有成片的
成员模板。不补这条规则, 头文件的每一枚未使用体都是一堵墙。

### 修: 一条判据 + 一座登记漏斗 + 一个不动点

1. **唯一的「使用」登记点 = [`Sema::add_expr`](../src/cpp/sema.rs)**。每条 HIR 节点都要
   经过这座漏斗, 所以「本 TU 真正引用了哪个函数符号」在此一处就能问出来 (`odr_used_sym_of`:
   `Call` 的 `Direct`/`Virtual` 目标、`MethodRef`、函数名 decay 成值的 `Global`)。不选
   「在十几个调用构造点各补一句」那种写法: 那种写法必然漏掉后加的形。
   `Sema::odr_used` 这张表 + `mark_odr_used` 早就在结构体里, 却**没有任何调用点** ——
   本站把它接上, 而不是另起一张并行表。
2. **延后池带上身份**: `deferred_instance_members` 由 `(ClassId, CppDecl, Access)` 改成
   `(ClassId, SymbolId, CppDecl, Access)`。池子的每一项要知道「这是哪一个成员」, 否则
   「有没有被使用」无从问起; 符号沿用预声明遍那枚 (D74 的「一个实体一个符号」不变)。
3. **drain 改成按需 + 不动点**: `instance_member_body_required` 三选一 ——
   * **ctor / dtor**: 隐式构造与析构由对象生命周期驱动, HIR 里只带 `ClassId`
     (`HirCallee::{Constructor,Destructor}`、`Construct`/`Destroy`), 没有符号引用可查 ⇒ 一律构建;
   * **虚函数**: vtable 槽需要定义 ([class.virtual] 的 key function 规则), 槽位是布局层
     记账 (`info.virtual_methods`), 同样不经 `add_expr` ⇒ 一律构建。实测 g++ 对同一份源
     同样发射 `W poly_v<int>::tag() const` (`/tmp/d303/p6.cpp` 的 `nm`), 所以这不是 dcc 的
     额外负担, 而是同一条规则;
   * **被本 TU 的 HIR 引用过** ⇒ 构建。
   判定**迭代到不动点**: 建一个体会往 HIR 追加新的符号引用, 从而把池子里别的成员变成
   「用得到」(p5 的 `helper` 走的就是这一支 —— 单遍扫池子扫不到它, 因为扫到时那条引用
   还不存在)。
4. **记号必须跟着真相走**: 永不构建的体从 `deferred_member_syms` 撤号。那张表的语义是
   「稍后 drain 会补上」(D74 为 `class_needs_destruction` 那一类门控设的), 留着就是宣称
   有一个永远不会到来的定义。未构建的成员留在池子里 (= 「声明在册、定义未实例化」的真实
   状态, 布局与重载查找照旧看得见它), 不丢。

对**非模板类**没有任何行为变化: 延迟模式只对名以 `__dcc_template_` 起的合成实例置位
(D74 的既有开关), 普通类的成员体照旧一律构建 —— 那里「体对这组实参不成立」根本不是
一个合法形。

### census

`JOBS=3 ./scripts/gcc_tree_cpp_probe.sh --component=generator`: pass 仍 **8/34**
(名单逐字节不变: genchecksum, gengenrtl, gengtype*, genmodes, genversion), fail 仍 26,
但 **14 只 TU 全部离开了这堵墙**: `to_uhwi` 那一臂从 histogram 里彻底消失。新榜首是同一条
既有缺口的 14 只 —— `a block-scope definition (class 'U') reached statement building:
it belongs to each instantiation of its template` (#51/#52 那一族, `vec.h` 的
`struct alignas (T) U`)。`gencheck` 落到 `address of complex expression`: 本站实测它正是
「在**下标出来的对象**上调用成员」(`this->coeffs[i].to_uhwi ()`, `/tmp/d303/m7.cpp` 最小复现;
同类 `p.coeffs[i] = …` 赋值与 `this->helper()` 都正常) —— 一条独立的 lowering 缺口, 另立站。

### 牙

* `cpp::sema::tests::d303_unused_instance_member_body_is_not_instantiated` 与
  `d74_synthetic_instance_member_body_deferred_then_drained` **共用一个夹具构造函数**,
  只差「TU 里有没有那句调用」: 有 ⇒ 体进 `hir.functions`、池子清空、pending 记号撤走;
  没有 ⇒ 体不进表、留在池子、记号撤走、成员**声明**照旧在册。D74 那条测试的旧断言
  (「drain 应消费掉全部延迟成员体」) 在新规则下不成立, 改成按用法各判。
* `native.rs` 四条走真实编译入口 (`native_fn_names_of_src` 看**产物里的函数名**, 只断言
  「编过了」分不清「没建」与「建了但没发射」):
  `d303_instance_member_bodies_are_instantiated_only_when_used` (set/helper/scaled 三枚
  都在, never_called 不在)、
  `d303_calling_the_member_instantiates_its_body_and_reports_honestly` (反护栏: 只多一句
  调用, 同一个体就被构建并**如实报错**, 诊断点名 `to_uhwi` —— 证明「跳过」的理由是未使用,
  不是「这个成员被忽略」)、
  `d303_virtual_member_body_is_built_even_when_never_called`、
  `d303_ctor_and_dtor_bodies_of_an_instance_are_always_built`。
* `tests/fixtures/cpp_abi_template/member_body_instantiated_only_when_used.cpp` (新, 与
  g++ 逐字节): `scaled=30 / live=1 / live_after=0 / q_scaled=110` —— 四臂各钉一条判据
  (直接使用、只被延后体使用、用户写的 ctor 体、用户写的 dtor 体)。修前同一份源在
  HEAD (`7364608`) 上 `dcc -c` 即失败: `member 'to_uhwi' not found` (夹具里 `cell` 是类,
  所以落点是「成员找不到」那一臂; 真源里是 `long`, 落点是「非类类型」那一臂 —— 同一个
  根: 未使用的体被分析了)。
* 全量: lib **2305 passed / 2 failed** (基线 2300/2, 新增 5 条全绿, 两条旧失败原样),
  integration **979/1** (`attr_malloc_family_decls_keep_external_linkage`, 原样),
  cross-check 仍只 `cpp_abi_template_group` 红, 且**恰好**是既知那 4 枚夹具
  (d115_nested_class_of_class_template_instance, d199_member_access_use_point_via_alias_ref,
  nested_class_type_template_argument, template_instance_lazy_member_body) —— 新夹具不在失败名单里。

### 仍开

* **#79 / D304** (本站做夹具时撞出来的独立缺陷, 无模板参与也复现): 平凡可析构的字段
  被包围类的析构体调用 `cell_dtor_base`, 而它自己的定义从不发射 ⇒ `-c` 产物链接期
  `undefined reference` (`/tmp/d303/{l1,l2}.cpp`)。同一对象图里隐式**构造**是发射的
  (`W cell_ctor_base`), 两侧不对称 ⇒ 「谁被调用」与「谁有定义」必须是同一次判定。
  影响面是每个含类类型字段的 TU, 会在链接期集中爆发。夹具里 `cell` 的析构写成
  `~cell() {}` 正是为了不把这条缺陷的期望固化进 D303。
* 「在下标出来的对象上调用成员」→ `address of complex expression` (`/tmp/d303/m7.cpp`,
  `gencheck` 的新落点; 与 #14 的「临时量上调成员」同一族, 但那是 prvalue, 这里是 lvalue
  的下标形)。
* 本站的「未使用 ⇒ 不建」只在**合成实例**上生效。非模板类的未使用成员体照旧被构建:
  那是普通语义, 不是 [temp.inst]/8 管辖, 真源里那些头文件的非模板 inline 成员定义若对
  本 TU 不成立就会照旧报出来 —— 这条边界是有意保留的, 不要顺手推广。
* 判据的可信面取决于 `add_expr` 这座漏斗: 若将来新增一种「引用函数符号」的 HIR 节点形
  而没进 `odr_used_sym_of`, 后果是**少建** —— 表现为链接期 undefined reference (而不是
  静默错值), 因为未构建的体绝不进 `hir.functions`。

## D306: 类体内联聚合定义后面的 `;` —— 下一条成员声明被当成自己的声明符吞掉

### 怎么撞上的

D303 之后普查榜首是块作用域局部类那一墙 (14 只), 而交叉夹具 `cpp_abi_template_group`
里同时红着 4 枚, 其中三枚都写着「实例的嵌套类」:
`d115_nested_class_of_class_template_instance` (`invalid use of incomplete type 'entry'`)、
`nested_class_type_template_argument` 与 `template_instance_lazy_member_body`
(两条都是 `vpath` 找不到)。#72 的登记写的是「**实例化**的嵌套类停在 incomplete」,
方向指向单态化改名 —— 本站要证的第一件事就是这个名字到底从哪来。

沿 D199 的口径先给错误补现场 (`build_class_member` 的 MemberVar 臂): 所属类 + 字段名 +
**原始 `MangleType`** 一起点名, 于是同一句错误变成

```
invalid use of incomplete type 'entry' (字段 'entry' of __dcc_template_pair_like_int_int 的声明类型 Class("struct entry"))
```

两个当场翻案的事实: 出错的「字段」名字叫 `entry` (源里写的是 `entry e;`, 字段名该是 `e`),
而它的类型带着 `struct ` 前缀 —— 那是 **elaborated-type-specifier** 的编码, 不是嵌套类
改名不足的产物。也就是说: 实例体里**根本没有 `e` 这个字段**, 是解析层把
`struct entry {…};` 后面那条 `entry e;` 的开头 `entry` 当成了前一条声明的声明符名,
`e` 掉进成员容错。`DCC_D196_DEBUG` 的源模板成员表直接印证:
`Class(entry), entry:"", Opaque("; … }")` —— 类体里多出一条名为 `entry` 的字段和一条
降级 Opaque。

### 定性: 缺的是 [dcl.sec]/1 的「声明符列表可以为空」

```cpp
struct outer {
  struct entry { int key; int val; };
  entry e;                 // ← `entry` 被登记成字段名, `e` 留给成员容错
};
```

`gcc/hash-map.h:42-47` 的 `hash_entry`、`gcc/vec.h` 的 `vec_iterator` 全是这一形。判据
错在类体支只问「下一个 token 是不是 Ident/Star」就算「有声明符」:
[`src/cpp/parser.rs:11518`](../src/cpp/parser.rs) 的 `parse_member_var` 里
`parse_aggr_decl_impl` **已经把定义后面那个 `;` 吞掉了** (D261 同一处注释记着这件事),
所以「下一个是 Ident」在这里说的其实是**下一条声明的开头**。

块作用域那一叉早就有唯一真源: `aggr_def_terminated_by_semi` (D261/D263 —— 只有「`}` 后
直接 `;`」才置位, 带尾随实例时 `;` 属调用方的声明符尾流, 不算)。类作用域漏读这面旗,
不是判据不够, 而是**同一个判据少接了一个读者**。本站不另起第二套形状猜测。

### 修

类体支的「纯定义」出口改成: 真源旗置位 **或** 下一个 token 不是声明符开头 ⇒ 只发类。
语法上是 [`[dcl.sec]/1`](https://eel.is/c++draft/dcl.sec): decl-specifier-seq 后面的
init-declarator-list 是**可选**的, 定义后紧跟 `;` 就是空列表, 之后的一切属于下一条声明。

### 反证与影响面

* 全局作用域同形 (`struct S { int a; }; S s;`) 本来就走 `parse_aggr_decl` 的纯定义出口,
  不经这条支路 —— `/tmp/d305/{g1,g2}.cpp` 实测修前修后都通过, 所以本站的收紧不触及
  全局线 (`/tmp/d305/`: a1 字段用短名 / a3 只用指针 / a4 非模板同形 / a5 块作用域限定名)。
* 收紧不许过头: `struct inner {…} first, second;` 「定义后确实带声明符」那一形 (D234
  的 `size[4]` / 逗号续列) 必须照旧 —— 反护栏写进同一条测试的第二段。
* `a5` (`typename tplain<int>::entry e;` 在函数体里) 仍失败, 报
  `identifier '__dcc_template_tplain_int' is not a value` —— 那是块作用域**限定名类型**
  的另一条形 (#19/#32 族), 与本站无关, 另立任务。

### census

pass 仍 **8/34** (名单逐字节不变), 14 只 TU 仍停在块作用域局部类墙 —— 那堵墙是 D305
(#80), 与本站的解析缺陷只是同名不同根。**真正的移动在交叉夹具**:
`cpp_abi_template_group` 从 4 枚红降到 **1 枚**, 新绿三枚正是上面那三枚嵌套类夹具
(`d115` 五枚观察逐值 `v1=406 v2=1012 v3=8 v4=16 v5=909`, 其中 `v3/v4` 是「两个实例的
嵌套类必须不同」的反静默错值护栏); 剩下那枚 `d199_member_access_use_point_via_alias_ref`
是 `via_ref=2` vs `7` 的静默错值 (#73/D297)。两枚 `vpath` 夹具一并转绿 = 同一个吞字段
的根因在两条不同的线上显形。

### 牙

* `cpp::parser::tests::d306_class_scope_definition_only_aggregate_does_not_eat_next_declaration`:
  正例钉「字段表长度 2、含 `e`、**不含** `entry`、无 Opaque、嵌套类仍在类体」; 反护栏钉
  `struct inner { int a; } first, second;` 的声明符列表不被收掉。修前第一段直接得到
  `["entry", "tail"]`。
* `tests/fixtures/cpp_abi_template/d115_nested_class_of_class_template_instance.cpp`
  (既有夹具, 修前红、修后逐值绿)。
* 全量: lib **2306 passed / 2 failed** (基线 2305/2, 新增 1 条; 两条旧失败原样),
  integration **979/1** (原样), cross-check 红名单从 4 枚缩到 1 枚。

### 仍开

* **#72 的原「实例化」假设部分作废**: 单态化的嵌套类改名 (D115) 一直是按实参给出自己的
  实例名并把旧短名并进替换表尾的, 这条没坏; 坏在类体压根没发出那条字段声明。台账里
  「实例的嵌套类停在 incomplete」这句话里, 本站修掉的那一半其实是「字段压根没被声明」;
  真正 incomplete 的那一半仍然成立 (见下面 #72 的复测)。
* **#80/D305** 的「体内新请求是否被受理」已由 `/tmp/d305/w3.cpp` 修后重跑回答: 请求**受理了**
  (`holder<Inner>` 被实例化, `Inner` 也带出了平名), 撞的是那个平名实体**从未被完成** ——
  诊断现在直接说: `invalid use of incomplete type '__dcc_template_box_int_Inner' (字段 'x'
  of __dcc_template_holder_…)`。这就是 #72 真正剩下的那一半: 名字登记了、定义没跟上
  (或构建顺序落在消费者之后)。本站解开的是同一批夹具里「类体压根没有那个字段」的另一半。
  D305 身后另有两环: 按实参重造局部类、`char data[sizeof (T)]` 的依赖型数组界 (#52) 与
  记录级 `alignas` 进布局 (#51)。

## D307: 成员体里发出的实例化请求, 必须落在包围类**之后**

### 怎么撞上的

D306 之后 #72 的现场只剩一枚最小复现 (`/tmp/d305/w3.cpp`, 即
`nested_class_type_template_argument` 那一族的骨架):

```cpp
template<typename T> struct holder { T x; };
template<typename T> struct box { struct Inner { int v; }; int f(); };
template<typename T> int box<T>::f() { holder<Inner> h; h.x.v = 5; return h.x.v; }
int use(box<int>& b) { return b.f(); }
```

`DCC_SEMA_TRACE` 说第一个用户类就是**消费者** `holder<…>`, 于是
`invalid use of incomplete type '__dcc_template_box_int_Inner'`。#72 的原判据写的是
「包围的类特化被实例化了却**没被发射**」。`DCC_TPL_DEBUG` 一打发射序就把这条判据否了 ——
两者都发了, 只是**倒着发**:

```
[tpl] dedup key=holder<__dcc_template_box_int_Inner> idx=1 current_out=Some(0) point.top=111
[tpl] emit#0 slot=1 … kind=class __dcc_template_holder___dcc_template_box_int_Inner   ← 消费者在前
[tpl] emit#1 slot=0 … kind=class __dcc_template_box_int                                ← 提供方在后
```

### 定性: 请求的**出处**决定边的方向, 而出处这个事实此前没有被携带

`holder<Inner>` 的实参是包围类的**嵌套类** ([temp.local]/1: 它是依赖实体, 代入之后才成为
`__dcc_template_box_int_Inner` 这个真实类型), 而 `holder` 的定义要求实参完整。包围类又是
谁发射的 —— `Inner` 由 `box<int>` 自己在**它被构建时**登记。所以这枚请求的实例必须落在
包围类之后。

方向不是猜出来的, 它来自 [temp.inst]/8 + D303: 类特化的实例化只建成员的**声明**, 成员
函数的**定义**要到被使用时才建, 而 dcc 正是把实例的成员体排在**全部顶层声明之后**
(D303 的 drain 遍) 才构建的。既然体的分析在最后一遍, 体里的使用点就没有「必须在前」这
个自由度。反过来, 同一枚类的**字段类型** (`mid<T> m`) 是布局使用点, `sizeof` 当场要算,
那条边必须照旧向前 —— 所以方向判据只能是「这条请求是不是从体里发出来的」, 不能是
「请求者是不是类」。

这个事实在旧结构里**没有被携带**:`(name, args, point)` 里的 `point` 只有 `top` + `ns`
两轴。两条收集路 (引用收集器与重写走查器) 各自在自己的体入口什么也不记, 出了体就无从
区分。给 `InstPoint` 补上这一位, 而不是在外面再造一个标志位, 是为了让**两条路共用同一
个真源**:

* [`src/cpp/native.rs`](../src/cpp/native.rs) `collect_template_refs_from_body` —— 收集端
  唯一的体入口, 在 `out.point` 上置位, 于是 `push_ref` 原样带出去, 每条引用自带出身;
* `TplResolver::body` —— 重写端唯一的体入口, 同一位;
* `TplResolver::class_request_from_body` = `point.from_body && current_is_class &&
  current_out.is_some()` —— 唯一读者。函数实例的体 (`current_is_class == false`) 与顶层
  请求 (`current_out == None`) 都留原位, 各自有自己的理由: 前者第 2 遍就地构建 (D246 的
  边), 后者没有包围者可锚。

处置: `push_out` 与 D246 的去重短路把这类边记进新的 `after` 而不是 `pending`, 出队项
落位时翻成**反向依赖边** (`deps[被请求者].push(包围者)`), 于是 `emit_order` 的后序自然把
包围类排前; 同时这一类请求**不记 cap** —— cap 说的是「消费者在它自己那一格就要能用」,
体里的消费者要到最后一遍才到场。

### 一件不能漏的事: `from_body` 按队列项归零

`item.point` 是从**第一次请求它的那个使用点**克隆来的, 所以一枚在别人体里被请求到的实例
类, 它的 `from_body` 天生是 `true`。若不在出队时清掉, 这枚实例自己的**字段类型**请求也会
被误判成「来自体」, 于是
`invalid use of incomplete type '__dcc_template_mid_int' (字段 'm' of __dcc_template_top_int)`
—— 这条不是假想, 是本站第一版实现实测出来的失败 (`/tmp/d307/d307c.cpp`), 也正是 D288
在同一个位置清 `in_class_ctx` 的同一个理由:`from_body` 描述的是**请求点**, 不是**请求者**。

### 反证与影响面

* 三条方向各自有夹具与单测 (见下), 其中两条是反护栏: 函数实例的体、类的布局使用点 ——
  这两条**必须**保持正向, 撤销它们就是把 D246/D247 那两站改回去。
* 生成器集合上本站**没有任何 TU 越线, 也没有任何回归**: 修前 (5edafd9 的二进制) 与修后
  各跑一遍普查, 34 只 TU 的 `first-errors.txt` **md5 逐字节相同**
  (`65c2a7c84c5f72f778b31e4a04dc66c2`), pass 名单同样逐字节不变 (`8/34`)。这条负结果不是
  坏事: 它把本站的影响面钉在「只有从类实例成员体里发出的请求」这一格里。

### census

pass 仍 **8/34** (修前修后逐字节相同, 见上)。榜首仍是块作用域局部类那一墙 (实测 **13** 只
TU, `a block-scope definition (class 'U') reached statement building … (使用点: embedded_size)`)
—— 顺带纠正 D306 那节写的「14 只」: 同一个二进制现在数出 13, 那一支数错了。
本站的移动不在 pass 数上, 而在**把 #80/D305 的前置条件打通**: `vec.h:1384`
`vec<T, A, vl_embed>::embedded_size` 的体里 `typedef vec<U, A, vl_embed> vec_embedded;` 正是
「从类实例成员体请求一枚实例, 且实参 (局部类 `U`) 只在那个体里存在」—— 修前那种请求会
被排到包围类之前, 于是重造局部类这条路即便接通也会立刻撞在落位上。

### 牙

* `cpp::native::tests::d307_instance_class_requested_from_a_member_body_lands_after_its_owner`
  断**终序** (`struct:__dcc_template_box_int` 在 `struct:__dcc_template_holder_…` 之前);
* `…d307_class_layout_use_point_still_lands_before_its_consumer` 断 `mid<int>` 在
  `top<int>` 之前 (钉住「按项归零」那一步);
* `…d307_function_instance_body_still_completes_through_classes_before_it` 断
  `payload<host>` 在 `__dcc_tplfn_drive…` 之前 (D246 那条边没被撤销);
* `tests/fixtures/cpp_abi_template/nested_class_argument_requested_from_member_body.cpp`
  (g++ 逐值 `nested_arg=5 layout=10 fn_body=42 twice=5/5`; `twice` 那一臂专钉 dedup 短路
  那支不记 cap);
* 全量: lib **2309 passed / 2 failed** (基线 2306/2, 新增 3 条, 两条旧失败原样),
  integration **979/1** (原样), cross-check 红名单仍是**1** 枚
  (`d199_member_access_use_point_via_alias_ref`, 原样)。

### 仍开

* #72 的判据要按本站改写: 不是「没发射」, 是「发射在消费者之后」。嵌套类的实体由包围类
  构建时登记, 所以这条落位一翻正, `Inner` 当场可见。
* **#80/D305** 剩下三环: 按实参重造依赖型块作用域类 (`struct alignas (T) U`)、它的
  `char data[sizeof (T)]` 依赖型数组界 (#52)、记录级 `alignas` 进布局 (#51)。前两环
  在 `substitute_decl`/实例体替换那一条路上, 第三环在布局层。
* `gentarget-def` 的首错 `invalid use of incomplete type
  '__dcc_template_hash_table_insn_hasher_n0_xcallocator_xcallocator'` 里实参重复了一次
  (`xcallocator, xcallocator`) —— 那是**实参身份**那族 (#60/#70 同族), 与本站无关, 另案。

## M1: `origin/main` 合并（366 上游提交 × 99 本线提交，37 只冲突文件手工融合）

本站不是一条功能，是**一次合并的取证**。全部数字取自本机（宿主 GCC/G++ 15.3.0、binutils 2.46、
target x86_64-unknown-linux-gnu），口径与 `make test-all` 一致。

### 丢护栏的两处，以及它为什么必然演成回归

* `src/semantics.rs` 的 `lvalue_address` Index 臂：本线的 `value_address(resolver, arr)` 被上游
  新加的「算子白名单 + `!matches!(base, PointerValue)`」守卫顶掉。`(gpp[0])[i]` 的内层交回
  `PointerValue{…}`（那就是 `gp` 的地址），守卫于是抑制外层那一跳 ⇒ 偏移落在「存放指针的槽」上。
  **同一次解析还把本线 9 条 `semantics::tests::d80_*` 单测整模块删掉了** —— 回归能演起来的前提
  就是这 9 条不在。现已全部恢复；`d80_member_arrow_first_field_needs_load` 按新契约改名为
  `d80_member_arrow_field_descriptor_is_already_a_value` 并翻断言（arrow/dot 两臂已在语义层把指针
  字段包成值形态，`Expr::Member` 由此成为 `needs_load_for_value` 唯一的算子例外），理由写在该测试注释里。
* `src/cpp/lower_ir.rs::lower_mem_lvalue_compound_assign`：E1 的内存读排在 E2 之前，违反
  [expr.ass]/1。本线看不出来是因为 HEAD 的 `src/ssa.rs:2989` 内联器会把单次使用的临时量搬到使用点；
  上游新的 `src/ssa/inline_temps.rs::inline_window_safe`（拒绝跨窗口内存写内联）把旧错暴露成
  `d91_compound_assign_lvalue_once` 的 `f_chained`（g++ 210 / dcc 205）。三个臂统一先 `lower_value(rhs)`。

### 两处「合并前就错，只是没人看见」

* `= default` 的析构从来没有一份定义：Dtor 臂把 `body.is_decl` 原样交给 `build_function`，那里只登记
  符号、不进 HIR 函数表，可 vtable 的 D1 槽与含需析构成员/基类的销毁调用照发。合并前 vtable 那一格是
  0（`*ABS*`），链接得过去；本合并把它填成真的 `<class>_dtor_complete`，旧墙当场可见
  （`type_trait_has_trivial_destructor` 链接期 undefined）。按 [dcl.fct.def.default]/1 兑现成空体，
  成员/基类销毁交给 `lower_ir.rs::lower_dtor_epilogue` 按 `dtor_order` 补；`member_body_exists` 防
  complete-class context 多遍登记时发两份（先漏 undefined、修完漏 `multiple definition of
  'Defaulted_dtor_complete'`，两头都实测过）。`dtor_written` 仍按**源码形态**判档，否则第二遍把
  `~C () = default;` 升成 UserProvided、`__has_trivial_destructor` 就答错。
* 动态栈对齐路径用 caller-saved `%r10` 跨 `call` 存对齐前的 rsp —— 纯上游缺陷，被 align-32 向量变参
  程序（`va_arg_align32_vector_memory`）直接 SIGSEGV 出来。改为落一帧槽再取回。

### 三处本地门禁的定性（都不在任何 CI workflow 里，只有本机 `make test-all` 覆盖）

* **disasm-cov**：`# UNKNOWN` 从 0 涨到 162，全部是 cpuid `0f a2`（144）+ xgetbv `0f 01 d0`（18），
  集中在 9 只 builtin_cpu / target_clones 夹具；x87/SSE/shift/string/REX 各族残留 0。 ⇒ 上游 ifunc
  解析器新发两形、`render_one.rs::decode_two_byte` 没跟上 = **合并引入**，按 objdump 拼写补臂后回到 0，
  **CEILING 保持 0**（抬上限就是把门禁洗掉）。Makefile 原注释「实测 0 / 分母 278270」在任一棵树上都复现
  不出来，已按本机实测改为 390229（-O0 190745 + -O2 199484）。
* **disasm-cov 的条数探测器**（`SKEW_ASSERT=0`，未进断言）仍报 374 个函数 `-S`/objdump 条数不一致，
  两类根因都在文本渲染层而不在产物字节：① `insn.rs` 的 `raw_bytes` 记录 `mnemonic:None` ⇒
  `opcode.rs` 打成 `/* raw */`，而 `elf/output.rs` 给每条 raw 单独一行 ⇒ 一条指令数成 ≥2 行
  （长双/复数/SSE 的 raw 发射一族）；② `insn.rs` 的 `seg_prefix` 把段前缀当独立 Insn，助记词字面是
  `%gs:` ⇒ `-S` 里出现孤立 `%gs:` 行，GAS 直接拒（"junk … `%`"），该族的 `-S` 往返与操作数次序核对
  全是盲的。18 条「少」的正好是 `__dcc_cpu_indicator_init`（9×2），差值 −9 就是 `# UNKNOWN` 被当注释行
  打印、两个计数器都跳过它 ⇒ 同一处缺陷的另一个读数。
* **golden-cross**：6 校验 3 失败，三条全在 `arm-linux-gnueabi`（mips 三条全对）。环境不是原因
  （arm 交叉 binutils 齐全；mips 工具链根本不在本机却全绿；dcc 自己写 ELF，PATH 去掉 `/usr/bin` 哈希不变）；
  产物漂移也不是（合并前参考二进制同样产出这三个「当前」哈希，抽 38 只 arm 夹具逐字节相同，哈希对
  `-O0/-O1`/`-mcpu`/`-mfloat-abi`/`-marm|-mthumb`/路径都不敏感）。真正的解释是 `tests/arm_mips_golden/`
  这 6 枚基线**本次合并才带进来**（无 git 历史、全 git=A），锁的是既不是本线也不是合并后这棵树的第三次
  构建状态；而合并前那版脚本走的是空跑（三只夹具路径根本不存在 ⇒ 3 次 "Skipping"、Total 6/Passed 0/Failed 6），
  这三条从未被真正断言过。**处置：不改基线、不抬判据** —— `verify` 模式的存在目的就是不许悄悄重写基线。

### 仍开（有主的工作包，不挂在这一次合并上）

* 纯 sema 路线缺「成员访问使用点上的隐式实例化引擎」：同族两条 —— lib 的
  `cpp::sema::tests::member_access_on_reference_param_drives_instantiation`（合并前即红，见上文
  22:56 块）与夹具 `d199_member_access_use_point_via_alias_ref`（g++ `via_ref=7` / dcc `2`，静默错值比
  硬错危险，对象带着错答案出厂）。
* `-S` 文本渲染层的两条（raw 占位行、孤立段前缀行）—— 补完才谈得上把条数探测器接进断言。
* arm golden 基线的重建：要么按上游那次的构建状态重钉，要么承认本线 arm 后端的现产物并显式重生成基线
  （两者都必须是一次**署名**的动作，不能由 `verify` 自己顺手改写）。
* 本机跑不了的三档：`kernel-full-build`（无 `/root/linux-7.1`）、`torture`（tarball 在
  `/root/gcc-15.3.0.tar.gz`）、`gcc-dg`（本机有 `/root/gcc-15.3.0/gcc/testsuite/gcc.dg`，`DG_DIR` 支持
  平铺布局）—— 目前只由各自 workflow 覆盖。

### M1 附：一次「合并有没有把本线的测试吃掉」的全量点名

判据不是文件级 diff（本线 9 条 `d80_*` 就是死在文件级看不出来的那种），而是**测试函数名的集合差**：

```
git grep -h -A3 '^\s*#\[test\]' HEAD       -- '*.rs' | grep -oE 'fn [A-Za-z0-9_]+' | sort -u   # 3413 个名字
git grep -h -A3 '^\s*#\[test\]'           -- '*.rs' | grep -oE 'fn [A-Za-z0-9_]+' | sort -u   # 4144 个名字
comm -23 两者                                                                            # 44 个名字消失
```

44 个消失名字分四类（逐名查过宿主文件的三方存在性：HEAD / MERGE_HEAD / 工作树）：

* **随宿主文件一起被上游删掉，且被测代码本身也退役了** —— `src/codegen/data/{test,byte_emitter,
  instruction_loader,encoding_selector,mod}.rs`、`src/codegen/asm_event.rs`、`src/codegen/shared/asm.rs`、
  `template-backend/registers/template.rs`、`scripts/codegen-gen/src/{parser,validator}.rs`（TOML 指令规格
  那套数据驱动机器整个被上游换成类型化 Insn/NoArgOp；对它 16 条 `test_*` 没有可迁的新入口）。
* **改名搬家，coverage 没丢** —— `mini_asm.rs` 的 6 条 `test_encode_asm_lines_*` / `test_parse_instruction`
  现在在 `src/codegen/shared/asm_source.rs`；`fap_marks_hot_and_noreturn` 在 `src/ssa/passes.rs`；
  `seg_qualifier_compiles_and_runs` → `seg_qualifier_parses_all_positions_and_emits_segment_prefixes`
  （c_lang.rs，且断言变强）；`va_arg_xfail_vla_agg_via_va_arg_still_diverges_from_gcc` 同文件改名仍在；
  regalloc 三条由 `src/ssa/regalloc.rs` 的 `parameter_is_not_bound` / `spill_homes_are_delivered_to_the_ast`
  / `nothing_bindable_yields_empty_plan` 等 8 条新名接管。
* **本线亲手恢复的那组** —— `src/semantics.rs` 的 9 条 `d80_*`（本次解析整模块删掉，已按新契约逐条
  落回并跑绿；`d80_member_arrow_first_field_needs_load` 因 arrow/dot 臂改在语义层包值而翻断言）。
* **真丢了，且本合并没补回来（= 下面这条工作包）** —— 9 条：
  `d88_fold_cond_prefix_keeps_prefix_order_and_condition_value`、
  `d88_fold_cond_prefix_without_prefix_is_the_condition_verbatim`、
  `d126_store_pointee_ty_keeps_aggregate_drops_array_and_void`、
  `rebuild_unary_inst_keeps_float_result_type`、`unary_neg_on_floats_keeps_operand_type`、
  `unary_logical_not_and_bitnot_on_floats_stay_int`、
  `underscore_named_user_local_keeps_store_at_definition_point`、
  `alias_classify_identity_and_disjoint`、`strict_vmlinux_regress_requires_debug_tools`。
  前八条的宿主是 `src/ssa.rs` / `src/ssa_passes.rs` / `src/codegen/disasm.rs`（本线的大文件，上游拆成
  `src/ssa/*.rs` 后整体删除），**被测功能在新模块里都还在**（`store_pointee_ty` 见
  `src/ssa/build.rs`、`src/ssa/expr_rebuild.rs`），丢的只是单元级读数；`strict_vmlinux_regress_requires_debug_tools`
  的宿主 `tests/integration/c_kernel.rs` 两边都在，但这条防「内核回归在无 tools 时假绿」的守卫确实没了。
  重挂这 9 条要按新模块 API 逐条重写，不在 M1 内做（否则合并提交会拖着一次 SSA 测试重建）。
