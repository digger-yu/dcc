# DCC 缺失特性与已知限制

> 最后更新：2026-12-01 — 基于当前源码、测试与脚本审计
> （2026-12-01 新增「C / C++ 标准符合性缺口」一节，对照宿主 gcc 15.3）
>
> 已支持特性详见 `docs/reference/support_features.md`。本文件只记录仍不支持、
> 明确降级、仍为 stub/no-op，或缺少测试契约的项目。

## 后端 codegen 限制

> 非 x86 后端 mini-assembler 已支持常见指令 (-c 路径编码机器码), 详见 `support_features.md`

| 限制 | 说明 |
|------|------|
| `-falign-jumps=N` / `-falign-loops=N` (N>1) | DCC 不执行代码段对齐；`=1` 等价于不对齐，静默接受；其他值发出警告 |
| `-mpreferred-stack-boundary=N` (N≠2) | DCC 不调整栈对齐；`=2` 为内核默认，静默接受；其他值发出警告 |
| `-fno-plt` | 接受但无操作；内核不使用 PLT，DCC codegen 不生成 PLT 入口 |
| `-ftrampolines` / `-fno-trampolines` | 接受但无操作；嵌套函数直接调用通过 `__builtin_call_with_static_chain` 支持；嵌套函数取地址时生成栈上 trampoline (设置 r10=父帧指针后跳转)，用户需确保栈可执行 (mprotect PROT_EXEC) 或通过 `-z execstack` 链接 |
| 优化器完整 TBAA / `-fstrict-aliasing` | **部分支持**。`member_store_forward` 在 strict aliasing 下对可证明不重叠的标量记录字段做存储转发，并对 common initial sequence、聚合包含、union、`may_alias`、volatile 等边界保守处理；`-fno-strict-aliasing` 关闭跨类型不别名推断。尚不支持通用 TBAA，两个开关均静默接受。判据：`tree-ssa/pr27799.c` 与 `member_store_forward` 单测。|
| x86 段寄存器限定符 `__seg_gs` / `__seg_fs`（**指针 pointee** 位置） | 已实现且逐形核对：解引用、下标、成员、复合赋值/自增自减、cast、typedef、typeof、局部/形参/函数返回类型均发 `%gs:`/`%fs:`，与 gcc 一致。| 
| x86 段寄存器限定符加在**对象本体**上 | 已实现：`__seg_gs int gv;` 后读 / 写 / 下标 / 成员 / 复合赋值 / 自增自减 / 聚合拷贝均发 `%gs:`/`%fs:`，与 gcc 同形。做法是「符号→段」表（`Codegen::global_seg`，键是**过 `resolve_global_key` 之后**的符号键，函数体内 `static` 靠 mangled 名）+ `emit_global_load` / `emit_global_store` 两个下发口。两个**刻意不做**的形状：取址（LEA）不发前缀（GAS：`segment override on 'lea' is ineffectual`，地址仍不含段基），以及段与 TLS 不合并（前者改指令字节、后者改重定位种类）。判据：`seg_qualifier_on_object_body_emits_segment_prefixes`（正向 24 项按前缀**笔数下限**、fs 5 项、反向对照 13 项、两档都跑 + gcc 四档执行级对拍）。历史与未做的诊断未单独成文（本行即记录）。|
| IFUNC（`__attribute__((ifunc))` / `target_clones`）与动态链接 | **已真修**（resolver 从内置链接器搬回 codegen）。`.o` 里 `compute` 是 `STT_GNU_IFUNC` 且与 `compute.resolver` **同址同尺寸**，resolver 体真做 CPUID（`call __dcc_cpu_indicator_init` + `testl $位,__dcc_cpu_model(%rip)` + 两个 `lea <变体>` + `ret`）⇒ 宿主 `ld` 原生可处：`file` 报 `dynamically linked`、`readelf -d` 有 `NEEDED libc.so.6`、`readelf -rW` 有 `R_X86_64_IRELATIVE`，运行与 gcc 逐字一致。`driver.rs` 里「含 IFUNC 就改道内置链接器」的分支与 `elf_has_ifunc_symbols` 已删 —— 静默降级那个形状不再存在。`__builtin_cpu_supports` / `__builtin_cpu_is` 同时从恒假桩变成真实现（逐名与 gcc 对照；dcc 给 0/1、gcc 给 libgcc 位值，文档只保证 non-zero），且检测体自包含（`nm -u` 不引用 `__cpu_model`/`__cpu_indicator_init`）。特性位/优先级/分类表只有一份，在 `semantics::cpu_isa`，`link/target_clones.rs` 为薄转发（仍服务 `.dcc.ifunc`/外部 `.o`）。仍走内置链接器的静态路径不做运行时派发（绑 default），但它三行齐报、不静默；且该静态路径**不再**把 libc/libgcc 入口留成未定义 —— 被真重定位引用的 `printf`/`sqrt` 之类直接 `E0302` 并归因（放行前提与判据见 `support_features.md` 的「DSO 缓存与 -lxxx 解析」行）。名字集基线（2026-10 重定）：宿主参考编译器是 gcc 15.3，它删了 `knl`/`knm`（`__builtin_cpu_is`）与 `avx512er`/`avx512pf`（`__builtin_cpu_supports`），dcc 已跟着删，这 4 个名字现在报与其他未知名同形的 `E1125`；**但 gcc 15 同时新增了** `emeraldrapids`/`raptorlake`/`gracemont`/`znver5` 与约 50 个特性名（`avx10.1`/`apxf`/`kl`/`sha512`/`prefetchi`…），dcc 尚未采用，故当前 dcc 集 = 「gcc 13.3 实测集 − 上述 4 名」，不等于「与宿主 gcc 逐名一致」；新增的四个型号名还需要 AMD family 1Ah 的 CLASSIFY 分组才能补。该偏差由 `cpu_is_names_equal_the_host_gcc_measured_set` 显式钉住，不是静默漂移。历史与实测边界本行为准。判据：`target_clones_links_dynamically_with_codegen_resolver`（原三态哨兵已翻）、`target_clones_runtime_resolves_to_non_default_variant`、`attr_target_clones_cpu_supports_matrix_matches_gcc`、`attr_target_clones_cpu_is_model_names_match_gcc`、`table_agrees_with_host_detector`、`target_clones_libc_links_via_host_cc_and_builtin_failure_is_attributed`。|
| `target_clones` 各变体的**机器码目前相同** | dcc 没有 per-function 的 ISA codegen：`FuncDecl` 带 `target_clones` 元信息，但 ISA 上下文不传到指令选择层，所以 `compute.sse4_2` 与 `compute.default` 逐字节一样（已按 `st_size` 全量比过四组）。“选中了哪个变体”因此只能由地址差与手写 `ifunc` 观察。不属于上一行那条链接缺陷（它修的是链接方式），是独立一项。|
| 地址空间的**诊断** | gcc 对 `int * __seg_gs p`（限定符在 `*` 之后）、自动变量带段、`__seg_gs` 指针与普通指针互相赋值均报错；dcc 全盘接受（比 gcc 宽松）。不会错值，但也不是契约对齐。|

