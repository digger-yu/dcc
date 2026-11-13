# GCC 源码编译（短期目标）

> 最终目标仍是 Linux 内核；短期用 GCC 树中的**纯 C**子集（`libiberty`、
> `fixincludes` 等）暴露 dcc 与现代 glibc/GNU C 的差距。
> 最后更新：2026-08-20。
> 调试环境：本地 Ubuntu (已安装, 磁盘充足), 不再依赖远端 SSH.

## 范围说明

| 项 | 说明 |
|----|------|
| 目标 | 用 `dcc -c` 编译 GCC 源码树中仍以 C 为主的组件 |
| 首选子集 | `libiberty/*.c`（主机工具库，纯 C） |
| 扩展子集 | `fixincludes/*.c`（fixinc 工具链，纯 C） |
| 主体门禁 | `scripts/cc1plus_bootstrap.sh`（M26.6）：以 dcc 为 CC/CXX 配置并构建 cc1/cc1plus，产出进度报告跟踪 bootstrap 收敛（xfail 门禁） |
| 非目标（现阶段） | 完整 GCC bootstrap；GCC 主体为 **C++**，dcc 无 C++ 前端 |
| `libdecnumber` | 源文件为 **include 单元**，须按 DECPMAX 宏组合，单文件 `-c` 跳过 |
| 调试环境 | 本地 Ubuntu, 磁盘充足, `~/gcc-src` 稀疏克隆在本地 |

## cc1/cc1plus bootstrap 门禁

```bash
# 需要完整 GCC 源码树 (gcc/ 子目录), 建议全量克隆 (约 1-2GB 稀疏):
git clone --depth 1 https://github.com/gcc-mirror/gcc.git ~/gcc-src
cd ~/dcc && cargo build --release

# 运行门禁 (无源码树时 SKIP 退出 0):
GCC_SRC=~/gcc-src bash scripts/cc1plus_bootstrap.sh
# 退出码: 0 = SKIP 或 cc1/cc1plus 全量构建 (收敛); 2 = xfail (记录差距)
# 报告: $GCC_SRC/../dcc-bootstrap-build/cc1plus_progress.txt
#   (对象数 / 错误数 / 首批失败文件, 用于度量 dcc 对 GCC 主体的收敛)

# 通过 cargo 集成测试驱动 (默认模式无源码树时打印 SKIP 并通过, 不算 ignored):
GCC_SRC=~/gcc-src cargo test --release \
  --test integration gcc_cc1plus_bootstrap_gate
```

> 门禁契约 (tests/integration.rs::gcc_src_tree_or_skip):
> `libdecnumber_combined_tu_compiles` 与 `gcc_cc1plus_bootstrap_gate` 两个用例**始终参与
> `cargo test`**（不再有 `#[ignore]`）。未设 `GCC_SRC` 或目录不存在时打印一行
> `SKIP: ...` 并通过。

## 本地探测

```bash
# 稀疏克隆（约数十 MB，勿拉全树）
git clone --depth 1 --filter=blob:none --sparse \
  https://github.com/gcc-mirror/gcc.git ~/gcc-src
cd ~/gcc-src && git sparse-checkout set libiberty include fixincludes libdecnumber

# 构建 dcc 并探测
cd ~/dcc && cargo build --release
# 通过 `cargo test --test integration` 验证 libiberty 等 GCC 子集
# (libiberty 单 TU 测试与 libiberty `dcc -r` 链接都在 integration 套件内)
```

`scripts/libiberty_combined.sh`（由本地 cargo test 驱动）会写入/刷新最小
`libiberty/config.h`，汇总 libiberty 单文件编译、**整库 `dcc -r` 链接**、
fixincludes 与 libdecnumber（include-only 模块 SKIP）。

## 2026-07-16 本地结果（当前）

| 组件 | OK | FAIL | SKIP | 说明 |
|------|-----|------|------|------|
| libiberty | **125** | **0** | 4 | 非 Linux 平台桩 |
| libiberty 链接 | ✅ | — | — | `dcc -r` 合并 ~1MB `.o` |
| fixincludes | **6** | **0** | 1 | `fixtests` 为测试 harness |
| libdecnumber | 0 | 0 | 11 | include 单元，非单 TU |

### 本轮已修（2026-07-16 晚）

| 问题 | 根因 | 修复 |
|------|------|------|
| `char const *p` 解析失败 | `const` 在 `*` 前未跳过 | `finish_type` / 声明符路径先跳过限定符再 `parse_ptr_suffix` |
| fixincludes `fixincl`/`fixopts` | 同上 + `char const **` | 同上 |
| libiberty 链接 multiple definition | header `extern` + TU 定义重复进 symtab | 符号收集跳过 extern+定义重复 |
| `ld -r --gc-sections` 失败 | bfd 要求 `-u` 根符号 | `lto::gc_sections_root` + `link.rs -u` |

## 与内核路径的关系

- 内核路径：`docs/kernel_build_guide.md`、`docs/missing_features.md`
- GCC 路径：用更"脏"的用户态头（glibc `_Generic` / `include_next`）补洞
- 二者互补；**全树 GCC 仍受阻于 C++ 前端收敛度**

## 2026-08-29 GCC 15.3.0 编译进度

> 目标：用 dcc 编译完整 GCC 15.3.0（源码在 /root/gcc-15.3.0）

| 组件 | 状态 | 说明 |
|------|------|------|
| libiberty | ✅ 完成 | 纯 C，125 文件全部编译 |
| fixincludes | ✅ 完成 | 纯 C，6 文件全部编译 |
| libcpp | ❌ **native 0/16** | 见下方「libcpp 完成度的真实口径」 |
| libcody | 待复验 | 同 libcpp：需按 native 口径重测 |
| GCC 主体 | 进行中 | 生成器程序编译中 |

### libcpp 完成度的真实口径

**此前记录的「libcpp 14/14 完成、libcpp.a 已创建」无效。** 那是 legacy 路径把降级出的 C
文本交给**宿主 `cc`** 编译的结果（`src/driver.rs` 的 `run_cpp_legacy_backend`，诊断码
`E0504 host-cc failed`），不是 dcc 自己的产物 —— 等于"用 gcc 编译 dcc 的产物"。该债务登记为
`docs/cpp_native_gcc_convergence_plan.md` §0.3 的 **D1**，由该方案 Step 2 消化。

当前口径必须由探测仪器复现，而不是人工统计：

```bash
# 先构建再探测 (probe 脚本不会自动重编, 用陈旧二进制会误导优先级)
JOBS=2 nice -n 10 cargo build --release -j2
JOBS=2 nice -n 10 bash scripts/gcc_tree_cpp_probe.sh --component=libcpp
# 一页可复跑的事实基线 (能力矩阵 + 各组件通过数 + 错误频次 top-N)
bash scripts/cpp_native_feature_gap_report.sh
```

判据是「与 g++ 真值逐行一致」，不是退出码 0。`libcpp` 的 16 个 TU 里有 2 个
（`makeucnid.cc` / `makeuname2c.cc`）是构建期表生成器，按 §1 的 L1 归类，
所以 L0 的真实目标是 14 个 TU。

### 解析器错误跟踪修复

C++ 解析器的 parse_top_level() 之前会静默跳过无法解析的构造，
总是返回 Ok 和部分结果。这导致 fallback 路径（strip_cpp_keywords）
从未被使用，即使解析器只解析了文件的一小部分。

