# Test Coverage Index

> DCC 的「特性 → 夹具 → 测试函数」索引。
> 分层与命令清单：[`tests/README.md`](../../tests/README.md) 第 1.1 节；fixture 规则：
> [`tests/fixtures/README.md`](../../tests/fixtures/README.md)。
> 本文自身承载 Tier 分布、主题划分口径与 C++ ABI 主题映射。
> 全量索引表由 `scripts/fixtures/coverage_index.sh` 生成，本文标记区之外为人工校订内容。

## 本文的结构

1. **人工校订区**（本节到下方标记之前）：索引的维护契约、主题划分口径、
   C++ ABI 五主题的逐条映射、判据与 Tier 的定义、实测缺口清单。
2. **自动生成区**（下方成对的 `GENERATED` HTML 注释标记之间）：
   全部 `#[test]` 的逐条索引（主题文件 / 测试函数 / fixture / 判据 / Tier）
   以及统计小结。这一区由脚本从代码与夹具磁盘真值推导，**手工编辑会被覆盖**。

维护动作只有一个：改完 `tests/**` 之后重跑

```bash
bash scripts/fixtures/coverage_index.sh          # 重写生成区，并跑完全部交叉校验
git diff --stat docs/reference/test_coverage.md       # 只有生成区出现在 diff 里
```

脚本幂等：连跑两次后 `git diff --stat docs/reference/test_coverage.md` 为空。

> **生成器当前红灯（2026-12-02）**：`STRUCT-HELPER` —— `tests/integration/opt_inline_matrix.rs`
> 定义了 `m37_nm` / `m37_disasm` / `m37_defined` / `m37_calls` / `m37_check` / `m37_admission` /
> `m37_runs_like` 七个非测试 `fn`，违反「主题子文件只放 `#[test] fn`」的契约，脚本因此
> `exit 1` 且不重写文档。修复方向：把这些助手移进 `tests/harness/`，再重跑生成器；
> 在此之前生成区是**旧快照**，已手工删除一条指向不存在测试的 `m16_c_input_hard_errors_*` 行。

## 索引的维护契约

覆盖索引不是一张"画完就不再核对"的表。生成器在写文档之前做交叉校验，
任何一条不成立就 `exit 1` 并且**不留下半成品文档**；前置条件失败打印
`FATAL:` 并以 1 退出（不打印成功文案）。校验项与标签：

| 标签 | 断言 | 破了会怎样 |
|------|------|------------|
| `STRUCT-INCLUDE` | `grep -c 'include!("' tests/integration/main.rs` == `ls tests/integration/*.rs \| wc -l` | 新主题子文件没挂进壳 → 它的用例根本不参与编译，索引却可能照抄旧行数 |
| `STRUCT-USE` | 主题子文件内不出现 `^use ` / `^mod `；壳内 `#[test]` 数为 0 | 子文件各写一遍导入 → glob 重名歧义（第 5.2 节 规则 2） |
| `STRUCT-HELPER` | 主题子文件的 `^fn` 数 == `#[test]` 数 | 助手函数滞留在主题文件里（第 6.2 节 要求进 harness） |
| `STRUCT-DANGLE` | 每个 `#[test]` 之后紧跟的是 `^fn` | 属性还在、函数没了 → 用例被静默吃掉 |
| `COUNT-PER-FILE` / `COUNT-TOTAL` | 逐文件与合计的索引行数 == 磁盘 `grep -c '#\[test\]'` | 索引与代码漂移；漏搬一个测试立刻可见 |
| `FIXTURE-MISSING` | 静态可解析的 `include_str!` / `.join` / 字面量引用在 `tests/fixtures/` 下真的存在 | 夹具改名或删目录后索引继续声称覆盖 |
| `JAC-UNMAPPED` | harness 的每个 `pub(crate) fn`、顶层 target 的每个本地助手都在脚本头部的判据表里登记 | 新助手没人定义它算哪类验收，就会被默认算成"已覆盖" |
| `JAC-UNINFERABLE` | 每个测试函数体至少能推出一个判据（有已登记助手，或有 `Command::new` / `assert*` / `.expect(` 痕迹） | 空壳测试（`#[test] fn x() {}`）永远绿，是典型的假绿 |
| `ABI-CITE-STALE` / `ABI-GROUP-DRIFT` | 本文「C++ ABI 五主题」小节引用的行号与 `tests/fixtures/cpp_abi_*` 目录集合，与 `tests/targets/cpp_abi_gcc_cross_check.rs` 的代码真值逐条一致 | 手工小节的行号/组名过时 |
| `WRITE-MISMATCH` | 待落盘文档的生成区行数 == 本次抽取行数，且标记之外的人工校订内容逐字节不变 | 生成器越界改写人工内容 |

新增一个测试函数不需要改本文任何表格：它会在下一次生成时自动出现在生成区。
需要动手的是**新增夹具或新增 harness 助手**——前者必须被某个测试引用（否则
`scripts/fixtures/check.sh` 报 `UNREFERENCED:`），后者必须在
`scripts/fixtures/coverage_index.sh` 的判据表里登记一行（否则报 `JAC-UNMAPPED`）。

## 主题划分口径

`tests/integration/main.rs` 是唯一承载 1376 个语言/后端用例的 cargo target，它本身
只有壳声明（`use` + `#[path] mod harness;` + 24 行 `include!`），用例按主题
位于 `tests/integration/*.rs`。主题文件**不是**独立 target，它们是文本级粘贴，
所以同一个 crate 里共享 `harness::*`。文件顺序与职责以壳里的 `include!` 列表为准：

| 主题文件 | 覆盖面 |
|----------|--------|
| `c_lang.rs` | 通用 C 语义：声明/类型/结构体/联合体/枚举/数组/函数指针/限定符/静态局部 |
| `c_asm.rs` | 内联汇编：约束与 clobber、`asm goto` 及输出回写、`-S` 反汇编、寄存器分配、段与内核模式 |
| `c_kernel.rs` | 内核路径：per-cpu、`alt_*`、objtool 语料、`vmlinux`/kcov/kasan/kcsan 相关件、GCC 源树门控 |
| `c_attr_builtin.rs` | `__attribute__` 与 `__builtin_*`、`_Atomic`/原子内建 |
| `c_pp_c23.rs` | 预处理器与 C23/C11/C89 方言：`#pragma`、`_Static_assert`、`typeof`、trigraph、`-dM` |
| `c_pp_cache.rs` | 预处理 include 缓存：跨 TU 复用边界与身份宏读数（`IDREAD`）校正，缓存键里摘掉 `KBUILD_*` |
| `c_abi_vararg.rs` | `va_list` / `va_arg` / `va_copy`、SSEUP 槽位、可变参数 ABI |
| `c_link_debug.rs` | 链接与调试信息：DWARF、`.eh_frame`、重定位、符号表、ifunc、comdat、vdso、TLS |
| `c_cross.rs` | 交叉编译：aarch64 / arm / riscv / mips / 非 x86 目标、qemu 运行时、Windows/Darwin 三元组 |
| `c_sanitizer.rs` | sanitizer / 覆盖率 / PGO / offload / PCH / 增量编译 |
| `cpp_lang.rs` | C++ 语言面：模板、概念、`auto`、lambda、命名空间、modules、`--cxx-native` 语言侧决策 |
| `cpp_stdlib.rs` | C++ 标准库互操作面（`<print>`、`<format>` 一类由宿主库承接的用例） |
| `cpp_runtime.rs` | C++ 运行期与后端衔接：ctor/dtor、vtable、EH 落地、HIR 与 legacy lowering 对应关系、CLI 契约 |
| `opt.rs` | 优化 pass：LTO、SSA、常量折叠、内联、DCE、去虚调用、向量化 |
| `opt_licm.rs` | LICM 执行级门禁：`-O2`/`-O3` 真跑优化管线，以 gcc 的 stdout + 退出码为参照 |
| `opt_ssa_gate.rs` | SSA 管线准入与重建顺序：switch 降级后的 `break` 改绑一类静默误编译 |
| `p16_rotation.rs` | P16 真轮转寄存器：接受读数、产物排布与 gcc 反向对照 |
| `codegen_cold_layout.rs` | 冷格外置（`DCC_COLD_OUTLINE`）：执行级与结构级判据，`break`/`continue` 改绑一类 |
| `codegen_param_home.rs` | 形参当家（`DCC_HOME_PARAMS`）：入站号相撞与形参热值落家的执行级判据 |
| `codegen_frame_facts.rs` | 帧槽事实 / 屏障重划 / 非局部控制流护栏的「能变红」判据（方案 第 5 节） |
| `xfail.rs` | 预期失败目录（`fixtures/c_xfail/`）与 objtool xfail 语料 |
| `glue_misc.rs` | 兜底主题，硬上限 60 test / 1200 行；落点含糊的用例在这里，改名或补夹具后应重投到其余 23 个文件 |
| `parallel_rodata.rs` | 并行发射下的 `.rodata` 内部化：与串行发射产出逐字节相同的 `.o` |
| `dwarf_gdb.rs` | `-g` 产物的调试器实读：`DW_OP_regN` 与 `DW_OP_fbreg` 两条路线的反向对照 |

顶层 target 另有 8 个（`tests/targets/*.rs` + `tests/integration/main.rs`）：`tests/integration/main.rs`（壳，0 个测试）、
`tests/targets/errors.rs`（诊断快照，夹具在 `fixtures/errors/`，含 `eNNNN.c` 与 `*.stderr.snap`）、
`tests/targets/disasm_snapshot.rs`（x86_64 反汇编文本快照，独立 oracle，只依赖 dcc 二进制与主机 objdump）、
`tests/targets/g10_snapshot_baseline.rs`（`.text` 逐字节 sha256 基线，夹具在 `fixtures/g10_*.sha256`）、
`tests/targets/profile.rs`（PGO / AutoFDO / LBR / MemProf / offload 的 CLI 与模块行为）、
`tests/targets/perf_regression.rs`（复杂度与挂起护栏）、`tests/targets/reproducibility.rs`（逐字节可重现）、
`tests/targets/cpp_abi_gcc_cross_check.rs`（目录发现型 GCC 差分，见下一节，需要独立 CLI 过滤所以保持独立 target）。
生成区把它们和主题文件放在同一张表里，第一列写全路径以便区分。

`tests/harness/mod.rs` 与其子模块 `harness/{elf,cpp_frontend,driver_cli,probe}.rs`
是判据的唯一真值来源：生成器从这些文件里读出助手名单，再按脚本头部的
映射表把每个测试函数体里出现的助手折算成判据。

## C++ ABI 五主题（GCC 差分夹具族）

这一族不由 `tests/integration/*.rs` 承载，而是独立 target
`tests/targets/cpp_abi_gcc_cross_check.rs`：夹具自己把观察值 `printf` 出来，
g++ 原生构建运行得到的**退出码 + stdout** 与 dcc 产物（`dcc -c` → 宿主 `g++` 链接）
逐行相等才算通过；只看退出码会放过"算错了但没触发断言"的情况。
主机没有 g++ 时整组打印跳过说明后 `return`（不误报失败）。

> 小节标题沿用历史的「五主题」叫法，实际主题族已增到 7 个目录（下表逐项列出）；
> 「判据」列只点出该族代表性形态，逐条清单以 `tests/fixtures/` 磁盘为准。
下表全部行号为 `tests/targets/cpp_abi_gcc_cross_check.rs` 的实测位置（生成器会用
`ABI-CITE-STALE` 校验这些引用是否仍然指到对应的 `fn` 定义行与 `check_group()` 调用行）：

| 主题 | fixture 目录 | 驱动函数（定义行）→ `check_group()` 调用点 | 夹具数 | 判据 |
|------|--------------|--------------------------------------------|--------|------|
| template | `tests/fixtures/cpp_abi_template/` | `cpp_abi_template_group` (`:273`) → `check_group("cpp_abi_template")` (`:274`) | 61 | cross-check：类型特征折成编译期常量、依赖名在非类型实参里的折叠，`traits 永远为 0` 会以 stdout 差异暴露 |
| exception handling | `tests/fixtures/cpp_abi_eh/` | `cpp_abi_eh_group` (`:264`) → `check_group("cpp_abi_eh")` (`:265`) | 7 | cross-check：zero-cost EH 的 invoke/landing-pad/LSDA 闭环；LSDA 字段错位或缺 call-site 区间表现为 `std::terminate`（退出码 134）或析构/捕获顺序错乱 |
| rtti | `tests/fixtures/cpp_abi_rtti/` | `cpp_abi_rtti_group` (`:254`) → `check_group("cpp_abi_rtti")` (`:255`) | 2 | cross-check：`typeid` 名字与 `dynamic_cast` 的端到端派发 |
| virtual | `tests/fixtures/cpp_abi_virtual/` | `cpp_abi_virtual_group` (`:236`) → `check_group("cpp_abi_virtual")` (`:237`) | 6 | cross-check：多继承 secondary vtable 槽指向 this-adjust thunk、虚基子对象有自己的 vptr、类对象尺寸逐字节一致 |
| overload | `tests/fixtures/cpp_abi_overload/` | `cpp_abi_overload_group` (`:248`) → `check_group("cpp_abi_overload")` (`:249`) | 11 | cross-check：链接名与候选选定（参数类型、const 限定、构造重载、成员函数重载） |
| lifecycle | `tests/fixtures/cpp_abi_lifecycle/` | `cpp_abi_lifecycle_group` (`:242`) → `check_group("cpp_abi_lifecycle")` (`:243`) | 71 | cross-check：构造/析构次序、委托构造、copy/move 构造、隐式成员初始化次序与实参个数 |
| c-style decls | `tests/fixtures/cpp_abi_c_style_decls/` | `cpp_abi_c_style_decls_group` (`:284`) → `check_group("cpp_abi_c_style_decls")` (`:285`) | 143 | cross-check：C/glibc 头里那批「C 风格声明」形态必须被 C++ 前端接住并落到同一 ABI 形状——`extern "C"` 单声明形态、匿名 struct/union 的 typedef、`typedef enum {…}` 的枚举量、多词基本类型说明符（`signed short int` 等）、`_Float32/_Float32x` 与 80 位 `long double`、只以指针出现的不完整 tag、带属性说明符的 `namespace`、三元对赋值/逗号的优先级、`<` 在比较与 template-id 之间的消歧 |

夹具总数 39，逐条由 `check_group()` → `check_one()`（`:134`）驱动；
`gxx_truth()`（`:75`）取 g++ 真值，`dcc_result()`（`:99`）取 dcc 产物结果。
继承（单/多/虚基）不是独立目录，它落在 `cpp_abi_virtual/` 的
`multi_inheritance_secondary_thunk.cpp`、`virtual_base_override_dispatch.cpp`、
`virtual_base_shared_subobject.cpp` 与 `cpp_abi_lifecycle/` 的构造链夹具里。

两个元测试：

* `cpp_abi_groups_are_all_covered`（`:290`）——把 `all_groups()`（`:63`，
  按前缀 `cpp_abi_` 枚举 `tests/fixtures/` 下的目录）得到的目录名与函数体内
  **硬编码的 `COVERED` 常量**（`:230`-`:237`）比对，出现未登记的组就 assert 失败。
* `cpp_abi_fixtures_are_standard_cxx`（`:251`）——遍历所有组的所有夹具，
  要求 g++ 本身接受（否则它只是 dcc 方言，交叉验证失去意义）。

### 新增一个 ABI 主题组的真实路径

**只往 `tests/fixtures/cpp_abi_<主题>/` 放 `.cpp` 是不够的**：目录会被
`all_groups()` 自动发现，但 `cpp_abi_groups_are_all_covered` 比对的 `COVERED`
是硬编码常量，发现未登记的新组会直接把该元测试跑红。真实路径是三步：

1. 建目录 `tests/fixtures/cpp_abi_<主题>/` 并放入至少一条自报观察值的 `.cpp` 夹具
   （`check_group()` 对空目录断言失败，见 `:171`）。
2. 在 `tests/targets/cpp_abi_gcc_cross_check.rs` 里写 `#[test] fn cpp_abi_<主题>_group()`
   并让它调用 `check_group("cpp_abi_<主题>")`，同时把同一个组名加进
   `cpp_abi_groups_are_all_covered` 的 `COVERED` 常量。两步缺一不可：
   少了 ① 组不会被交叉验证，少了 ② 元测试红。
3. 重跑 `bash scripts/fixtures/coverage_index.sh`。生成器会把本文表格引用的行号与
   目录集合和代码真值对账（`ABI-CITE-STALE` / `ABI-GROUP-DRIFT`），
   所以这一小节必须同步改，不能停留在文档里。

`scripts/fixtures/check.sh` 对 `cpp_abi_*` 目录族按"整目录被 `check_group()` 引用"
处理（该族内新增 `.cpp` 不会被判 `UNREFERENCED`），但目录内的 `.c` 仍会被判
`DIR-MISMATCH`——这一族只放 C++。

## 判据与 Tier 口径

生成区第一列之后的四个信息列含义如下。判据来自函数体实际调用的 harness 助手，
一个函数体命中多类时按 `report-only > cross-check > sanitize > run > compile`
取最强的一条；推不出任何判据（既没有已登记助手也没有任何执行/断言痕迹）不是
"默认 compile"，而是让生成器报错。

| 判据 | 含义 |
|------|------|
| `compile` | 只断言编译产物：`.o` 字节/段/符号、`-S` 汇编文本、stderr 诊断、IR 结构 |
| `run` | 产物真的执行（主机或 qemu），断言退出码或输出 |
| `cross-check` | 与外部真值或另一条路径对照：g++/gcc、宿主链接器，或 HIR vs legacy lowering |
| `sanitize` | 带 sanitizer 运行，或断言"运行时必须以特定方式失败" |
| `report-only` | `#[ignore]`：默认 `cargo test` 不执行，只作为报告/对照明细存在 |

| Tier | 含义（第 9 节 权威表的用例侧投影） |
|------|--------------------------------|
| `T0` | `cargo test --release` 默认执行 —— PR 必绿面（Tier 0） |
| `T3` | 需要非默认 feature、GCC 源树，或被 `#[ignore]`/`#[cfg(any())]` 挡住的深测面（Tier 3） |

Tier 1（Linux CI job 划分）与 Tier 2（内核 / 性能，`full_check.sh`、
`kernel-bench.yml`）是**运行环境**的属性，不是单个用例的属性，因此不出现在
生成区；`docs/guides/ci_guide.md` 的「测试分层」一节单向引用 第 9 节。

fixture 列的记录约定：`(inline)` = 源码在函数体内联构造、没有外部夹具文件；
`+N more` = 同一用例还引用了更多夹具（完整清单由 `scripts/fixtures/check.sh`
逐个把关，本文不重复展开）；路径一律写成相对 `tests/` 的形式，例如
`fixtures/asm/asm_avx.c` 实际是 `tests/fixtures/asm/asm_avx.c`。asm 夹具只有
`fixtures/asm/` 一个落点，`fixtures/c/` 下不存在 asm 专用件。

## 已知缺口（实测）

以下是"文档/计划声称，但磁盘上不是那么回事"的实测清单。只登记事实与影响面，
修复动作落在 `tests/**` 与 `src/**`，不属于本文的职责。

| 声称 | 实测 | 影响 |
|------|------|------|
| `fixtures/cpp/overload.cpp` 驱动重载解析正例 | `tests/fixtures/cpp/` 下没有任何 `overload*.cpp`；重载面只有 `cpp_abi_overload/` 的 4 条差分夹具 | 重载解析的**语言面**（非 ABI 差分）缺一个 `fixtures/cpp/` 正例 |
| `fixtures/cpp/global_object_dynamic_init.cpp` | 该件实际位于 `tests/fixtures/cpp_abi_lifecycle/`，`fixtures/cpp/` 下不存在 | 全局动态初始化只有 GCC 差路面，没有 dcc 单侧正例 |
| `fixtures/cpp/variadic_*.cpp` | `fixtures/cpp/` 下无 `variadic*` 文件；G12 可变参数模板的 8 个用例（`cpp_lang.rs:1862`-`2037`）走内联 AST 构造与 `--cxx-native` 源码串 | 可变参数模板没有可复用的 `.cpp` 夹具，判据只能停在语言面 |
| `fixtures/c/riscv64_*.c` | `fixtures/c/` 下只有 `riscv_d_extension.c`、`riscv_rvv_ops.c`，没有 `riscv64_` 前缀件 | 16 个 `riscv64_*` 用例里大部分靠内联源码；跨目标面缺成组夹具 |
| `fixtures/c/attr_*.c`（约 30 件）驱动属性主题 | `fixtures/c/` 里 `attr_*` 前缀 20 件，另有 16 件仍是 `m27_*` 前缀（含 `m27_attr_alias.c`、`m27_trap_test.c` 等） | 第 7.2 节 命名规则与 第 7.4 节-B 改名映射尚未落地，索引里按真值显示 `m27_*` |
| `asm_register_planner_reassigns_early_clobbers` | 真名是 `asm_register_planner_reassigns_early_clobber_outputs` | 早期 clobber 重分配用例存在，只是旧文档里的名字查不到 |
| `non_x86_backend_c_mode_no_panic` / `non_x86_backend_s_mode_compiles` | 实际用例为 `non_x86_c_mode_produces_valid_elf` 与 `non_x86_asm_minus_s_preserves_global_asm_text` | 非 x86 后端的 c/s 模式有覆盖，旧名字是编造的 |
| `fixtures/cpp/g11_template_templates.cpp` 被模板主题驱动 | 文件在磁盘上，但 `tests/` 全树没有任何引用 | 未引用夹具；`check.sh` 的 `UNREFERENCED` 会红，需按 第 7.4 节-A 判定（补 test 或归档） |
| 同上，`fixtures/cpp/enhanced_sfinae.cpp` | 同样零引用 | 同上 |
| `fixtures/c_xfail/` 有 2 件 | 只有 `ld_global_read.c` 一条夹具（外加 `README.md`）；`flag_clobber_frame.c` 只在 `c_asm.rs:1534` 的注释里被当作历史提及 | xfail 面比声称的小一半 |
| 10 个 C++ 专项顶层 target 文件（`cpp_hir_legacy_correspondence.rs`、`driver_cxx_native_cli_contract.rs`、`legacy_strip_not_in_main_path.rs`、`test_g12_variadic_templates.rs`） | 顶层独立 target（`tests/targets/*.rs` + 集成壳）只有 8 个；那 4 个文件的 22 个用例已并入主题文件：8 个 G12 + 4 个 `cpp_cxx_native_*` + 1 个 `cpp_strip_keywords_all_removed` → `cpp_lang.rs`，6 个 HIR/legacy 对应关系 + `help_documents_the_cxx_native_switch` + `off_forces_legacy_with_visible_decision_and_summary` + `strip_cpp_keywords_is_not_exported_in_default_build` → `cpp_runtime.rs` | 索引按真值给出落点；按主题文件过滤即可定位 |
| `tests/integration/{asm_lang,c_lang,cpp_lang}.rs` 里的骨架文件曾长期不被 `include!` | 24 个主题文件全部挂在壳上，`^fn` 数与 `#[test]` 数逐文件相等（生成区"逐文件用例数"表就是证据） | 结构守恒由 `STRUCT-*` / `COUNT-*` 校验持续把关 |

<!-- BEGIN GENERATED -->
> 本区域由 `scripts/fixtures/coverage_index.sh` 从 tests/ 代码与 tests/fixtures/ 磁盘真值
> 全量生成；手工编辑会被下一次生成覆盖。人工校订小节都在本标记之外。