## C 前端 / 优化器限制

| 限制 | 说明 |
|------|------|
| `const typeof(<含内建类型查询的表达式>)` 的 `const` 丢失 | `parse_type()` 的 `typeof(...)` 分支在操作数前后快照/回写 `decl_storage`/`decl_attrs`/`spec_quals`/`decl_quals`/`spec_addr_space`/`decl_auto_type`，但操作数本身走到 `__builtin_types_compatible_p(...)` 这条分支时（`parser.rs` 里直接 `parse_type()` 两次后 `continue`）**不保存/恢复** `spec_quals`，于是外层 `typeof(...)` 恢复出来的 spec 限定符与进入时不同。实测 `include/kunit/test.h` 的 `_KUNIT_BASE_BINARY_ASSERTION`：`const typeof(left) __left = (left)` 与 `const typeof(right) __right = (right)` 是同一行宏展开的两个兄弟，dump 出来 `__left` 的 `quals=const`、`__right` 的 `quals=0`。影响：依赖 `quals.is_const()` 的常量传播收不到后者（`if (__left == __right)` 折不掉，KCOV `trace-cmp` 跟着插桩）。当前由 `opt.rs::block_cand_of` 的「块内无写点」判据绕过（非 const 候选 + `collect_cprop_disqualifiers(hazards_only=false)` 写集剪枝），不阻塞内核构建。修 parser 需先把 `parse_type()` 的限定符状态改成显式入参/返回值，牵连面大，暂不动。 |


## C / C++ 标准符合性缺口（对照 GCC 15.3）