现在 parse_top_level() 在 parse_decl() 失败时记录错误诊断信息。
驱动模块检查错误诊断信息并在有错误时使用 fallback 路径，确保
整个文件都被处理。这修复了 genmodes.cc 等复杂 C++ 文件的不完整
编译问题。

### libcody 编译详情

libcody 是 GCC 15 新增的 C++ 库，用于模块支持。dcc 的 C++ 前端
成功降级了所有 8 个源文件：

- buffer.cc, client.cc, fatal.cc, netclient.cc
- netserver.cc, resolver.cc, packet.cc, server.cc

关键修复：
1. configure 脚本 C++11 检测：改为接受 C++14/17/20
2. 模板类型名 `::` 展平：`std::string` → `std_string`
3. 构造函数参数类型推断：不再全部用 `int` 占位
4. 重复 typedef 移除：`__fsid_t` 由系统头文件提供

### GCC 主编译器当前状态

GCC 主编译器构建需要先生成器程序（genmodes, genemit 等），
这些程序在主机上运行以生成头文件和源代码。

**重大突破**：
- ✅ **genmodes 编译并链接成功** - 第一个完全用 dcc 编译的 GCC 生成器！
  - 804KB 可执行文件
  - 可以运行（但有运行时 segfault，需进一步调试）
- ✅ errors.cc 生成器文件编译成功
- ✅ inline 函数多重定义问题修复
  - 添加 convert_inline_to_static_inline 转换
  - 解决 C99 inline 语义与 C++ 的差异

已完成的基础设施：
- auto-host.h 类型宏冲突修复（ssize_t, pid_t 等）
- gcc/Makefile 编译器路径修正（CC/CXX 指向 dcc）
- strip_cpp_keywords 重大修复：
  - 控制流关键字（if/while/for/switch）不再被误识别为成员函数
  - if 条件变量声明正确转换为 C 风格
  - remove_all_default_args 不再破坏 if 条件中的初始化
  - 添加 std_swap 宏辅助函数
  - inline → static inline 转换

当前受阻：
- build-libcpp（构建机器用的 libcpp）编译问题
  - cpp_auto_suppress_diagnostics 构造/析构函数降级
- genmodes 运行时 segfault（需调试）
- 其他生成器程序（genemit, genrecog 等）待编译

### 构建命令

```bash
cd /root/gcc-15.3.0/build
make all-libcody    # ✅ 成功
make all-gcc        # 受阻于 libcpp
```

## 2026-10-15 native 实测基线（D174 站之后）

复现（一律限流；本机 8 核 7GB，保持 load < 4 以免 SSH 掉线）:

```bash
export PATH=/root/.cargo/bin:$PATH; cd /root/dcc
nice -n 10 cargo build --release -j2
JOBS=2 nice -n 10 bash scripts/gcc_tree_cpp_probe.sh --component=libcpp   --top=10
JOBS=2 nice -n 10 bash scripts/gcc_tree_cpp_probe.sh --component=generator --top=12
nice -n 10 bash scripts/gcc_c_probe.sh --component=libiberty --JOBS=1 --top=12
```

| 组件 | 通过 | 阻塞（按频次） |
|------|------|----------------|
| libcpp（C++，16 TU） | **15** | `lex.cc` = `invalid use of incomplete type 'context'`（1） |
| generator（C++，34 TU） | **7** | `unknown class type: hashval_t`（**20**）、`base class 'storage' not found`（4）、`attempt to use poisoned "malloc"`（1）、`OpaqueStmt(fscanf …)`（1）、`maybe_ne(poly_uint16, ushort)` 推导失败（1） |
| libiberty（C，129 TU） | **126** | 3 只是非 Linux 平台桩（`pex-djgpp`/`pex-msdos`/`pex-win32` 依赖 `process.h`/`windows.h`）；Linux 相关 TU 全过 |

下一批最高杠杆项：`hashval_t`（`libiberty/hashtab.h` 的 `typedef unsigned int hashval_t;`）一条挡 20 个生成器
——C++ 前端在类型位置把「typedef 到纯量类型」的名字当 class 查找而报 `unknown class type`，单点修好
即可让 generator 从 7/34 跳到约 27/34。

构建树事实：`/root/gcc-15.3.0/build` 的 2391 只 `.o` 全部是**宿主 gcc** 产物（`libcpp_native_archive.sh`
的 `.comment`/`.note.gnu.property` 判据），dcc 产物 0 只；`make_r10.log` 零 `error:`，即 r10 是一次成功的
宿主构建。该树的定位是**真值 oracle**（`--compiler=g++` 对照、`scripts/dcc_gcc_diff.sh` 单 TU 差分），
不是 dcc 的构建进度。

## 链门禁实测：今天**任何多 TU 程序都链不起来**（2026-10-15，债务 D175）

比「某个 TU 编不过」更底层的墙：dcc 的 native 后端不给符号定链接强度。两文件最小复现
（`/tmp/lnk/`，头文件被两个 TU 各包一次）：

```cpp
// sh.h
static inline int shared_helper(int x){ return x+1; }   // 内部链接 → 应是 STB_LOCAL（或不发外部符号）
inline        int vague_inline(int y){ return y*2; }    // 模糊链接 → 应是 STB_WEAK
// a.cpp: #include "sh.h" + int a_fn(int v){…}
// b.cpp: #include "sh.h" + int a_fn(int); + int main(){…}
```

`dcc -c` 两只 `.o` 后 `nm --defined-only -g a.o` 得到 `T a_fn / T shared_helper / T vague_inline`
——三只全是**强外部**符号，于是宿主链接器：