## 生成区统计

| 指标 | 实测值 |
|------|--------|
| 主题子文件（`tests/integration/*.rs`） | 34 |
| 主题子文件里的 `#[test]` | 1971 |
| 顶层 target（`tests/targets/*.rs` + 壳） | 8 |
| 顶层 target 里的 `#[test]`（不含主题） | 103 |
| 索引数据行合计 | 2074 |

### 判据分布

| 判据 | 用例数 |
|------|--------|
| compile | 1103 |
| cross-check | 485 |
| run | 475 |
| sanitize | 11 |

### Tier 分布（权威表；T1/T2 是 CI job 划分，不是用例属性）

| Tier | 用例数 |
|------|--------|
| T0 | 2070 |
| T3 | 4 |

### C++ ABI 夹具族（磁盘真值 + 代码真值，与人工小节逐条对账）

| 组 | 驱动 fn 行 | `check_group()` 行 | .cpp 夹具数 | 已登记 COVERED |
|----|------------|----------------------|-------------|----------------|
| `cpp_abi_c_style_decls` | `:284` | `:285` | 143 | yes |
| `cpp_abi_eh` | `:264` | `:265` | 7 | yes |
| `cpp_abi_lifecycle` | `:242` | `:243` | 71 | yes |
| `cpp_abi_overload` | `:248` | `:249` | 11 | yes |
| `cpp_abi_rtti` | `:254` | `:255` | 2 | yes |
| `cpp_abi_template` | `:273` | `:274` | 61 | yes |
| `cpp_abi_virtual` | `:236` | `:237` | 6 | yes |

### 报告项：引用了磁盘上不存在夹具的用例

这些行不阻断生成（修复动作在 `tests/**` 与夹具侧），但索引不掩盖它们：
对应 fixture 单元格在生成区里带 ⚠。

无。全部静态可解析的夹具引用都能在磁盘上找到。

### 逐文件用例数（与磁盘 `grep -c '#[test]'` 逐文件核对）

| 文件（相对 tests/） | 索引行数 | 一致 |
|---------------------|----------|------|
| integration/c_lang.rs | 406 | yes |
| integration/c_asm.rs | 190 | yes |
| integration/c_kernel.rs | 108 | yes |
| integration/c_attr_builtin.rs | 128 | yes |
| integration/c_pp_c23.rs | 125 | yes |
| integration/c_pp_cache.rs | 1 | yes |
| integration/c_abi_vararg.rs | 41 | yes |
| integration/c_link_debug.rs | 86 | yes |
| integration/c_cross.rs | 87 | yes |
| integration/c_sanitizer.rs | 64 | yes |
| integration/cpp_lang.rs | 272 | yes |
| integration/cpp_stdlib.rs | 10 | yes |
| integration/cpp_runtime.rs | 71 | yes |
| integration/opt.rs | 135 | yes |
| integration/opt_licm.rs | 8 | yes |
| integration/opt_ssa_gate.rs | 106 | yes |
| integration/opt_inline_matrix.rs | 10 | yes |
| integration/stage_c_ipa.rs | 3 | yes |
| integration/p16_rotation.rs | 9 | yes |
| integration/p16_dump.rs | 2 | yes |
| integration/codegen_cold_layout.rs | 11 | yes |
| integration/codegen_param_home.rs | 6 | yes |
| integration/codegen_frame_facts.rs | 20 | yes |
| integration/xfail.rs | 6 | yes |
| integration/glue_misc.rs | 26 | yes |
| integration/parallel_rodata.rs | 9 | yes |
| integration/dwarf_gdb.rs | 4 | yes |
| integration/stage_d_mir.rs | 9 | yes |
| integration/stage_e_mir_inline.rs | 5 | yes |
| integration/x86_shared_mir.rs | 3 | yes |
| integration/ast_layout.rs | 2 | yes |
| integration/public_api.rs | 1 | yes |
| integration/cpp_symbols.rs | 2 | yes |
| integration/tool_contracts.rs | 5 | yes |
| targets/cpp_abi_gcc_cross_check.rs | 9 | yes |
| targets/disasm_snapshot.rs | 1 | yes |
| targets/errors.rs | 26 | yes |
| targets/g10_snapshot_baseline.rs | 1 | yes |
| targets/perf_regression.rs | 4 | yes |
| targets/profile.rs | 53 | yes |
| targets/reproducibility.rs | 9 | yes |

## 全量索引

列义：**判据** = 该用例实际验收的东西（`compile` 只看编译产物 / `run` 跑起来看退出码
或输出 / `cross-check` 与 g++、宿主链接器或另一条 lowering 路径对照 / `sanitize` 带
sanitizer 运行或断言运行时失败 / `report-only` = `#[ignore]`，默认不执行；`disabled` =
被 `#[cfg(any())]` 永久排除在构建之外）；**Tier** = 档位（`T0` = cargo test --release
默认执行，`T3` = 特征门控 / 永不构建 / 需 GCC 源树）。Tier 列 `·` 之后是该用例携带的
门控标注（含文件级 `#![cfg(unix)]`）。fixture 列的 `(inline)` 表示源码在函数体内联
构造、没有外部夹具；`+N more` 表示同一用例还引用了更多夹具（完整清单由
`scripts/fixtures/check.sh` 逐个把关）；⚠ 前缀表示该引用在磁盘上找不到夹具。