> 本节只回答一件事：**标准文本里的哪些东西 dcc 还没有**。平台、链接、自举类缺口见本文件
> 其余小节；已支持项见 `docs/reference/c_standard.md` 与 `docs/reference/support_features.md`。
> 状态取自源码与 `tests/skip/` 基线，不取自计划文档；每条都给复核入口。

### 全局差异：`-std` 不做逐条语法门禁

`StdMode` 只驱动少数语义与关键字开关（`__STDC_VERSION__`、隐式 `int` 声明、
`static_assert` 是否为关键字、函数返回类型上的顶层限定符折不折）。因此 `-std=c89` 仍接受
C99/C11 语法，`-std=c99` 仍接受 C23 语法 —— gcc 会逐条拒。**这是比任何单个特性都大的
差异**，也意味着不能拿 dcc 当可移植性门禁。

`-std=c++98` / `-std=c++03` 没有独立模式，直接折成 `StdMode::Cpp11`（`src/session/cli/` 的映射
分支，注释自述「C++98 语料在 C++11 下仍然成立」）。C++98 专有差异（`>>` 模板闭合、
`long long` 的可用性等）既不检查也不拒收。

### C 侧

| 缺口 | 现状 | 证据 |
|------|------|------|
| `_BitInt(N)` 位精确 | 值模型按宽度映射到 8/16/32/64 位宿主类型。**x86_64 已在四条转换边界做 N 位截断/回绕**（初值/赋值/强制转换/实参返回，`gen_bitint_truncate`）；仍缺：中间运算用承载宽度（`_BitInt(7) 100+100` 提前回绕）、`__builtin_*_overflow` 按宿主宽度、C2Y N3747 的结果精度传播、>64 位、非 x86_64 后端 | `src/codegen/x86_64/emit/expr/int_ops.rs` 的 `gen_bitint_truncate`；`tests` 的 `bitint_narrow_wraparound_is_bit_precise`；`tests/skip/gcc_dg_skip.txt` 的 `bitint-*.c` |
| `constexpr` 的求值强制 | 已强制（`E0011`）。本轮补齐两处：聚合初值逐元素检查（旧实现把整个 `InitList` 丢给 `eval_full`，全常量的结构体/数组初值被**误拒**）、指针初值只许空指针（`'constexpr' pointer initializer is not null`）。仍宽松：`constexpr` 函数按 `inline` + `always_inline` 处理，而 gcc 直接报错 | `src/frontend/parser/` 的 `constexpr_init_violation` |
| `_Decimal32/64/128` | 无 DFP：拼写映射到 `float`/`double`/`long double`；riscv64/arm 解析期即 `E1193` | `src/frontend/parser/` 的 `KwDecimal*` 分支与 `d980_spelling_in_scope` |
| `_Float16` 真实表示 | 退化成 `float`（`sizeof` 为 4） | `docs/reference/c_standard.md` |
| `_Float128x` | 一律拒（与 gcc 15.3 默认钩子的行为对齐，因为默认钩子也交不出该类型） | `src/frontend/parser/` 的 `d980_spelling_in_scope` |
| `[[attributes]]` | 标准 7 枚全有语义（deprecated/fallthrough/nodiscard/maybe_unused/noreturn/unsequenced/reproducible），一条 `[[a, b]]` 按顶层逗号逐条生效；`[[gnu::…]]` 命名空间映射到 `__attribute__` 同一批字段，`[[using gnu: …]]` 也认；无命名空间的未知属性交 `W0505`（同 gcc `-Wattributes` 的 warning 定位）。GNU 名字中带复杂参数的一小撮（`format`/`alloc_size`/`target_clones`…）静默接受不改语义 | `src/frontend/parser/` 的 `parse_std_attributes` / `apply_gnu_std_attribute` |
| GCC 15 专有 `hardbool` 属性 | 未支持，14 个 torture 用例整族跳过。**不是「加个属性」级别的活**：需要 `Type` 携带 (falseval, trueval) 位模式、转换时归一化到这两个值、比较/位域/SysV 传参按该表示走 ABI，且宿主只有 gcc 13（不认 `hardbool`）做不了逐值对拍 | `tests/skip/gcc_dg_skip.txt` |
| C2Y 草案 | 已有独立模式 `StdMode::C2Y`/`GnuC2Y`（`-std=c2y`/`-std=gnu2y`），语法基线同 C23，`__STDC_VERSION__` 暂报 `202312L`；缺的是草案专属语法（C2Y 新特性本身没做） | `src/session/cli/` 的 `StdMode::C2Y` 与 `parse_std` 映射 |
| 真 SIMD intrinsics | `src/headers/x86intrin.h` 仅 205 行标量模拟，无 AVX/AVX-512 intrinsic（`_mm256_*`、`<immintrin.h>` 全无） | 该文件头注释自述 |
| OpenMP | `#pragma omp` 只被收集（记行号 + 指令文本），无并行区域降级 | `src/frontend/preproc/` 的 `omp` 分支 |
| `#pragma GCC target/optimize/ivdep/push_options` | `ivdep`/`unroll` 已接受（no-op 与指令登记），`push_options`/`pop_options` 已按栈成对接受；**仍无** `target`/`optimize` 的函数级语义（codegen 不消费 per-function ISA/优化档） | `src/frontend/preproc/` 的 `gcc_ivdep_and_option_stack_pragmas_are_accepted` |
| 优化器：VRP、通用 TBAA、向量化、libm 内建常量折叠 | VRP/TBAA/向量化缺；libm 内建的**常量折叠**已在 `src/frontend/const_eval/`（`eval_math_builtin`），本轮补的是它的**运行期**缺口：`lround`/`llround`/`lrint`/`llrint`/`ilogb` 转发 glibc，`lceil`/`llceil`/`lfloor`/`llfloor` 调 `ceil`/`floor` 后转整型（此前非恒参直接 `E0018`）。仍有 `builtin-minmax-1.c`/`builtin-modf-1.c` 因折叠值与 gcc 不一致而引用 `link_error`、`builtin-nonneg-1.c` 缺 `__builtin_signbit` 运行期实现。截至 2026-12-01，`tree-ssa/ssa-ccp-33.c`、`ssa-copyprop-3.c`、`pr100359.c`、`builtin-math-3/4/6/7.c`、`builtin-cproj-1.c`、`builtin-explog-1.c`、`builtin-nonneg-1.c`、`builtin-minmax-1.c`、`builtin-modf-1.c` 仍在 skip 列表（该列表随修复收缩，以文件现状为准） | `tests/skip/gcc_dg_skip.txt` |
| `-O1/-O2` 档位基线 | 默认档零失败；`-O1/-O2` 仍有 link_error 类、`__builtin_constant_p` 常量判定、`_FORTIFY_SOURCE` 的 `__printf_chk` 族、`-finstrument-functions`、pr58385 | `tests/skip/torture_known_fail_execute.txt` 头注释 |