```
ld.bfd: b.o: in function `shared_helper': (.text+0x0): multiple definition of `shared_helper'
ld.bfd: b.o: in function `vague_inline':  (.text+0x50): multiple definition of `vague_inline'
```

规模量化（`scripts/libcpp_native_archive.sh` 的 13 只 dcc `libcpp` `.o`）：**66 个符号被多只 `.o`
各自强定义一次，累计 799 处定义**；`ld -r obj/*.o` 在 `__bswap_16`/`__uint16_identity` 上报同样错误。
`g++` 真值对照：`directives.o` 是 30 个 `T` + 17 个 `W`，且 `internal.h:912 ustrncmp`/`:915 uxstrdup`
这类 `static inline` **根本不作为外部符号出现**。

结论：**这道墙不除，`make` 产不出任何可执行文件**（生成器程序、cc1 全在其后），
优先级高于单个前端的特性缺口。修复面：ELF 层已支持 `STB_WEAK`
（`src/codegen/shared/elf.rs:97,327,920`），缺的是前端按 sema 链接模型下结论——
内部链接→`STB_LOCAL`、inline/模糊链接→`STB_WEAK`，决策点在 `src/cpp/native.rs` 的函数符号发射。
判据：上面两文件能链能跑 + `ld -r` 全部 libcpp 对象干净 + `libcpp_native_archive.sh` 出 PASS。

## GCC configure 的「C++14 编译器」门禁（2026-10-15 实测，真实构建路径的第一道墙）

`scripts/cc1plus_bootstrap.sh` 以 `CC=CXX=dcc` 配置 `/root/gcc-15.3.0`，**configure 直接失败**：

```
configure: error: *** A compiler with support for C++14 language features is required.
```

这不是脚本问题而是前端能力问题：GCC 的 Autoconf C++11/14 探针用 `dcc -std=gnu++14 -c conftest.cpp`
编译 416 行特性探针（源码可从 `build/../dcc-bootstrap-build/config.log` 的
`supports C++14 features with -std=gnu++14` 段落整块抠出，本次已存 `/tmp/conftest14.cpp`）。

按 `namespace test_*` 逐块隔离实测（每块单独成 TU，`/tmp/dcc_snap_*` 固定二进制快照，避免与
并行改动互相污染），18 块里 **8 过 / 10 挂**，按根因归并成 7 项缺口：

| # | 缺口（conftest 里的真实写法） | dcc 首错 | 挂掉的块 |
|---|-------------------------------|----------|----------|
| 1 | **变量位置的 `auto` 推导** `constexpr auto ivii = 0b1010;`、`static constexpr auto value = false;` | `unsupported type: Auto`（`src/cpp/sema.rs:3436` 的 catch-all；`MangleType::Auto` 只是 parser 叶子，函数返回推导有路径、**变量推导没有**） | `test_binary_literals`、`test_digit_separators`、`test_return_type_deduction` |
| 2 | **lambda 表达式** `b = [](...) {...};`、`auto lam = [x](){};`（init-capture）、把 lambda 对象当可调用对象间接调用 | `unsupported statement kind: OpaqueStmt(" b = [](")`、`indirect call target is not a function pointer` | `test_lambdas`、`test_polymorphic_lambdas`、`test_lambda_init_capture` |
| 3 | **语句位置的 `static_assert`** | `undeclared identifier: static_assert` | `test_type_deduction` |
| 4 | **变参模板的部分特化 / `sum<>::value`** | `unsupported opaque declaration: (sum<>::value ==` | `test_variadic_templates` |
| 5 | **模板函数的 out-of-line 实例化名泄漏** | `undeclared identifier: __dcc_tplfn_test_rvalue_r` | `test_rvalue_references` |
| 6 | **带非类型模板形参的模板声明** `template<typename Char, ...>` | `unsupported opaque declaration: < typename Char` | `test_constexpr` |
| 7 | **同名模板跨 namespace 冲突**（`cxx11::test_static_assert::check<T>` 与 `cxx11::test_double_right_angle_brackets::check<T>` 并存，后者 `check<void>` 触发） | `unknown class type: __dcc_template_check_void`（实例化登记表按**裸名**建键，跨命名空间互相顶掉） | 整份 conftest 合起来时的首错；最小复现 `/tmp/lx/nscoll.cpp` |

杠杆判断：①②⑦ 是**真特性缺口**而不是探针噪声——GCC 主体（`gcc/*.cc` 15.3 是 C++14）通篇用
`auto` 变量与 lambda，`check<T>` 式同名模板在 `gcc/` 与 libstdc++ 里成百上千，
所以这三项不修，`configure` 之后也走不到 `make all-gcc`。⑦ 与 `hashval_t`
（上一节 generator 20/27 的首错）同属「名字解析按裸名而非作用域」这一条根因家族。

复现命令（只读，不动任何树）：

```bash
GCC_SRC=/root/gcc-15.3.0 JOBS=2 TIMEOUT=2400 BUILD_DIR=/root/dcc-bootstrap-build \
  nice -n 10 bash scripts/cc1plus_bootstrap.sh          # 期望 exit 2 (xfail), 报告见 $BUILD_DIR/cc1plus_progress.txt
grep -A400 'supports C++14 features with -std=gnu++14' /root/dcc-bootstrap-build/config.log \
  | sed -n 's/^| //p' > /tmp/conftest14.cpp            # 抠出探针源码
```


### 2026-10-15 16:09 复测（pinned 二进制 `/root/snap1548/dcc`，独立 BUILD_DIR）

```bash
env GCC_SRC=/root/gcc-15.3.0 DCC=/root/snap1548/dcc JOBS=1 \
    BUILD_DIR=/root/gcc-15.3.0/bootstrap-1609 TIMEOUT=1500 \
    nice -n 19 bash scripts/cc1plus_bootstrap.sh
```

结论**收紧**了：configure 在 C++14 门禁之前的检查**全部通过**
（`checking whether we are using the GNU C/C++ compiler... yes`、`accepts -g... yes`、
`suffix of object files... o`、`option to accept ISO C89... none needed`），
唯一致命项就是 `config/ax_cxx_compile_stdcxx.m4` 的 C++14 探针（7 种 `-std=` 拼法全试完再红）。
也就是说 **D176 一旦闭合，`configure` 就能过**，真实构建路径随即进入 make 阶段——
而 make 阶段的第一道墙已经由探测仪器量化在案：**D179**（`base class 'storage' not found`，
generator 24/26 + gcc/cp 41/41 的共同首错）。两件事的优先级由此确定：先 D179（覆盖面最大），
紧接着 D176（把 configure 门打开）。

### D176 现在有可复跑仪器: `scripts/configure_cxx14_probe.sh`

以前只能说「18 块里 8 过」, 现在这块墙可以逐砖度量。脚本**直接从唯一真源
`config/ax_cxx_compile_stdcxx.m4` 现抽** `namespace test_*` 块 (方括号/花括号配平,
每块带上段首与段尾, 保证 `namespace cxx11 {` 与 `#if/#else/#endif` 闭合原样成立),
每块单独成 TU 编一遍。真值对照必须先跑且必须全绿, 否则说明抽取失真:

```bash
# 真值 (必须 18/18): 证明抽取忠实, 不是 dcc 的功劳也不是探测的锅
env JOBS=2 WORK_DIR=$PWD/.work_tmp/cxx14-oracle nice -n 19 \
    bash scripts/configure_cxx14_probe.sh --compiler=g++
# 实测 (2026-10-15 16:14, 二进制快照 /root/snap1548/dcc): PASS=8 FAIL=10
env JOBS=2 DCC_BIN=/root/snap1548/dcc WORK_DIR=$PWD/.work_tmp/cxx14-dcc \
    nice -n 19 bash scripts/configure_cxx14_probe.sh
```

10 个失败块归并成 **6 条独立根因**（这就是 configure 门的工单，逐条都可单点复现）：

| 根因 | 挂掉的块 | dcc 首错（原文） |
|------|----------|------------------|
| A `constexpr` 写在类型**之后** + `noexcept` 的模板函数声明 | `11__test_constexpr` | `unsupported opaque declaration:  < typename CharT >\n    unsigned long constexpr strlen_c_r(...) noexcept` |
| B `static_assert` 在某些上下文里掉回表达式路径 / 与模板实参表互相吞 | `11__test_type_deduction`、`11__test_variadic_templates` | `undeclared identifier: static_assert`；`unsupported opaque declaration:  (sum<>::value == 0, "");\n    static_assert` |
| C **lambda 表达式不进 native 后端** | `11__test_lambdas`、`14__test_lambda_init_capture`、`14__test_polymorphic_lambdas` | `unsupported statement kind: OpaqueStmt(" b = []() -> int {…}`、`undeclared identifier: a`(初始化捕获)、`indirect call target is not a function pointer: Void` |
| D 变量位置 `auto` 推导 | `14__test_binary_literals`、`14__test_digit_separators` | `unsupported type: Auto`（`src/cpp/sema.rs` catch-all） |
| E 函数返回类型反推（无 trailing `->`） | `14__test_return_type_deduction` | `deduced function return type (auto without trailing return type) is not supported`（D171 站已登记的残因） |
| F 模板**函数**实例的登记名跨作用域找不到 | `11__test_rvalue_references` | `undeclared identifier: __dcc_tplfn_cxx11_test_rvalue_references_answer_0_n1` — **已另行归约成真身 D184**：不是「跨作用域」，而是**函数按值返回类模板实例**这一位置走错注册表（`answer<1> f(int&)` 三个重载全是返回实例的函数；变量位/形参位都正常，见 `/tmp/f2.cpp`、`/tmp/f5.cpp` 的四形矩阵） |

C/D 覆盖面最大且 GCC 主体到处在用（15.3 的 `gcc/*.cc` 通篇 lambda 与 `auto`），
所以 configure 门的实际进度取决于 C、D；A、B 是纯解析缺口、体量最小；F 与
D179 同属「模板名字解析」家族，宜与 D179 同批处理。


## 第一个真正由 dcc 造出来的 GCC 构件：`build/genversion`（2026-10-15 验证）

此前记录的「genversion ✓ 链接并运行成功」是 via-host-cc（已作废）。现在它是 **dcc 自己的产物**，
并且**输出与宿主 gcc 造的同一程序逐字节一致**。

做法（用真实 GCC makefile 的编译/链接参数，对象落在独立目录，绝不动宿主 oracle 树）：

```bash
SRC=/root/gcc-15.3.0; D=/root/dcc/target/release/dcc
mkdir -p $SRC/build-dcc/gcc/build
cp -a $SRC/build/gcc/Makefile $SRC/build/gcc/*.h $SRC/build-dcc/gcc/
ln -sfn $SRC/build/libiberty $SRC/build-dcc/libiberty     # gcc/Makefile 的 srcdir 是绝对路径, 所以可移植

# 1) dcc 编 C++ 生成器 TU（-D 参数取自 gcc/Makefile 的 CFLAGS-build/genversion.o）
cd $SRC/build-dcc/gcc
nice -n 10 $D -c -DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H \
  -I$SRC/build/gcc/probe-gen-include -I$SRC/build-dcc/gcc -I$SRC/gcc -I$SRC/include -I$SRC/libcpp/include \
  -DGENERATOR_FILE -DBASEVER="\"15.3.0\"" -DDATESTAMP="\"\"" -DREVISION="\"\"" -DDEVPHASE="\"\"" \
  -DPKGVERSION="\"(GCC) \"" -DBUGURL="\"<https://gcc.gnu.org/bugs/>\"" \
  -o build/genversion.o $SRC/gcc/genversion.cc

# 2) 链上 dcc 自己的 C++ 运行时替身
gcc -std=gnu11 -O0 -c -o build/dccpp_runtime.o /root/dcc/src/cpp/stdlib/runtime/dccpp_runtime.c
gcc -no-pie -o build/genversion_dcc build/genversion.o build/dccpp_runtime.o -lstdc++

# 3) 与宿主 oracle 逐字节对拍
./build/genversion_dcc                > /tmp/version_dcc.h
$SRC/build/gcc/build/genversion       > /tmp/version_oracle.h
diff /tmp/version_oracle.h /tmp/version_dcc.h && echo IDENTICAL
```

结果（实测）：`diff` 空输出，26 行 `version.h` **逐字节一致**；
产物来源指纹 `readelf -p .comment build/genversion.o` = 0 字节、`.note.gnu.property` = 0 个
→ 按 `scripts/libcpp_native_archive.sh` 的判据确属 dcc 产物，不是宿主 cc。

**这一步暴露并修掉的真实缺口（D177）**：lower_ir 把「按值嵌入的类」的构造/析构发射成
`<type>_ctor_complete` / `<type>_ctor_base` / `<type>_dtor_base` 外部调用
（`src/cpp/lower_ir.rs:391,392,414,6462,9243` 的 `CtorVariant`/`DtorVariant` 命名），
而 `std::shared_ptr` 在替身头里按值存 `dccpp_shared_ptr` —— 运行时没有这组符号，
于是**任何把 `shared_ptr` 当成员的 C++ TU 都链不起来**
（`undefined reference to dccpp_shared_ptr_ctor_complete`）。已按 `dccpp_make_shared`/`_dec`
既有语义在 `src/cpp/stdlib/runtime/dccpp_runtime.c` 补齐三个变体
（给了现成 `refcnt` = 共享控制块并 +1；只给 `p` = 接手新对象分配计数 1；`p` 空 = 空指针态）。

### 第二只生成器程序 `gengenrtl`：已编出 .o，链接暴露两条新门槛（2026-10-15 16:16 实测）

`gcc/Makefile.in:3269` 显示 `build/gengenrtl.o : gengenrtl.cc` 是**单 TU**，于是按 genversion 的
同一配方编它（务必 `cd /root/dcc` 再跑：dcc 按**可执行文件与 CWD**两级查找替身 stdlib 头，
在 `build-dcc/gcc` 里直接跑会报 `include file not found: memory`）：

```bash
cd /root/dcc && S=/root/gcc-15.3.0 && nice -n 19 /root/snap1548/dcc -c \
  -DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H \
  -I$S/build/gcc/probe-gen-include -I$S/build-dcc/gcc -I$S/gcc -I$S/include \
  -I$S/libcpp/include -DGENERATOR_FILE \
  -o $S/build-dcc/gcc/build/gengenrtl.o $S/gcc/gengenrtl.cc
# → wrote gengenrtl.o (69616 B); readelf -p .comment = 0 字节、无 .note.gnu.property ⇒ dcc 产物
gcc -no-pie -o build/gengenrtl_dcc build/gengenrtl.o build/dccpp_runtime.o -lstdc++   # 失败, 见下
```

链接报两类**未定义符号**，各自是一条独立门槛（都不是宿主工具的锅）：

| 症状 | 根因 | 债务 |
|------|------|------|
| `undefined reference to fancy_abort` ×N | 生成器程序要链 `build/errors.o`（`fancy_abort` 的定义处），即**多只 dcc `.o` 相链** | **D175**（符号链接强度：`static`→local、`inline`→weak；正在实现） |
| `undefined reference to strchr_PKci` / `strchr_Pci` | glibc 在 C 头里给 ISO C++ 重载写的是 `extern "C++" char *strchr (char*, int) __THROW __asm ("strchr") …`，**靠声明上的 `__asm__` 别名落回 C 符号**；dcc 把 `__asm__(…)` 当噪声吞掉，于是按 C++ 规则改名 | **D181**（glibc 互操作总闸，覆盖面远超 `strchr`：`strcpy/strcat/strlen/memcpy` 同一写法） |

### 一条命令复跑全部链接判据: `scripts/dcc_link_gate.sh`（本站新增仪器）

多 TU 链接的验收面散在四段命令里容易记错，`scripts/dcc_link_gate.sh` 把它们钉成五段
**自包含**判据（自己在 `$WORK_DIR/src` 里生成夹具，不依赖 `/tmp` 的历史文件）：

| 段 | 判据 | 归属债务 |
|----|------|----------|
| G1 | 头里 `static inline` + `inline` 的两只 TU 相链，程序退出值与 g++ 真值一致 | D175 |
| G2 | 绑定审计：模糊链接函数必须是 `W` 不是 `T`；`static` 不得出现在外部符号里 | D175 |
| G3 | 调 glibc 的 C++ 重载声明（`__asm ("strchr")`）后未定义符号集合与 g++ 逐条一致 | D181 |
| G4 | 两只**真** GCC TU（`gengenrtl.o`+`errors.o`）相链零 multiple definition | D175 + D182 |
| G5 | dcc 造的 `genversion` 输出与宿主产物**逐字节一致**，且来源指纹干净 | 反作弊基线 |

2026-10-15 16:28 的「修复前」基线（`DCC_BIN=/root/snap1548/dcc`，即 15:24 快照）：

```
G1 FAIL 链接失败: multiple definition of `shared_helper`
G2 FAIL 仍是强/外部符号: T{shared_helper vague_inline} static 外部可见=1
G3 FAIL strchr_PKci strchr_Pci != g++ strchr
G4 FAIL 两只 TU 仍有 56 个 multiple definition (其中替身/glibc inline 族 35)
G5 PASS genversion 输出与宿主逐字节一致 (26 行), 来源指纹干净
结果: FAIL=4
```

G4 的「56 里 35 属于 `std_*`/`__bswap`/`__uint` 族」这一刀切分正是 D175 与 D182 的分工线：
35 个要先改**替身头**（写 `inline`），其余才归编译器发符号时定绑定。

```bash
cd /root/dcc && env DCC_BIN=$PWD/target/release/dcc \
    WORK_DIR=$PWD/.work_tmp/link-gate nice -n 19 bash scripts/dcc_link_gate.sh
# 退出码 0 = 多 TU 链接可用; 2 = 逐段打印哪条债务还没闭合
```

### libcpp 13 只真 TU 的重定义归因（2026-10-15 16:44，当前二进制）

`KEEP_OBJECTS=1 scripts/libcpp_native_archive.sh` 现在能产出 **13/14** 只 dcc `.o`
（只缺 `lex`＝D187），逐只验来源指纹通过（无 `GCC:` `.comment`、无 `.note.gnu.property`）。
把 13 只一起 `ld -r`：

```
cd /root/dcc/.work_tmp/libcpp-arc-1642 && ld -r -o /tmp/x.o obj/*.o
→ 733 条 multiple definition，去重后 66 个符号
```

按根因归类（脚本 `/tmp/dup66.txt` + 分类）：

| 归属 | 个数 | 代表符号 |
|------|------|----------|
| **D175** libcpp 宏生成的 `static inline` 访问器 | 32 | `LINEMAPS_LAST_MAP`、`IS_ORDINARY_LOC`、`MACRO_MAP_*` |
| **D175** `internal.h` 里的 `inline`（模糊链接）函数 | 21 | `_cpp_defined_macro_p`、`cpp_builtin_macro_p`、`compare`、`cpp_display_width` |
| **D175** libcpp `ustr*`/`ufputs` 的 `static inline` | 6 | `ustrncmp`、`uxstrdup`、`ufputs` |
| **D175** glibc `__extern_inline` | 6 | `__bswap_16/32/64`、`__uint16_identity` |
| **D182** 替身头缺 `inline` | 1 | （`std_*` 族在 libcpp 里几乎不出现）|

**结论（对分工很重要）**: libcpp 这一层的 66 个重定义里 **65 个归 D175**，D182 只占 1 个；
而 generator 层两只 TU 的 56 个里 `std_*` 族占 35 个。⇒ **`ld -r` 过 libcpp 只需要 D175**，
D182 是替身头密集区（`shared_ptr`/`memory` 参与的真 TU）的门槛。两条线互不阻塞。

### D175 在 generator 层的量化实测（2026-10-15 16:19，两只 dcc `.o` 就崩）

同一目录下把 `errors.cc` 也让 dcc 编（`errors.o` 31832 B，来源指纹同样干净），两只对象相链：

```bash
cd /root/dcc && S=/root/gcc-15.3.0 && nice -n 19 /root/snap1548/dcc -c \
  -DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H \
  -I$S/build/gcc/probe-gen-include -I$S/build-dcc/gcc -I$S/gcc -I$S/include \
  -I$S/libcpp/include -DGENERATOR_FILE -o $S/build-dcc/gcc/build/errors.o $S/gcc/errors.cc
cd $S/build-dcc/gcc && gcc -no-pie -o /tmp/gg_dcc \
  build/gengenrtl.o build/errors.o build/dccpp_runtime.o -lstdc++
```

结果：**仅两只 TU 就有 56 个符号 multiple definition**（`__bswap_16/32/64`、
`__uint16_identity` 等 glibc inline 头里的函数，以及 `std_*` 一系），
`nm --defined-only gengenrtl.o` 里 `T std_*` 强定义 **64 个**。
两点结论：① D175 不需要整个 libcpp 才暴露，**两只真 TU 就够**，所以它的验收面可以做得很小很快；
② 除链接强度外还有一层命名问题：`namespace std` 里的函数在 native 路径发射成**扁平名**
`std_abort`/`std_strlen`（而非 Itanium `_ZN3std5abortEv`），且按**强符号**发射。
扁平名在 dcc 自己的世界内是自洽的（shim 顶掉 libstdc++），但与任何真实 C++ 库符号相遇即失配；
本站先按 D175 修链接强度（local/weak），扁平名 vs mangled 名的取舍单独记账，不与本站混改。

D181 的最小复现与 g++ 对照（`nm` 逐条比）：`#include <string.h>` + `strchr(s,37)` →
dcc `U strchr_PKci` + `U strchr_Pci`，g++ `U strchr`。修法接的是 dcc **已有**的
`CxxSymbol::linkage_name` 真源（`lower_ir.rs:423/456/490` 已按「有 linkage_name 就用它发射」工作，
服务于 C1/C2 构造变体），缺的只是把声明别名从 parser 灌进 sema。

## GCC-15.3.0 构建状态

> 2026-08-31: 使用 dcc 作为唯一 C/C++ 编译器构建 gcc-15.3.0

| 组件 | 状态 | 说明 |
|------|------|------|
| libiberty | ✓ | 静态库构建成功 |
| genversion | ✓ | 链接并运行成功 |
| genchecksum | ✓ | 链接并运行成功 |
| genmodes | ✓ | 链接成功，基础功能正常 |
| gengtype | ✗ | dcc C 前端无法解析降级后的 C 代码（gcc 可正常编译） |

### 已修复问题

1. **fix_gengtype_global_vars 误匹配**: 错误地将 `p->next = typedefs;` 等赋值语句识别为全局变量定义并添加 `extern`。修复：增加 `=`/`->`/`.` 检查排除赋值和成员访问。

2. **staticize_std_functions 过度匹配**: 将 GCC 的 `_hwi` 函数（如 `abs_hwi`, `add_hwi`）错误地转为 `static inline`。修复：限制匹配模式仅为 `_ZN` 和 `std_` 前缀。

3. **AST lower 阈值**: 调整 parser 错误阈值，错误数过多时回退到 strip-keywords 路径以保留更多函数定义。

4. **重载构造函数命名冲突**: C++ 支持构造函数重载，但 C 不支持。多个构造函数被降级为相同的 `_ctor_ClassName`，导致 C 编译错误。修复：添加参数数量后缀 `_ctor_ClassName_N` 确保唯一命名。

### 已知限制

- gengtype 降级后的 C 代码仍有 46 个 gcc 编译错误，主要问题：
  - AST lower 生成的 if/else 块缺少闭合花括号
  - 控制流结构不完整（else 无匹配的 if，case 无匹配的 switch）
  - 系统函数重复声明类型冲突（sigaction, stat, getrlimit 等）
  - 这些是 C++ to C 降级的根本性问题，需要深度修改 AST lower 逻辑

## 2026-11-10：dcc-only 构建入口与三处 gcc 相关缺口修复

> 口径：**编译动作只调用 dcc**（不调用 gcc/g++/cc 编译任何源码），**链接只调用 ld**（链接器
> 不是编译器）。产物反作弊判据：`readelf -p .comment <.o>` 不得出现 `GCC:`。
> 一键入口：`bash scripts/build_gcc_with_dcc.sh`（`--version-only` 只跑版本阶段）。
> 输出目录默认 `/root/gcc-15.3.0/build-dcc-only/`，报告为 `report.txt` / `tu_results.tsv`。

### 本轮修好的三处 dcc 缺口

| # | 症状（挡住多少 TU） | 根因 | 修法 | 回归测试 |
|---|---------------------|------|------|----------|
| 1 | `redefinition of 'profile_probability'`（14/20） | dcc 为内核容错**预置** `likely(x)`/`unlikely(x)` 函数宏；`gcc/profile-count.h` 把同名成员函数写成 `static profile_probability unlikely ()`，宏把它吞成 `static profile_probability ()`，C++ 前端读成第二枚无参构造函数。更糟的是 `-U` 当时「接受但忽略」，连显式解除都做不到 | `src/preproc.rs` 新增 `DCC_UNDEF_SENTINEL` 与 defines 顺序应用；`src/cli.rs` 的 `-U NAME` / `-UNAME` / `-Wp,-U` 真正入列。未显式 `-U` 时行为逐字节不变，零回归 | `cli.rs::u_option_records_macro_removal_in_order`、`preproc.rs::undef_sentinel_removes_builtin_and_user_macros` |
| 2 | `bit-field 'm_val' width is not an integer constant expression`（14/20） | [class.static.data]/3 的类内 `static const/constexpr int n_bits = …` 作位域宽度时折不出；`profile_probability::n_bits=29` 与 `profile_count::n_bits=61` 同名不同值，登记裸名只会判歧义 | `src/cpp/parser.rs` 增加 `class_const_scope`，`parse_member_decl_with_class` 登记 `<Class>::<name>` 限定名常量，`fold_int_const_expr` 的 `Ident` 臂按**当前类作用域**回退。值只从唯一折叠真源取，折不出不登记 | `cpp/parser.rs::bitfield_width_resolves_class_static_const_by_class_scope`（29/61/enum 7 三例） |
| 3 | `redefinition of 'pair_void'`（2/20） | `<utility>` 替身头在 GCC 的 `<cstddef>`/`<memory>` 交叉包含路径里被二次展开；`#pragma once` 只按被解析路径去重，非模板类 `pair_void` 于是重复定义 | `src/cpp/stdlib/headers/utility` 补 `DCC_STDLIB_UTILITY_H` 宏守卫（头文件自身幂等性，不依赖 pragma once 的路径键） | 由 `opts.cc`/`opts-common.cc` 从该错前进到下一堵墙验证 |

三处修复都带最小复现：`-U` 用 `int unlikely () {…}`；位域用两个同名 `n_bits` 的类；
`pair_void` 用 `opts.cc` 预处理输出里 `class pair_void` 出现 2 次确认。

### 验证结果（当前二进制）

**阶段 A 全绿（dcc 编译 → ld 链接 → 运行）**

```
[OK] genversion.o 由 dcc 编译（.comment 无 GCC:）
[OK] genversion_dcc 运行成功 → build-dcc-only/version.h
#define GCC_major_version 15
#define version_string "15.3.0"
#define pkgversion_string "(GCC) "
[OK] dcc-only 版本信息: gcc (GCC) 15.3.0
```

`version.h` 是 `gcc --version` 首行版本信息的唯一真源；`version_probe` 只是读它并打印的
**检查器**，不是 gcc driver。所有 `.o` 由 dcc 编译，链接用 `ld --unresolved-symbols=ignore-all`
（dcc 编译 C++ 时会把替身 stdlib 的运行时声明发射成外部符号，未调用的那些由该选项留空）。

**阶段 B：xgcc driver 20 个 TU，dcc 编译成功 1 / 20**（`file-find.cc`）。因此**阶段 C
（链接 xgcc 并 `xgcc --version`）本轮未达成**，脚本退出码 2 并打印阻塞清单。
这是诚实的现状：不能把版本检查器的输出说成「用 dcc 编译出了 gcc」。

### 剩余阻塞清单（首错归并，全部来自公共头文件）

一个只 `#include "config.h"/"system.h"/"coretypes.h"/"profile-count.h"` 的最小 TU 就能
复现同一组 10 条 `DCC_PARSE_DEBUG=1` 语句级降级，说明这是**前端共性缺口**，不是 TU 特有问题：

1. `OpaqueStmt(" (m_quality < ADJUSTED …")` — 16/20 TU。级联终点是
   `profile_count::ok_for_merging` 的 `if (…)`；最小夹具单独写该函数能通过，故根因在
   前面 9 条解析错误把 parser 状态带偏（含 `Unexpected(">", got RParen)` 的尖括号消歧误判）。
2. `storage::operator = (x);` / `BaseCT::operator[] (i)` — `Kw(Operator)` 作限定名末段不被
   `expect_ident` 接受（2 处；`spellcheck.cc` 直接报 `expected identifier, got 'Kw(Operator)'`）。
3. `static_assert ((wi::int_traits<T>::precision), "…")` — 括号包裹限定名常量 `(Y::p)`
   落 `Unsupported("expression")`；裸 `Y::p` / `Y::p == 8` / `(Y::p == 8)` 均通过。
4. `extern void gt_ggc_mx (T &);` 等 5 处块作用域声明落 `Unsupported("expression")`。
5. `::make_unique<T>(args)`（`gcc/make-unique.h` 的 `enable_if` + 变参模板 + 完美转发）
   在 `gcc-urlifier.cc` / `opts-diagnostic.cc` 报「所有候选被 SFINAE 排除」。
6. configure 的 C++14 门禁 17/18：唯一失败块 `11__test_variadic_templates`
   （`sum<1,2>::value` 一类多实参递归 pack 展开；`sum<>`/`sum<1>`/`sum<23>` 均通过）。
   把夹具包进 `namespace` 就复现，全局作用域通过 ⇒ 名字展平/作用域回退问题。

下一步按杠杆排序：先修 2/3/4 三条公共头解析路径（一次影响十余个 TU），再处理 1 的
尖括号消歧，然后 5 的 SFINAE/traits，最后 6 的 configure 门。

### 回归与磁盘

- 新增 3 个回归测试全部通过（`cargo test --release --lib` 过滤名）。
- 全量 `cargo test --release --lib`：`3843 passed / 24 failed / 2 ignored`。24 个失败是
  **既有基线失败**，与本次改动无关：失败集中在 `ast_asm`/`ir`/`parser`(C 前端)/`ssa`/
  `codegen` 的「诊断与宿主 gcc 对齐」类测试，以及
  `cpp::builtin_symbols::d3_const_fold_knowledge_lives_only_in_the_table`（静态扫描
  `const_eval.rs` 里 `"__builtin_` 字面量期望 0、实得 20）。本次只改 `cli.rs`、
  `preproc.rs`、`cpp/parser.rs`、`cpp/stdlib/headers/utility`，未触碰上述文件；环境宿主
  是 Ubuntu gcc 15.2.0，与项目门禁所比对的宿主版本不同也会让这类「与宿主不齐」断言失败。
- 磁盘：构建前后 `/` 可用 21 GB；脚本内置 `check_disk()`，低于 4 GB 时自动调用
  `scripts/cleanup_disk.sh --cache-prune-minutes 90`（只清旧缓存，**不删 target/**，
  否则 dcc 要整包重编）。本轮未触发清理阈值。

---

## 2026-11-13 本轮：编译侧补两格、链接侧打通、一次尝试后的回滚

> 一键复跑：`cargo build --release -j8 && JOBS=4 bash scripts/build_gcc_with_dcc.sh`
> 报告：`/root/gcc-15.3.0/build-dcc-only/report.txt`、`tu_results.tsv`、`log/*.log`。
> 本章节记录**保留的改动**、**验证过又回滚的方案**和**尚未闭合的限制**。

### 一、保留的源码修复（2 处，对照实验证明零回归）

| # | 症状 | 根因 | 修法 |
|---|------|------|------|
| 1 | dcc 编不了自己的 `src/cpp/stdlib/runtime/dccpp_runtime.c`：`error[E1205/E1207] … 'char *' → 'void *'` | `types_compatible` 答的是 C11 6.2.7「兼容类型」（`void *` 只与 `void *` 兼容），却被拿去答 6.5.16.1「赋值兼容」；实参传递和 `return` 各漏一格 | `src/parser.rs` 新增 `d1024_void_ptr_assignable(param, actual)`：任一侧 pointee 为 `void`、非函数指针、且目标 cv 含源 cv 即放行。两处调用共用同一 helper，不另立第二份判据 |
| 2 | `spellcheck.cc` 报 `undeclared tpl static access: tree_code_type` | GCC `tree-core.h` 在 `__cpp_inline_variables < 201606L` 时把 `tree_code_type[]`（380 枚枚举常量）写成 `tree_code_type_tmpl<N>::tree_code_type` 静态成员。该书写形走 `CppExpr::TplStaticAccess`，而这条臂只放行**静态成员函数**；语义等价的 Member 臂（`static_member_via_class_qualifier`）本就无条件发 `Global(sym)` —— 同一构造两种写法口径不一致 | `src/cpp/sema.rs` 的 `ClassScopeMember::Static` 分支按「Method / const 对象 / 数组」放行。**D270 红线保持**：类外定义但无实体的 `static int counter` 既不 const 也不是数组，仍如实失败（`/tmp/d270` 同形复跑确认） |

修好 #1 后 `dcc -std=gnu11 -c src/cpp/stdlib/runtime/dccpp_runtime.c` 通过，产出
`dccpp_make_shared` / `std_shared_ptr_*` 等符号 —— 这是链成 xgcc 的必要一环，且**全程由 dcc 编译**
（文档 §2026-10-15 的 genversion 小节曾用宿主 `gcc` 编这个文件，在本任务「只用 dcc 编译」的
口径下不允许）。

> **回归对照实验**（同一份工作区，只临时反向编辑本轮 2 处改动）：
> 有本轮改动 `3839 passed / 28 failed`；撤掉本轮改动 `3837 passed / 30 failed`。
> 差额两枚正是 `parser::tests::d1024_argument_types_match_gcc_reading` 与
> `d1024_arguments_gcc_accepts_are_never_asked`。**本轮净修好 2 个测试、零新增失败**；
> 余下 28 个失败全部为上一站未提交改动带入的既有基线（集中在 C 前端诊断对齐、源码静态
> 计数门禁与模板实例计数），与本轮改动位置不重叠。

### 二、链接侧打通（`scripts/build_gcc_with_dcc.sh`）

- `-z muldefs`：dcc 尚未给常量符号定链接强度（D175），20 个 TU 里同一枚 `const` 全局
  量/枚举量各发一份强符号 ⇒ 几十处 `multiple definition`。取第一份是正确语义（值相同）。
- `--defsym=__dso_handle=0`：正常由 gcc 的 `crtbegin.o` 提供；脚本不带 crtbegin，而 C++
  全局对象的 `__cxa_atexit` 注册会引用它，不补这一格 `ld` 直接拒链。
- `build_cpp_runtime()`：用 **dcc** 编译 C++ 替身运行时并加入链接。
- `TU_TIMEOUT`（默认 900s）：`opts.cc` 单 TU 实测 **280s** 能编过，旧脚本的 240s 超时
  把一个成功的 TU 误判成 `rc=124`。每个 TU 的耗时现在写进 `results/*.tsv`。
- `PROBE_LINK=1`：即便阶段 B 未全绿，也用本轮成功的 .o 试链一次并把
  `xgcc-probe --version` 的退出码如实写进报告。**探测不计入成功口径**，避免把阶段 A 的
  版本检查器说成 gcc driver。
- `EXTRA_FLAGS`：注入单个额外 flag 验证「让 GCC 源码改走 dcc 已支持的语言特性分支」这类假设。

### 三、验证过又回滚：同名类跨命名空间消歧（重要，别重做）

`opts-diagnostic.cc` 报 `no matching function for call to 'context::context(...)'`。
定位到 `gcc::diagnostics_output_spec::context` 与 `pp_markup::context`
（`pretty-print-markup.h:29`，其构造恰是 3 参 `(pretty_printer &, bool &, pp_token_list *)`）
**撞裸名**：parser 把限定类型名剥成末段，符号表按裸名索引，`resolve_class_symbol` 选中了
先登记的那一枚，构造候选表整条串味。最小复现 `/tmp/repro_ns.cpp` 稳定复现。

尝试的修法：局部声明的限定类型名保留完整作用域链 + `convert_type` 在短名歧义时按
`walk_type_path` 精确定位 + `class_owner_of` 归一末段。**功能上确实连推两层**
（构造函数错 → `unsupported type: Auto` → 指针转换错），但 dcc 的 C++ 前端整体是
「名字展平 / 短名索引」架构，此改动破坏 8 个回归测试：`d612` 明确守护
「`q::H h;` 的 Class 末段口径不许漂」、`d669` 源码计数、以及
`d288` / `d603` / `d618` / `d619` 的模板实例请求语义、`d499` / `d423` / `ambiguous` 的
查找链。**已完整回滚**。根治需要重构名字解析体系（保留限定名并让所有消费方按作用域精确
解析），不是单点补丁；在动手前先把这 8 个门禁的契约逐条对齐。

顺带试过 `-D__cpp_inline_variables=201606L` 让 `spellcheck.cc` 走 C++17
`constexpr inline` 全局数组分支（dcc 对全局常量数组能正确发射 `D arr` + `.rodata`）：
全 20 TU **无一倒退**，但 `spellcheck` 只是从 `tree_code_type` 换到 `wi::to_wide` 的
`generic_wide_int` 跨实例引用绑定错，没有净收益，故**未启用**，仅保留注入能力。

### 四、最终验证（`cargo build --release -j8 && JOBS=4 bash scripts/build_gcc_with_dcc.sh`）

```
[OK] dcc-only 版本信息: gcc (GCC) 15.3.0
[汇总] dcc 编译成功 18 / 20，失败 2
[OK] C++ 替身运行时由 dcc 编译 → build-dcc-only/obj/dccpp_runtime.o
[OK] 探测性链接成功 (18 / 20 个 TU) → build-dcc-only/xgcc-probe
[探测] xgcc-probe --version 退出码=139 （0 才算可用）
```

- 阶段 A 全绿；`version.h` 由 dcc 编译的 `genversion_dcc` 生成，
  `#define version_string "15.3.0"` / `#define pkgversion_string "(GCC) "`。
- 18 个成功的 TU 里最慢的 `opts.cc` 253s、`gcc.cc` 221s、`options-urls.cc` 170s ——
  都在旧 240s 超时线附近，这正是 `TU_TIMEOUT=900` 的由来。
- 全部 `.o` 的 `.comment` 经 `readelf -p` 逐个检查无 `GCC:`（脚本 `verify_object`），
  即**编译动作全程只用 dcc**，链接只用 `ld`。
- 回归：`3839 passed / 28 failed / 2 ignored`；对照实验见 §一。

### 五、剩余限制（诚实口径）

- **阶段 C 未达成**：`xgcc --version` 还不能正确输出。探测链接能生成 ELF，但运行会崩/卡：
  - `ld -r` 合并后有 191 枚符号在最终可执行文件里无定义（dcc 模板实例名拼接产生坏名，
    如 `…_ctor_complete_mbbbEmem_alloc_origin`；另有 `progname` / `global_dc` 等本该由
    未编入的 GCC TU 提供的**数据**符号）。`--unresolved-symbols=ignore-all` 把它们留空，
    全局初始化里 `call 0x0` ⇒ SIGSEGV。
  - 用 dcc 编译的分类 stub（按 `.o` 重定位类型分「函数 `void f(void){}` / 数据
    `unsigned char f[1024]`」）能让全局初始化跑完并进入 `driver::main`，但
    `driver::set_progname` 之后仍卡住（rc=124）。stub 只是诊断手段，**未写进脚本**。
    因此脚本 `PROBE_LINK=1` 产出的 `xgcc-probe`（不含 stub）在全局初始化里就
    `call 0x0` ⇒ `SIGSEGV`（本轮实测退出码 139）；两者是同一直系债务的不同深度，
    不是两个独立问题。
  - D369：模板实例类的静态数据成员仍无存储实体；TPLSTATIC 放行后读操作会引用
    未定义符号（与既有 Member 臂同口径，不是本轮新增的静默错值类别）。
- **两个 TU 仍被阻塞**：`opts-diagnostic.cc`（同名类跨命名空间，见上）、
  `spellcheck.cc`（`wi::to_wide` 需要 `template<typename T> generic_wide_int(const T&)`
  这类成员模板转换构造的跨实例引用绑定）。两者都已不是最初的报错，而是更深一层的
  C++ 语义缺口。
- 阶段 A 的 `gcc (GCC) 15.3.0` 是 dcc 编译 `genversion.cc` 生成的 `version.h` 的**检查器输出**，
  不是 gcc driver；按本项目口径不能据此宣称「用 dcc 编译出了 gcc」。

### 六、磁盘

`79G` 总容量，构建期间 `/` 可用约 `13G`（84%）；`~/.dcc/cache` 6.3G、`target/` 14G。
脚本 `check_disk()` 低于 4 GB 自动调 `cleanup_disk.sh --cache-prune-minutes 90`（只清旧
缓存，不删 `target/`）。本轮清理了废弃的 `build-dcc-macro/`（14M）与 `/tmp` 下的探测
可执行文件；未触发自动清理阈值。

---

## 2026-11-13 晚间续：while-loop 修复 + opts-diagnostic char** 根因

### A. while-loop 死循环（已修复，已验证）
- 根因：`lower_ir.rs` 的 `lower_while/lower_dowhile/lower_for` 对条件里的 `&&`/`||`
  走 `lower_logical_and` 的「结果变量 + 汇聚块」形态。当循环头块按**第一个 `&&` 操作数**
  分支、两个后继都在循环体内时，重建层 (`rebuild_cycle` 的 `branched_from_header`) 无法把
  出口边 (`end_bb`) 识别成循环出口，于是退化成 `while(1){ if(a) … }` 且短路假路漏掉 `break`，
  把**循环后继语句**内联进短路假路并以 `continue` 收尾 → 死循环。实测 `gcc.cc:set_progname`
  的 `while (p != s && p[-1] != '/' && p[-1] != '\\')` 即死循环（rc=124）。
- 修复：新增 `lower_cond_br`（内联短路），把循环条件里的 `&&`/`||` 直接降级成
  「真值跳循环体 / 短路跳出口」的形态（与 C 前端一致、重建层能正确识别出口边），
  用于 `lower_while/lower_dowhile/lower_for` 的条件降级；对普通（非 `&&`/`||`）条件行为等价。
- 验证：`r_loop5.cpp` 用 g++ 交叉验证，5 组用例逐一语义匹配（`p` 停在匹配字符处）。

### B. opts-diagnostic.cc char** 错误（根因已定位，未修）
- 错误：`invalid conversion from 'unsigned long *' to 'char * *' in call argument`
  （使用点 `~hash_table<int_hash<unsigned long,N0,N1>,N0,xcallocator>`）。
- 源码点：`gcc/hash-table.h:739` `Allocator <value_type> ::data_free (m_entries);`
  （`xcallocator` 本身是 `template <typename Type> struct`，`data_free(Type*)` 是成员模板）。
- 根因（DCC_TPL_DEBUG + 临时 `tpl-reuse` 探针锁定）：dcc 把
  `xcallocator <value_type>` 解析成类 `__dcc_template_xcallocator___dcc_template_int_hash_ulong_n0_n1_value_type`
  —— 即**把 `int_hash<unsigned long,N0,N1>::value_type` 当成一个未解开的成员类型引用
  （`TplMember`）**，没有折成 `unsigned long`。于是 `xcallocator<value_type>` 被实例化成一枚
  `value_type` 被当成的（在此上下文误落为 `char*`）类型 → `data_free<char*>`（形参 `char**`），
  自然拒绝 `m_entries`（`unsigned long*`）。
  - 对比：最小复现 `hash_table<...>::value_type` 经一层 typedef 折得动就编得过；
    真实 TU 里 `value_type` 是 `int_hash<...>::value_type` 的**依赖成员 typedef**，dcc 在
    把它当模板实参喂给 `xcallocator<...>` 时没走 `fold_arg`/`resolve_type_chain` 解开。
- 失败点链路：`fold_arg` (template.rs:6913 `TplMember` 支) → `resolve_type_chain`
  (template.rs:4814) → `instance_class_of(name,args)?`（line 4835）或其后
  `resolve_links`/`find_class_alias` 找不到 `value_type`。即
  `int_hash<unsigned long,N0,N1>` 实例在此处的 `value_type` typedef 没被解开（很可能因为
  N0/N1 是外层模板的非类型形参、`int_hash<unsigned long,n0,n1>` 实例在该点尚未物化 /
  typedef 未登记）。
- 最小复现：把 `value_type` 经一层 `typedef typename Desc::value_type value_type;` 折开即过；
  直接 `xcallocator<int_hash<...>::value_type>` 且 `int_hash` 带非类型形参的语境才能触发，
  尚未做出可独立复现的小样例。
- 修复方向（高风险，需谨慎）：让 `fold_arg`/`instance_class_of` 在模板实参位置也能解开
  `int_hash<...>::value_type` 这类依赖成员 typedef（按模板定义 `typedef T value_type` 把 T
  代入成 `unsigned long`）；可能波及那 8 个 name-flattening 回归测试
  （d612/d669/d288/d603/d618/d619/d499/d423/ambiguous），需先跑回归再定。