| 主题文件 | 测试函数 | fixture | 判据(compile/run/cross-check/sanitize) | Tier |
|----------|----------|---------|--------------------------------------|------|
| `tests/integration/c_lang.rs` | `unknown_typedef_is_not_coerced_to_int` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `s128_typedef_with_attribute_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `struct_comma_separated_field_declarators_parse` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `array_decay_and_nested_block_redecl_compile` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `enum_trailing_comma_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `struct_function_pointer_field_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `extern_comma_array_declarators_parse` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `gnu_case_range_switch_compiles` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `gnu_case_range_adjacent_ellipsis_compiles_and_runs` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `builtin_memmove_handles_overlap` | \`fixtures/c/memmove_overlap.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `complex_assign_to_non_ident_lvalue_converts_each_component_once` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `paste_operator_ignores_double_hash_inside_string_literal` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `switch_range_comparison_correctness` | \`fixtures/c/switch_range_correctness.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `case_label_inside_if_then_block_with_else` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `indirect_call_assignment_preserves_lvalue_address` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `index_deref_base_uses_value_not_address` | \`fixtures/c/d80_index_deref_base_value_vs_address.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `aggregate_return_delivery_routes_by_stripped_shape` | \`fixtures/c/d135_agg_return_delivery.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `aggregate_assign_store_width_and_delivery_axes_agree` | \`fixtures/c/d136_agg_store_width.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `small_aggregate_return_delivery_strips_noop_cast` | \`fixtures/c/d152_ret_small_agg_stripped_shape.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `block_scope_decl_init_by_compound_lit_copies_whole` | \`fixtures/c/d154_block_decl_init_compound_lit.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `function_typedef_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `restrict_parameter_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `comma_pointer_declarators_parse` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `devtable_static_init_with_function_pointer` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `stdbool_before_linux_stddef_enum_parses` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `generic_with_ternary_controlling_expr_compiles` | \`fixtures/c/generic_tern.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `generic_pointer_precise_match_compiles` | \`fixtures/c/generic_ptr.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `generic_const_array_control_decays_with_element_quals` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `stmt_expr_trailing_call_compiles` | \`fixtures/c/stmt_call.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `vm_struct_bitfield_layout_runs` | \`fixtures/c/vm_struct_bitfield.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `bitfield_comma_separated_compiles` | \`fixtures/c/bitfield.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `struct_empty_field_compiles` | \`fixtures/c/struct_empty.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `multidim_array_field_compiles` | \`fixtures/c/multidim.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `noreturn_trap_emits_ud2_compiles` | \`fixtures/c/noreturn_trap.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `vfs_pressure_stmt_expr_compiles` | \`fixtures/c/stmt_vfs.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `ternary_ptr_deref_compiles` | \`fixtures/c/ternary_ptr.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `ternary_side_effects_local_shadows_global` | \`fixtures/c/ternary_side_effects.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `chained_assignment_value_truncated_to_lvalue_type` | \`fixtures/c/chained_assign_truncation.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `may_alias_struct_compiles` | \`fixtures/c/may_alias.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `seg_qualifier_parses_all_positions_and_emits_segment_prefixes` | \`fixtures/c/seg_qualifier.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `seg_qualifier_on_object_body_emits_segment_prefixes` | \`fixtures/c/seg_object_body.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `compat_typedef_redefinition_compiles` | \`fixtures/c/typedef.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `local_shadows_libc_function_name` | \`fixtures/c/shadow.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `complex_div_run_returns_zero` | \`fixtures/c/complex_div.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `stdc_cx_limited_range_controls_complex_arithmetic_codegen` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `double_complex_abi_run_returns_zero` | \`fixtures/c/complex_abi.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `function_return_keep_preserves_plain_ret` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `int128_call_abi_run_returns_zero` | \`fixtures/c/int128_abi.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `int128_mul_div_mod_run_returns_zero` | \`fixtures/c/int128_arith.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `int128_member_initializer_matches_gcc` | \`fixtures/c/int128_member_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `global_member_array_address_initializer_matches_gcc` | \`fixtures/c/global_member_array_addr_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `compound_literal_array_element_init_matches_gcc` | \`fixtures/c/compound_literal_array_element_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `stmt_expr_aggregate_member_init_matches_gcc` | \`fixtures/c/stmt_expr_aggregate_member_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `scoped_guard_cleanup_scope_matches_gcc` | \`fixtures/c/scoped_guard_cleanup_scope.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `nested_guard_same_name_slots_distinct_matches_gcc` | \`fixtures/c/nested_guard_slots_distinct.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `aligned_enum_expr_matches_gcc` | \`fixtures/c/aligned_enum_expr.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `agg_init_guard_mutex_matches_gcc` | \`fixtures/c/agg_init_guard_mutex.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `designator_chain_bitfield_matches_gcc` | \`fixtures/c/designator_chain_bitfield.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `big_struct_designator_zero_matches_gcc` | \`fixtures/c/big_struct_designator_zero.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `float_mod_run_returns_zero` | \`fixtures/c/float_mod.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `builtin_isinf_sign_all_widths_matches_gcc` | \`fixtures/c/builtin_isinf_sign.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `int128_logical_run_returns_zero` | \`fixtures/c/int128_log.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `global_indexed_run_returns_zero` | \`fixtures/c/global_idx.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `global_local_shadow_uses_local_slot` | \`fixtures/c/global_local_shadow_agg.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `int128_vector_scalar_broadcast_runs` | \`fixtures/c/int128_vector_broadcast.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `overflow_p_wide_operand_runs` | \`fixtures/c/overflow_p_wide.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `small_struct_va_arg_and_empty_return_run` | \`fixtures/c/small_struct_va_arg.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bswap128_builtin_runs` | \`fixtures/c/bswap128.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `enum_max_last_member_compiles` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `enum_implicit_after_max_diagnoses_overflow` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `ms_extensions_compile_and_run` | \`fixtures/c/ms_ext.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `chained_designator_init` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `trapv_negation_overflow` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `thread_local_exec_returns_15` | \`fixtures/c/tls_simple.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `kr_old_style_function` | \`fixtures/c/kr_func.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `implicit_function_decl_is_error_by_default` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `implicit_function_decl_wno_disables_the_diagnostic` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `implicit_int_error_by_default_and_wno_disables_it` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `gnu89_implicit_function_decl_warns_and_continues` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `strict_aliasing_flags_are_silent` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `m15_float_const_eval` | \`fixtures/c/float_const.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m15_string_literal_and_concat` | \`fixtures/c/string_const.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m15_address_const` | \`fixtures/c/address_const.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `const_eval_comprehensive_bitfield_sizeof_ternary` | \`fixtures/c/const_eval_comprehensive.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `struct_abi_comprehensive` | \`fixtures/c/struct_abi_comprehensive.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `struct_abi_extended` | \`fixtures/c/struct_abi_extended.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `struct_small_compound_init_in_block` | \`fixtures/c/struct_small_compound_init.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_arith_object_bits_and_ops_match_gcc` | \`fixtures/c/ld80_arith.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_arith_cmp` | \`fixtures/c/ld80_arith_cmp.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `hex_float_f32_literal` | \`fixtures/c/hex_float_f32_literal.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `uint64_to_double_respects_rounding_mode` | \`fixtures/c/uint64_to_double_rounding.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_assign_from_float_no_x87_leak` | \`fixtures/c/ld80_assign_from_float_no_x87_leak.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `roundeven_constants_fold` | \`fixtures/c/roundeven_const_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `roundevenf128_constants_fold` | \`fixtures/c/roundevenf128_const_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `rounding_constants_fold` | \`fixtures/c/rounding_const_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `integral_arg_rounding_fold` | \`fixtures/c/integral_arg_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `isinf_sign_bool_fold` | \`fixtures/c/isinf_sign_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `power_ident_fold` | \`fixtures/c/power_ident_fold.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `builtin_symmetry_fold` | \`fixtures/c/builtin_symmetry_fold.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `builtin_const_fold` | \`fixtures/c/builtin_const_fold.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `log_exp_ident_fold` | \`fixtures/c/log_exp_ident_fold.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `sqrt_comparison_fold` | \`fixtures/c/sqrt_comparison_fold.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `va_arg_pack_len_inline` | \`fixtures/c/va_arg_pack_len_inline.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `va_arg_pack_body_inline` | \`fixtures/c/va_arg_pack_body_inline.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `ptr_addr_identity` | \`fixtures/c/ptr_addr_identity.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `shuffle_signed_mask` | \`fixtures/c/shuffle_signed_mask.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `copy_prop_param_branch` | \`fixtures/c/copy_prop_param_branch.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `neg_widen_wrap` | \`fixtures/c/neg_widen.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `var_alias_resolves_to_target` | \`fixtures/c/var_alias.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `vm_struct_param_by_value` | \`fixtures/c/vm_struct_param.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `mem_forward` | \`fixtures/c/mem_forward.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `static_zero_scalar_conditions` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `noreturn_dead_code` | \`fixtures/c/noreturn_dead_code.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `fma_overflow_const_p` | \`fixtures/c/fma_const_p.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `logb_significand_const_fold` | \`fixtures/c/logb_significand_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_asm_t_channel` | \`fixtures/c/ld80_asm_t_channel.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_asm_x_channel` | \`fixtures/c/ld80_asm_x_channel.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld80_asm_x_rejects_long_double` | \`fixtures/errors/ld80_asm_x_rejects_long_double.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `m15_float_store_paths` | \`fixtures/c/abi16_struct_extra.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m15_constexpr_function` | \`fixtures/c/constexpr.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m19_counter_monotonic` | \`fixtures/c/counter.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `double_complex_decl_run_returns_zero` | \`fixtures/c/complex_decl.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `complex_literal_run_returns_zero` | \`fixtures/c/complex_literal.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `imaginary_basic_run_returns_zero` | \`fixtures/c/imaginary_basic.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `wide_char_literal_run_returns_zero` | \`fixtures/c/wide_lit.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `fenv_runtime_calls_compile_and_run` | \`fixtures/c/fenv.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `fenv_access_rounding_mode_affects_runtime_arith` | \`fixtures/c/fenv_round.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `complex_libm_fixture_runs` | \`fixtures/c/complex_libm.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `unsigned_float_conversion_runtime` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `assign_generic_lvalue_fallback_runtime` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `incdec_memory_lvalue_runtime` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `array_decay_value_contexts` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `m1_1_hello_world` | \`fixtures/c/hello.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m1_1_hello_stdout` | \`fixtures/c/hello.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m1_2_multi_file` | \`fixtures/c/helper.c\` \`fixtures/c/main.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m2_1_type_system` | \`fixtures/c/types.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `decl_param_decay_matrix_holds_at_all_levels` | \`fixtures/c/decl_param_decay.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m2_2_struct_layout` | \`fixtures/c/struct.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `arrow_on_pointer_array_element_loads_slot` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `incomplete_fwd_decl_member_stride_runtime` | \`fixtures/c/incomplete_fwd_member_stride.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bitfield_runtime` | \`fixtures/c/bitfield_runtime.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bitfield_rmw_header` | \`fixtures/c/bitfield_rmw_header.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bitfield_init_list_uses_rmw_band` | \`fixtures/c/bitfield_init_list_slots.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bitfield_rmw_mixed_nest` | \`fixtures/c/bitfield_rmw_mixed_nest.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bitfield_rmw_deep_nest` | \`fixtures/c/bitfield_rmw_deep_nest.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `frame_band_tramp_vec` | \`fixtures/c/frame_band_tramp_vec.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `imaginary_ld_neg` | \`fixtures/c/imaginary_ld_neg.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `imaginary_ld_arith` | \`fixtures/c/imaginary_ld_arith.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ild_param_smoke_compile` | \`fixtures/c/va_arg_mix/ild_param_callee.c\` \`fixtures/c/va_arg_mix/ild_param_caller.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `cld_va_arg_smoke_compile` | \`fixtures/c/cld_va_arg.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m2_3_integer_promotion` | \`fixtures/c/promotion.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m2_4_pointers` | \`fixtures/c/pointer.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `struct_field_aligned_codegen` | \`fixtures/c/struct_field_aligned.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m3_3_statement_expressions` | \`fixtures/c/stmt_expr.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `m3_5_vla_zero_array` | \`fixtures/c/vla.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `c_arrow_member_store_offset_and_width` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `func_type_param_compiles` | \`fixtures/c/func_type_param.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `static_addr_const_init_compiles` | \`fixtures/c/static_addr_const.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `multi_dim_array_compiles_and_runs` | \`fixtures/c/multi_dim_array.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `braced_string_literal_array_dim` | \`fixtures/c/braced_string_array.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `ptr_decay_of_array_compound_literal_emits_relocation` | \`fixtures/c/ptr_decay_compound_array.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `assign_expression_as_index_delivers_value_and_keeps_side_effect` | \`fixtures/c/assign_as_index_value.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `nested_block_redecl_different_type_no_error` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `nested_block_redecl_shadows_global` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `nested_block_redecl_multi_level` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_enum_type_traits_runtime` | \`fixtures/cpp/semantic_run.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `strict_aliasing_overflow_flags` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `qual_type_compiles_and_runs` | \`fixtures/c/qual_type.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `qual_type_object_code` | \`fixtures/c/qual_type.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `qual_type_volatile_survives_o2` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `qual_type_multi_level_ptr_syntax` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `multichar_const_syntax_ok` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `multichar_const_run_returns_zero` | \`fixtures/c/multichar_const.c\` | run | T0 |
| `tests/integration/c_lang.rs` | `void_ptr_implicit_conversion_syntax_ok` | \`fixtures/c/void_ptr_implicit.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `void_ptr_arithmetic_steps_one_byte` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `const_assign_error` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `const_correct_syntax_ok` | \`fixtures/c/const_correct.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `volatile_semantics_syntax_ok` | \`fixtures/c/volatile_semantics.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `volatile_qualifier_parsed` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `fenv_exception_functions_compile_and_run` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `fenv_save_restore_env` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `nested_func_trampoline_compile` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `nested_func_direct_call` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `static_local_scalar_persistence` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_uninit_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_init_list_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_string_init_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_in_nested_block` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_address_of` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_same_name_in_sibling_blocks` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_self_referential_init_in_statement_expr` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `char_array_string_init_in_nested_blocks` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `shift_of_cast_literal_keeps_64bit_width` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `licm_does_not_hoist_over_loop_variant_subscript` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `two_inlined_jump_tables_use_own_base` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `nested_subscript_over_pointer_field` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `static_local_partial_init_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_static_local_name_conflict` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_multidim_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_vla_runtime` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_addr_vs_load` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_aggregate_array` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `semantic_layer_static_local_addr_and_index` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `m2_5_float` | \`fixtures/c/float.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `tag_compat_redecl_compiles` | \`fixtures/c/tag_compat_redecl.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `two_double_params_use_separate_xmm_regs` | \`fixtures/c/double_args.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `enum_decl_with_parenthesized_declarator_matches_gcc` | \`fixtures/c/enum.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `paren_decl_with_params_inside_parens_compiles_and_runs` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `prototype_param_name_does_not_shadow_global_definition` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `func_returning_pointer_to_array_definition` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `aligned_attribute_with_comparison_and_roundup_macro` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `storage_class_after_typedef_return_type` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `field_level_aligned_attrs_take_effect_at_runtime` | \`fixtures/c/field_aligned_attr.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `long_double_size_and_x87_arithmetic_match_gcc` | \`fixtures/c/long_double_precision.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `simd_vector_ops_on_128bit_match_gcc` | \`fixtures/c/simd_vector_xmm.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `static_local_arrays_shadow_file_scope_global` | \`fixtures/c/static_local_arrays.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `typedef_function_type_param_adjusts_across_tu` | \`fixtures/c/typedef_fn.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `fwd_decl_same_tu_dedup` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `gdt_designated_init_and_asm_inline_compiles` | \`fixtures/c/designated.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `m15_abi16_struct_passing` | \`fixtures/c/abi16_struct.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ld_global_read_long_double_uses_80bit_load_and_exact_data` | \`fixtures/c/ld_global_read.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `permissive_implicit_function_decl_warns_and_continues` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `permissive_unknown_typedef_warns` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `unknown_variable_read_is_not_implicit_function_warning` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `user_warning_does_not_break_compile` | \`fixtures/c/user_diag.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `deep_right_nested_binops_stay_decodable_and_correct` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `nested_vla_upvar_capture_matches_gcc_at_all_levels` | \`fixtures/opt/nested_vla_upvar_capture.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `stmt_expr_labeled_tail_matches_gcc_at_all_levels` | \`fixtures/opt/stmt_expr_labeled_tail.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `fnptr_returning_function_params_match_gcc_at_all_levels` | \`fixtures/opt/fnptr_returning_fn_params.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `frame_slots_are_planned_not_lazily_guessed` | \`fixtures/opt/planned_frame_slots.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `agg_copy_matches_gcc_at_all_levels` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `agg_copy_with_varargs_and_six_arg_calls_matches_gcc` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `arrow_on_array_member_keeps_field_type_matches_gcc` | \`fixtures/c/arrow_on_array_member.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d1034_transparent_union_attribute_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `stmt_expr_trailing_call_is_refused_like_the_host_gcc` | \`fixtures/c/stmt_call.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `stmt_expr_returning_a_function_pointer_is_still_callable` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `gnu89_implicit_function_decl_is_silent_like_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d668_restrict_on_pointer_specifier_runs` | \`fixtures/c/d668_restrict_lands_on_the_specifier.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d676_block_scope_qualifier_start_declares` | \`fixtures/c/d676_block_scope_qualifier_start_declares.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d677_declaration_without_declarator_is_useless` | \`fixtures/c/d677_declaration_without_declarator_is_useless.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d678_storage_class_only_empty_declaration_runs` | \`fixtures/c/d678_storage_class_only_empty_declaration.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d680_storage_class_sites_accept_only_what_gcc_allows` | \`fixtures/c/d680_storage_class_sites_accept_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d679_storage_class_combo_accepts_only_what_gcc_allows` | \`fixtures/c/d679_storage_class_combo_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d685_incomplete_field_accepts_only_what_gcc_allows` | \`fixtures/c/d685_incomplete_field_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d690_empty_enum_accepts_only_what_gcc_allows` | \`fixtures/c/d690_empty_enum_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d693_flexible_array_accepts_only_what_gcc_allows` | \`fixtures/c/d693_flexible_array_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d691_bit_field_accepts_only_what_gcc_allows` | \`fixtures/c/d691_bit_field_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d700_incomplete_enum_bit_field_accepts_only_what_gcc_allows` | \`fixtures/c/d700_incomplete_enum_bit_field_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d702_atomic_after_base_type_accepts_only_what_gcc_allows` | \`fixtures/c/d702_atomic_after_base_type_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d706_bit_field_array_element_accepts_only_what_gcc_allows` | \`fixtures/c/d706_bit_field_array_element_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d694_field_declared_as_function_accepts_only_what_gcc_allows` | \`fixtures/c/d694_field_declared_as_function_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d710_void_object_declarator_accepts_only_what_gcc_allows` | \`fixtures/c/d710_void_object_declarator_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `d711_duplicate_member_accepts_only_what_gcc_allows` | \`fixtures/c/d711_duplicate_member_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d712_void_object_storage_accepts_only_what_gcc_allows` | \`fixtures/c/d712_void_object_storage_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d692_incomplete_class_storage_accepts_only_what_gcc_allows` | \`fixtures/c/d692_incomplete_class_storage_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d709_member_declarators_accept_only_what_gcc_allows` | \`fixtures/c/d709_member_declarators_accept_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d688_file_scope_auto_accepts_only_what_gcc_allows` | \`fixtures/c/d688_file_scope_auto_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d718_deduced_auto_accepts_only_what_gcc_allows` | \`fixtures/c/d718_deduced_auto_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d725_deduced_brace_init_rejects_only_the_deduced_seat` | \`fixtures/c/d725_deduced_brace_init_rejects_only_the_deduced_seat.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d735_pointer_init_from_array_compound_literal_relocates` | \`fixtures/c/d735_pointer_init_from_array_compound_literal_relocates.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d730_compound_literal_whole_initializer_folds_like_gcc` | \`fixtures/c/d730_compound_literal_whole_initializer_folds_like_gcc.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d739_string_literal_spreads_into_the_char_array_it_builds` | \`fixtures/c/d739_string_literal_spreads_into_char_array.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d738_file_scope_compound_literal_anon_object_is_writable` | \`fixtures/c/d738_file_scope_compound_literal_is_writable.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d743_array_rows_decay_in_static_initializers` | \`fixtures/c/d743_array_decay_in_static_initializers.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d734_forms_gcc_accepts_are_not_over_refused` | \`fixtures/c/d734_accepted_compound_literal_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d744_block_scope_braced_groups_still_run` | \`fixtures/c/d744_block_scope_braced_group_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d745_member_access_forms_still_run` | \`fixtures/c/d745_member_access_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d748_comma_forms_gcc_accepts_still_run` | \`fixtures/c/d748_comma_forms_gcc_accepts.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d753_arrow_member_forms_still_run` | \`fixtures/c/d753_arrow_member_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d756_block_scope_comma_bounds_still_run` | \`fixtures/c/d756_block_scope_comma_bounds.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d763_alignas_accepted_forms_still_run` | \`fixtures/c/d763_alignas_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d752_excess_element_comma_still_runs` | \`fixtures/c/d752_excess_element_comma_still_runs.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d764_block_alignas_forms_still_run` | \`fixtures/c/d764_block_alignas_forms.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d766_power_of_two_aligns_still_run` | \`fixtures/c/d766_power_of_two_aligns.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d780_align_bounds_still_run` | \`fixtures/c/d780_align_bounds.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d767_alignment_not_reduced_still_run` | \`fixtures/c/d767_alignment_not_reduced.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d785_alignof_declared_object_still_run` | \`fixtures/c/d785_alignof_declared_object.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d778_block_thread_local_refuses_only_the_implicit_auto_form` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d788_static_assert_conditions_still_run_and_refuse_what_gcc_refuses` | \`fixtures/c/d788_static_assert_conditions.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d783_alignas_after_type_name_accepts_and_lands` | \`fixtures/c/d783_alignas_after_type_name.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d796_static_assert_spelling_reads_the_mode_flag` | \`fixtures/c/d796_static_assert_mode_flag.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d802_alignas_on_function_declarator_refuses_and_lands_nothing` | \`fixtures/c/d802_alignas_not_on_functions.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d719_file_scope_register_accepts_only_what_gcc_allows` | \`fixtures/c/d719_file_scope_register_accepts_only_what_gcc_allows.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d698_enumerator_list_accepts_only_what_gcc_allows` | \`fixtures/c/d698_enumerator_list_accepts_only_what_gcc_allows.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `permissive_does_not_downgrade_an_unknown_type` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `unknown_variable_read_asks_name_lookup_not_implicit_function` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `c_subscript_valid_shapes_match_gcc_at_all_levels` | \`fixtures/c/subscript_valid_shapes.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `c_subscript_type_errors_are_rejected` | \`fixtures/c/subscript_type_errors.c\` | compile | T0 |
| `tests/integration/c_lang.rs` | `c_paren_array_declarator_matches_gcc_at_all_levels` | \`fixtures/c/paren_array_declarator.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `c_array_dim_valid_bounds_match_gcc_at_all_levels` | \`fixtures/c/array_dim_valid_bounds.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `c_array_dim_bad_bounds_are_rejected_in_every_declarator_context` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `c_paren_declarator_suffix_does_not_widen_the_language` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `c_complex_inner_type_matrix_matches_gcc_at_all_levels` | \`fixtures/c/complex_inner_matrix.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `c_complex_inner_conversion_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d795_tls_object_access_uses_local_exec_relocs` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d795_tls_local_exec_values_match_gcc` | \`fixtures/c/d795_tls_local_exec.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d795_tls_per_thread_slots_are_distinct` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d808_tls_storage_on_function_declarator_refuses_and_lands_nothing` | \`fixtures/c/d808_tls_on_functions_accepted.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d820_tag_first_tls_objects_land_in_tls_sections` | \`fixtures/c/d820_tag_first_tls.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d821_tls_aggregate_init_bytes_land_in_tdata` | \`fixtures/c/d821_tls_aggregate_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d822_tls_pointer_initializers_land_in_rela_tdata` | \`fixtures/c/d822_tls_ptr_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d822_does_not_patch_a_live_data_object_anymore` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d822_records_its_two_open_neighbors` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d823_tls_address_in_a_static_initializer_is_refused_exactly_like_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d823_accepted_addresses_still_work_and_run` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d827_symbolic_folded_bound_warns_and_still_emits_the_object` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d827_keeps_the_error_grade_forms_refused` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d813_default_std_accepts_the_c23_spellings_like_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d721_implicit_int_is_a_named_error_like_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d721_signed_unsigned_and_permissive_still_compile` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d829_block_thread_local_address_in_a_static_initializer_is_refused_like_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d829_tls_names_do_not_leak_across_functions_and_the_real_program_still_runs` | (inline) | cross-check | T0 |
| `tests/integration/c_lang.rs` | `d824_block_thread_local_lands_in_the_tls_sections` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d824_block_thread_local_gives_each_thread_its_own_copy` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d838_old_style_parameter_sentences_match_the_host_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d838_permissive_keeps_both_sentences_as_warnings` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d845_pointer_declarator_param_lists_match_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d846_permissive_keeps_unknown_type_as_an_error` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d849_paired_identifier_params_are_refused_like_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d805_implicit_function_declaration_matches_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d851_called_object_sentences_match_the_host_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d742_value_position_identifier_is_refused_like_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d742_block_scope_static_initializers_match_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d828_undeclared_identifiers_match_the_host_gcc_three_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d864_for_init_decl_c89_modes_match_the_host_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d861_sizeof_incomplete_types_match_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d862_typedef_name_in_value_position_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d883_d884_designator_mismatch_sentences_match_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d866_block_scope_array_without_a_bound_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d870_bare_alignof_operand_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d877_generic_control_slot_type_or_expression_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d895_cross_kind_redeclaration_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d896_same_kind_redeclaration_with_a_conflicting_type_matches_the_host_gcc_two_modes` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d979_the_unsupported_float_spelling_is_refused_as_gcc_refuses_it` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d980_the_float_spelling_table_answers_per_target` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d981_the_float_spelling_table_answers_on_the_arm_row_too` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d919_the_function_return_qual_slot_asks_per_dialect` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d912_the_body_of_a_switch_without_braces_is_one_statement` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d912_a_label_body_of_a_braceless_switch_runs_where_gcc_puts_it` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d817_block_scope_storage_class_on_functions_matches_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d817_a_nested_function_at_block_scope_runs_with_gccs_value` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d990_writing_a_const_member_matches_gcc_two_tiers_of_quoting` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1009_star_array_parameters_match_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1006_old_style_table_after_prototype_matches_gcc` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1010_member_on_void_value_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1017_asm_in_expression_position_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1018_void_pointer_deref_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1022_ternary_result_type_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1005_return_class_conversion_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d1007_grouped_parameter_declarators_match_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d899_top_level_qualifier_conflicts_match_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d922_tag_redefinition_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d809_alignas_without_lparen_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d801_header_macros_are_not_mode_defaults_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d812_modifier_before_charn_base_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d777_reserved_keyword_in_declarator_name_matches_gcc_side_by_side` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d806_c23_reserved_names_are_not_declarator_names` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d867_nonstatic_fam_init_is_rejected` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `d872_incomplete_pointee_deref_subscript` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `const_branch_labels_are_goto_only` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `comparison_identities_fold_away_dead_link_error` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `builtin_stdckdint_header_works` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `int_const_width_suffix` | \`fixtures/c/int_const_width_suffix.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `array_dim_from_init` | \`fixtures/c/array_dim_from_init.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `block_extern_refers_to_outer_global` | \`fixtures/c/block_extern_ref.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `deref_of_array_yields_element_type` | \`fixtures/c/deref_array_elem_ty.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `constant_p_accepts_string_literals` | \`fixtures/c/constant_p_string.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `asm_mem_imm_symbol_matches_gcc` | \`fixtures/c/asm_mem_imm_symbol.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `asm_m_operand_delivers_address` | \`fixtures/c/asm_m_operand_addr.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `bool_conversion_nonzero_matches_gcc` | \`fixtures/c/bool_conversion_nonzero.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `signed_neg_inc_stack_matches_gcc` | \`fixtures/c/signed_neg_inc_stack.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `array_range_designator_init_matches_gcc` | \`fixtures/c/array_range_designator_init.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `preserved_decl_init_readers_matches_gcc` | \`fixtures/c/preserved_decl_init_readers.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `empty_struct_typedef_layout_matches_gcc` | \`fixtures/c/empty_struct_typedef_layout.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `const_switch_fold_nested_break_stays_in_switch` | \`fixtures/c/switch_fold_nested_break.c\` | cross-check | T0 |
| `tests/integration/c_lang.rs` | `packed_3byte_bitfield_struct_assign_keeps_neighbor_global` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `builtin_malloc_result_is_pointer_sized` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `vector_call_result_subscript_materializes_temp_slot` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `builtin_float_nan_predicates_compare_at_float_width` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `fenv_float_double_ordered_compare_is_signaling` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `fenv_long_double_compare_and_nanl_init` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `vector_init_float_to_int_elements_truncate` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `asm_plus_output_implicit_input_operand` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `global_float_vector_shuffle_stores_values` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `inline_after_return_type_parses` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `complex_ld_literal_keeps_x87_stack_balanced` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `scalar_to_complex_cast_converts_components` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `long_double_to_sse_conversion_in_assign_and_init` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `initlist_addr_of_marks_object_memory_only` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `gvn_keeps_bitfield_reads_distinct` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `gvn_skips_array_typed_index_results` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `pipelining_rejects_loops_with_calls` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `nested_loop_exit_not_shared_across_outer_header` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `thread_local_is_per_thread_and_aggregates_initialized` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `nested_function_reads_outer_vla_struct` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `wide_string_concat_subscript_folds_per_element` | \`fixtures/c/wide_str_concat_subscript.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `kr_definition_keeps_pointer_const_from_type_table` | \`fixtures/c/kr_const_ptr.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `kr_definition_still_rejects_a_real_qualification_mismatch` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `sret_hidden_pointer_survives_aggregate_return_chain` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `aggregate_chained_assign_member_delivers_value` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `implicit_math_builtins` | \`fixtures/c/implicit_math_builtins.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `sin_mpfr_rounding` | \`fixtures/c/sin_mpfr_rounding.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `ldexp_identity_scaling` | \`fixtures/c/ldexp_identity_scaling.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_lang.rs` | `array_parameter_decay_keeps_pointer_writable` | (inline) | compile | T0 |
| `tests/integration/c_lang.rs` | `bitint_narrow_wraparound_is_bit_precise` | (inline) | run | T0 |
| `tests/integration/c_lang.rs` | `int_returning_math_builtins_have_runtime_path` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `s_output_disassembles_function_body` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_float_conversion_mnemonics_assemble` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_constant_pool_labels_round_trip` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_variadic_va_arg_round_trip` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `l1_drops_whole_function_dead_frame_stores` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_switch_jump_table_uses_labels` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_disassembles_return_thunk_symbol` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_emits_custom_section_functions` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_disassembles_lock_cmpxchg` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `kbuild_define_emits_ascii_in_asm_output` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_register_planner_avoids_gp_clobbers` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_register_planner_avoids_xmm_clobbers` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_register_planner_reassigns_early_clobber_outputs` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_register_planner_respects_fixed_gp_constraints` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_concat_string_literal_constraints_write_back` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_memory_operand_member_takes_address` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_two_memory_operands_get_distinct_address_registers` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_float_gp_input` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_float_gp_input_syntax_only` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_float_gp_output` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_float_rm_input` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_validation_allows_matching_operands` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_integer_xmm_input` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_explicit_gp_float_input` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_type_mismatch_warns_matching_float_to_gp_output` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `mini_asm_unknown_mnemonic_is_hard_error` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `mini_asm_invalid_operands_is_hard_error` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `o2_dce_preserves_outputless_inline_asm` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraints_compile` | \`fixtures/smoke/constraints.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `o2_goto_label_after_return` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_inline_qualifier_compiles` | \`fixtures/asm/asm_inline.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_register_binding_yields_to_address_escape` | \`fixtures/asm/asm_register_binding_escape.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_register_binding_owns_its_register` | \`fixtures/asm/asm_register_binding_clobber.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_clobber_guards_the_register_that_holds_a_value` | \`fixtures/asm/asm_clobber_home_and_temp.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_clobber_guard_keeps_call_sites_aligned` | \`fixtures/asm/asm_clobber_guard_alignment.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `escaping_asm_goto_clobbering_a_held_register_is_an_error` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `reserved_frame_registers_are_rejected_not_silently_dropped` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `register_asm_binding_is_only_pinned_where_asm_can_observe_it` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `asm_operand_in_callee_saved_keeps_the_prologue_save` | \`fixtures/asm/asm_operand_callee_saved.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `register_home_and_cleanup_survive_every_declaration_path` | \`fixtures/asm/asm_register_home_all_scopes.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_register_binding_honors_declared_width` | \`fixtures/c/register_binding_width.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_output_on_indexed_lvalue_is_written_back` | \`fixtures/c/asm_output_general_lvalue.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `rex_operand_bit_order_matches_gcc` | \`fixtures/asm/asm_rex_operand_bit_order.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_q_class_exhaustion_is_reported_not_silent` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_local_label_compiles` | \`fixtures/asm/asm_local.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_label_insn_same_line_compiles` | \`fixtures/asm/asm_label.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_goto_hash_comment_compiles` | \`fixtures/asm/asm_goto.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_goto_output_writeback` | \`fixtures/asm/asm_goto_outputs.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `s_output_disassembles_movd_without_desync` | \`fixtures/c/vec_small_return.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `s_output_roundtrips_through_gas_for_small_vector` | \`fixtures/c/vec_small_return.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `descriptor_and_fsgsbase_register_forms_match_gas_encoding` | \`fixtures/asm/asm_desc_reg_operand.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `cmpxchg16b_double_is_rexw_and_avoids_fixed_regs` | \`fixtures/asm/asm_cmpxchg16b_double.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `cmpxchg16b_double_runtime_matches_gcc` | \`fixtures/asm/asm_cmpxchg16b_double.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_mem_scratch_borrows_when_pool_exhausted` | \`fixtures/asm/asm_mem_scratch_borrow.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_mem_scratch_pool_exhaustion_fails_closed` | \`fixtures/asm/asm_mem_scratch_exhausted.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_cmpxchg_mem_compiles` | \`fixtures/asm/asm_cmpxchg.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_cmpxchg8b_has_opcode_and_disassembly` | \`fixtures/asm/asm_cmpxchg8b.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_pushfl_iret_has_opcode_and_disassembly` | \`fixtures/asm/asm_pushfl_iret.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_cmov_full_compiles_without_nop_fallback` | \`fixtures/asm/asm_cmov_full.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_bare_in_out_has_opcode_and_disassembly` | \`fixtures/asm/asm_bare_in_out.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_shldw_shrdw_has_opcode_and_disassembly` | \`fixtures/asm/asm_shldw_shrdw.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_bare_seg_prefix_has_opcode_and_disassembly` | \`fixtures/asm/asm_bare_seg_prefix.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_mov_seg_to_gpr_keeps_sreg_in_modrm_reg_field` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_push_local_label_emits_abs32_relocation` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_push_local_label_exec_mode_uses_virtual_address` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `asm_invlpg_uses_group7_ext7` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_pushsection_data_compiles_with_sections` | \`fixtures/asm/asm_pushsection_data.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_pushsection_exec_code_lands_in_custom_section` | \`fixtures/asm/asm_pushsection_exec.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_q_constraint_compiles_and_runs` | \`fixtures/asm/asm_q_constraint.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_x86_reg_constraints_compile_and_run` | \`fixtures/asm/asm_x86_reg_constraints.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_nested_pushsection_compiles_with_sections` | \`fixtures/asm/asm_nested_pushsection.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_numeric_labels_are_scoped_per_block` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_empty_function_symbol_gets_starting_instruction` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `executable_pushsection_alignment_padding_is_nop` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_section_previous_vdso_pattern` | \`fixtures/asm/asm_section_previous_vdso.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `function_return_thunk_avoids_naked_ret_in_c_and_asm` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_extended_compiles_without_nop_fallback` | \`fixtures/asm/asm_ext.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_constraints_ext_compiles_and_runs` | \`fixtures/asm/asm_constr.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_constraint_ext2_compiles_and_runs` | \`fixtures/asm/asm_constraint_ext2.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_kernel_extra_compiles_without_nop_fallback` | \`fixtures/asm/asm_kernel.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_kernel_ext_compiles_without_nop_fallback` | \`fixtures/asm/asm_kernel_ext.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_kernel_features_byte_pushsection_popcnt` | \`fixtures/asm/asm_kernel_features.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_paravirt_boot_compiles_without_nop_fallback` | \`fixtures/asm/asm_paravirt.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_avx_aes_fma_tsx_compiles_without_nop_fallback` | \`fixtures/asm/asm_avx.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_x87_fpu_compiles_without_nop_fallback` | \`fixtures/asm/asm_x87_fpu.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_mmx_compiles_without_nop_fallback` | \`fixtures/asm/asm_mmx.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_string_loop_compiles_without_nop_fallback` | \`fixtures/asm/asm_string_loop.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_bmi_compiles_without_nop_fallback` | \`fixtures/asm/asm_bmi.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_operand_patterns_compiles_without_nop_fallback` | \`fixtures/asm/asm_operand_patterns.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_far_jumps_compiles_without_nop_fallback` | \`fixtures/asm/asm_far_jumps.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_global_asm_compiles_without_nop_fallback` | \`fixtures/asm/asm_global_asm.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_extended_forms_compiles_without_nop_fallback` | \`fixtures/asm/asm_extended_forms.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_sym_operand_forms_compiles_without_nop_fallback` | \`fixtures/asm/asm_sym_operand_forms.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_template_modifiers_compile_and_run` | \`fixtures/asm/asm_template_modifiers.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_raw_modifiers_p_a_text_output` | \`fixtures/asm/asm_raw_modifiers.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_warning_location_maps_to_real_source_line` | \`fixtures/asm/asm_warn_loc.h\` \`fixtures/asm/asm_warn_loc.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_warning_location_stable_across_header_cache_replay` | \`fixtures/asm/asm_warn_loc.h\` \`fixtures/asm/asm_warn_loc.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_unsupported_instructions_error_not_nop` | \`fixtures/asm/asm_unsupported_error.h\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_seg_prefix_and_modifiers_runtime` | \`fixtures/asm/asm_seg_prefix_percpu.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `byte_level_asm_nop_encoding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `byte_level_asm_mov_eax_encoding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `byte_level_asm_ret_encoding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `byte_level_asm_frame_header_encoding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `flag_clobber_frame` | \`fixtures/c/flag_clobber_frame.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_clobber_full_compiles_and_runs` | \`fixtures/asm/asm_clobber.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_advanced_features_compiles_and_runs` | \`fixtures/asm/asm_advanced_features.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_diag_validation_compiles_with_warnings` | \`fixtures/asm/asm_diag_validation.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_optimizer_preservation_compiles_and_runs` | \`fixtures/asm/asm_optimizer_preservation.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_debug_info_compiles_with_g` | \`fixtures/asm/asm_debug_info.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `asm_per_insn_debug_insn_entries` | \`fixtures/asm/asm_debug_insn.c\` | run | T0 |
| `tests/integration/c_asm.rs` | `m3_1_inline_asm` | \`fixtures/asm/asm_constraints_io_clobbers.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_volatile_semantics` | \`fixtures/asm/asm_volatile_semantics.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_label_symbol_naming` | \`fixtures/asm/asm_label_symbol.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_extended_constraint_coverage` | \`fixtures/asm/asm_extended_constraints.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_goto_label_expressions` | \`fixtures/asm/asm_goto_label_expr.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_dead_code_elimination` | \`fixtures/asm/asm_dce.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_goto_output_paths_compiles_and_runs` | \`fixtures/asm/asm_goto_output_paths.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_goto_label_addr_mix_compiles_and_runs` | \`fixtures/asm/asm_goto_label_addr_mix.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_nested_macro_rept_compiles_and_runs` | \`fixtures/asm/asm_nested_macro_rept.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_memory_clobber_optimizer_compiles_and_runs` | \`fixtures/asm/asm_memory_clobber_optimizer.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_avx512_runtime_compiles_and_runs` | \`fixtures/asm/asm_avx512_runtime.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_goto_multi_tu_compiles_and_runs` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_non_x86_backend_s_mode_compiles` | \`fixtures/asm/asm_non_x86_targets.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_non_x86_backend_c_mode_no_panic` | \`fixtures/asm/asm_non_x86_targets.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_minus_s_preserves_global_asm_text` | \`fixtures/asm/asm_non_x86_preserve.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_minus_c_warns_on_asm_goto` | \`fixtures/asm/asm_non_x86_preserve.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_arm_mips_warn_on_inline_asm_expr` | \`fixtures/asm/asm_non_x86_preserve.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_constraint_resolution_minus_s` | \`fixtures/asm/asm_non_x86_constraints.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_memory_clobber_barrier` | \`fixtures/asm/asm_non_x86_constraints.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `non_x86_asm_operand_resolution_produces_register_names` | \`fixtures/asm/asm_non_x86_constraints.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `kernel_opt_asm_memory_clobber_preserved_at_o3` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `aarch64_neon_asm_basic` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `parallel_codegen_keeps_file_scope_register_asm_binding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_label_test_renames_elf_symbols_exactly` | \`fixtures/asm/asm_label_test.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_empty_template_minimal_stays_transparent_across_tu` | \`fixtures/asm/asm_minimal.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_default_is_hard_error` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_groups_diagnostics_per_asm_statement` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_gas_degrades_whole_tu_to_text` | \`fixtures/asm/asm_fallback_gas.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_gas_text_assembles_through_real_as` | \`fixtures/asm/asm_fallback_gas.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_rejects_unknown_value` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_does_not_label_text_as_object` | \`fixtures/asm/asm_fallback_gas.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_output_is_deterministic` | \`fixtures/asm/asm_fallback_gas.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_fallback_requires_gas_text_capability` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `gas_fallback_produces_linkable_object` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `cross_msr_mrs_is_hard_error_not_silent_nop` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `cross_statement_position_inline_asm_lands_in_object` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `cross_register_output_asm_lands_in_object` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `invalid_register_asm_name_is_an_error_not_a_silent_drop` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `register_asm_name_accepts_the_percent_form` | (inline) | run | T0 |
| `tests/integration/c_asm.rs` | `asm_text_call_keeps_static_func_source_name_at_all_levels` | \`fixtures/opt/asm_text_static_func_symbol.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `global_register_binding_on_call_clobbered_reg_warns_like_gcc` | \`fixtures/c/global_reg_call_clobbered.c\` \`fixtures/c/register_binding_width.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `parallel_merge_keeps_merge_section_flags_and_alignment` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_custom_section_defaults_to_align_one` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `kernel_ex_table_type_reg_macro_emits_full_entry` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `nested_alternative_entries_match_gas_byte_for_byte` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `xsave_family_inline_asm_matches_gas_encoding` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `x87_and_descriptor_inline_asm_match_gas_encoding` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_immediate_accepts_hex_constant_expression` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `always_inline_asm_body_folds_immediate_operand` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `parallel_emit_still_reports_unencodable_asm` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `test_against_symbol_memory_matches_gas_encoding` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `m16_assembly_gets_elf32_and_i386_predefines` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `m16_c_input_emits_elf32_and_m32_still_hard_errors` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `inlined_jump_label_asm_goto_keeps_key_reloc_in_jump_table_only` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_mnemonic_named_static_inline_is_not_a_dce_root` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `byte_test_asm_emits_f6_not_f7` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `byte_cmp_asm_emits_80_and_38` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `epilogue_uses_trackable_rsp_restore_when_provable` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `epilogue_keeps_frame_base_restore_when_stack_proof_is_lost` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `epilogue_rsp_restore_runs_correct_with_and_without_windows` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `retpoline_external_thunk_routes_indirect_branches_to_kernel_thunks` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `aggregate_copy_omits_redundant_cld` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `std_in_inline_asm_keeps_the_direction_clear` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `indirect_branch_without_retpoline_flag_stays_plain` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `inlined_asm_goto_labels_in_dead_branch_do_not_block_const_if_folding` | \`fixtures/c/asm_goto_label_in_dead_branch.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_goto_label_defined_in_dead_block_survives_const_if_folding` | \`fixtures/c/asm_goto_label_defined_in_dead_block.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_mem_operand_call_uses_rip_relative_form` | \`fixtures/c/asm_direct_paravirt_call.c\` | compile | T0 |
| `tests/integration/c_asm.rs` | `asm_ir_constraint_out_of_i_range_uses_register` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_immediate_only_out_of_range_is_hard_error` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `unused_static_inline_asm_imm_body_not_emitted` | \`fixtures/c/static_inline_unused_asm_imm.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `asm_imm_offsetof_constant_survives_ssa` | \`fixtures/c/asm_imm_offsetof_const.c\` | cross-check | T0 |
| `tests/integration/c_asm.rs` | `legacy_ssse3_asm_uses_non_vex_encoding` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `avx2_three_op_shift_and_broadcast_encode_correctly` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `avx512_evex_zmm_and_mask_register_encode_correctly` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_immediate_c_integer_suffix_folds_to_number` | \`fixtures/c/asm_imm_c_suffix.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_asm.rs` | `asm_movw_imm_to_mem_emits_two_byte_immediate` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `symbolic_mem_with_register_base_matches_gas_bytes` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `symbolic_mem_with_register_base_emits_abs32_relocs` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `rip_relative_symbolic_mem_stays_pc32` | (inline) | compile | T0 |
| `tests/integration/c_asm.rs` | `symbolic_mem_with_register_base_resolves_absolute_in_exec_mode` | (inline) | run | T0 |
| `tests/integration/c_kernel.rs` | `arch_x86_wrapper_preserves_supported_kernel_flags` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `libdecnumber_combined_tu_compiles` | \`fixtures/gcc_tools/libdecnumber_combined.c\` | compile | T3 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `gcc_cc1plus_bootstrap_gate` | (inline) | compile | T3 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `strict_full_build_exports_required_kernel_gates` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `strict_kernel_scripts_reject_missing_artifacts` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kasan_stack_redzone_poison_unpoison` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kasan_global_redzone_padding` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `percpu_decl_compiles` | \`fixtures/c/percpu.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `percpu_access_runtime` | \`fixtures/c/percpu_access.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `percpu_full_support_compiles` | \`fixtures/c/percpu_full.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `percpu_offset_compiles` | \`fixtures/c/percpu_offset.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `fn_ptr_deref_decays_without_extra_load` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `static_compound_literal_init_stores_value_not_address` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `mno_sse_call_result_used_as_index_runtime` | \`fixtures/c/per_cpu_call_index.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_builtin_coverage_runtime` | \`fixtures/c/builtin_kernel_coverage.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_asm_instr_coverage_runtime` | \`fixtures/asm/asm_kernel_instr_coverage.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `static_key_maybe_compiles` | \`fixtures/c/skey_maybe.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `static_key_chain_compiles` | \`fixtures/c/skey_chain.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `static_key_decl_compiles` | \`fixtures/c/skey_decl.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_object_corpus_arch_x86_kernel` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_object_corpus_kernel_sched` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_object_corpus_lib` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `orc_consumer_objtool_strict_single_object` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `orc_consumer_function_boundaries_objtool` | \`fixtures/c/func_symbol_size.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kasan_runtime_out_of_bounds` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcsan_runtime_race_instrumentation` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcov_fuzzer_trace_cmp` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcov_fuzzer_trace_switch` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcov_fuzzer_8bit_counters` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcov_fuzzer_pc_table` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kcov_fuzzer_no_sanitize_interaction` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_kasan_inline_shadow_report_emitted` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `tsan_with_kasan_emits_both_checks` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kasan_store_check_on_postinc_deref_emitted` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kasan_aggregate_load_store_above_16_bytes` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_style_header_compiler_types_preprocess_e2e` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_style_header_rwonce_preprocess_e2e` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_style_header_autoconf_preprocess_e2e` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_style_header_graph_dependency_closure` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `kernel_opt_volatile_not_eliminated_at_o2` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_opt_barrier_prevents_reordering_at_o2` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `ftrace_modes_compile` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_code_model_data_symbols_bypass_got` | \`fixtures/c/kernel_code_model_data.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `export_symbol_typeof_redeclaration_matches_cyclic_struct_function` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `bug_table_pushsection_numeric_labels_survive_parallel_merge` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `stack_protector_canary_fail_call_needs_no_home_window` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `asm_goto_always_inline_body_inlines_and_folds_link_time_address` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `asm_label_in_moved_section_function_resolves_to_target_section` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `array_index_param_under_addressof_still_inlines` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `designated_string_init_of_char_array_field_terminates` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `cf_protection_emits_endbr64_after_patchable_prefix` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `asm_tos_output_and_input_share_one_register` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `typeof_operand_block_extern_does_not_leak_to_declarator` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `stmt_expr_block_extern_stays_global` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `forced_inline_in_loop_conditions_expands` | (inline) | cross-check | T0 |
| `tests/integration/c_kernel.rs` | `forced_inline_inside_stmt_expr_expands` | (inline) | cross-check | T0 |
| `tests/integration/c_kernel.rs` | `asm_body_call_guards_ext_homes` | (inline) | cross-check | T0 |
| `tests/integration/c_kernel.rs` | `section_previous_restores_prior_section` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `port_io_immediate_operand_keeps_immediate_text` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `builtin_constant_p_ternary_condition_is_decided_at_compile_time` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `builtin_constant_p_param_across_decl_init_inline_is_one` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `builtin_constant_p_ignores_switch_case_inlined_writes` | \`fixtures/c/builtin_constp_switch_case_write.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `builtin_constant_p_switch_case_value_guards` | \`fixtures/c/builtin_constp_switch_case_value.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `field_mask_guard_folds_for_multi_value_constant_mask` | \`fixtures/c/builtin_field_mask_multi_value.c\` | compile | T0 |
| `tests/integration/c_kernel.rs` | `field_mask_multi_value_guard_run_matches_gcc` | \`fixtures/c/builtin_field_mask_multi_value_run.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `cross_section_jump_out_of_exec_pushsection_carries_reloc` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `extable_parenthesized_numeric_labels_resolve` | (inline) | compile | T0 |
| `tests/integration/c_kernel.rs` | `sizeof_result_type_is_size_t_matches_gcc` | \`fixtures/c/sizeof_result_type_is_size_t.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `min_signedness_assert_with_auto_type_leaves_no_trap_reloc` | \`fixtures/c/min_auto_type_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `vruntime_strcmp_shape_leaves_no_trap_reloc_and_folds_to_gcc_signs` | \`fixtures/c/vruntime_strcmp_trap.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `const_return_static_stub_folds_and_kills_the_dead_loop` | \`fixtures/c/const_return_stub_dead_loop.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `is_enabled_false_early_return_drops_the_guarded_tail` | \`fixtures/c/is_enabled_early_return_tail.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `const_return_stub_guards_only_kill_the_dead_references` | \`fixtures/c/const_return_stub_trap_refs.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `const_store_forward_kills_dead_decl_uses_only` | \`fixtures/c/const_store_forward_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `discarded_pure_read_leaves_no_reference_while_effectful_arms_do` | \`fixtures/c/token_ctx_lock_discarded_read.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `global_init_addr_of_null_deref_is_constant` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `global_init_string_literal_cond_is_truthy` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `rodata_compound_literal_symbol_ref_emits_rela_rodata` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `global_init_addr_of_compound_array_member_chain` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_stringify_escapes_inner_literal_quotes` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_paren_funcptr_attr_declarator` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `asm_label_in_data_section_emitted_to_symtab` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `switch_jumptable_gated_by_pic` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `bitfield_const_encode_folds_traps_away` | \`fixtures/c/bitfield_const_encode_traps.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `bitfield_u8_encode_folds_under_kcov` | \`fixtures/c/bitfield_u8_encode_bits_kcov.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `static_inline_false_dead_branch_drops_symbol_under_kcov` | \`fixtures/c/dead_branch_static_inline_false_ref.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `once_key_asm_immediate_targets_mangled_static` | \`fixtures/c/once_key_asm_immediate_symbol.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `fallthrough_gnu_attr_double_underscore_is_recognized` | \`fixtures/c/fallthrough_gnu_attr_double_underscore.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `fallthrough_inside_macro_body_is_recognized` | \`fixtures/c/fallthrough_inside_macro_body.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `pp_if_short_circuit_matches_gcc_undef` | \`fixtures/c/pp_short_circuit_undef_and_builtins.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `has_attribute_accepts_reserved_identifier_spelling` | \`fixtures/c/has_attribute_double_underscore.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `same_tu_empty_void_call_is_absorbed_but_not_over_absorbed` | \`fixtures/c/empty_void_call_absorbed.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `dead_else_if_arm_is_collapsed_and_live_one_is_taken` | \`fixtures/c/dead_else_if_chain.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `implicit_fallthrough_matches_gcc_shape_by_shape` | \`fixtures/c/fallthrough_gcc_parity_shapes.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `block_scoped_const_does_not_leak_out_of_its_block` | \`fixtures/c/const_shadow_scope.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `named_struct_field_may_share_a_typedef_name` | \`fixtures/c/named_struct_field_named_like_typedef.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `short_circuit_guards_only_kill_the_side_that_is_never_evaluated` | \`fixtures/c/shortcircuit_guard_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `inlined_stmt_expr_in_condition_folds_to_the_gcc_reference` | \`fixtures/c/inlined_se_tail_const_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `designated_array_index_const_shift_initializer_kept` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `static_local_designated_sparse_array_dim_is_max_index_plus_one` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `custom_section_pointer_from_array_name_emits_reloc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `compound_literal_key_does_not_expand_recursive_struct_graph` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `paren_wrapped_function_pointer_declarator` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `static_alias_does_not_emit_duplicate_definition` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `extern_alias_is_registered_as_external` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `is_enabled_false_guarded_tail_behind_negated_helper_is_dropped` | \`fixtures/c/is_enabled_false_negated_helper.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_runtime_const_pushsection_reloc_shape` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_kernel.rs` | `kernel_empty_tu_has_no_empty_rela_sections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_ptr_func_decl_compiles` | \`fixtures/c/attr_ptr.c\` | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `attr_propagation_compiles_and_runs` | \`fixtures/c/attr_propagation.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_fold_table_widths_run_returns_zero` | \`fixtures/c/d3_builtin_fold_table_widths.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `object_size_builtin_run_returns_zero` | \`fixtures/c/objsize2.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_object_size_fortify_run_returns_zero` | \`fixtures/c/obj_size.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `object_size_matrix_matches_gcc` | \`fixtures/c/builtin_object_size_matrix.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `object_size_matrix_stable_across_opt_levels` | \`fixtures/c/builtin_object_size_matrix.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `object_size_fortify_extern_has_no_panic_ref` | \`fixtures/c/builtin_object_size_fortify_extern.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `object_size_fortify_member_array_has_no_warn_ref` | \`fixtures/c/builtin_object_size_fortify_member.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `sizeof_constexpr_folds_fortify_dead_check` | \`fixtures/c/sizeof_constexpr_dead_check.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `builtin_apply_return_run_returns_zero` | \`fixtures/c/apply_ret.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_prefetch_compiles` | \`fixtures/c/prefetch.c\` | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_constant_p_full_run_returns_zero` | \`fixtures/c/constp.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_constant_p_source_local_under_kcov` | \`fixtures/c/constp.c\` \`fixtures/c/kcov_runtime_stub.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `types_compatible_p_table_matches_gcc` | \`fixtures/c/types_compatible_table.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `types_compatible_p_known_gaps` | \`fixtures/c/types_compatible_table.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `builtin_clear_cache_compiles` | \`fixtures/c/builtin_clear_cache.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_shift_overflow_run_returns_zero` | \`fixtures/c/builtin_shift_overflow.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_cpu_compiles` | \`fixtures/c/builtin_cpu.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_m12_extra_run_returns_zero` | \`fixtures/c/builtins_misc.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_expect_nonzero_p_run_returns_zero` | \`fixtures/c/builtin_expect_nonzero.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_rotate_clrsb_run_returns_zero` | \`fixtures/c/rotate.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_strcasecmp_run_returns_zero` | \`fixtures/c/strcasecmp.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_file_line_func_run_returns_zero` | \`fixtures/c/file_line.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_classify_compat_run_returns_zero` | \`fixtures/c/classify.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_choose_full_run_returns_zero` | \`fixtures/c/choose.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `unknown_builtin_is_hard_error_e0018` | \`fixtures/errors/unk_builtin.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_cleanup_compile_and_run` | \`fixtures/c/attr_cleanup.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_cleanup_at_kernel_opt_level` | \`fixtures/c/attr_cleanup.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_compile_and_run` | \`fixtures/c/attr_clones.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `target_clones_links_dynamically_with_codegen_resolver` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_no_sanitize_compile_and_run` | \`fixtures/c/attr_nosan.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_no_trailing_underscore_alias` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_copy_returns_nonnull_compile_and_run` | \`fixtures/c/attr_copy.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_copy_full_symbol_alias` | \`fixtures/c/attr_copy_full.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_returns_nonnull_runtime_check` | \`fixtures/c/attr_returns_nonnull.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_nonnull_params_fold_inlined_guards_but_keep_nullable_params` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `format_attr_warns_on_missing_arg` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `format_attr_comprehensive_no_warn` | \`fixtures/c/format_attr_full.c\` | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `format_attr_type_mismatch_warns` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `format_attr_gnu_printf_spelling` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `format_attr_scanf_non_pointer_warns` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `compiler_builtin_atomic_call_is_not_implicit_function_error` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `m15_builtin_fold` | \`fixtures/c/builtin_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `math_builtin_copysign_libc` | \`fixtures/c/math_builtin_copysign.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `math_builtin_libm_forwarding` | \`fixtures/c/math_builtin_libm.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_retain_compiles_and_runs` | \`fixtures/c/attr_retain.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_used_compiles_and_runs` | \`fixtures/c/attr_used.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_flatten_compiles_and_runs` | \`fixtures/c/attr_flatten.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_flatten_comprehensive_at_all_opt_levels` | \`fixtures/c/attr_flatten_full.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_flatten_asm_no_call_to_inlined` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_ifunc_symbols` | \`fixtures/c/attr_target_clones.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_select_resolver_dispatch_order` | \`fixtures/c/attr_target_clones_select.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_resolver_bits_come_from_cpu_isa_table` | \`fixtures/c/attr_target_clones.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `target_clones_runtime_resolves_to_non_default_variant` | \`fixtures/c/attr_target_clones_selected.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_ifunc_behavior_selects_non_default` | \`fixtures/c/attr_target_clones_ifunc_behavior.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_cpu_builtin_is_real_implementation` | \`fixtures/c/attr_target_clones_cpu_builtin.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_cpu_supports_matrix_matches_gcc` | \`fixtures/c/attr_target_clones_cpu_matrix.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_cpu_is_model_names_match_gcc` | \`fixtures/c/attr_target_clones_cpu_is_matrix.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_target_clones_cpu_indicator_classify_ids_come_from_classify_table` | \`fixtures/c/attr_target_clones_cpu_is_matrix.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `target_clones_builtin_linker_static_binds_default_and_announces` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `cpu_builtin_supports_runs_under_builtin_linker_static` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_deprecated_compiles_and_runs` | \`fixtures/c/attr_deprecated.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_ctor_priority_orders_correctly` | \`fixtures/c/attr_ctor_priority.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_builtin_dbg_compiles_and_runs` | \`fixtures/c/builtin_dbg.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m23_attr_retain_used_compiles_and_runs` | \`fixtures/c/attr_retain_used.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_builtin_trap_emits_ud2` | \`fixtures/c/builtin_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_builtin_debugtrap_emits_int3` | \`fixtures/c/builtin_debugtrap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_builtin_unreachable_emits_ud2` | \`fixtures/c/builtin_unreachable.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_lowlevel_builtins_runtime` | \`fixtures/c/builtin_lowlevel.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_runtime` | \`fixtures/c/attr_alias.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_symbol_exists` | \`fixtures/c/attr_alias.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_warning_emits_warning` | \`fixtures/c/attr_warning_call.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_error_emits_error` | \`fixtures/c/attr_error_call.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_ifunc_with_builtin_linker` | \`fixtures/c/attr_ifunc.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_ifunc_symbol_type_is_ifunc` | \`fixtures/c/attr_ifunc.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_ctor_priority_compiles` | \`fixtures/c/attr_ctor_priority.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_target_missing_compiles` | \`fixtures/c/attr_alias_invalid.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_var_runtime` | \`fixtures/c/attr_alias_var.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_var_symbol_exists` | \`fixtures/c/attr_alias_var.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_alias_static_module_device_table_is_local` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_alias_weak_runtime` | \`fixtures/c/attr_alias_weak.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_retain_symbol_exists` | \`fixtures/c/attr_retain.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_used_symbol_exists` | \`fixtures/c/attr_used.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_deprecated_emits_warning` | \`fixtures/c/attr_deprecated_call.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m27_attr_ctor_priority_invalid_compiles` | \`fixtures/c/attr_ctor_priority_invalid.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `wcs_builtins_forward_to_libc` | \`fixtures/c/wcs.c\` | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `m3_2_attributes` | \`fixtures/c/attrs.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `builtin_typedefs_size_ptrdiff` | \`fixtures/c/builtin_typedefs.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `c11_atomic_macros_hosted_compile_and_run` | \`fixtures/c/c11_atomic_macros.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `c11_atomic_freestanding_no_atomics` | \`fixtures/c/c11_atomic_freestanding.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `c11_atomic_lock_free_macros` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `atomic_fence_builtins_run` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `atomic_fetch_nand_run` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `atomic_test_and_set_clear_run` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_tas_clear_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_tas_clear_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `atomic_is_lock_free_run` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_is_lock_free_cross` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_is_lock_free_cross` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `sync_legacy_builtins_run` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_fetch_nand_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_fetch_nand_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_fence_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_fence_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_builtins_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_builtins_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_prefetch_emits_instructions` | \`fixtures/c/prefetch_test.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `builtin_nonzero_p_compiles` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_expect_with_probability_compiles` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `c11_atomic_struct_compile_and_run` | \`fixtures/c/c11_atomic_struct.c\` | run | T0 |
| `tests/integration/c_attr_builtin.rs` | `math_builtin_sqrt_inline_sse` | \`fixtures/c/math_builtin_sqrt.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `math_builtin_rounding_inline_sse` | \`fixtures/c/math_builtin_rounding.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `math_builtin_fmin_fmax_inline_sse` | \`fixtures/c/math_builtin_fmin_fmax.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `aarch64_atomic_builtins_asm_output` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `riscv64_atomic_builtins_asm_output` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `m27_static_chain_compiles` | \`fixtures/c/builtin_static_chain.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `m3_6_builtins` | \`fixtures/c/builtins.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_hot_pure_optimization_hints_match_gcc` | \`fixtures/c/attr_hot_pure.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_mode_integer_and_fp_modes_match_gcc` | \`fixtures/c/attr_mode.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_transparent_union_and_visibility_opts_match_gcc` | \`fixtures/c/attr_transparent_union.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `attr_malloc_family_decls_keep_external_linkage` | \`fixtures/c/attr_malloc.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `format_attr_decl_keeps_call_site_and_linkage` | \`fixtures/c/format_attr.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `format_attr_arguments_fold_constant_expressions` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `format_attr_arith_arg_still_catches_real_mismatch` | (inline) | compile | T0 |
| `tests/integration/c_attr_builtin.rs` | `builtin_misc_expand_fully_without_dangling_refs` | \`fixtures/c/builtin_misc.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `builtin_string_lowers_to_libc_entries_not_builtin_names` | \`fixtures/c/builtin_string.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_attr_builtin.rs` | `sync_atomic_builtins_full_surface_match_gcc` | \`fixtures/c/sync_atomic.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `static_assert_accepts_const_local_with_constant_initialiser` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `static_assert_rejects_runtime_variable` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `failed_static_assert_is_a_hard_error` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `typeof_cast_in_statement_expression_parses` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `hosted_stdio_header_parses` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `typeof_struct_member_and_def_field_pattern` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `typeof_struct_compiles` | \`fixtures/c/typeof_struct.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `auto_type_decl_compiles` | \`fixtures/c/auto_type.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `static_assert_offsetof_compiles` | \`fixtures/c/sassert_off.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `div_round_up_macro_expands` | \`fixtures/c/div_round_up.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `gnu_elvis_operator_compiles` | \`fixtures/c/elvis.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `current_thread_info_macro_compiles` | \`fixtures/c/thread_info.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `nofail_stringify_compiles` | \`fixtures/c/stringify.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `typeof_generic_read_once_compiles` | \`fixtures/c/typeof_generic.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_constexpr_static_compile_and_run` | \`fixtures/c/c23_constexpr_static.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_constexpr_function_compile_and_run` | \`fixtures/c/c23_constexpr.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `dM_flag_emits_all_macros` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `include_macro_expansion` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `stringify_after_paste` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `paint_blue_survives_argument_substitution_and_paste` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `pragma_family_compile_and_run` | \`fixtures/c/pragma_fam.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `pragma_operator_compile_and_run` | \`fixtures/c/pragma_op.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `gcc_system_header_compile_and_run` | \`fixtures/c/system_header.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `static_assert_stringification_succeeds` | \`fixtures/c/sassert_msg.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `stdatomic_macros_hosted` | \`fixtures/c/atomic.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m19_counter_in_function_macro` | \`fixtures/c/counter_in_macro.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m19_va_opt_empty_and_nonempty` | \`fixtures/c/va_opt.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m19_predefined_macros_available` | \`fixtures/c/predefined_macros.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `base_file_macro_available` | \`fixtures/c/base_file.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `include_level_macro_available` | \`fixtures/c/include_level_inner.h\` \`fixtures/c/include_level.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `timestamp_macro_available` | \`fixtures/c/timestamp.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m19_pragma_locale_accepted` | \`fixtures/c/pragma_locale.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_elifdef_elifndef_runs` | \`fixtures/c/elifdef.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_has_macros_c23_runs` | \`fixtures/c/has_macros.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_embed_limit_prefix_suffix_runs` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_embed_if_empty_runs` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_has_embed_selects_branch` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_pragma_once_dedupes_include` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_include_next_chain` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `m26_char16_char32_compiles_and_runs` | \`fixtures/c/char16_char32.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `fenv_pragma_parses_without_error` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `m3_4_typeof` | \`fixtures/c/typeof.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_alignas` | \`fixtures/c/c23_alignas.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `has_extension_macro` | \`fixtures/c/has_extension.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_constexpr_var` | \`fixtures/c/c23_constexpr_var.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_constexpr_var_error` | \`fixtures/c/c23_constexpr_var_error.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_fallthrough_nodiscard_compile_and_run` | \`fixtures/c/c23_fallthrough_nodiscard.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_nodiscard_warn_emits_w0401` | \`fixtures/c/c23_nodiscard_warn.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_bool` | \`fixtures/c/c23_bool.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_brace_init` | \`fixtures/c/c23_brace_init.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_enum_under` | \`fixtures/c/c23_enum_under.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_has_c_attribute` | \`fixtures/c/c23_has_c_attribute.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_nullptr` | \`fixtures/c/c23_nullptr.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_printf_b` | \`fixtures/c/c23_printf_b.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_static_assert` | \`fixtures/c/c23_static_assert.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_thread_local` | \`fixtures/c/c23_thread_local.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_typeof_unqual` | \`fixtures/c/c23_typeof_unqual.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `preprocess_only_with_output_file` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `preprocess_only_stdout` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `ms_pragma_accepted_noop` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `error_message_after_macro_expansion` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `error_in_header_carries_header_source_line_regression` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `macro_backtrace_limit_configurable` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `sequential_alias_calls_do_not_consume_macro_depth` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `hex_float_syntax_ok` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `hex_float_run_returns_zero` | \`fixtures/c/hex_float.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `line_directive_syntax_ok` | \`fixtures/c/line_directive.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `gnu_range_init_syntax_ok` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `gnu_range_init_run_returns_zero` | \`fixtures/c/gnu_range_init.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c99_std_macros_syntax_ok` | \`fixtures/c/c99_std_macros.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `inttypes_format_macros_defined` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `errno_constants_defined` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c99_unicode_ident_syntax_ok` | \`fixtures/c/c99_unicode_ident.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c99_unicode_ident_run_returns_zero` | \`fixtures/c/c99_unicode_ident.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `signal_constants_defined` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `tgmath_macros_defined` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_stdc_version_value` | \`fixtures/c/c23_stdc_version.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c11_stdnoreturn_stdalign_macros` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c11_stdalign_macros_c11_mode` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c11_std_compliance_macros` | \`fixtures/c/c11_std_compliance_macros.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `hosted_iec559_iso10646_macros` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `offsetof_macro_via_builtin` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `offsetof_member_path_accepts_array_subscripts` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `offsetof_subscript_mismatch_is_still_reported` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `has_feature_known_features` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_variadic_macro_no_leading_param` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c11_anonymous_struct_union_members` | \`fixtures/c/c11_anonymous_member.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_char8_t_type` | \`fixtures/c/c23_char8_t.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_constexpr_variables` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_std_attributes_effect` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_alignas_in_struct` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_enum_underlying_type` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_stdbit_macros` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_digraphs_compile_and_run` | \`fixtures/c/c89_digraphs.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_digraphs_preprocess` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_trigraphs_compile_and_run` | \`fixtures/c/c89_trigraphs.c\` | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_trigraphs_preprocess` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_trigraphs_not_in_strings` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c89_trigraphs_disabled_by_default` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c99_restrict_compile_and_run` | \`fixtures/c/c99_restrict.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c11_noreturn_compile_and_run` | \`fixtures/c/c11_noreturn.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_attributes_compile_and_run` | \`fixtures/c/c23_attributes.c\` | run | T0 |
| `tests/integration/c_pp_c23.rs` | `openmp_parallel_for_pragma` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `pragma_simd` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `openmp_simd_pragma` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `constant_builtin_and_static_assert_pass_through_typed_ir` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `float_builtin_macros_defined` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `m1_3_preprocessor` | \`fixtures/c/preproc.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c11_std_headers_compat_macros_compile` | \`fixtures/c/c11_std_headers.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `stmt_expr_auto_type_matches_gcc` | \`fixtures/c/stmt_auto.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `stmt_expr_typeof_matches_gcc` | \`fixtures/c/stmt_typeof.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `forced_include_comment_header_matches_gcc` | \`fixtures/c/comment.h\` | compile | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `bitint_literal_suffix_wb_uwb_compiles_and_runs` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `bitint_literal_suffix_evaluated_in_if_conditional` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `c23_extended_float_types_and_suffixes` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `pp_if_uintmax_arithmetic` | \`fixtures/c/pp_if_uintmax.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_pp_c23.rs` | `c23_stdfloat_h_typedefs_compile_and_run` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `define_directive_inside_macro_arguments` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `cross_boundary_macro_chain_needs_iterative_rescan` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `object_like_macro_paste_in_replacement` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `variadic_comma_elision_keeps_args_separate` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `va_args_inserted_text_not_parameter_substituted` | (inline) | run | T0 |
| `tests/integration/c_pp_c23.rs` | `e_output_emits_linemarkers_and_p_suppresses_them` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `gnu_linemarker_sets_line_and_file` | (inline) | compile | T0 |
| `tests/integration/c_pp_c23.rs` | `fpreprocessed_stops_macro_processing` | (inline) | compile | T0 |
| `tests/integration/c_pp_cache.rs` | `preproc_include_cache_shares_only_files_that_ignore_identity_macros` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_gp_path` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_overflow_path` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_double_path` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_double_overflow` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_no_external_symbols` | (inline) | compile | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_fixture_compiles` | \`fixtures/c/va_arg.c\` | compile | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_x86_64_long_double` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_list_as_function_param` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_list_pointer_deref` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_list_struct_member` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_va_copy_independence` | \`fixtures/c/va_arg/va_copy.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_struct_mixed` | \`fixtures/c/va_arg/struct_mixed.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_long_double_struct` | \`fixtures/c/va_arg/long_double.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_list_param_fixture` | \`fixtures/c/va_arg/va_list_param.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_aggregate_direct` | \`fixtures/c/va_arg/aggregate_va_arg.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_xmm_reg_count_not_eightbyte_count` | \`fixtures/c/va_arg/xmm_reg_count_not_eightbyte_count.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_align32_vector_memory` | \`fixtures/c/va_arg/align32_vector_mem.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_agg_via_va_list_param` | \`fixtures/c/va_arg/agg_via_va_list_param.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_int128_gp_boundary_no_split` | \`fixtures/c/va_arg/int128_gp_boundary_no_split.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_int128_via_va_list_param` | \`fixtures/c/va_arg/int128_via_va_list_param.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_int128_global_valist` | \`fixtures/c/va_arg/int128_global_valist.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_int128_loop_local_full_width` | \`fixtures/c/va_arg/int128_loop_local_full_width.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_copy_advanced_forms` | \`fixtures/c/va_arg/va_copy_advanced.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_double_precision` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `non_x86_qemu_runtime_va_arg` | (inline) | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_list_sse_compiles` | \`fixtures/smoke/va_list.c\` | compile | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_sseup_shares_one_slot` | \`fixtures/c/va_arg/sseup_shares_one_slot.c\` | run | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_sse_vs_sseup_slot_layout` | \`fixtures/c/va_arg/sse_vs_sseup_slot_layout.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mixed_sse_pipeline_named` | \`fixtures/c/va_arg/mixed_sse_pipeline_named.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mixed_sse_via_valist_param` | \`fixtures/c/va_arg/mixed_sse_via_valist_param.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_global_valist_sse_agg` | \`fixtures/c/va_arg/global_valist_sse_agg.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_vacopy_sse_agg` | \`fixtures/c/va_arg/vacopy_sse_agg.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_int128_sse_interleave` | \`fixtures/c/va_arg/int128_sse_interleave.c\` | cross-check | T0 |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mix_m128_shared_slot_cross_tu_gcc_interop` | \`fixtures/c/va_arg_mix/m128_shared_slot_callee.c\` \`fixtures/c/va_arg_mix/m128_shared_slot_caller.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mix_int128_11named_cross_tu_gcc_interop` | \`fixtures/c/va_arg_mix/int128_11named_callee.c\` \`fixtures/c/va_arg_mix/int128_11named_caller.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mix_ld80_vararg_cross_tu_gcc_interop` | \`fixtures/c/va_arg_mix/ld80_vararg_callee.c\` \`fixtures/c/va_arg_mix/ld80_vararg_caller.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mix_ld80_namedparam_cross_tu_gcc_interop` | \`fixtures/c/va_arg_mix/ld80_namedparam_callee.c\` \`fixtures/c/va_arg_mix/ld80_namedparam_caller.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_mix_ild_param_cross_tu_gcc_interop` | \`fixtures/c/va_arg_mix/ild_param_callee.c\` \`fixtures/c/va_arg_mix/ild_param_caller.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_vla_agg_via_va_arg_matches_gcc_at_all_levels` | \`fixtures/c/va_arg/vla_agg_via_va_arg.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_abi_vararg.rs` | `va_arg_prologue_omits_xmm_under_mno_sse` | (inline) | compile | T0 |
| `tests/integration/c_abi_vararg.rs` | `complex_ld_struct_by_value_and_va_arg` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `debug_sections_emitted_with_g_flag` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `sanitizer_metadata_section_emitted` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `eh_frame_with_frame_pointer` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `global_asm_exports_symbol` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `btf_section_contains_struct_kind` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `eh_frame_larger_than_cie_only` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `patchable_entry_function_sections_keep_prefix` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `section_concat_attribute_compiles` | \`fixtures/c/section.c\` | compile | T0 |
| `tests/integration/c_link_debug.rs` | `orc_unwind_sections_not_emitted_by_dcc` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `orc_sections_not_emitted_when_unwind_tables_disabled` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `func_symbol_size_non_zero_for_defined_functions` | \`fixtures/c/func_symbol_size.c\` | compile | T0 |
| `tests/integration/c_link_debug.rs` | `exec_elf_has_symtab` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `sanitizer_large_asan_uses_libasan_generic_symbols` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `cmath_pass_through_emits_external_symbols` | \`fixtures/c/cmath.c\` | compile | T0 |
| `tests/integration/c_link_debug.rs` | `setjmp_x86_64_fixture_compiles` | \`fixtures/c/setjmp.c\` | compile | T0 |
| `tests/integration/c_link_debug.rs` | `setjmp_x86_64_eh_frame_has_cfi_ops` | \`fixtures/c/setjmp.c\` | compile | T0 · cfg(target_arch = "x86_64") |
| `tests/integration/c_link_debug.rs` | `wchar_libc_fixture_runs` | \`fixtures/c/wchar.c\` | cross-check | T0 |
| `tests/integration/c_link_debug.rs` | `signal_libc_fixture_runs` | \`fixtures/c/signal.c\` | cross-check | T0 |
| `tests/integration/c_link_debug.rs` | `sigaction_sigaltstack_fixture_compiles` | (inline) | cross-check | T0 · cfg(target_arch = "x86_64") |
| `tests/integration/c_link_debug.rs` | `et_exec_external_symbol_no_panic` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `m1_4_elf_format` | \`fixtures/c/elf.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `tls_model_codegen` | \`fixtures/c/tls_model_codegen.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `m3_7_weak_symbols` | \`fixtures/c/weak.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `symbol_resolve_nm_verification` | \`fixtures/c/symbol_resolve.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `m3_8_visibility` | \`fixtures/c/visibility.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `m3_9_tls` | \`fixtures/c/tls.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `m3_11_got_func_addr` | \`fixtures/c/got_func.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `comdat_weak_functions` | \`fixtures/c/comdat_weak.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `weak_attribute_spellings_all_emit_stb_weak` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `function_typed_declaration_list_defines_no_storage` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `extern_redeclaration_after_definition_keeps_definition` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `block_scope_extern_takes_address_emits_undefined_reference` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `cet_ibt_plt_sec_and_gnu_property_sections` | (inline) | run | T0 |
| `tests/integration/c_link_debug.rs` | `cet_no_ibt_plt_sec_empty` | (inline) | run | T0 |
| `tests/integration/c_link_debug.rs` | `bind_now_plt_got_section` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `ms_declspec_dllimport_dllexport` | (inline) | run | T0 |
| `tests/integration/c_link_debug.rs` | `elf64_symtab_matches_gabi_layout` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `gnu_hash_section_content_valid` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `eh_frame_hdr_content_has_fde` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `ifunc_resolver_runtime` | \`fixtures/c/attr_target_clones_ifunc_behavior.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `relro_pie_has_gnu_relro_segment` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `bind_now_dynamic_has_bind_now_flag` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `symver_directive_compiles` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `build_id_sha1_creates_note_section` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `dwarf_addr2line_resolves_function_name` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `dwarf_debug_line_section_has_content` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `btf_full_contains_source_types` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `dwarf_debug_str_contains_function_names` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `compress_debug_zlib_cli_accepted` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `compress_debug_zstd_linker_cli_accepted` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `compress_debug_none_preserves_uncompressed` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `stack_clash_protection` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `short_wchar_mode` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `dwarf_debug_info_generation` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `elf_section_types_init_fini_array` | \`fixtures/c/init_fini_array.s\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `comdat_group_elf_output` | \`fixtures/cpp/comdat_test.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `file_prefix_map_remaps_paths` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `symver_end_to_end` | \`fixtures/c/symver_e2e.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `comdat_group_gcc_inline_asm_section` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `comdat_aarch64_object_compiles` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `comdat_riscv64_object_compiles` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `elf32_symtab_matches_gabi_layout` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `visibility_attr_elf_symbols` | \`fixtures/c/visibility_attr.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `pie_builtin_linker_emits_interp_segment` | (inline) | run | T0 |
| `tests/integration/c_link_debug.rs` | `pie_builtin_linker_return_42` | (inline) | run | T0 |
| `tests/integration/c_link_debug.rs` | `builtin_linker_cleans_tmp_objs_on_failure` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `dwarf_readelf_debug_info_parseable_cu_header` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `btf_section_has_valid_header_magic` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `comdat_group_constants_defined` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `vdso_auto_detect_and_embed` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `vdso_embed_note_section_verification` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `btf_qualifier_records_and_strtab_track_qualified_declarations` | \`fixtures/c/btf_qualifiers.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `cfi_directives_survive_asm_text_and_eh_frame_chain` | \`fixtures/c/cfi_directives.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `shf_merge_strings_flags_and_payload_are_read_from_section_headers` | \`fixtures/c/shf_merge_strings.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `tls_model_attr_fixture_lays_out_tbss_and_emits_tlsdesc_on_a64` | \`fixtures/c/tls_model_attr.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `wcs_libc_call_passes_through` | (inline) | compile | T0 |
| `tests/integration/c_link_debug.rs` | `target_clones_link_mode_is_announced_on_both_paths` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `target_clones_libc_links_via_host_cc_and_builtin_failure_is_attributed` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `undefined_symbol_refs_are_notype_like_gas` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `undefined_data_refs_are_notype_size_zero` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `static_inline_functions_are_local_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `gnu_stack_note_section_matches_gas` | \`fixtures/c/shf_merge_strings.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `shared_library_is_loadable_and_exports_symbols` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `shared_library_leaves_undefined_symbols_for_runtime_binding` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `whole_archive_applies_to_explicit_archive_paths` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_link_debug.rs` | `builtin_linker_rejects_shared_output` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `int128_mul_div_mod_reach_machine_codegen` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_hello_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_ir_add_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_if_while_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_nested_sret_cross_compile` | \`fixtures/c/aarch64_nested_sret.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_tls_cross_compile` | \`fixtures/c/aarch64_tls.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_float_call_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_hello_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_float_call_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_ir_global_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mips_hello_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mips_if_while_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `arm_hello_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `arm_if_while_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mips64_hello_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cargo_config_has_musl_static_linking` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `non_x86_c_mode_produces_valid_elf` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_cross_call_runs_under_qemu` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `aarch64_vector_expression_codegen_covers_non_binop_paths` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `non_x86_qemu_runtime_matrix_runs_when_available` | (inline) | run | T0 |
| `tests/integration/c_cross.rs` | `non_x86_qemu_runtime_hello` | (inline) | run | T0 |
| `tests/integration/c_cross.rs` | `non_x86_qemu_runtime_control_flow` | (inline) | run | T0 |
| `tests/integration/c_cross.rs` | `non_x86_qemu_runtime_aggregate_abi` | (inline) | run | T0 |
| `tests/integration/c_cross.rs` | `aarch64_hfa_abi_compile_and_elf_structure` | \`fixtures/c/hfa_aarch64.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_hfa_abi_compile_and_elf_structure` | \`fixtures/c/hfa_riscv64.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `non_x86_asm_no_result_zero_warning_in_s_mode` | \`fixtures/asm/asm_non_x86_preserve.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `unsupported_target_arch_rejected` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `windows_darwin_triple_object_format` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `windows_msvc_output_is_coff` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mips_arm_elf32_object_reader_accepts` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `windows_msvc_coff_object_reader_accepts` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `windows_msvc_output_is_pe_executable` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `stack_clash_protection_non_x86` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mavx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_cet` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_apx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_default_none` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_verbose_output_shows_features` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_sync_legacy_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_sync_legacy_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_tls_cross_compile` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `fno_flags_accepted` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `target_clones_resolver_code_generation` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `target_clones_resolver_vaddr_patching` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_tls_local_exec_compiles` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `aarch64_sve_asm_basic` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `static_local_cross_function_independence` | (inline) | run | T0 |
| `tests/integration/c_cross.rs` | `riscv64_cross_call_preserves_ra` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `c_ld_implicit_truncate_gcc_cross_check` | \`fixtures/c/ld_implicit_truncate.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_static_agg_by_value_gcc_cross_check` | \`fixtures/c/static_agg_by_value.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_small_agg_rvalue_delivery_gcc_cross_check` | \`fixtures/c/small_agg_rvalue_delivery.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_agg_member_of_inline_temp_gcc_cross_check` | \`fixtures/c/agg_member_of_inline_temp.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_bswap_high_reg_rex_b_gcc_cross_check` | \`fixtures/c/bswap_high_reg_rex_b.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_offsetof_runtime_subscript_gcc_cross_check` | \`fixtures/c/offsetof_runtime_subscript.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_agg_param_reg_stack_split_gcc_cross_check` | \`fixtures/c/agg_param_reg_stack_split.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_array2d_global_stride_gcc_cross_check` | \`fixtures/c/array2d_global_stride.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_agg_wide_value_load_gcc_cross_check` | \`fixtures/c/agg_wide_value_load.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_complex_component_conv_cross_tu_gcc_interop` | \`fixtures/c/complex_component_conv_provider.c\` \`fixtures/c/complex_component_conv_consumer.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `c_nested_loops_run_gcc_cross_check` | \`fixtures/c/nested_loops_run.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `aarch64_hfa_asm_output_has_all_functions` | \`fixtures/c/hfa_aarch64.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_hfa_asm_output_has_all_functions` | \`fixtures/c/hfa_riscv64.c\` | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mno_avx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mavx2_implies_avx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mavx512f_implies_avx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mfma_implies_avx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mavxvnni_implies_avx` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_mno_avxvnni` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_avx10_256` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cpu_feature_cli_avx10_512` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `apx_egpr_reg_parse` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `march_x86_64_v3_enables_avx2` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `riscv64_tls_asm_output` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_aarch64_predefined_macros` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_arm_predefined_macros` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_mips_predefined_macros` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_riscv64_predefined_macros` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_no_x86_macros_on_arm` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `cross_compile_elf_machine_headers` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `march_cli_parsing` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mtune_cli_parsing` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `mcpu_cli_parsing` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `march_native_detects_features` | (inline) | compile | T0 |
| `tests/integration/c_cross.rs` | `arm_member_offset_aarch64_addresses_members_at_exact_offsets` | \`fixtures/c/arm_member_offset.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `riscv_d_extension_emits_double_precision_ops_per_function` | \`fixtures/c/riscv_d_extension.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `naked_nonx86_bodies_skip_prologue_and_auto_return` | \`fixtures/c/naked_nonx86.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `arm32_member_offset_reads_use_exact_fp_immediates` | \`fixtures/c/arm_member_offset.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_cross.rs` | `stack_only_targets_never_silently_ignore_register_homes` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `md_dependency_file_lists_includes` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `dep_file_uses_backslash_continuations` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `dep_file_mp_emits_phony_targets` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `sanitizer_prologue_in_all_functions` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `host_wrapper_fixdep_failure_does_not_write_stub_depfile` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `gcc_poison_compile_and_run` | \`fixtures/c/gcc_poison.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_division_by_zero` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_shift_overflow` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_vla` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_null_dereference` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_alignment_violation` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_runtime_float_cast` | (inline) | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_shift_guard_and_metadata` | \`fixtures/c/ubsan_shift_guard.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `ubsan_shift_kernel_abi_runtime` | \`fixtures/c/ubsan_shift_kernel_abi.c\` | sanitize | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `hwasan_software_tag_path` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `unknown_sanitizer_negative_diagnostic` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `m15_bounds_check_inrange` | \`fixtures/c/bounds_check.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `m15_bounds_check_oob_diag` | \`fixtures/c/bounds_check_oob.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `sanitizer_host_link_adds_runtime_flags` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `m27_fortify_memcpy_chk_links_correctly` | \`fixtures/c/builtin_fortify_chk.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `pch_create_then_include_compiles_and_runs` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `pch_missing_include_warns_and_compiles` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `pch_create_write_failure_warns_and_compiles` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `pch_create_preproc_error_warns_without_pch` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `ubsan_vla_bound_check_emitted` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `ubsan_null_deref_check_emitted` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `ubsan_float_cast_check_emitted` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `tsan_only_emits_tsan_access` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `m3_10_stack_canary` | \`fixtures/c/stack_canary.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `bitfield_rmw_canary` | \`fixtures/c/bitfield_rmw_canary.c\` | run | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `pch_negative_corrupted_content` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `pch_negative_write_failure_snapshot` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `fixdep_unescape_paths_with_spaces` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `fixdep_skips_mp_phony_targets` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `depfile_backslash_continuation_with_escaped_paths` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `stack_guard_reg_gs` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `incremental_first_compile_produces_object` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `incremental_second_compile_skipped` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `incremental_source_change_triggers_recompile` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `incremental_flag_change_triggers_recompile` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `incremental_without_flag_always_compiles` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `incremental_cli_flag_parsing` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `hwasan_mte_aarch64_asm_instructions` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `hwasan_mte_aarch64_addg_asm` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `hwasan_mte_aarch64_stg_asm` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `sanitizer_builtin_pie_records_runtime_needed` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `pch_negative_hash_mismatch_with_define` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `pch_negative_version_incompatibility` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `fixdep_skips_hash_comments_in_depfile` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `m_flag_outputs_deps_to_stdout_includes_system_headers` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `mm_flag_outputs_deps_excludes_system_headers` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `mmd_excludes_isystem_headers_from_depfile` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `fixdep_file_open_failure_exits_nonzero` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `mq_flag_quotes_dollar_in_target` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `m_flag_with_mf_writes_to_file` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `gcov_profile_fixture_emits_gcno_and_counts_blocks` | \`fixtures/c/profile_gcov.c\` | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `mt_flag_uses_literal_target` | (inline) | compile | T0 |
| `tests/integration/c_sanitizer.rs` | `sanitizer_wrapped_lvalue_keeps_late_frame_budget` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/c_sanitizer.rs` | `asan_prologue_poison_preserves_incoming_args` | (inline) | compile | T0 · cfg(all(unix, not(target_os = "macos"))) |
| `tests/integration/c_sanitizer.rs` | `asan_stack_poison_does_not_flag_live_slots` | (inline) | compile | T0 · cfg(all(unix, not(target_os = "macos"))) |
| `tests/integration/c_sanitizer.rs` | `asan_aggregate_member_assign_store_addr` | (inline) | compile | T0 · cfg(all(unix, not(target_os = "macos"))) |
| `tests/integration/c_sanitizer.rs` | `asan_array_element_member_store_addr` | (inline) | compile | T0 · cfg(all(unix, not(target_os = "macos"))) |
| `tests/integration/c_sanitizer.rs` | `dcc_link_forwards_sanitizer_flags_multi_input` | (inline) | compile | T0 · cfg(all(unix, not(target_os = "macos"))) |
| `tests/integration/c_sanitizer.rs` | `msan_runtime_reports_uninitialized_read` | (inline) | sanitize | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_auto_deduce` | \`fixtures/cpp/auto_deduce.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_decltype` | \`fixtures/cpp/decltype.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_decltype_auto` | \`fixtures/cpp/decltype_auto.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_final_override` | \`fixtures/cpp/final_override.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_friend` | \`fixtures/cpp/friend.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_if_constexpr` | \`fixtures/cpp/if_constexpr.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_member_ptr` | \`fixtures/cpp/member_ptr.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_mutable` | \`fixtures/cpp/mutable.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_mutable_const_method` | \`fixtures/cpp/mutable.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_member_ptr_deref` | \`fixtures/cpp/member_ptr_deref.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_typeid_dynamic_rtti` | \`fixtures/cpp/typeid_rtti.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_specialization` | \`fixtures/cpp/template_specialization.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_modules_odr` | \`fixtures/cpp/modules_odr.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_new_array` | \`fixtures/cpp/new_array.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_smoke` | \`fixtures/cpp/smoke.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_typeid` | \`fixtures/cpp/typeid.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_volatile_member` | \`fixtures/cpp/volatile_member.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_ssa_control_flow` | \`fixtures/cpp/ssa_control_flow.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_ssa_volatile_semantics` | \`fixtures/cpp/ssa_volatile_semantics.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_nttp_member_use` | \`fixtures/cpp/template_nttp_member_use.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_alias_template_expansion` | \`fixtures/cpp/alias_template_expansion.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_braced_init_var` | \`fixtures/cpp/template_braced_init_var.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_nested_call_arg` | \`fixtures/cpp/template_nested_call_arg.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_coroutine_std_qualified_awaiter_return` | \`fixtures/cpp/coroutine_std_qualified_awaiter_return.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_index` | \`fixtures/cpp/multi_index.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_concept` | \`fixtures/cpp/concept.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_modules` | \`fixtures/cpp/modules.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_member_ptr_dotstar` | \`fixtures/cpp/member_ptr_deref.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_typeid_rtti` | \`fixtures/cpp/typeid_rtti.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_derived_member_unqualified_lookup` | \`fixtures/cpp/derived_member_unqualified_lookup.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_typeid_rtti_name_before` | \`fixtures/cpp/typeid_rtti_name_before.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_arg_syntax` | \`fixtures/cpp/template_arg.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_depth_ok` | \`fixtures/cpp/template_depth.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_depth_limit_rejected` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_sfinae_smoke` | \`fixtures/cpp/sfinae.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_enhanced_sfinae_void_t_layer` | \`fixtures/cpp/enhanced_sfinae.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_g11_template_templates_end_to_end` | \`fixtures/cpp/g11_template_templates.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d449_nested_instance_byval_end_to_end` | \`fixtures/cpp/d449_nested_byval.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d365_nested_qualified_static_call_end_to_end` | \`fixtures/cpp/d365_nested_qualified_static.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d454_trivial_subobject_has_no_dtor_call_end_to_end` | \`fixtures/cpp/d454_trivial_subobject_dtor.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d455_return_value_materialized_before_cleanups_end_to_end` | \`fixtures/cpp/d455_return_vs_cleanup_order.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d456_extern_declaration_gets_no_dynamic_init` | \`fixtures/cpp/d456_extern_decl_not_definition.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d431_namespace_scope_direct_init_end_to_end` | \`fixtures/cpp/d431_namespace_scope_direct_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d457_delegating_ctor_requires_entity` | \`fixtures/cpp/d457_delegating_ctor.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d459_template_id_direct_init_end_to_end` | \`fixtures/cpp/d459_template_id_direct_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d460_ctor_template_overloads_end_to_end` | \`fixtures/cpp/d460_ctor_template_overloads.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d462_copy_init_calls_converting_ctor` | \`fixtures/cpp/d462_copy_init_calls_converting_ctor.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d461_single_arg_ctor_demand_end_to_end` | \`fixtures/cpp/d461_single_arg_ctor_demand.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d463_copy_ctor_requires_tail_defaults` | \`fixtures/cpp/d463_copy_ctor_needs_tail_defaults.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d438_instance_copy_init_rings_end_to_end` | \`fixtures/cpp/d438_instance_copy_init_rings.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d465_alias_ctor_demand_deduction_end_to_end` | \`fixtures/cpp/d465_alias_ctor_demand_deduction.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d466_class_rvalue_enters_const_ref_ctor` | \`fixtures/cpp/d466_class_rvalue_into_const_ref_ctor.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d468_member_template_ctor_body_checks_at_its_own_position` | \`fixtures/cpp/d468_member_template_ctor_body_late_check.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d469_ctor_demand_descends_to_the_param_class` | \`fixtures/cpp/d469_ctor_demand_descends_to_param_class.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_d464_copy_ctor_must_be_non_template` | \`fixtures/cpp/d464_copy_ctor_must_be_non_template.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_new_arr_mangler` | \`fixtures/cpp/new_arr_mangler.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_new_array_alloc` | \`fixtures/cpp/new_array_alloc.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_coroutine_state_machine` | \`fixtures/cpp/coroutine_state.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_modules_bmf` | \`fixtures/cpp/modules_bmf.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_module_cross_tu_import` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_module_import_not_found_diagnostic` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_module_cross_tu_private_access_rejected` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_odr_conflict_rejected` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_odr_overload_not_conflict` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_odr_identical_imports_ok` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gcc_compat` | \`fixtures/cpp/gcc_compat.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_comdat_template_instantiation` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp98_iostream_clog_ws_compile` | \`fixtures/cpp/iostream_basic.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp98_dtor_implicit_noexcept_compile` | \`fixtures/cpp/dtor_implicit_noexcept.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp98_iterator_traits_compile` | \`fixtures/cpp/iterator_traits.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp11_using_type_alias_compile` | \`fixtures/cpp/using_type_alias.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp20_features_compile` | \`fixtures/cpp/cpp20_features.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp23_features_compile` | \`fixtures/cpp/cpp23_features.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_feature_keywords_all_detected` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_namespace_typedef_qualify_name_consistent` | (inline) | compile | T3 · cfg(feature = "legacy-strip-debug") |
| `tests/integration/cpp_lang.rs` | `cpp_switch_case_prefix_exact_gcc_cross_check` | \`fixtures/cpp/switch_case_prefix_exact.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_long_mul_wide_const_gcc_cross_check` | \`fixtures/cpp/long_mul_wide_const.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_functional_cast_gcc_cross_check` | \`fixtures/cpp/functional_cast.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_leading_attributes_gcc_cross_check` | \`fixtures/cpp/leading_attributes.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_auto_ptr_deduction_gcc_cross_check` | \`fixtures/cpp/auto_ptr_deduction.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_id_as_value_gcc_cross_check` | \`fixtures/cpp/template_id_as_value.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_static_assert_concat_message_gcc_cross_check` | \`fixtures/cpp/static_assert_concat_message.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_coroutine_fat_awaiter_slot_run` | \`fixtures/cpp/coroutine_fat_awaiter_slot.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_local` | \`fixtures/cpp/multi_declarator_local.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_for_init` | \`fixtures/cpp/multi_declarator_for_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_global` | \`fixtures/cpp/multi_declarator_global.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_static_local` | \`fixtures/cpp/multi_declarator_static_local.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_member` | \`fixtures/cpp/multi_declarator_member.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_multi_declarator_typedef` | \`fixtures/cpp/multi_declarator_typedef.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_for_two_level_run` | \`fixtures/cpp/nested_for_two_level.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_for_three_level_break_continue_run` | \`fixtures/cpp/nested_for_three_level_break_continue.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_for_while_and_while_dowhile_run` | \`fixtures/cpp/nested_for_while_and_while_dowhile.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_loop_member_call_run` | \`fixtures/cpp/nested_loop_member_call.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_loop_deep_stress_run` | \`fixtures/cpp/nested_loop_deep_stress.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_global_array_dims_and_sizeof_run` | \`fixtures/cpp/global_array_dims_and_sizeof.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_global_array_init_and_access_run` | \`fixtures/cpp/global_array_init_and_access.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_constexpr_call_folds_in_constant_context_run` | \`fixtures/cpp/constexpr_call_folds_in_constant_context.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_namespace_array_and_extern_pairing_run` | \`fixtures/cpp/global_namespace_array_and_extern.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_global_object_symbol_sizes_in_object_file` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `test_variadic_template_declaration` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_instantiate_variadic_tuple` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_type_key_with_pack` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_merge_expanded_args` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_regular_template_still_works` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_parse_variadic_fn_template_param_is_pack` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_parse_pack_expansion_and_sizeof_pack_ast_shape` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `test_parse_class_template_records_member_access` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cxx_input_language_by_extension_matrix` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `c_extension_still_rejects_cxx_only_decltype` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_cv_qualified_conversion_type_id_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_attribute_before_member_declarator_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_qualified_friend_declarator_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_qualified_friend_declarator_keeps_the_accepted_side_with_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_elaborated_tag_return_member_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_alignof_member_keeps_the_rejected_side_with_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_class_rvalue_address_rejections_keep_the_gcc_side` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_nontrivial_temporary_member_call_destroys_the_temporary` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_conversion_function_call_is_emitted_at_every_delivery_site` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_explicit_conversion_function_context_calls_and_rejections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_scalar_direct_init_selects_the_explicit_conversion` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_converting_constructor_call_and_copy_init_rejections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_operator_arrow_overload_calls_and_keeps_the_rejected_side` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_member_access_on_call_result_instantiates_the_object_class` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_static_data_member_is_a_static_entity` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_assignment_selects_the_user_operator_and_keeps_the_builtin_rejections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_const_objects_reject_writes_and_keep_reads` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_top_level_cv_on_declarators_reject_writes` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_global_object_init_calls_the_ctor_the_initializer_selects` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_reference_target_materializes_the_constructed_temporary` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_default_arguments_are_copy_initialized_by_the_parameter_type` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_block_scope_shadowing_enum_template_args_and_ctor_defaults_compile` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_default_argument_followups_keep_the_gcc_side` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_rvalue_reference_binding_and_comma_address_keep_the_gcc_side` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_block_scope_static_class_object_uses_selected_ctor` | \`fixtures/cpp/block_scope_static_class_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_namespace_scope_references_bind_and_write_through` | \`fixtures/cpp/global_reference_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_integer_spelling_is_type_identity` | \`fixtures/cpp/int_type_identity_overloads.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_array_and_function_arguments_decay_before_overload_ranking` | \`fixtures/cpp/array_decay_overload.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_list_initialization_arity_and_explicitness_rejections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_global_array_elements_each_register_a_destructor` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_block_static_array_constructs_under_the_guard` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_brace_elision_matches_gcc_on_every_form` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_aggregate_ness_is_judged_on_the_class_itself` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_value_init_is_one_question_at_every_delivery_site` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_new_expression_ctor_feasibility_matches_gcc_on_every_form` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_qualified_new_type_id_matches_gcc_on_every_form` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_int_to_pointer_accepts_only_a_null_pointer_constant` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_class_to_class_call_argument_axis_is_bidirectional` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_delegating_ctor_still_rejects_unreachable_targets` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_brace_argument_materializes_the_parameter_without_loosening_the_ring` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_pointer_like_source_into_integer_destination_rejects_only_where_gcc_does` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_enum_identity_and_qualified_member_alias_answer_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nullptr_identity_pointer_axis_and_explicit_width_answer_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_ctor_tag_candidate_is_picked_by_the_argument_not_the_declaration_order` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_delegating_ctor_tag_from_member_alias_answers_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_nested_member_class_template_chain_resolves_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_value_init_of_class_with_bases_zeroes_then_constructs_like_gcc` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_member_assign_through_class_rvalue_base_rejects_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_ref_binding_asks_type_and_bitfield_before_shape` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_scalar_cv_is_read_before_reference_binding` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_alias_scalar_cv_reaches_object_and_pointee` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_read_only_location_writes_are_rejected` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_array_decay_to_pointer_keeps_element_cv` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_conditional_composite_type_is_computed_after_array_decay` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_class_pointer_upcast_asks_cv_and_ranks_the_two_tiers` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_ref_binding_cv_tier_changes_only_the_choice_not_the_acceptance` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_ctor_argument_reference_cv_rejects_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_cv_feasibility_sieve_rejects_and_accepts_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_static_member_via_object_still_rejects_when_nothing_binds` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_rvalue_into_nonconst_lvalue_ref_rejects_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_const_object_calling_nonconst_method_rejects_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_block_scope_typedef_carries_its_body_cv` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_string_and_char_literal_encodings_match_gxx` | \`fixtures/cpp/string_literal_encodings.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_invalid_character_literals_are_rejected_like_gxx` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_lambda_closure_matches_gxx` | \`fixtures/cpp/lambda_closure.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_generic_lambda_matches_gxx` | \`fixtures/cpp/generic_lambda.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_explicitly_defaulted_ctor_emits_a_body` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_explicitly_defaulted_assign_emits_a_body` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_explicitly_defaulted_assign_rejects_foreign_signatures` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_pure_virtual_slot_holds_the_trap` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_toplevel_paren_list_is_object_init` | \`fixtures/cpp_abi_lifecycle/d132_toplevel_paren_list_disambiguation.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `d334_variadic_partial_spec_static_assert_is_checked` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `d543_cxx_int_plus_pointer_is_scaled_and_typed_as_pointer` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `conv_func_captureless_lambda_to_function_pointer` | (inline) | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_template_member_iterate_overload_ptr` | \`fixtures/cpp/template_member_iterate_overload_ptr.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_member_iterate_overload_both` | \`fixtures/cpp/template_member_iterate_overload_both.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_template_member_iterate_unused_bad_body` | \`fixtures/cpp/template_member_iterate_unused_bad_body.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_switch_break_in_loop_continuation` | \`fixtures/cpp/switch_break_in_loop_continuation.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_namespace_same_named_template_resolves_by_scope` | \`fixtures/cpp/namespace_same_named_template.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_variadic_static_const_fold_dependency_in_namespace` | \`fixtures/cpp/template_variadic_static_const_fold.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_decltype_template_arg_uses_written_namespace` | \`fixtures/cpp/template_decltype_arg_scope.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_array_reference_param_deduces_from_string_literal` | \`fixtures/cpp/template_array_ref_param.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_attribute_before_aggregate_tag_parses` | \`fixtures/cpp/union_may_alias_attr.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_o2_glibc_string_inline_builtins` | \`fixtures/cpp/builtin_string_header.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_autoconf_has_decl_probe_parses` | \`fixtures/cpp/autoconf_has_decl_probe.cpp\` | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_comma_expression_in_statement_conditions` | \`fixtures/cpp/comma_condition.cpp\` | compile | T0 |
| `tests/integration/cpp_lang.rs` | `cpp_static_local_symbols_are_tu_local` | \`fixtures/cpp/static_local_across_tu.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_namespace_const_has_internal_linkage` | \`fixtures/cpp/namespace_const_internal_linkage.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_object_only_link_pulls_cpp_runtime` | \`fixtures/cpp/pure_virtual_link.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_executable_output_links_via_host` | \`fixtures/cpp/host_link_printf.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen15_member_tpl_const_arg` | \`fixtures/cpp/template_member_fn_const_arg.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen15_global_member_addr` | \`fixtures/cpp/global_addr_of_member_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen15_partial_spec_const_ptr` | \`fixtures/cpp/template_partial_spec_const_ptr.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen15_overload_tpl_args` | \`fixtures/cpp/template_overload_template_args.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen16_function_scope_typedef_tpl_arg` | \`fixtures/cpp/template_arg_function_scope_typedef.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen16_conditional_ref_binding` | \`fixtures/cpp/conditional_class_enum_ref_binding.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen17_local_enum_and_anonymous_union` | \`fixtures/cpp/local_enum_anonymous_union.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen17_inherited_member_typedef_identity` | \`fixtures/cpp/inherited_member_typedef_identity.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_gen17_inherited_static_member_template` | \`fixtures/cpp/inherited_static_member_template.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_enum_bitfield_const_member` | \`fixtures/cpp/cc1_enum_bitfield_const_member.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_array_slice_const_aggregate` | \`fixtures/cpp/cc1_array_slice_const_aggregate.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_same_name_template_arity` | \`fixtures/cpp/cc1_same_name_template_arity.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_enum_typedef_cast` | \`fixtures/cpp/cc1_enum_typedef_cast.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_constexpr_array_case` | \`fixtures/cpp/cc1_constexpr_array_case.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_static_constexpr_array_tpl` | \`fixtures/cpp/cc1_static_constexpr_array_tpl.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_sizeof_nested_static_const` | \`fixtures/cpp/cc1_sizeof_nested_static_const.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_incomplete_nested_friend` | \`fixtures/cpp/cc1_incomplete_nested_friend.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_tpl_body_enclosing_name` | \`fixtures/cpp/cc1_tpl_body_enclosing_name.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_member_len_lookup` | \`fixtures/cpp/cc1_member_len_lookup.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_operator_tpl_instance` | \`fixtures/cpp/cc1_operator_tpl_instance.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_nested_typedef_in_nested_class` | \`fixtures/cpp/cc1_nested_typedef_in_nested_class.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_instance_completeness` | \`fixtures/cpp/cc1_instance_completeness.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_instance_completeness_2` | \`fixtures/cpp/cc1_instance_completeness_2.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_new_alias_instance` | \`fixtures/cpp/cc1_new_alias_instance.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_explicit_tpl_arg_call` | \`fixtures/cpp/cc1_explicit_tpl_arg_call.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_vec_safe_deduce` | \`fixtures/cpp/cc1_vec_safe_deduce.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_namespace_tpl_body_lookup` | \`fixtures/cpp/cc1_namespace_tpl_body_lookup.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_ctor_param_typedef` | \`fixtures/cpp/cc1_ctor_param_typedef.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_array_element_cv_pointer` | \`fixtures/cpp/cc1_array_element_cv_pointer.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_array_const_pointer_elements` | \`fixtures/cpp/cc1_array_const_pointer_elements.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_array_const_2d` | \`fixtures/cpp/cc1_array_const_2d.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_same_type_alias_arg` | \`fixtures/cpp/cc1_same_type_alias_arg.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_same_spelling_entities` | \`fixtures/cpp/cc1_same_spelling_entities.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_contextual_final` | \`fixtures/cpp/cc1_contextual_final.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_unnamed_fnptr_param` | \`fixtures/cpp/cc1_unnamed_fnptr_param.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_adhoc_loc_if` | \`fixtures/cpp/cc1_adhoc_loc_if.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_wideint_operators` | \`fixtures/cpp/cc1_wideint_operators.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_wideint_conv` | \`fixtures/cpp/cc1_wideint_conv.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_defaulted_overload_prefix_rank` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_member_class_to_pointer_viability` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_pointer_cv_overload_keeps_per_arg_rank` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_polyint_ref_bind` | \`fixtures/cpp/cc1_polyint_ref_bind.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_alias_and_qualified_spelling_are_one_type` | \`fixtures/cpp/alias_qualified_one_type.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_contextual_bool` | \`fixtures/cpp/cc1_contextual_bool.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_pointer_integer_overload` | \`fixtures/cpp/cc1_pointer_integer_overload.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_stdlib_shim_gaps` | \`fixtures/cpp/cc1_stdlib_shim_gaps.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_array_init_from_enum` | \`fixtures/cpp/cc1_array_init_from_enum.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_gty_unused_attr` | \`fixtures/cpp/cc1_gty_unused_attr.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_address_of_lvalue_expr` | \`fixtures/cpp/cc1_address_of_lvalue_expr.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_elaborated_tpl_id` | \`fixtures/cpp/cc1_elaborated_tpl_id.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_gt_pch_tpl_overload` | \`fixtures/cpp/cc1_gt_pch_tpl_overload.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_instance_access_control` | \`fixtures/cpp/cc1_instance_access_control.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_stmt_enum_decl` | \`fixtures/cpp/cc1_stmt_enum_decl.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_stmt_compound_assign_offsetof` | \`fixtures/cpp/cc1_stmt_compound_assign_offsetof.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_stmt_nested_decl` | \`fixtures/cpp/cc1_stmt_nested_decl.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_link_time_static_init` | \`fixtures/cpp/cc1_link_time_static_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_range_for_c_array` | \`fixtures/cpp/cc1_range_for_c_array.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_adl_pointer_arg` | \`fixtures/cpp/cc1_adl_pointer_arg.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_lambda_as_tparam` | \`fixtures/cpp/cc1_lambda_as_tparam.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_out_of_class_array_def` | \`fixtures/cpp/cc1_out_of_class_array_def.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_lambda_return_deduce` | \`fixtures/cpp/cc1_lambda_return_deduce.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_member_call_in_tpl_body` | \`fixtures/cpp/cc1_member_call_in_tpl_body.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_dependent_qualified_call` | \`fixtures/cpp/cc1_dependent_qualified_call.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_base_qualified_member_call` | \`fixtures/cpp/cc1_base_qualified_member_call.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_qualified_operator_call` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_qualified_virtual_operator_call_is_statically_bound` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_using_base_alias` | \`fixtures/cpp/cc1_using_base_alias.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_tpl_static_test` | \`fixtures/cpp/cc1_tpl_static_test.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_function_template_full_spec` | \`fixtures/cpp/cc1_function_template_full_spec.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_is_standard_layout` | \`fixtures/cpp/cc1_is_standard_layout.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_overload_pointer_param` | \`fixtures/cpp/cc1_overload_pointer_param.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_crtp_access` | \`fixtures/cpp/cc1_crtp_access.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_lang.rs` | `cpp_cc1_enum_global_init` | \`fixtures/cpp/cc1_enum_global_init.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_chrono` | \`fixtures/cpp/chrono.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_filesystem` | \`fixtures/cpp/filesystem.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_thread_mutex` | \`fixtures/cpp/thread_mutex.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_condition_variable` | \`fixtures/cpp/condition_variable.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_expected` | \`fixtures/cpp/expected.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_flat_map` | \`fixtures/cpp/flat_map.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_regex` | \`fixtures/cpp/regex.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_ranges` | \`fixtures/cpp/ranges.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_copy_init_string_local` | \`fixtures/cpp/copy_init_string_local.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_stdlib.rs` | `cpp_copy_init_string_member` | \`fixtures/cpp/copy_init_string_member.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_class_with_ctor_lowers_and_compiles` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_explicit_ctor` | \`fixtures/cpp/explicit_ctor.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_inheriting_ctor` | \`fixtures/cpp/inheriting_ctor.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_noexcept` | \`fixtures/cpp/noexcept.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_placement_new` | \`fixtures/cpp/placement_new.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_weak_vtable_multifile_link` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_ctor_dtor_virtual_dispatch` | \`fixtures/cpp/ctor_dtor_virtual_dispatch.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_delete_runs_virtual_dtor` | \`fixtures/cpp/delete_virtual_dtor.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_dynamic_cast_runtime_interop` | \`fixtures/cpp/dynamic_cast_basic.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_placement_new_ctor` | \`fixtures/cpp/placement_new_ctor.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_enum_semantics_runtime` | \`fixtures/cpp/enum_semantics.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_member_parser_runtime` | \`fixtures/cpp/member_parser.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_auto_deduction_runtime` | \`fixtures/cpp/auto_deduction.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_noexcept_expr_runtime` | \`fixtures/cpp/noexcept_expr.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_coroutine_runtime` | \`fixtures/cpp/coroutine_runtime.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_virtual_inheritance_runtime` | \`fixtures/cpp/virtual_inheritance.cpp\` | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_partition_import_runtime` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_export_single_declaration_private_fragment_runtime` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_private_fragment_internal_linkage` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_cross_tu_template_runtime` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_cross_tu_virtual_runtime` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_imported_polymorphic_ctor_not_duplicated` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_module_mangled_linkage_no_name_collision` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_template_vector_int_instantiation` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_vector_header_is_template_class` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_coroutine_co_await_runtime` | \`fixtures/cpp/coroutine_co_await.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_coroutine_shared_promise_runtime` | \`fixtures/cpp/coroutine_shared_promise.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_global_static_initializers_run` | \`fixtures/cpp/global_static_initializers.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_global_agg_static_init_dtable_run` | \`fixtures/cpp/global_agg_static_init_dtable.cpp\` | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `dump_correspondence_report` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `every_defined_entity_is_registered_in_hir` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `every_defined_entity_is_emitted_by_legacy` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `legacy_emits_no_plain_named_entity_native_lacks` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `every_native_class_has_a_legacy_struct_definition` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `hir_dump_exposes_functions_and_stmts` | (inline) | cross-check | T0 |
| `tests/integration/cpp_runtime.rs` | `help_documents_the_cxx_native_switch` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `invalid_mode_is_a_hard_error` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `off_requests_removed_legacy_backend_with_visible_decision_and_summary` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `default_and_on_use_the_native_path` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `on_never_falls_back_silently` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `auto_has_no_backend_to_fall_back_to` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `strip_cpp_keywords_is_not_exported_in_default_build` | (inline) | cross-check | T0 · cfg(not(feature = "legacy-strip-debug")) |
| `tests/integration/cpp_runtime.rs` | `lower_module_remains_accessible_in_default_build` | (inline) | compile | T0 · cfg(not(feature = "legacy-strip-debug")) |
| `tests/integration/cpp_runtime.rs` | `cpp_strip_keywords_all_removed` | (inline) | compile | T3 · cfg(feature = "legacy-strip-debug") |
| `tests/integration/cpp_runtime.rs` | `cpp_cxx_native_off_forces_legacy` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_cxx_native_on_forces_native` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_cxx_native_auto_uses_native_for_plain_class` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_cxx_native_auto_falls_back_for_unsupported` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_global_dynamic_init_survives_o2_dce` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_extern_object_declaration_is_a_reference_not_a_definition` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_cv_qualified_argument_selects_the_cv_overload` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_alias_cv_argument_selects_the_cv_overload` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_array_decay_selects_the_cv_overload_and_writes_back` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_conditional_after_array_decay_delivers_the_same_pointer` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_class_pointer_upcast_tiers_pick_the_same_overload_as_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_ref_binding_cv_tier_picks_the_same_overload_as_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_ctor_argument_reference_cv_feasibility_picks_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_cv_feasibility_sieve_picks_like_gcc_on_every_road` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_static_member_via_object_has_no_this_but_keeps_the_side_effect` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_rvalue_ref_binding_feasibility_picks_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_prvalue_initializes_the_object_itself` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_by_value_class_parameters_are_destroyed_like_locals` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_this_cv_qualification_accepts_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_block_scope_alias_still_accepts_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `discarded_expression_statement_still_evaluates_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `compound_assignment_evaluates_rhs_before_lhs_value_like_gcc` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_fsyntax_only_checks_semantics_without_emitting_objects` | (inline) | compile | T0 |
| `tests/integration/cpp_runtime.rs` | `cpp_binary_operator_overload_selects_on_value_category_like_gcc` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_eh_landing_pad_restores_stack_pointer` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_exception_unwinds_with_flto_function_sections` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/cpp_runtime.rs` | `cpp_try_catch_survives_o1_o2` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `flto_summary_includes_function_size` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `home_cost_shadow_is_read_only_and_emits_ledger` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `home_cost_model_marks_synthetic_temps_negative` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `o1_constant_folding_emits_immediate` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `imm32_short_mov_knob_arms_encode_differently_and_agree_in_value` | (inline) | run | T0 |
| `tests/integration/opt.rs` | `imm_compact_covers_the_hand_written_constructor_sites_too` | (inline) | run | T0 |
| `tests/integration/opt.rs` | `o2_constant_branch_fold` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `parallel_codegen_o2_multi_function` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `vector_binop_non_ident_run_returns_zero` | \`fixtures/c/vec_binop.c\` | run | T0 |
| `tests/integration/opt.rs` | `vector_global_copy_compiles` | \`fixtures/c/vec_global.c\` | compile | T0 |
| `tests/integration/opt.rs` | `vector_global_run_returns_zero` | \`fixtures/c/vec_run.c\` | run | T0 |
| `tests/integration/opt.rs` | `vector_init_rvalue_run_returns_zero` | \`fixtures/c/vec_init.c\` | run | T0 |
| `tests/integration/opt.rs` | `vector_small_return_uses_width_aware_xmm_load` | \`fixtures/c/vec_small_return.c\` | compile | T0 |
| `tests/integration/opt.rs` | `stdc_fp_contract_controls_fma_codegen` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `vector_size_cast_in_expression_run_returns_zero` | \`fixtures/c/vec_cast.c\` | run | T0 |
| `tests/integration/opt.rs` | `vector_float_scalar_run_returns_zero` | \`fixtures/c/vec_fscalar.c\` | run | T0 |
| `tests/integration/opt.rs` | `inline_attrs_o1_run_returns_zero` | \`fixtures/c/inline.c\` | run | T0 |
| `tests/integration/opt.rs` | `always_inline_o0_run_returns_zero` | \`fixtures/c/always_inline.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `lto_link_strips_unreferenced_static` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `relocatable_link_keeps_undefined_symbol_like_ld_r` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `flto_address_taken_static_function_stays_executable` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `r_flto_keeps_address_taken_static_alive` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `r_flto_full_decode_handles_string_literals_without_oom` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_ssa_ir` | \`fixtures/opt/ssa_ir.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_strength_reduction` | \`fixtures/opt/strength_reduction.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_sccp` | \`fixtures/opt/sccp.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `vrp_wide_literal_cmp_not_masked_to_dest` | \`fixtures/opt/vrp_wide_literal_cmp.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `float_cmp_does_not_clobber_register_home` | \`fixtures/opt/float_cmp_home_clobber.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_asm_output_operand_binding_survives_roundtrip` | \`fixtures/opt/ssa_asm_output_slot_alignment.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ccp_call_out_param_escape_keeps_break` | \`fixtures/opt/ccp_call_out_param_escape.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ccp_const_branch_write_reaches_outer_env` | \`fixtures/opt/bit_ccp_const_if_branch_write.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_loop_opt` | \`fixtures/opt/loop_opt.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_tco` | \`fixtures/opt/tco.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `m16_function_attr` | \`fixtures/opt/function_attr.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `fenv_runtime_calls_are_inlined` | \`fixtures/c/fenv.c\` | compile | T0 |
| `tests/integration/opt.rs` | `ssa_volatile_semantics_compile_and_run` | \`fixtures/c/ssa_volatile_semantics.c\` | run | T0 |
| `tests/integration/opt.rs` | `ssa_qualifier_fallback_switch_label` | \`fixtures/c/ssa_qualifier_fallback.c\` | run | T0 |
| `tests/integration/opt.rs` | `sched_barrier_patterns_compiles` | \`fixtures/c/sched_barrier_patterns.c\` | compile | T0 |
| `tests/integration/opt.rs` | `sched_rq_lock_patterns_compiles` | \`fixtures/c/sched_rq_lock_patterns.c\` | compile | T0 |
| `tests/integration/opt.rs` | `array_dim_const_fold_compiles` | \`fixtures/c/array_dim_const_fold.c\` | compile | T0 |
| `tests/integration/opt.rs` | `ssa_alias_analysis_non_aliasing` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_sccp_non_constant_not_folded` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_tco_deep_recursion_no_overflow` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_dae_reachable_function_preserved` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_ipa_sra_scalar_propagation` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `qualifier_aware_optimization` | \`fixtures/c/qualifier_opt.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_preserves_volatile_qualifier` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `ssa_volatile_not_eliminated` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `lto_inline_config_default` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `lto_inline_small_function_compiles` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `ofast_implies_o3_fast_math` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `fno_fast_math_cli` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `fp_contract_fast_cli` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `fp_contract_off_cli` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `auto_vectorize_vnni_int16_pattern` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `dir_vector_always` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `dir_ivdep` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `dir_unroll` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `software_pipelining_simple_loop` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `regalloc_many_locals_o3_compile_and_run` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `regalloc_nested_loops_o2` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `m16_cross_function_dce` | \`fixtures/opt/cross_function_dce.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `cross_tu_lto_bitcode_serialize_deserialize_roundtrip` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `cross_tu_lto_multiple_tus_compile_and_link` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `cross_tu_lto_const_global_propagation` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `cross_tu_lto_inline_small_function` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `lto_bitcode_section_only_in_relocatable_merge` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `lto_bitcode_verbose_output_shows_section_sizes` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `lto_single_object_relocatable_link` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `flto_relocatable_link_merges_section` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `r_lto_merged_object_is_linkable_and_runs` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `flto_section_emitted` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `opt_gvn_o2_run_returns_zero` | \`fixtures/opt/gvn.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_loop_unroll_o3_run_returns_zero` | \`fixtures/opt/unroll.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_static_aggregate_loop_o2_run_returns_zero` | \`fixtures/opt/static_aggregate_loop.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_pointer_origin_return_load_o2_run_returns_zero` | \`fixtures/opt/pointer_origin_return_load.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_loop_vectorize_o3_run_returns_zero` | \`fixtures/opt/vecopt.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_ptr_sub_result_type` | \`fixtures/opt/ptr_sub_result.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_ptr_add_reversed_operands` | \`fixtures/opt/ptr_add_reversed.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opt_gvn_alias_chain_dup` | \`fixtures/opt/gvn_alias_chain_dup.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ffast_math_cli` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `const_switch_and_do_while_dead_branch_leave_no_trap_references` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_switch_fold_handles_braced_arm_and_fallthrough_chain` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_switch_inside_switch_selector_leave_no_trap_references` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_switch_fold_preserves_semantics_vs_gcc` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `forced_inline_void_switch_leaves_no_trap_relocation` | \`fixtures/opt/inline_void_switch_trap.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `inline_void_switch_trap_matches_gcc_at_all_levels` | \`fixtures/opt/inline_void_switch_trap.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `inline_void_callee_behind_return_keeps_returning` | (inline) | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `extern_decl_after_inline_def_keeps_addr_taken_static_defined` | \`fixtures/opt/dce_extern_decl_inline_addr_taken.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `extern_decl_after_inline_def_matches_gcc_at_all_levels` | \`fixtures/opt/dce_extern_decl_inline_addr_taken.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `asm_symbol_offset_does_not_become_a_symbol_name` | \`fixtures/opt/asm_sym_offset_reloc.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `asm_symbol_offset_matches_gcc_at_all_levels` | \`fixtures/opt/asm_sym_offset_reloc.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `compiletime_assert_block_scope_proto_calls_leave_no_relocation` | \`fixtures/opt/compiletime_assert_block_proto.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `unreferenced_hidden_declaration_is_not_emitted_as_undefined` | \`fixtures/c/hidden_undef_decl.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `compiletime_assert_block_proto_matches_gcc_at_all_levels` | \`fixtures/opt/compiletime_assert_block_proto.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `switch_arm_dead_tail_after_block_wrapped_return_leaves_no_reference` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `inline_generated_labels_do_not_block_dead_tail_removal` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_stub_mentioning_params_still_folds_at_call_sites` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `opteq_contract_fixtures_are_level_independent` | \`fixtures/c/chained_assign_truncation.c\` \`fixtures/c/pointer.c\` \`fixtures/c/constp.c\` `+1 more` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `builtin_constant_p_of_inline_temp_still_true` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_store_forward_respects_back_edges_and_multi_in_edge_labels` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_propagates_into_immediate_only_asm_inputs` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `immediate_asm_operand_folds_through_nested_inline_temp_chain` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `kcov_trace_pc_keeps_always_inline_jump_label` | (inline) | compile | T0 |
| `tests/integration/opt.rs` | `inliner_must_not_bind_address_of_parameter_to_caller_object` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `inliner_must_not_bind_asm_written_parameter_to_caller_object` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `inline_param_uses_declared_param_type` | (inline) | run | T0 |
| `tests/integration/opt.rs` | `statement_expression_has_its_own_scope` | (inline) | run | T0 |
| `tests/integration/opt.rs` | `inline_result_uses_declared_return_type` | (inline) | run | T0 |
| `tests/integration/opt.rs` | `dce_unused_section_static_is_dropped` | \`fixtures/opt/dce_unused_section_static.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `dce_used_section_static_is_kept` | \`fixtures/opt/dce_used_section_static.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `dce_referenced_section_static_is_kept` | \`fixtures/opt/dce_referenced_section_static.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `dce_unused_section_function_is_dropped` | \`fixtures/opt/dce_section_function.c\` | compile | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `always_inline_external_def_is_emitted` | \`fixtures/c/always_inline_external_def.c\` | compile | T0 |
| `tests/integration/opt.rs` | `always_inline_external_def_call_runs` | \`fixtures/c/always_inline_external_def.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `always_inline_static_unused_and_extern_gnu_inline_are_dropped` | \`fixtures/c/always_inline_drop_rules.c\` | compile | T0 |
| `tests/integration/opt.rs` | `for_init_decl_copy_survives_o2_coalesce` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `nested_for_init_decls_survive_o2_coalesce` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `for_false_first_condition_expr_init_never_enters_body` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `for_false_first_condition_decl_init_never_enters_body` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `int32_value_model_widening_points` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `ssa_vrp_induction_upper_bound_not_circular` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `stmt_expr_const_eval_cast_and_volatile_local` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_if_taken_return_not_overwritten` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `const_evaluable_shift_count_does_not_spill_the_base` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `addr_index_path_does_not_spill_base_when_index_pure` | \`fixtures/opt/rhs_stage_struct_member.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `frame_resident_truth_test_uses_memory_cmp` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `global_pointer_deref_has_no_frame_slot` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `reversed_assignment_is_not_compound_assign` | \`fixtures/opt/compound_assign_reversed_sub.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `compound_assign_does_not_fold_non_integers` | \`fixtures/opt/compound_assign_nonint_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `physreg_home_collision_is_revoked_before_delivery` | \`fixtures/opt/physreg_home_collision.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `switch_fallthrough_homes_preserve_values` | \`fixtures/opt/switch_fallthrough_homes.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `member_offset_chain_fold_preserves_values` | \`fixtures/opt/member_offset_chain_fold.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `conditional_rhs_rcx_preserves_comparison_flags` | \`fixtures/opt/conditional_rhs_rcx_flags.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt.rs` | `loop_cond_cfg_emits_tail_once` | \`fixtures/opt/loop_cond_cfg_tail_once.c\` | run | T0 · cfg(unix) |
| `tests/integration/opt_licm.rs` | `licm_while_carried_matches_gcc_at_all_levels` | \`fixtures/opt/licm_while_carried.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_do_while_carried_matches_gcc_at_all_levels` | \`fixtures/opt/licm_do_while_carried.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_hoist_order_matches_gcc_at_all_levels` | \`fixtures/opt/licm_hoist_order.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_invariant_for_matches_gcc_at_all_levels` | \`fixtures/opt/licm_invariant_for.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_call_global_matches_gcc_at_all_levels` | \`fixtures/opt/licm_call_global.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_volatile_read_matches_gcc_at_all_levels` | \`fixtures/opt/licm_volatile_read.c\` | cross-check | T0 |
| `tests/integration/opt_licm.rs` | `licm_never_empties_a_while_body` | \`fixtures/opt/licm_while_carried.c\` | run | T0 |
| `tests/integration/opt_licm.rs` | `gvn_loop_header_copy_stays_out_of_loop_condition` | \`fixtures/opt/gvn_loop_header_copy.c\` | run | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_gate_switch_loop_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_gate_switch_loop.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_order_multi_assign_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_order_multi_assign.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_loop_shapes_match_gcc_at_all_levels` | \`fixtures/opt/ssa_loop_shapes.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_rebuild_inline_order_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_rebuild_inline_order.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_addr_taken_local_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_addr_taken_local.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_unroll_nested_iv_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_unroll_nested_iv.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `gvn_loop_copied_iv_matches_gcc_at_all_levels` | \`fixtures/opt/gvn_loop_copied_iv.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `typedef_vla_dim_local_survives_prune_dead_locals_at_all_levels` | \`fixtures/opt/typedef_vla_dim_local.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `underscore_locals_match_gcc_at_all_levels` | \`fixtures/opt/underscore_locals.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_mem_rmw_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_mem_rmw.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_bitfield_rmw_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_bitfield_rmw.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_assign_value_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_assign_value.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_array2d_global_stride_matches_gcc_at_all_levels` | \`fixtures/c/array2d_global_stride.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_pipe_reduction_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_pipe_reduction.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_pipe_nested_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_pipe_nested.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_pipe_chain_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_pipe_chain.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_pipe_default_on_changes_the_product` | \`fixtures/opt/ssa_pipe_chain.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_regalloc_locals_match_gcc_at_all_levels` | \`fixtures/opt/ssa_regalloc_locals.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `loop_multi_exit_matches_gcc_at_all_levels` | \`fixtures/c/loop_multi_exit.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `plain_loops_still_go_through_ssa` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `loop_exit_ownership_shapes_match_gcc_at_all_levels` | \`fixtures/opt/loop_exit_ownership.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `loop_exit_ownership_boundary_matches_gcc_at_all_levels` | \`fixtures/opt/loop_exit_ownership_adv.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `vla_and_flexible_array_match_gcc_at_all_levels` | \`fixtures/c/vla.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `subobject_member_addr_matches_gcc_at_all_levels` | \`fixtures/c/subobject_addr.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `pointer_to_array_param_matches_gcc_at_all_levels` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `pointer_to_array_typedef_matches_gcc_at_all_levels` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `lvalue_addr_rows_match_gcc_at_all_levels` | \`fixtures/c/lvalue_addr_rows.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `link_only_defects_survive_all_levels` | (inline) | run | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_regalloc_reaches_the_product` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `eh_landing_pad_functions_are_never_auto_bound` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `nested_function_bodies_are_never_auto_bound` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `frame_pointer_mode_keeps_calls_aligned_and_fde_distinct` | \`fixtures/opt/frame_pointer_aligned_calls.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `dce_label_after_return_minimal_matches_gcc_at_all_levels` | \`fixtures/opt/dce_label_after_return_minimal.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `loop_exit_ownership_goto_matches_gcc_at_all_levels` | \`fixtures/opt/loop_exit_ownership_goto_pending.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `nested_func_symbol_facts_survive_parallel_codegen` | \`fixtures/opt/nested_func_symbol_facts.c\` | cross-check | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `vla_runtime_size_identity_matches_gcc_at_all_levels` | \`fixtures/opt/vla_runtime_size_identity.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ext_pool_hands_out_no_homes_until_scratch_respects_occupancy` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `rhs_stage_fallback_matches_gcc_at_all_levels` | \`fixtures/opt/rhs_stage_fallback.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `rhs_stage_fallback_exercises_both_paths_and_never_e1135` | \`fixtures/opt/rhs_stage_fallback.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `rhs_stage_rcx_borrow_leaves_the_stack_balanced` | \`fixtures/opt/rhs_stage_fallback.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_conv_bool_consumption_matches_gcc_at_all_levels` | \`fixtures/c/conv_bool_consumption_sites.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_conv_bool_truth_arms_are_emitted_in_both_float_channels` | \`fixtures/c/conv_bool_consumption_sites.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_conv_bool_test_width_follows_the_condition_type` | \`fixtures/c/conv_bool_consumption_sites.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_complex_to_scalar_delivery_matches_gcc_at_all_levels` | \`fixtures/c/complex_to_scalar_delivery.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_complex_to_scalar_component_loads_are_emitted` | \`fixtures/c/complex_to_scalar_delivery.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `agg_member_store_base_matches_gcc_at_all_levels` | \`fixtures/opt/agg_member_store_base.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `member_ptr_subscript_base_matches_gcc_at_all_levels` | \`fixtures/opt/member_ptr_subscript_base.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `lazy_guard_and_matches_gcc_at_all_levels` | \`fixtures/opt/lazy_guard_and.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `join_return_ladder_matches_gcc_at_all_levels` | \`fixtures/opt/join_return_ladder.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `nested_arm_join_tail_matches_gcc_at_all_levels` | \`fixtures/opt/nested_arm_join_tail.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `short_circuit_rhs_impure_matches_gcc_at_all_levels` | \`fixtures/opt/short_circuit_rhs_impure.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `index_ptr_base_double_index_matches_gcc_at_all_levels` | \`fixtures/opt/index_ptr_base_double_index.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `static_local_ptr_init_matches_gcc_at_all_levels` | \`fixtures/opt/static_local_ptr_init.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `specex_base_name_cross_matches_gcc_at_all_levels` | \`fixtures/opt/specex_base_name_cross.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_gvn_narrowing_copy_matches_gcc_at_all_levels` | \`fixtures/c/gvn_narrowing_copy.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `c_complex_inner_widening_matches_gcc_at_all_levels` | \`fixtures/c/complex_inner_widening.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `discarded_call_statement_still_evaluates_at_all_levels` | \`fixtures/opt/discarded_call_stmt.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `tile_strip_order_break_matches_gcc_at_all_levels` | \`fixtures/opt/tile_strip_order_break.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `mixed_signedness_usual_arith_matches_gcc_at_all_levels` | \`fixtures/opt/mixed_signedness_usual_arith.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `direct_cond_branch_matches_gcc_at_all_levels` | \`fixtures/opt/direct_cond_branch.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `float_truth_condition_matches_gcc_at_all_levels` | \`fixtures/opt/float_truth_condition.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `scalar_store_direct_matches_gcc_at_all_levels` | \`fixtures/opt/scalar_store_direct.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `addr_temp_fold_direct_access_matches_gcc_at_all_levels` | \`fixtures/opt/addr_temp_fold_direct_access.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_static_inline_cost_model_inlines_small_helper` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_scalar_store_of_constant_emits_no_frame_round_trip` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_assign_with_isolated_rhs_skips_push_pop` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_int_compare_in_if_emits_jcc_without_setcc` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_unsigned_compare_in_if_uses_jae_not_setae` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_narrow_char_compare_branches_directly_but_materializes_when_value_used` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_ternary_condition_is_consumed_by_cmov_for_int_compare` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_ternary_ifconversion_shape_matrix` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_ternary_ifconversion_runs_like_gcc` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `float_compare_in_if_still_materializes_bool` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `bitfield_compare_in_if_still_materializes_bool` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `jmp_to_next_is_elided_at_emit_time` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `chain_assign_global_store_matches_gcc_at_all_levels` | \`fixtures/opt/chain_assign_global_store.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `lor_branch_order_matches_gcc_at_all_levels` | \`fixtures/opt/lor_branch_order.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `int128_truth_condition_matches_gcc_at_all_levels` | \`fixtures/opt/int128_truth_condition.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_const_expr_rhs_store_skips_push_pop` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_late_addr_recompute_skips_push_pop` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_unrecompute_addr_with_call_rhs_still_pushes` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `switch_dispatch_shapes_match_gcc_at_all_levels` | \`fixtures/opt/switch_dispatch_shapes.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `switch_selector_effects_match_gcc_at_all_levels` | \`fixtures/opt/switch_selector_effects.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `int_widen_signedness_matches_gcc_at_all_levels` | \`fixtures/opt/int_widen_signedness.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `computed_goto_dispatch_matches_gcc_at_all_levels` | \`fixtures/opt/computed_goto_dispatch.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `dispatch_structured_handles_loops_labels_fallthrough_and_shadow_types` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_computed_goto_dispatch_fuses_indexed_jump_and_gates_clean` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_inlines_call_sites_behind_switch_and_jump_table_labels` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `oversized_threaded_callers_walk_arms_only_when_the_shape_channel_is_on` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `switch_prelude_only_callee_survives_cross_function_dce` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `switch_prelude_decl_init_site_is_walked_like_a_block_statement` | (inline) | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `always_inline_control_flow_sites_match_gcc_at_all_levels` | \`fixtures/opt/always_inline_cf_site.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_always_inline_control_flow_expands_but_recursion_stays_a_call` | (inline) | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `register_asm_rbp_follows_frame_pointer_ownership` | (inline) | run | T0 |
| `tests/integration/opt_ssa_gate.rs` | `global_rbp_binding_vetoes_computed_goto_base_hoisting` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `computed_goto_in_main_survives_the_builtin_linker_path` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `switch_prelude_is_not_executed_at_any_level` | \`fixtures/opt/switch_prelude_exec.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `setjmp_longjmp_across_hoisted_dispatch_keeps_the_captured_table_base` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/opt_ssa_gate.rs` | `inline_call_site_shapes_match_gcc_at_all_levels` | \`fixtures/opt/inline_call_site_shapes.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `o2_compound_assign_and_decl_init_shapes_expand_under_gate` | \`fixtures/opt/inline_call_site_shapes.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_mulhi_operand_width_matches_gcc_at_all_levels` | \`fixtures/opt/mulhi_operand_width.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_clz_width_comes_from_builtin_name` | \`fixtures/opt/clz_width_by_builtin_name.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ptr_arith_width_comes_from_address_operand_not_size` | \`fixtures/opt/ptr_arith_incomplete_array.c\` | compile | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ptr_arith_incomplete_array_runtime_matches_gcc` | \`fixtures/opt/ptr_arith_incomplete_array.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `ssa_short_circuit_cross_block_purity_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_short_circuit_cross_block.c\` | cross-check | T0 |
| `tests/integration/opt_ssa_gate.rs` | `mir_loop_phi_copy_preserves_loop_carried_value` | \`fixtures/opt/mir_loop_phi_copy.c\` | cross-check | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_four_dimensions` | (inline) | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_admission_stmt_expr` | \`fixtures/c/stmt_expr.c\` | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_admission_typeof` | \`fixtures/c/typeof.c\` | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_admission_va_arg_int128` | \`fixtures/c/va_arg/int128_loop_local_full_width.c\` | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_admission_planned_frame_slots` | \`fixtures/opt/planned_frame_slots.c\` | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_admission_switch_selector_effects` | \`fixtures/opt/switch_selector_effects.c\` | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_volatile_read_once_family` | (inline) | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_w36_size_guard_single_body` | (inline) | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_w36_size_guard_budget` | (inline) | run | T0 |
| `tests/integration/opt_inline_matrix.rs` | `inline_matrix_addr_of_field_and_fn_designator` | (inline) | run | T0 |
| `tests/integration/stage_c_ipa.rs` | `ipa_specialize_pure_call_dce_and_runtime_match_gcc` | (inline) | cross-check | T0 |
| `tests/integration/stage_c_ipa.rs` | `ipa_o3_aggressive_inline_nonstatic_and_initializer_shapes` | (inline) | cross-check | T0 |
| `tests/integration/stage_c_ipa.rs` | `memory_loop_invariant_load_hoisted_and_write_loop_preserved` | (inline) | cross-check | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_fixture_matches_gcc_at_all_levels` | \`fixtures/opt/ssa_pipe_rotation.c\` | cross-check | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_accepts_depth_two_loops_with_own_cells` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_emits_warmup_kernel_and_drain` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_off_reverts_to_the_old_conservative_rejection` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_pipe_off_gives_the_pre_pipelining_product` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_cell_names_respect_existing_user_locals` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_gate_fixture_acceptance_count_grows_by_the_rotated_loop` | \`fixtures/opt/ssa_pipe_chain.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_every_slot_is_written_before_its_first_read` | \`fixtures/opt/ssa_pipe_rotation.c\` | compile | T0 |
| `tests/integration/p16_rotation.rs` | `p16_rotation_runtime_values_are_the_gcc_ones` | \`fixtures/opt/ssa_pipe_rotation.c\` | cross-check | T0 |
| `tests/integration/p16_dump.rs` | `p16_dump_bounds_shared_aggregate_types` | \`fixtures/opt/ssa_pipe_agg_dag.c\` | compile | T0 |
| `tests/integration/p16_dump.rs` | `p16_aggregate_dag_fixture_matches_gcc` | \`fixtures/opt/ssa_pipe_agg_dag.c\` | cross-check | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_break_inside_guard_still_breaks_this_loop` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_fallthrough_reaches_later_statements` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_goto_into_body_label_resolves_after_move` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_return_inside_body_does_not_fall_back` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_nested_loop_break_binds_innermost` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_switch_case_break_binds_switch_not_loop` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_skips_negated_hint_because_then_is_hot` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_blocked_by_cleanup_attribute` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_blocked_by_vla_in_body` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_blocked_by_inline_asm_in_body` | (inline) | run | T0 |
| `tests/integration/codegen_cold_layout.rs` | `cold_outline_is_off_by_default` | (inline) | compile | T0 |
| `tests/integration/codegen_param_home.rs` | `param_home_removes_the_entry_store` | (inline) | compile | T0 |
| `tests/integration/codegen_param_home.rs` | `param_home_five_plus_args_values` | (inline) | run | T0 |
| `tests/integration/codegen_param_home.rs` | `param_home_skips_variadic_functions` | (inline) | run | T0 |
| `tests/integration/codegen_param_home.rs` | `param_home_skips_volatile_params` | (inline) | compile | T0 |
| `tests/integration/codegen_param_home.rs` | `param_home_is_on_by_default` | (inline) | compile | T0 |
| `tests/integration/codegen_param_home.rs` | `stack_passed_params_reach_their_home` | (inline) | run | T0 |
| `tests/integration/codegen_frame_facts.rs` | `raw_facts_survive_after_raw_insn` | (inline) | compile | T0 |
| `tests/integration/codegen_frame_facts.rs` | `slot_fact_survives_call_equivalence` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `slot_fact_crosses_join_label` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `slot_fact_intersects_at_multi_pred_join_label` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `slot_fact_not_kept_at_loop_head` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `nonlocal_home_longjmp_ext` | (inline) | run | T0 |
| `tests/integration/codegen_frame_facts.rs` | `region_home_is_gated_off_and_live_when_on` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `slot_capacity_lru_is_value_neutral` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `debug_info_loclists_describe_home_windows_and_region_needs_none` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `region_home_volatile_memops_binds_nothing_and_keeps_six_accesses` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `cold_tail_merge_is_value_neutral` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `nested_call_sites_are_16_byte_aligned` | (inline) | compile | T0 |
| `tests/integration/codegen_frame_facts.rs` | `block_scopes_reuse_frame_slots` | \`fixtures/c/scoped_frame_reuse.c\` | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `over_align_anchor_written_after_zero_init` | (inline) | compile | T0 |
| `tests/integration/codegen_frame_facts.rs` | `switch_case_expression_depth_fits_temp_slots` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `frame_skip_homed_arms_are_value_equivalent` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `leaf_without_spill_site_has_no_sub_rsp` | (inline) | compile | T0 |
| `tests/integration/codegen_frame_facts.rs` | `int32_frame_rmw_folds_and_matches_gcc` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `mir_call_return_conversion_matches_gcc` | (inline) | cross-check | T0 |
| `tests/integration/codegen_frame_facts.rs` | `mir_caller_saved_live_window_and_rbp` | (inline) | cross-check | T0 |
| `tests/integration/xfail.rs` | `objtool_xfail_cant_decode_instruction` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/xfail.rs` | `objtool_xfail_cant_find_starting_instruction` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/xfail.rs` | `objtool_xfail_cant_find_jump_dest` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/xfail.rs` | `objtool_xfail_rethunk_naked_return` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/xfail.rs` | `xfail_unknown_offload_triple_diagnostic` | (inline) | compile | T0 |
| `tests/integration/xfail.rs` | `xfail_vector_scalar_size_mismatch_rejected` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `static_build_script_exists` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `host_wrapper_rejects_unknown_wp_option` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `host_wrapper_accepts_whitelisted_wp_options` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `m15_strict_warning_compile` | \`fixtures/c/strict_warning.c\` | compile | T0 |
| `tests/integration/glue_misc.rs` | `m2_6_batch_compile` | \`fixtures/smoke/hello.c\` \`fixtures/smoke/arith.c\` \`fixtures/smoke/control_flow.c\` `+9 more` | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `error_diag_github_format_caret_and_source` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `error_diag_msvc_format` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `error_diag_clang_format` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `warning_does_not_block_compilation` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `unsupported_z_options_are_errors` | (inline) | run | T0 |
| `tests/integration/glue_misc.rs` | `no_common_mode` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `unknown_flags_emit_warnings` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `jobs_flag_parsing` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `m2_6_multi_file_stream_output_is_ordered` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/glue_misc.rs` | `response_file_with_comments_and_quotes` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `m5_bootstrap_selftest` | \`fixtures/c/bootstrap_selftest.c\` | compile | T0 |
| `tests/integration/glue_misc.rs` | `m5_bootstrap_determinism` | \`fixtures/c/bootstrap_selftest.c\` | compile | T0 |
| `tests/integration/glue_misc.rs` | `response_file_at_file_expands_arguments` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `pipe_input_c_mode_stdin_to_stdout` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `pipe_input_e_mode_stdin_to_stdout` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `pipe_input_s_mode_stdin_to_stdout` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `pipe_input_default_output_name_is_a_o` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `multi_file_parallel_compile` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `multi_file_parallel_byte_identical` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `multi_file_rejects_output_flag` | (inline) | compile | T0 |
| `tests/integration/glue_misc.rs` | `repeated_opt_flag_last_wins` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_shared_string_literals_match_serial_object` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_shared_float_and_x87_constants_match_serial` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_snapshot_prefix_offset_is_not_shifted` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_compound_literal_and_shared_string_match_serial` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_fixture_main_c_is_byte_identical` | \`fixtures/c/main.c\` | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_object_independent_of_worker_degree` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_object_reproducible_across_repeated_parallel_runs` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_parallel_eligibility_check_has_teeth` | (inline) | compile | T0 |
| `tests/integration/parallel_rodata.rs` | `parallel_rodata_g_build_non_debug_sections_match_serial` | (inline) | compile | T0 |
| `tests/integration/dwarf_gdb.rs` | `gdb_reads_dcc_debug_info_locals_through_reg_and_fbreg` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/dwarf_gdb.rs` | `gdb_line_breakpoint_binds_on_line_that_has_a_dwarf_row` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/dwarf_gdb.rs` | `debug_info_cu_range_spans_all_functions_with_one_die_per_function` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/dwarf_gdb.rs` | `gdb_parallel_o2_keeps_statement_rows_and_register_home` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_selection_lea_coalesce_and_layout` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_varargs_aggregates_and_unsigned_cvt` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_uint128_ops` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_budget_and_rss_guardrails_fall_back_before_emit` | (inline) | compile | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_rejection_is_hard_error_by_default_and_fallback_is_opt_in` | (inline) | compile | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_array_decay_transparent_union_and_wide_varargs` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_scalar_alias_and_float_ops` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_mixed_float_width_promotions` | (inline) | cross-check | T0 |
| `tests/integration/stage_d_mir.rs` | `mir_stage_d_volatile_accesses_are_preserved` | (inline) | compile | T0 |
| `tests/integration/stage_e_mir_inline.rs` | `mir_inline_single_block_scalar_matches_gcc` | (inline) | cross-check | T0 |
| `tests/integration/stage_e_mir_inline.rs` | `mir_inline_default_off_and_cost_gate` | (inline) | compile | T0 |
| `tests/integration/stage_e_mir_inline.rs` | `mir_inline_multiblock_cfg_stack_and_boundaries` | (inline) | cross-check | T0 |
| `tests/integration/stage_e_mir_inline.rs` | `mir_inline_with_debuginfo_compiles_and_runs` | (inline) | run | T0 |
| `tests/integration/stage_e_mir_inline.rs` | `mir_inline_budget_falls_back_cleanly` | (inline) | compile | T0 |
| `tests/integration/x86_shared_mir.rs` | `x86_shared_mir_default_output_is_unchanged` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/x86_shared_mir.rs` | `x86_shared_mir_integer_ops_match_expected` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/x86_shared_mir.rs` | `x86_shared_mir_div_rem_shift_are_routable` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/ast_layout.rs` | `ast_layout_matches_plan` | (inline) | compile | T0 |
| `tests/integration/ast_layout.rs` | `print_ast_layout` | (inline) | compile | T0 |
| `tests/integration/public_api.rs` | `public_module_paths_remain_available` | (inline) | compile | T0 |
| `tests/integration/cpp_symbols.rs` | `cpp_mangling_fixtures_are_referenced` | \`fixtures/cpp_mangling/link_names.cpp\` | compile | T0 |
| `tests/integration/cpp_symbols.rs` | `cpp_mangling_symbol_gap_is_reported` | (inline) | cross-check | T0 |
| `tests/integration/tool_contracts.rs` | `script_passes_bash_n` | (inline) | compile | T0 · cfg(unix) |
| `tests/integration/tool_contracts.rs` | `dry_run_succeeds_and_limits_everything` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/tool_contracts.rs` | `stale_binary_with_skip_build_hard_errors` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/tool_contracts.rs` | `fresh_binary_with_skip_build_does_not_error` | (inline) | run | T0 · cfg(unix) |
| `tests/integration/tool_contracts.rs` | `components_can_be_narrowed` | (inline) | run | T0 · cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_virtual_group` | \`fixtures/cpp_abi_virtual\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_lifecycle_group` | \`fixtures/cpp_abi_lifecycle\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_overload_group` | \`fixtures/cpp_abi_overload\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_rtti_group` | \`fixtures/cpp_abi_rtti\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_eh_group` | \`fixtures/cpp_abi_eh\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_template_group` | \`fixtures/cpp_abi_template\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_c_style_decls_group` | \`fixtures/cpp_abi_c_style_decls\` | cross-check | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_groups_are_all_covered` | \`fixtures/cpp_abi_virtual\` \`fixtures/cpp_abi_lifecycle\` \`fixtures/cpp_abi_overload\` `+4 more` | compile | T0 · file-cfg(unix) |
| `tests/targets/cpp_abi_gcc_cross_check.rs` | `cpp_abi_fixtures_are_standard_cxx` | (inline) | cross-check | T0 · file-cfg(unix) |
| `tests/targets/disasm_snapshot.rs` | `snapshot_cases_all_pass` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `diagnostic_error_snapshots` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `e0100_no_input_file_cli` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `e0100_cannot_read_file` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `w0001_implicit_int_error_snapshot` | \`fixtures/errors/w0001.c\` | compile | T0 |
| `tests/targets/errors.rs` | `w0004_asm_goto_missing_label_warning_snapshot` | \`fixtures/errors/w0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `w0501_implicit_fallthrough_warning_snapshot` | \`fixtures/errors/w0501.c\` | compile | T0 |
| `tests/targets/errors.rs` | `w0501_cpp_implicit_fallthrough_warning_snapshot` | \`fixtures/errors/w0501_cpp.cpp\` | compile | T0 |
| `tests/targets/errors.rs` | `e0205_unreadable_include_snapshot` | \`fixtures/errors/e0205.c\` | compile | T0 · cfg(unix) |
| `tests/targets/errors.rs` | `e0209_force_include_unreadable_snapshot` | \`fixtures/errors/e0209.c\` | compile | T0 · cfg(unix) |
| `tests/targets/errors.rs` | `e0208_invalid_utf8_snapshot` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `diagnostic_format_locked_snapshot` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diagnostic_format_version_is_current` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `all_snapshots_match_locked_schema` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `cases_have_matching_fixtures_and_snapshots` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `cli_multiple_sources_error` | (inline) | compile | T0 |
| `tests/targets/errors.rs` | `cli_relocatable_accepts_source_inputs` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diagnostic_format_has_location_and_caret` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_color_never_strips_ansi` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_color_always_emits_ansi` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_color_rejects_unknown_value` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_format_clang_strips_brackets` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_format_msvc_uses_file_line_col` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_format_vi_is_single_line` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_format_sarif_emits_json` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_format_rejects_unknown_value` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/errors.rs` | `diag_template_tree_runs_without_panic` | \`fixtures/errors/e0004.c\` | compile | T0 |
| `tests/targets/g10_snapshot_baseline.rs` | `g10_snapshot_text_sha256` | (inline) | compile | T0 |
| `tests/targets/perf_regression.rs` | `perf_extern_decl_scaling` | (inline) | compile | T0 |
| `tests/targets/perf_regression.rs` | `perf_function_param_scaling` | (inline) | compile | T0 |
| `tests/targets/perf_regression.rs` | `perf_large_frame_compiles` | (inline) | compile | T0 |
| `tests/targets/perf_regression.rs` | `perf_deep_declaration_no_stack_overflow` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_profile_generate_is_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_profile_use_missing_path_rejects` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_emit_asm_still_works_with_profile` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_test_coverage_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `gcov_end_to_end_counter_gate` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_autofdo_text_profile_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_autofdo_binary_profile_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_autofdo_missing_path_rejects` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_lbr_profile_text_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_lbr_profile_missing_path_rejects` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_memprof_use_binary_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_memprof_use_missing_path_rejects` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_topdown_with_pgo_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `autofdo_weight_influences_section_layout` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `lbr_weight_influences_section_layout` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `memprof_weight_influences_section_layout` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `topdown_metrics_with_optimization` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_nvcc_missing_generates_host_flags` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_rocm_search_dirs` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_host_flags_include_rpath` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_device_link_commands` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_diagnostics_on_missing_runtime` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_driver_link_render_script` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_compile_without_nvcc_succeeds` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_runtime_kernel_launch_returns_not_available_without_driver` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_runtime_rocm_probe_returns_not_available_without_driver` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_cuda_probe_returns_not_available_without_driver` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_runtime_launch_without_device_code_fails_fast` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_runtime_kernel_not_found_returns_correct_error` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_record_profile_rejects_missing_path` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fopenmp_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fopenmp_targets_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fcuda_and_fhip_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fmemprof_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `memprof_runtime_end_to_end_gate` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_topdownmetrics_accepted` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_lbr_profile_rejects_missing` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fopenmp_eq_variants_parsed` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fopenmp_targets_forms_parsed` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_fopenmp_targets_bad_triple_rejects_with_value` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_offload_arch_forms_parsed` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `cli_offload_arch_bad_value_rejects_with_value` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_openmp_emits_section_with_pragma_locations` | \`fixtures/c/offload_omp.c\` | compile | T0 |
| `tests/targets/profile.rs` | `offload_cuda_emits_section_with_func_locations` | \`fixtures/c/offload_cuda.c\` | compile | T0 |
| `tests/targets/profile.rs` | `offload_arch_recorded_in_entry` | \`fixtures/c/offload_cuda.c\` | compile | T0 |
| `tests/targets/profile.rs` | `offload_cuda_requires_flag_with_precise_location` | \`fixtures/c/offload_cuda.c\` | compile | T0 |
| `tests/targets/profile.rs` | `offload_global_host_mixed_rejects_with_location` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_hip_emits_section_with_amd_triple` | \`fixtures/c/offload_cuda.c\` | compile | T0 |
| `tests/targets/profile.rs` | `pgo_profile_values_generates_runtime_histogram_gate` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `pgo_end_to_end_profraw_merge_profdata_use_gate` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `offload_device_codegen_pipeline_verbose_output` | \`fixtures/c/offload_cuda.c\` | compile | T0 |
| `tests/targets/profile.rs` | `offload_device_codegen_unsupported_triple_error` | (inline) | compile | T0 |
| `tests/targets/profile.rs` | `profile_values_standalone_compilation` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `o2_object_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `o3_object_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `o2_assembly_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `o2_with_debuginfo_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `o0_and_o1_stay_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `mir_inline_object_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `linked_executable_is_byte_reproducible` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `rebuild_block_uses_source_declaration_order` | (inline) | compile | T0 |
| `tests/targets/reproducibility.rs` | `parallel_codegen_preserves_program_level_facts` | \`fixtures/c/parallel_global_facts.c\` | compile | T0 |
<!-- END GENERATED -->