### C++ 侧

**标准模式**：有 `c++11/14/17/20/23`，**没有 `c++26`**（`src/session/cli/` 无该分支；gcc 15 已有部分
C++26）。C++98/03 见上文「全局差异」。

**按版本列缺失特性**：

| 版本 | 缺口 |
|------|------|
| C++17 | 类模板实参推导（CTAD，含 deduction guide）、折叠表达式 —— 二者在 `src/cpp/` 全仓 0 处实现；聚合允许 public 非虚基类，而聚合槽表只数直接字段（账本 D409） |
| C++20 | `<=>`（lexer 无 spaceship token）、`import std` 与 header units（只有一条解析测试）、`constinit` 的强制语义（只有关键字）、`if consteval`、`[[likely]]`/`[[unlikely]]`/`[[no_unique_address]]`、`explicit(bool)` |
| C++20 模块 | 自研 BMF 文本格式，不是标准 PCM/IFC；无 header unit、无 `std` 模块 |
| C++20 concepts | 约束求值只覆盖 `sizeof(T)<=N` / `same_as` / `derived_from` 一类，非完整约束求解 |
| C++23 | 多下标、`<expected>`、`<flat_map>`、`<print>` 已有；缺 `<stacktrace>`、`<mdspan>`、`<generator>`、`import std` |

**核心语义缺口**（比缺头文件更致命；来源是 `docs/reference/cpp_native_gcc_ledger_local.md` 的 288 条 ⚪，
这里只摘影响面最大的）：

1. 重载解析不完整：构造决议的宽容档只比元数、不问形参类型；braced 临时一条可行性都不问；
   整型→枚举、scoped enum 的语境转换不问。
2. 名字查找不是两阶段：类体按整段扁平表查，不看声明点之前那一截；不同命名空间的同名类型
   被认成一枚。
3. 体外模板成员定义不解析（`template <class T, int N> vec<T,N>::vec() {}`）。
4. dependent base（模板类型形参作基类）硬报「基类找不到」。
5. 类模板实例的静态数据成员从不发射实体。
6. 引用 declarator 覆盖不全：`int (&r)[3]`、引用包裹函数指针的形参。
7. 赋值/复合赋值的求值顺序不按 C++17 `[expr.ass]` 从右往左。
8. 全局引用变量定义被拒（`int &gref = ip;`）。

**标准库**：`src/cpp/stdlib/headers/` 共 54 个头，libstdc++ 有数百个。缺
`<stack>` `<queue>` `<unordered_map>` `<random>` `<sstream>` `<fstream>` `<iomanip>`
`<variant>` `<atomic>` `<format>` `<complex>` `<valarray>` `<barrier>` `<latch>`
`<semaphore>` `<stop_token>` `<memory_resource>` `<execution>` `<stacktrace>`
`<mdspan>` `<generator>` `<locale>`；已有的 `<regex>`/`<ranges>`/`<filesystem>`/
`<thread>`/`<chrono>` 是子集实现。

### 复核命令

```bash
cat tests/skip/gcc_dg_skip.txt                              # C：gcc dg 已知缺口
grep -c '^- \[ \] ⚪' docs/reference/cpp_native_gcc_ledger_local.md    # C++：账本未支持项条数
sed -n '/fn level(/,/^    }/p' src/cpp/feature_matrix.rs      # C++：能力矩阵真源
sed -n '2589,2640p' src/session/cli/                               # -std 映射（含 c++98/c2y 折档）
```

## 链接器 / 对象文件限制

| 限制 | 说明 |
|------|------|
| COFF 动态链接 | COFF 目标文件可生成、解析并链接为 PE 可执行文件；但不支持 DLL 导入表、动态链接等高级 PE 特性 |

## 交叉编译 / 缺失平台

| 缺失平台 | 说明 |
|----------|------|
| RISC-V 32 | triple 可解析，但没有 codegen：`Arch::has_backend()` 为 false，emit 报 `E0399` |
| Darwin / Mach-O | 无 Mach-O 对象与链接支持 |
| WASM | 无 wasm32/wasm64 codegen |
| AVR / MSP430 / Xtensa | 无 embedded backend |
| PowerPC / LoongArch64 | 无对应 codegen/link 路径 |

## 自举

| 步骤 | 状态 |
|------|------|
| 步骤 1: 自举基础设施 | ✅ 完成 — `src/session/bootstrap.rs` 三层对比 (byte/struct/semantic)，`--bootstrap-compare=<ref.o>` CLI |
| 步骤 2: `dcc0 → dcc1` 编译验证 | ✅ 完成 — `bootstrap_selftest.c` (14 组测试) + `scripts/build/bootstrap.sh` 4 阶段流程 |
| 步骤 3: `dcc1 → dcc2` 确定性验证 | ✅ 完成 — 字节级 + 语义级对比通过；多文件编译一致性验证通过 |

## 本地基线

- 工作区：`~/dcc`
- 编译流程：`cargo build --release` + `bash scripts/ci/test_all.sh`
- 内核树：`~/linux-7.1`，需已有 `.config`（QEMU 启动需启用
  `CONFIG_SERIAL_8250_CONSOLE`）
- GCC 子集：`~/gcc-src` + `scripts/libiberty_combined.sh`
  （由 `cargo test --test integration` 驱动）
- 内核全树：`scripts/kernel/full_check.sh`（默认保留缺产物 SKIP；
  `STRICT_FULL_BUILD=1` 要求 vmlinux / bzImage / modpost / pahole /
  objtool / QEMU boot 全部硬通过）
- QEMU：`scripts/kernel/qemu_boot_matrix.sh`（需 `qemu-system-x86_64` +
  bzImage；2026-08-27 验证通过，串口启动日志正常；16 位 C 自 2026-11-25 起由
  `src/codegen/x86_16/` 后端直编，all-dcc `bzImage` 走真实 setup 路径启动到 `/init`）。
  PVH `scripts/kernel/pvh_verify.sh --boot` 是并行的第二条验收路线（见 `kernel_build_guide.md` 第 9 节）
