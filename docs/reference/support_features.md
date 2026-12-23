# DCC 已支持特性清单

> 最后更新：2026-12-02 — 基于 Linux 7.1 allmodconfig 全树编译（dcc 单独编译，不用 gcc）。
> 16 位 setup（`arch/x86/boot/**`）自 2026-11-25 由 `src/codegen/x86_16/` 直编，
> all-dcc `bzImage` 经真实 setup 路径启动到 `/init`。
>
> 测试计数是易失数据，不写死在这里：以 `bash scripts/ci/test_all.sh` 当日输出为准
> （最近一次全量 `cargo test --release`：lib 4071 通过 / 0 ignored，
> integration 1882 通过 / 6 ignored）。
>
> 缺失特性与已知限制详见 `docs/reference/missing_features.md`

## 核心门禁

| 特性 | 证据 |
|------|------|
| typed IR + 严格语义 | `cargo test` integration（static_assert / unknown typedef / int128）+ `tests/targets/errors.rs` snapshot（E1003–E1008 等）；IR lowering 保留类型定义 (StructDef/UnionDef/EnumDef/Typedef)；`Module::type_info()` 提供结构化类型信息查询（struct/union 字段布局、enum 变体、typedef 别名），优化 pass 和 LTO 可直接查询而无需回溯 AST；`Type::Named` 预扫描解析 + W1013 降级；`ArraySize::Var` 尝试常量求值；StmtExpr 保留所有 block items |
| SysV va_list（GP） | `tests/fixtures/smoke/va_list.c` |
| SysV va_list SSE | `tests/fixtures/smoke/va_list.c`（GP + float/double） |
| asm goto + computed goto | （示例已随 examples/ 清理移除；前端能力保留） |
| 自定义 ELF section / WEAK / HIDDEN | `tests/fixtures/smoke/elf_attrs.c` + readelf 断言 |
| __int128 / register asm / 全局符号 | `tests/fixtures/c/int128_log.c` |
| 预处理 forced-include 注释安全 | `tests/fixtures/c/comment.h` |
| mod/devicetable 生成 TU | `devicetable-offsets.c` 直接 `-S` 输出 50+ `SIZE_*` 行 |
| DWARF + BTF（完整类型信息） | `-g` 生成 `.debug_*` + `.BTF`（含编译单元中所有类型的完整 BTF 信息，支持 pahole -J 直接解析）；BTF 输出保留 const/volatile/restrict 限定符（BTF_KIND_CONST/VOLATILE/RESTRICT），struct/union 字段限定符正确传播，满足 BPF CO-RE 需求 |
| objtool / ORC 帧信息 | `-g`/`-fno-omit-frame-pointer` 生成 CIE+FDE `.eh_frame`；`-mfunction-return=thunk-extern` 下函数尾声、空 global asm 函数和 mini-asm `ret` 均跳转 `__x86_return_thunk`，避免 MITIGATION_RETHUNK 裸 `ret` |
| `-S` 汇编输出 | lock/SSE 前缀；自定义节按 `.section` 分组 |
| QEMU bzImage boot 门禁 | `scripts/kernel/qemu_boot_matrix.sh` 在 bzImage 存在时默认硬门禁，缺 QEMU 或缺 boot log 关键字符串均失败；`full_check.sh` strict 模式导出 `REQUIRE_QEMU_BOOT=1`；`strict_qemu_boot_*` 集成测试固化契约；2026-08-27 实际验证：`qemu-system-x86_64` 加载 dcc 编译的 Linux 7.1 bzImage，串口启动日志正常（需启用 `CONFIG_SERIAL_8250_CONSOLE`）。`arch/x86/boot/**` 的 16 位 C 自 2026-11-25 起由 `src/codegen/x86_16/` 后端直编（24/24 setup 对象、`setup.bin` 26 016 B、`bzImage` 35 954 688 B 经真实 16 位 setup 路径启动到 `/init`，见验证报告第 8.16 节）；PVH `vmlinux` 是并行的第二条验收路线（`kernel_build_guide.md` 第 9 节） |
| Linux vmlinux 完整 ELF 内核映像 | dcc 编译 Linux 7.1 全树生成 16MB vmlinux (ET_EXEC x86-64)；零 objtool 错误；`__ex_table` 异常表、`.fixup` 修复代码、嵌套 `.pushsection`/`.popsection` 完整支持；vdso64.so.dbg 正确生成 |
| Linux kernel object corpus | 固化真实 Linux `.o` 样本：`tests/fixtures/corpus/io_delay.o`、`fair.o`、`clz_ctz.o`；`kernel_object_corpus_*` 测试校验 ELF64/ET_REL/ORC 节和代表性函数符号 |
| CI/fixtures 路径防回归 | `.github/workflows/kernel-bench.yml` 与 `scripts/perf/bench_phase_e.sh` 使用当前 `tests/fixtures/smoke/*` 路径；`scripts/fixtures/check.sh` 扫描 workflows/scripts 中的 tests/fixtures 引用并要求文件存在 |

## 优化器

| 特性 | 说明 |
|------|------|
| 线性扫描寄存器分配 (P12) | `-O3` 启用；SSA 层按活跃区间把局部变量绑定到物理寄存器家（callee-saved `POOL` 4 个：rbx/r12/r14/r15 + caller-saved 延伸池 r8/r9 默认开启），家经 `VarDecl::home` / `LocMap` 进入产物；候选号在 caller 边界走 persist/restore 窗口保护，寄存器耗尽时把活区间溢出到 `Location::Spill` 栈槽并在 def/use 点物化；asm clobber、嵌套函数、EH 已接入守护；DWARF 对有寄存器家的局部发 `DW_OP_regN`。设计文档见 `docs/architecture/p12-physreg-spill-design.md` |
| UBSAN IR 层插桩 (P12b) | `-O3` 启用; 在优化后的 SSA IR 上扫描可能 UB 的指令 (除法/取余/移位/有符号加减乘/取反), 插入 `__dcc_ubsan_*` guard; 与 AST 层 sanitizer 互补: AST 层在 SSA 构造前插桩, 优化可能消除检查; IR 层在优化后插桩, 能捕获优化新建的操作; 编译期已知安全的操作 (如除以非零常量) 跳过插桩; guard 作为 pass hint 在 SSA→AST 重建时自动过滤 |
| AST-GVN 循环头作废 | `-O2` 的 `ast_gvn`（`src/ast_gvn.rs`）在改写 `while`/`for` 条件**之前**先按循环体（含 `for` 的 step）里的写把「可用表达式表 + 拷贝表」作废：条件每轮重求值，体内被写的名字在第二轮起不再等于循环开始时的值。旧实现把 `copies[b] = a` 带进 `while (b)` 改成 `while (a)`，而 `a`/`b` 在体内各自改写 ⇒ 计数变量归零后条件仍读另一个变量，形成死循环（实测 `lib/raid6/mktables` 空转 15 小时，`gfpow()` 的 `gfmul(a, a)` 内联后两个形参来自同一实参）；同一族洞也堵了 `switch`/`goto`/标签/`asm goto`/C++ `invoke` 等未建模语句（旧 `_ => {}` 让表原样穿过，现整表作废）。报障开关 `DCC_GVN_LOOPTRACE=1` 把「旧实现会改错」的循环头打到 stderr。回归用例 `tests/fixtures/opt/gvn_loop_header_copy.c`（集成测试 `gvn_loop_header_copy_stays_out_of_loop_condition`，-O0/-O2/-O3 均应有限步退出且 GF 自校验通过） |
| `do{…}while(0)` 常量拍平 | `-O1` 起的 `fold_branches_stmt` 在 `Stmt::Do` 的条件折成常量 0 时把循环**拍平成块**（与 `while`/`for` 同一判据：条件里无未解析的 `__builtin_constant_p`、被丢的臂里没有仍被引用的活标号），并把块内 `break`/`continue` 改写成 `goto __inl<N>__doend`（合成标号走 `is_inliner_label` 豁免）。内核的 `WRITE_ONCE`/`KUNIT_BASE_BINARY_ASSERTION`/`kvm_cpu_cap_init` 全用 `do{}while(0)` 包，不拍平每个宏留 3 条死回跳（`mov $0,%eax; test %eax,%eax; jne <自身>`），开了 `-fsanitize-coverage=trace-cmp` 后每条比较再多一次 `__sanitizer_cov_trace_cmp4` 调用。语义判据：`do{ … }while(0)` 里的 `break`/`continue`（含嵌套循环里的）落到正确位置（最小夹具三档对拍）；内核侧 `lib/tests/overflow_kunit.o` 的 `mini_same_type` 1825 → 1377 字节 |
| 块级 const 传播 + 块内无写点判据 | `block_const_local_cands` 每块各自收候选（不跨块、不用函数级 `decl_counts==1` 那套），`settle_block_cands` 先把本块**顶层声明**的表折到不动点，再一次性深度代回（旧口径「每块最多 3 轮、每轮重走整块」在插桩后的 AST 上是 3^嵌套深度：实测 `net/bridge/br_multicast.c` 单次代回 4291 万块访问 / 500 s 不收敛，修复后 3.0 万块 / 30.8 s，见 `kernel_build_guide.md` 第 5.8 节）。候选判据分两种：`const` 局部（`quals.is_const()`，加上 `__dcc_cmp_*`/`__dcc_switch_v` 这两个编译器自造、AST 上不带 const 的临时）；**非 const 但初值可折成整型常量、且块内没有赋值/自增/取址/`asm`/传指针**的局部（`collect_cprop_disqualifiers(…, hazards_only=false)` 的写集剪枝）。后一条是为 `const typeof(<复杂表达式>) __x = …` 准备的：KUnit 的 `__left`/`__right` 走这条路径时 `const` 会在 parser 里丢（见 `missing_features.md`），只靠 quals 收不到，实测块表全空、`if (__left == __right)` 一次都折不掉。遮蔽由 `apply_block_scope` 处理（内层同名声明把外层候选踢出可见集）。效果：`lib/tests/overflow_kunit.o` 的 `same_type_test` 从 1,644,947 字节降到 73,506 字节（-95.5%），`__sanitizer_cov_trace_cmp*` 与 `cmp` 归零 |
| pre-sanitize 常量传播 | `driver.rs` 在 `sanitizer::instrument_program` **之前**（`cfg.opt > 0`）跑一次 `opt::propagate_const_locals_in_program`。KCOV 的 `-fsanitize-coverage=trace-cmp` 是 AST 层插桩，看到 `__left == __right` 时两侧还是 `Ident`，会把常量比较包成 `({ int __dcc_cmp_a = __left; …; __sanitizer_cov_trace_cmp4(…); __dcc_cmp_a == __dcc_cmp_b; })` —— 常量比较从此活到运行期。GCC 的 `sancov_pass` 排在优化之后，从不为常量比较发回调；提前代回让两侧在插桩点就是 `Expr::Int`，`sanitizer.rs::wrap_with_compare_trace` 的 `is_const_operand` 双侧常量判据据此直接跳过（不插桩也不包 StmtExpr） |

## Sanitizer 插桩

| 通道 | 能力 |
|------|------|
| KASAN (`-fsanitize=address`) | TU init + `__asan_load1/2/4/8/16` / `__asan_storeN` 在 `Deref/Index/ArrowMember` load、对应 `Assign` LHS 以及 `PreInc/PreDec/PostInc/PostDec` 内存目标（读-改-写）之前插入；非 1/2/4/8/16 大小走 compiler-rt 通用 `__asan_loadN(addr, size_t)` / `__asan_storeN(addr, size_t)`；聚合类型 (struct/array) > 16B 同样走通用 `__asan_loadN`/`__asan_storeN` 接口（AST 层 `Expr::Comma` 包装确保 codegen 路径不绕过插桩）；host cc 链接自动追加 `-fsanitize=address`，内置 PIE 链接器记录 `DT_NEEDED libasan.so` 并允许对应 runtime undefined；codegen 级栈红区（每局部变量后 32B padding，帧分配后 `__asan_poison_memory_region` 毒化全帧 + `__asan_unpoison_memory_region` 逐变量解除毒化）+ 全局变量红区（.rodata 中每全局变量后追加 32B 零填充） |
| HWASAN (`-fsanitize=hwaddress`) | 同 KASAN 路径但使用 `__hwasan_loadN` / `__hwasan_storeN` 函数名（软件 tag 模式）；AArch64 目标上额外启用 MTE 硬件 tag 模式：prologue 发射 tag 栈帧（`irg`/`addg`/逐 granule `stg`），sp 携带本帧随机 tag，局部地址自动继承（指针 tag 流程），调用点 untag/retag、epilogue 清除 tag 并恢复 x19；内核模式 (`kernel-hwaddress`) 不发用户态回调，改发内联 tag 检查：提取指针 tag `(addr >> 56) & 0xF`、读内存 tag `*(u8*)((addr & 0x00FFFFFFFFFFFFFF) >> 4)`、不匹配调 `__hwasan_tag_mismatch{size}(addr, size, is_write)` |
| KASAN-kernel (`-fsanitize=kernel-address`) | 完整内联 shadow 检查（不调用户态运行时）：多架构 shadow 偏移——x86_64 = `0xdffffc0000000000`、AArch64 = `0xdfff600000000000`、RISC-V 64 = `0xdffffe0000000000`、其余回退 x86_64 值；逐 8B granule 校验 shadow 字节（`v >= 128` 毒化 / `v > 0 && need > v` 部分毒化越界，need = (addr & 7) + size），违规调 `__asan_report_loadN/storeN(addr)`；不发射 `__asan_init`（内核自初始化） |
| UBSAN (`-fsanitize=undefined`) | `Div/Mod` / `Shl/Shr` / 有符号 `Add/Sub/Mul` / VLA bound / null deref / 对齐违规 / float cast overflow 插入 compiler-rt/libubsan 导出的 `__ubsan_handle_*`；对齐检查在 `Deref/Index/ArrowMember` 时根据目标类型 `align()` 插入 `__ubsan_handle_type_mismatch_v1(ptr)` — 当 `align > 1` 时在 null check 之外额外检查 `ptr & (align-1) != 0`，`align == 1` (char/byte) 时仅 null check；host cc 链接自动追加 `-fsanitize=undefined`，内置 PIE 链接器记录 `DT_NEEDED libubsan.so` |
| KCSAN / TSan (`-fsanitize=thread`) | 用户态 thread sanitizer 走 libtsan 兼容 `__tsan_init` / `__tsan_func_entry` / `__tsan_readN/writeN` / range 回调，host cc 链接自动追加 `-fsanitize=thread`，内置 PIE 链接器记录 `DT_NEEDED libtsan.so`；`-fsanitize=kernel-kcsan` 保留内核 `__kcsan_*` 回调且不链接宿主 runtime |
| KCOV (`-fsanitize-coverage`) | 每函数 `__dcc_cov_guards_N[16]` 计数器 + 入口 `__sanitizer_cov_trace_pc` + 边覆盖 `__sanitizer_cov_trace_pc_guard` + 跨函数 inline 合并：预扫描 `always_inline`/`flatten` 函数，单一调用者时复用调用者 guard 数组；`trace-cmp` 只插**比较**（`==`/`!=`/`<`/`>`/`<=`/`>=`，同 GCC `sancov_pass` 的 `tcc_comparison` 与 clang 的 `icmp/fcmp`），**不含 `&&`/`||`** —— 把逻辑与/或当比较会包成 `({ int a = …; a && b; })`，`const_eval` 再也判不出 `if (__builtin_constant_p(pf) && …)` 的 0，死臂里 `static_branch_unlikely()` 的 `asm goto … "i"(内联临时量)` 被真编出来（`net/ipv4/*.o` 一片 E0311）。测试 `kcov_trace_cmp_skips_logical_operators` / `trace_cmp_keeps_constp_dead_arm_foldable` |
| Fuzzer (`-fsanitize=fuzzer`) | KCOV 全部 + `__sanitizer_cov_trace_cmp1/2/4/8` + `__sanitizer_cov_trace_switch` + libFuzzer 协议（`LLVMFuzzerTestOneInput` 入口包装、8-bit counters、PC table、malloc/free 拦截器） |
| MSAN (`-fsanitize=memory`) | **完整可用**（runtime 自带）。插桩：TU init `__msan_init` + 每函数 `__msan_func_entry` + `Deref/Index/ArrowMember` load 前 `__msan_check_load_N(addr)` + 赋值 LHS 前 `__msan_check_store_N(addr)`（运行时语义是 unpoison）+ 无初始化器的局部变量在声明后插 `__msan_poison(&v, sizeof v)` + **读取被 poison 的变量名时补 load 检查**（dcc 原生 load 检查只挂在三种内存形状上，`return x;` 这类普通读取原本漏检）。运行时：仓库自带 `src/runtime/dcc_msan_runtime.c`（8 B 块粒度 shadow 位图 + 开放寻址哈希，1M 槽），`-fsanitize=memory` 链接时自动追加 `lib/dcc_msan_runtime.o`（查找顺序 `$DCC_MSAN_RUNTIME` → dcc 同级 `lib/` → 上级 `lib/` → 源码树 `lib/`），由 `make msan-runtime` 或 `scripts/build/msan_runtime.sh` 产出。限制：ABI 为 dcc 自有（不是 clang 的 `libclang_rt.msan`），无 origin tracking、无位级/字段级精度；VLA 与 `malloc` 堆内存不打 poison，因此只报「声明处被 poison 且未被赋值覆盖」的读 |
| DFSan (`-fsanitize=dataflow`) | 每函数 `__dfsan_func_entry` + `Deref/Index/ArrowMember` load 前插入 `__dfsan_load_label_N(addr)` 获取 taint 标签 + 赋值 LHS 前插入 `__dfsan_store_label_N(addr, label)` 传播标签到目标内存 |
| CFI (`-fsanitize=cfi*`) | 支持 `cfi-icall` / `cfi-vcall` / `cfi-nvcall` / `cfi-derived-cast` / `cfi-unrelated-cast` / `cfi-mfcall` 六个子通道；间接调用（callee 非直接 Ident）前插入 `__cfi_check(callee_ptr, type_hash)` 验证目标函数签名匹配预期类型；type_hash 使用 FNV-1a 64-bit 算法计算 |
| no_sanitize | `address` / `kernel-address` / `hwaddress` / `undefined` / `thread` / `kernel-kcsan` / `memory` / `dataflow` / `cfi` / `cfi-icall` / `cfi-vcall` / `cfi-nvcall` / `cfi-derived-cast` / `cfi-unrelated-cast` / `cfi-mfcall` / `all` 按通道关闭；KCOV / Fuzzer 不受 `no_sanitize` 影响 |

测试证据：`tests/integration/main.rs` 覆盖 KASAN 越界、UBSAN div/mod/shift/VLA/null/alignment/float-cast、KCSAN 竞态、HWASAN 软件 tag、KCOV/Fuzzer `trace_cmp*` / `trace_switch` / 8-bit counters / PC table / `no_sanitize` 交互，以及未知 sanitizer / coverage 名称负向诊断；`src/codegen/aarch64.rs` 覆盖 AArch64 MTE `irg` / `addg` / `stg` 字节级断言。

实现：`src/sanitizer.rs` `instrument_program()`，所有通道在 driver parse 之后、IR lower 之前通过 `Expr::Comma` 与 `Stmt::Block` 注入 side-effect 调用；codegen 侧 `gen_inc_dec` 支持 Deref/Index/Member 内存 lvalue 读-改-写（`(*p)++` 等）。`.dcc.san_info` 节版本 v3。

## 性能分析子系统

| 通道 | 能力 |
|------|------|
| PGO instrument | `-fprofile-generate` / `-fprofile-use` / `-fprofile-values`；`Profraw` v2 二进制 roundtrip (FNV-1a checksum 完整性校验 + value profiling 目标计数 + `merge` 多文件合并 + `profdata` 合并优化格式)；driver.rs 接入 `pgo::instrument_program` 并自动生成 `<stem>.pgort.c`；codegen 自动 emit `call __dcc_pgo_count_fn` / `__dcc_pgo_value_sample`；运行后写出真实 counter 与 value histogram；`PgoWeights` 聚合 func 入口计数 + edge 计数 (`with_edge_counts`)；`propagate_edge_weights` 生成 `BranchProbMap` (分支概率)；`propagate_loop_trip_counts` 推算循环 trip count (供 unroll 决策) |
| GCOV | `-ftest-coverage` / `-fprofile-arcs`；`.gcno` notes + `.gcda` data 二进制（与 GCC gcov-9 layout 对齐）；`cfg_checksum` 采用 GCC libgcov 公式；显式 little-endian 字节序 (跨架构兼容)；`read_notes()` / `read_data()` 读取器解析 .gcno/.gcda；行级覆盖率报告 `GcovReport` + `to_text()` 文本输出；`-D__KERNEL__` 时自动切到 TU 私有静态 counter（不依赖 `.gcovrt.c`，内核 GCOV 数据不采集） |
| AutoFDO | `-fauto-profile=` / `-fprofile-sample-use=`；text parser + inline calls 链解析 + `bucketize` 按阈值分 Hot/Warm/Cold + `merge` 合并 + `summary` 统计 + roundtrip 序列化；二进制格式 `write_binary`/`read_binary` (magic "AFDO" + version 2) + discriminator 支持 (`disc` 记录 + `discriminators_for` 查询) + 自动检测文本/二进制；通过 `ProfileWeights` 聚合，hot 函数下沉到 `.text.hot` 段 |
| LBR | `-flbr-profile=`；解析 `perf script -F brstack` 文本 (含 mispredict/cycles 解析) + inbound/outbound 边查询 + `mispred_rate` 错误预测率 + `merge` 合并 + `summary` 统计 + `serialize` 文本输出；perf.data 二进制 LBR 记录解析 (`read_perf_data_binary` + PERF_RECORD_SAMPLE branch_stack) + 自动检测文本/二进制；通过 `ProfileWeights` 聚合 |
| MemProf | `-fmemory-profile` / `-fmemory-profile-use=`；text parser + `AllocClass` 分类 (Hot/Normal/Cold/Ephemeral) + lifetime 分析 + `dealloc` 解析 + `merge` 合并 + `summary` 统计 + roundtrip 序列化；二进制格式 `write_binary`/`read_binary` (.memprofdata magic "MEMPROFD") + 自动检测文本/二进制；malloc 插桩 `MemProfInstrumentor` (`__dcc_memprof_alloc_record`/`__dcc_memprof_free_record`)；冷分配栈对应函数下沉到 `.text.unlikely` 段 |
| Perf 事件 / TopdownL1 | `-ftopdownmetrics`；`TopdownL1` 四槽枚举 + `TopdownL2` 八子分类展开 + `perf stat` 文本解析 + `topdown_percentages()` + `primary_bottleneck()` 瓶颈诊断 + `merge` 合并 + `summary` 统计 + roundtrip 序列化；`PerfDataFile` 读 Linux `perf.data` v2 二进制 (magic "PERFILE2" + header + event attrs) + `parse_samples` 解析 PERF_RECORD_SAMPLE (ip/pid/tid/time/period) + `correlate_events` 样本关联到 event attr + `aggregate_by_ip` IP 聚合 |
| Offloading device codegen + driver link | `-fopenmp[=...]` / `-fcuda` / `-fhip` / `-fopenmp-targets=` / `--offload-arch=`；`OffloadConfig` 全形式解析；`OffloadSection` 二进制序列化；全 arch 输出 `.dcc.offload` ELF 节；`generate_device_code()` 在编译流水线中调用, 生成 PTX (nvptx) / AMDGCN (amdgcn) 设备 kernel 汇编, 未知 triple 为硬错误 (E0320)；`OffloadRuntimeLoader` dlopen 探测 CUDA/ROCm driver + `cuLaunchKernel`/`hipLaunchKernel` 分发；`OffloadDriverLinker` 生成 host link flags、device link commands、fat binary 描述与 link script |
| LTO/offload/profile 格式版本 | `.llvm.lto` summary v1、`.dcc.offload` v1、profraw v2、profdata v1、AutoFDO text v1/binary v2、MemProf text v1/binary v1 均只接受当前版本，错版返回 unsupported-version 错误 |
| 跨源权重聚合 | `ProfileWeights` 聚合 4 源 PGO/AutoFDO/LBR/MemProf，输出统一 hot/cold func 集合；`FuncDecl.is_hot` 控制 `.text.hot` / `.text.unlikely` 段切换；profile 权重传播到 codegen 优化 pass: hot caller (O2+) 享受放宽内联阈值 (cost ≤ 40, 不要求 static)；hot 函数 (O3) 循环展开上限从 4 提升到 16 |

CLI 矩阵：`-fprofile-generate[=dir]` / `-fprofile-use=file` / `-fauto-profile=file` / `-flbr-profile=file` / `-ftest-coverage` / `-fprofile-arcs` / `-ftopdownmetrics` / `-fmemory-profile` / `-fopenmp` / `-fcuda` / `-fhip` / `-fopenmp-targets=triple,...` / `--offload-arch=triple`。

详见 `docs/guides/profiling.md`。

## 预处理与宏

| 特性 | 说明 |
|------|------|
| `#if` 十六进制字面量 | `preproc` 单测 `if_hex_*` |
| `#include_next` | `preproc` 单测 + glibc `<limits.h>`；多搜索路径链式解析 |
| `#elifdef` / `#elifndef` (C23) | 已/未定义宏分支选择 |
| `#embed` (C23) | 字节数组嵌入；`limit(N)` 截断；`prefix`/`suffix` 包裹；`if_empty` 替代 |
| `#warning` / `#error` | `#error` 走 fatal 诊断；`#warning` 走 stderr 提示 |
| `#line` 指令 (C99) | `#line number ["filename"]` 重映射行号和文件名；影响 `__LINE__` 展开和诊断位置；preproc 单测 `line_directive_*` |
| `sizeof` / `__alignof__` / `__builtin_offsetof` 在 `#if` 中 | 预处理阶段求值基本类型大小和对齐；`sizeof(int)`→4、`sizeof(char)`→1、`sizeof(void*)`→8、`__alignof__(double)`→8；`__builtin_offsetof` 返回 0 (结构体布局不可用)；preproc 单测 `sizeof_in_if_*` / `alignof_in_if_*` / `offsetof_in_if_*` |
| `_Static_assert` 字符串化 | C23 单参/双参全部支持；失败消息附加 `evaluates to: <ExprDebug 文本>` |
| 宏展开涂蓝 / 防栈溢出 | `nested_function_macro_*`；缓存 V7；深度上限 128 层；超限发 W0201 警告 (每 TU 一次) |
| `_Generic` + 三元控制表达式 | `tests/fixtures/c/generic_tern.c` |
| `_Generic` 指针精确匹配 | `tests/fixtures/c/generic_ptr.c`；按 pointee 匹配 |
| C89 Digraphs | `<:`→`[` `:>`→`]` `<%`→`{` `%>`→`}` `%:`→`#` `%:%:`→`##`；词法分析器 (`tokens.rs`) 与预处理器 (`preproc.rs`) 双层识别；指令行 `%:define` 等价 `#define`；宏体 `%:%:` 等价 `##` token paste；字符串/字符字面量内不转换。测试: `tests/fixtures/c/c89_digraphs.c` + `c89_digraphs_compile_and_run` + `c89_digraphs_preprocess` |
| C89 Trigraphs | `??=`→`#` `??(`→`[` `??/`→`\` `??)`→`]` `??'`→`^` `??<`→`{` `??!`→`|` `??>`→`}` `??-`→`~`；需 `-trigraphs` 启用；翻译阶段 1 (行续接前) 转换；字符串/字符字面量内不转换。测试: `tests/fixtures/c/c89_trigraphs.c` + `c89_trigraphs_compile_and_run` + `c89_trigraphs_preprocess` + `c89_trigraphs_not_in_strings` + `c89_trigraphs_disabled_by_default` |
| C99 restrict 语义 | 解析 `restrict`/`__restrict__`/`__restrict` 限定符；`Param` 结构存储参数限定符；SSA `Function::param_quals` 记录参数限定符；别名分析 (`src/ssa/passes.rs::alias_analysis`) 将 restrict 参数放入独立 alias set，不与其他指针合并，保证不别名语义。测试: `tests/fixtures/c/c99_restrict.c` + `c99_restrict_compile_and_run` |
| C11 _Atomic 非基本类型 | `_Atomic struct S` / `_Atomic union U` 等非基本类型的 _Atomic 限定符支持；解析器正确解析并标记限定符，codegen 生成正确代码。测试: `tests/fixtures/c/c11_atomic_struct.c` + `c11_atomic_struct_compile_and_run` |
| C11 _Noreturn 语义 | `_Noreturn` 函数限定符解析并标记函数为不返回；`FuncDecl::is_noreturn` 标志影响控制流分析；优化器利用该信息进行死代码消除。测试: `tests/fixtures/c/c11_noreturn.c` + `c11_noreturn_compile_and_run` |
| 宏 `#` / `##` 字符串化 | `preproc` 单测 `stringify_collapses_*`；条件 token 拼接；`#` 操作符只转义 `"` 不转义 `\` (与 GCC 一致，内核 `__stringify(\reg)` 正确展开) |
| `__VA_OPT__` (C++20 / C23) | 空参整段移除，非空展开 content，嵌套按内→外顺序消解；`, ## __VA_ARGS__` GCC 扩展兼容；非可变参宏中保留为字面 token；测试: preproc 单测 `va_opt_*` |
| `, ## __VA_ARGS__` 非空实参 | 逗号省略只在可变参为空时吃掉逗号；非空时是「逗号 + 实参原文」，实参本身可含多个逗号。`handle_paste` 对 `, ## A` 不再把 A 拼成单个 token，而是原样插入并保留 `\x01..\x02` 保护标记（防后续参数替换改写实参内同名标识符）。锚点: nouveau `nvhw/drf.h` 的 `DRF_TD_(X, ##A, …)`（旧实现报 “requires 11 arguments, but only 3 given”）、mediatek `mtk_hdmi_common.c` 的 `daifmt->fmt` 被替换成格式串 |
| `__COUNTER__` | 单调递增，跨宏嵌套共享 preproc 状态；在 `#if` 中可被求值 |
| 对象式别名宏后接 `(` 的括号扫描 | `#define F fprintf` 后跟 `(…)` 时，`tail_call` 优化把「替换体 + 实参表」一起重扫；切实参表的括号扫描现在跳过字符串/字符字面量（旧实现按裸字节计数，`"a ("` 令深度永不归零，把后续源码吞进实参、同名宏不再展开 ⇒ `scripts/dtc` 链接期 `undefined reference to YYFPRINTF`）；`'` 前紧邻标识符字符时按 C++ 数字分隔符处理。判据：`preproc::tests::object_like_alias_survives_paren_inside_string_literal` |
| `_Pragma` 操作符 | C99 `_Pragma("string")` 与 `#pragma` 共享同一条 `process_directive` 通路；`_Pragma(expr)` 支持宏展开后为字符串字面量；所有 `#pragma` 类型均可通过 `_Pragma` 生效 (GCC diagnostic/poison/visibility/STDC/pack/weak/once 等)；测试: preproc 单测 `pragma_operator_*` |
| `#pragma` 全家族 | `pack(n)` / `pack(push,n)` / `pack(pop)` / `weak name` / `STDC FENV_ACCESS` / `STDC FP_CONTRACT` / `STDC CX_LIMITED_RANGE` / `GCC diagnostic` / `GCC system_header` / `GCC poison` / `GCC visibility push/pop/set(...)` / `once` / `comment` / `locale` / `ident` / `sccs` |
| `#pragma GCC diagnostic` 完整语义 | push/pop 栈式管理诊断状态; `ignored "-Wxxx"` 抑制指定警告; `error "-Wxxx"` 将警告升级为错误; `warning "-Wxxx"` 恢复正常; 内部警告代码映射到 GCC `-W` 名称 (W0200→warning, W0001→pragma-warning 等); 系统头文件中同样生效; 测试: preproc 单测 `gcc_diagnostic_*` |
| `#pragma GCC system_header` | 标记后续文件内容为系统头文件, 抑制警告 (不影响错误); `_Pragma("GCC system_header")` 等价; `-isystem` 路径及标准系统目录 (`/usr/include` 等) 下的头文件自动标记为 system header; 进入/退出 `#include` 时保存/恢复父文件状态, 防止标记泄漏; 测试: `tests/fixtures/c/system_header.c` + preproc 单测 (gcc_system_header_*) |
| `#pragma GCC poison` | 标记标识符为禁用, 后续预处理中遇到被 poison 的标识符时发出 E0210 错误; 系统头文件中豁免 (与 GCC 行为一致); 支持多个标识符空格分隔; `_Pragma("GCC poison ...")` 等价; poison 前已出现的不报错; 测试: preproc 单测 `gcc_poison_*` |
| `#pragma pack` 影响 struct 布局 | `preproc.pack_history` 携带行号；`Parser::pack_at_line(line)` 二分查找；`layout_struct_with_pack(max_align)` cap 到 `min(nat, n)` |
| `#pragma STDC FENV_ACCESS` | ON/OFF/DEFAULT 三态；ON 时 opt 禁用浮点常量折叠/GVN-CSE（舍入模式可被运行时修改）；fenv.h 完整 C11 函数集内联实现 (fegetround/fesetround/feclearexcept/feraiseexcept/fetestexcept/fegetexceptflag/fesetexceptflag/fegetenv/fesetenv/feholdexcept/feupdateenv) + C17 `fesetexcept` + GNU 扩展 `feenableexcept`/`fedisableexcept`/`fegetexcept` 异常陷阱控制；SSE (MXCSR) 和 x87 FPU 双路径异常标志维护 |
| `#pragma STDC FP_CONTRACT` | ON/OFF/DEFAULT 三态；ON 时 x86_64 后端把 `a*b+c` / `a*b-c` 收缩为 `fma` / `fmaf` / `fmal` 调用，OFF/DEFAULT 保持独立乘加 |
| `#pragma STDC CX_LIMITED_RANGE` | ON/OFF/DEFAULT 三态；ON 时 x86_64 complex 乘除法使用内联有限范围公式，OFF/DEFAULT 使用 `__mulsc3` / `__muldc3` / `__divsc3` / `__divdc3` range-safe helper |
| 字符集 / locale (C23) | `default`/`reset`/`"POSIX"`/`"UTF-8"`/`"ISO-8859-1"` 字符集切换 |
| 预定义宏 | `__linux__` / `__x86_64__` / `__GNUC__` / `__clang__` / `__clang_major__` / `__clang_minor__` / `__clang_patchlevel__` / `__amd64` / `__PIC__` / `__PIE__` 等完整集合；整型极限值宏全覆盖 (`__INT{8,16,32,64}_MAX__` / `__INT{8,16,32,64}_MIN__` / `__UINT{8,16,32,64}_MAX__` / `__INTMAX_{MAX,MIN}__` / `__UINTMAX_MAX__` / `__INTPTR_{MAX,MIN}__` / `__UINTPTR_MAX__` / `__WINT_{MAX,MIN}__` / `__INT_{LEAST,FAST}{8,16,32,64}_{MAX,MIN}__` / `__UINT_{LEAST,FAST}{8,16,32,64}_MAX__`)；时间宏 `__DATE__` / `__TIME__` / `__TIMESTAMP__` (源文件修改时间)；文件宏 `__FILE__` / `__BASE_FILE__` (主源文件名) / `__INCLUDE_LEVEL__` (include 嵌套深度，主文件为 0) |
| `__has_include` / `__has_include_next` / `__has_attribute` / `__has_builtin` / `__has_c_attribute` / `__has_cpp_attribute` / `__has_feature` / `__has_extension` / `__has_embed` | 编译期求值；`__has_include_next` 跳过 base_dir 搜索后续路径；`__has_cpp_attribute(name)` 返回 C++20 属性版本号 (如 nodiscard→201603L)；`__has_feature(name)` / `__has_extension(name)` 检测 40+ Clang 兼容特性 (c_atomic/tls/c_alignas/c_alignof/c_static_assert/c_generic_selections/c_thread_local/c23_constexpr/attribute_weak/attribute_visibility/attribute_noreturn/int128/char16_t/char32_t 等)；`__has_extension` 语义等价 `__has_feature` 但额外包含已成为标准基线的特性 (Clang 兼容) |
| `__STDC_ENDIAN_*` (C23) | 仅 C23 模式预定义，NATIVE==LITTLE |
| `__STDC_UTF_16__` / `__STDC_UTF_32__` | Unicode 编码支持声明，始终定义为 1 |
| `__STDC_ISO_10646__` | wchar_t 使用 ISO 10646 (Unicode) 声明，定义为 201706L |
| `__STDC_IEC_559__` / `__STDC_IEC_559_COMPLEX__` | hosted 模式下定义，IEEE 754 浮点合规声明 |
| `__STDC_VERSION_STDBIT_H__` (C23) | C23 模式预定义为 202312L |
| `offsetof` 宏 | 预定义为 `__builtin_offsetof(type, member)` |
| `<stdnoreturn.h>` 宏 | `noreturn` → `_Noreturn` (C11+ 所有模式) |
| `<stdalign.h>` 宏 | `alignas` → `_Alignas`, `alignof` → `_Alignof` (C11/C17 模式) |
| C23 `<stdbit.h>` 位操作宏 | `stdc_count_ones_*` / `stdc_count_zeros_*` / `stdc_has_single_bit_*` / `stdc_log2_floor_*` / `stdc_log2_ceil_*` 全系列 (uc/us/ui/ul/ull) |
| C23 `[[...]]` 属性语法 | 解析并应用语义效果: `[[deprecated]]`/`[[deprecated("msg")]` → deprecated 标记; `[[maybe_unused]]` → 抑制未使用警告; `[[noreturn]]` → 函数不返回; `[[fallthrough]]` → switch case 贯穿标记 (解析接受); `[[nodiscard]]` → 函数返回值不可忽略 (丢弃时发 W0401 警告); `[[unsequenced]]` → 函数无副作用, 映射到 always_inline; `[[reproducible]]` → 函数结果仅依赖参数, 映射到 always_inline。测试: `tests/fixtures/c/c23_attributes.c` + `c23_attributes_compile_and_run` |
| C23 `constexpr` 变量 | 隐含 const 限定符 + always_inline 提示; 变量必须常量初始化 |
| C23 `char8_t` 类型 | 8-bit UTF-8 字符类型, size=1, align=1, 完整类型系统支持 |
| C11 匿名 struct/union 成员 | 无名字段透明穿透查找, `find_field()` 递归支持; 内核 `struct_group()` 模式兼容 |
| C23 enum 底层类型 | `enum E : unsigned char { ... }` 完整支持; 所有整数类型说明符 |
| C23 alignas struct 成员 | `_Alignas(N)` / `alignas(N)` 在 struct 字段上生效, 通过 `field_align` 影响布局 |
| 编译器内置 typedef | `size_t` / `ptrdiff_t` / `intptr_t` / `uintptr_t` 由编译器直接提供, 无需系统头文件; LP64 目标映射为 `unsigned long` / `long`, ILP32 目标映射为 `unsigned int` / `int`; 系统头重复定义按 `is_integer_typedef` 允许兼容覆盖 |
| 数字分隔符 | `1'000'000` |
| 模块化 include guards | C23 `#pragma once`；重复 include 去重 |
| 宏递归展开防护 | V7 include cache；128 层深度硬限 + W0201 警告；`-fmacro-backtrace-limit=N` 可配置深度上限 (默认 128) |
| `##` 拼接跳过字面量 | `handle_paste` 按**文本**处理宏体（不依赖 token 化），所以找拼接运算符时必须跳过 `"..."` / `'...'`（含反斜杠转义）；否则格式串里的 `##` 会被当成运算符，把整个字面量撕碎。内核 `dev_dbg(dev, "## %s: fmt = 0x%x\n", ...)` 经 `dev_dbg`→`dynamic_dev_dbg`→`_dynamic_func_call(fmt, ..., ##__VA_ARGS__)` 三层展开就踩在这里（`sound/soc/codecs/tlv320aic31xx.c` E0001）。新增 `find_paste_op()` 只返回字面量外的 `##`；回归测试 `paste_operator_ignores_double_hash_inside_string_literal` |
| 宏调用实参中途的 `#define` / `#undef` | `#define` 落在函数式宏调用实参里时，指令在扫描实参时立即执行，实参在收尾 `)` 处用**执行过指令后的宏表**一次性展开（C11 6.10.3.1）；旧实现在指令处切段，宏调用只看到前半截实参，后半截与 `)` 原样漏出（E0003）。内核实例：`drivers/gpu/drm/nouveau/include/nvif/ioctl.h` 在 `struct_group_tagged(...)` 实参里插 `#define NVIF_IOCTL_V0_*`；回归测试 `define_directive_inside_macro_arguments` |
| 跨边界宏调用迭代重扫 | 函数式宏的替换体以宏名结尾、实参表在替换体之外时（`PUSH(...)(, ##A)`），展开结果要重扫才能接成新调用；新展开出的替换体又可能再留下跨边界调用。扫描迭代到文本不再变化（上限 8 轮，每轮按已展开宏重算 paint-blue 禁用集），nouveau 的 `##` 派发链 `PUSH_MTHD→PUSH_NV→PUSH_NV_4→PUSH_NVSQ→PUSH→PUSH_4D→…→PUSH_1` 需要 4 轮以上。锚点：`drivers/gpu/drm/nouveau/nvif/chan906f.c`（E0006 expected expression, got Comma）；回归测试 `cross_boundary_macro_chain_needs_iterative_rescan` |
| 依赖文件 -M / -MM / -MD / -MMD / -MF / -MT / -MQ / -MP | GCC 兼容全集合依赖生成: `-M`/`-MM` 仅生成依赖不编译 (stdout 或 `-MF` 指定文件); `-MD`/`-MMD` 编译同时生成 `.d`; `-MF` 指定输出路径; `-MT` 字面目标名; `-MQ` 转义 `$` 等特殊字符; `-MP` 生成 phony 目标; 格式 `\` 续行 + 路径转义 + fixdep 支持 |
| `-Wp,*` 子选项白名单 | CLI 与 `dcc-host-wrapper.sh` 仅白名单支持预处理器子选项，未知项报 unsupported |
| `-iquote` / `-idirafter` 搜索路径 | GCC 兼容 include 路径层次: `-iquote` 仅用于 `"..."` 引号包含; `-idirafter` 在所有其他路径之后搜索; 搜索顺序: `-iquote` → `-I` → `-isystem` → 标准路径 → `-idirafter`; 支持 `-Wp,-iquote` / `-Wp,-idirafter` 子选项传递 |
| x86 kernel wrapper flags | `arch_x86_compile.sh` 透传 `-fstack-clash-protection`、`-mrecord-mcount`、`-mfentry`、`-pg`、`-falign-loops=*`、`-falign-jumps=*` 等常见内核编译 flags；`-mno-sse`/`-mcmodel=kernel`/`-ftrivial-auto-var-init=zero` 已完整实现 |
| `-x` 输入语言集 | CLI 支持 `c`/`c-header`、`c++`/`cpp`/`cxx` 及 C++ header 别名，并区分 `assembler`（原始汇编）与 `assembler-with-cpp`（预处理汇编） |
| host wrapper dependency errors | `dcc-host-wrapper.sh` fails the host build when fixdep dependency generation fails instead of writing a stub `.d` file |
| `-fprofile-values` | 启用 PGO value sampling 插桩，在函数入口生成 `__dcc_pgo_value_sample(site)` 调用；driver 自动落盘 `<stem>.pgort.c`，运行时维护 per-site value histogram 并写入 profraw v2 的 value profile section |
| 增量预处理 (PCH) | `-fpch-include=` / `-fpch-create=` / `-fpch-include-only=`；`PchBundle` 序列化 + 宏状态哈希校验；加载/写入失败、hash 不一致和预处理错误均 warning 后回退 |
| 内核风格头预处理 E2E | 测试现场生成 `compiler_types.h` / `rwonce.h` / `autoconf.h` 形态的自包含夹具（include guard、嵌套 include、`READ_ONCE`/`WRITE_ONCE`、`CONFIG_*`），零第三方文件：`kernel_style_header_compiler_types_preprocess_e2e` / `kernel_style_header_rwonce_preprocess_e2e` / `kernel_style_header_autoconf_preprocess_e2e` / `kernel_style_header_graph_dependency_closure`；真实内核头的覆盖由 `scripts/kernel/full_check.sh` 全树构建负责 |

## GCC Builtin

| Builtin | 实现 |
|---------|------|
| `__builtin_constant_p` / inline 属性 | `tests/fixtures/c/constp.c`、`tests/fixtures/c/inline.c` |
| 未知 `__builtin_*` 降级 | 未知 builtin 产生 `E0018` hard error，不再静默返回 0/ud2；`is_known_builtin()` 覆盖 100+ 已知 builtin；`kernel_builtin_coverage_runtime` 测试验证新增 builtin 运行时正确性 |
| `__builtin_va_start/end/copy/arg` | SysV va_list 结构（r13 帧链 + 24 字节槽）；MIPS O32 ($a0-$a3 保存区)；ARM AAPCS (r0-r3 保存区) |
| `__builtin_strcasecmp` / `strncasecmp` | 转发到 libc |
| `__builtin_fma` / `fmaf` / `fmal` | 调 libm 对应函数 |
| `__builtin_sqrt` / `sqrtf` / `sqrtl` | double/float 内联 SSE `sqrtsd`/`sqrtss`；long double 转发 libm |
| `__builtin_floor` / `ceil` / `round` / `trunc` 及 f/l 变体 | double/float 内联 SSE `roundsd`/`roundss`（模式 01/10/00/03）；long double 转发 libm |
| `__builtin_fmin` / `fmax` 及 f 变体 | double/float 内联 SSE `minsd`/`maxsd`/`minss`/`maxss`；long double 转发 libm |
| `__builtin_copysign` / `copysignf` | 转发到 libc copysign/copysignf |
| `__builtin_pow` / `log` / `exp` / `sin` 及 f/l 变体 | 转发到 libm（运行时依赖 -lm）；SysV ABI xmm0/xmm1 参数传递 |
| `__builtin_rotateleft/right{8,16,32,64}` | ROL/ROR + cl |
| `__builtin_clrsb/clrsbl/clrsbll` | cdq/cqo 符号扩展 + bsr |
| `__builtin_{add,sub,mul}_overflow` | 64 位运算 + 截断 + 比较 SETcc |
| `__builtin_{add,sub,mul}_overflow_p` | SETO/SETB 标志直接返回 |
| `__builtin_bswap16/32/64` | bswap r32/r64；16 位走 rol r16, 8 + movzx |
| `__builtin_clz/ctz/popcount/parity` | bsr/bsf/POPCNT/XOR fold |
| `__builtin_bitreverse8/16/32/64` | 固定次数移位循环 |
| `__builtin_frame_address` / `return_address` | r13 帧链遍历 |
| `__builtin_types_compatible_p` / `choose_expr` | parser 折叠 + codegen 兜底 |
| `__builtin_va_list` / `FILE` / `LINE` / `FUNCTION` / `FUNCSIG` | 类型别名 + codegen 字符串 rodata |
| `__builtin_offsetof` | 支持嵌套 struct/union/数组下标/匿名 struct；下标可为运行期表达式（`kv[0].tnode[n]` 形态），偏移按「基偏移 + 下标 × stride」在运行期计算，下标之后仍可继续选成员；`-O2` 的 SSA 不折叠运行期下标（整个函数回 AST 通道）。测试: `tests/fixtures/c/offsetof_runtime_subscript.c` |
| `__builtin_huge_val` / `huge_valf` / `huge_vall` | IEEE 754 位模式 rodata 加载 |
| `__builtin_nan` / `nanf` / `nanl` | qNaN 编码 |
| `__builtin_isnan` / `isinf` / `finite` / `signbit` / `fpclassify` | 正确处理 NaN/Inf 位模式 |
| `__builtin_call_with_static_chain` | SysV ABI r10 + GP/XMM 寄存器约定 |
| `__builtin_alloca` | sub rsp + 16 字节对齐 |
| `__builtin_ffs/ffsl/ffsll` | bsf + setnz + add（运行时）；const_eval 编译期折叠 |
| `__builtin_isdigit` | sub '0' + cmp 9 + setbe |
| `__builtin_dynamic_object_size` | 同 __builtin_object_size |
| `__builtin_extract_return_addr` | x86_64 透传 |
| `__builtin_preserve_access_index` | BPF CO-RE 透传 |
| `__builtin_btf_type_id` / `has_attribute` | 返回 0 |
| `__builtin_counted_by_ref` | 透传指针 |
| `__builtin_mempcpy` | rep movsb + 返回 dst+n |
| `__builtin_stpcpy` / `strnlen` / `strspn` / `strcspn` / `strcasestr` / `strncmp` | 转发到 libc |
| `__builtin_setjmp` / `longjmp` | 保存/恢复 callee-saved 寄存器 (rbx/rbp/r12-r15/rsp/return addr) |
| `__builtin_addc` / `subc` | add/sub + 进位标志 |
| `__builtin_is_constant_evaluated` | 编译期折叠为 0 |
| `__builtin_memcpy_inline` / `memset_inline` | rep movsb/stosb 内联 |
| `__builtin_unwind_init` | no-op |
| `__builtin_speculation_safe_value` | 返回参数值 (no-op) |
| `__sync_fetch_and_{add,sub,or,and,xor,nand}` | lock xadd / CAS loop |
| `__sync_{add,sub,or,and,xor,nand}_and_fetch` | lock xadd + add / CAS loop |
| `__sync_bool_compare_and_swap` | lock cmpxchg + sete |
| `__sync_val_compare_and_swap` | lock cmpxchg 返回旧值 |
| `__sync_lock_test_and_set` | xchg |
| `__sync_lock_release` | mov [ptr], 0 |
| `__sync_synchronize` | mfence |
| `__atomic_thread_fence` | mfence (x86_64) / DMB ISH (aarch64) / FENCE (riscv64) |
| `__atomic_signal_fence` | no-op (编译器屏障) |
| `__atomic_fetch_nand` | CAS loop: AND + NOT |
| `__atomic_test_and_set` | lock xchg / LDAXR+STLXR / AMOSWAP |
| `__atomic_clear` | mov [ptr], 0 / STLR 0 / store 0 |
| `__atomic_is_lock_free` | 常量折叠为 1 (所有标准整数尺寸均无锁) |
| `__builtin_alloca_uninitialized` | 同 alloca |
| `__builtin_strcat` | 转发到 libc strcat |
| `__builtin_warning` | 返回 0 |
| `__builtin_unreachable` | ud2 + 标记不可达路径 |
| `__builtin_trap` | ud2 |
| `__builtin_debugtrap` | int3 (0xCC) |
| `__builtin_assume_aligned` | 透传指针，codegen 优化对齐 |
| `__builtin_expect_with_probability` | 字面量首参编译期折叠；全后端支持 (x86_64/aarch64/riscv64 gen_call + gen_expr_from_ast 兑底) |
| `__builtin_nonzero_p` | 编译期判断参数是否为已知非零常量；非常量时保守返回 0；全后端支持 |
| `__builtin_strlen` / `abs` / `labs` / `llabs` / `expect` / `popcount*` | 编译期折叠 |
| `__builtin___memcpy_chk` / `memmove_chk` / `memset_chk` / `strcpy_chk` / `strncpy_chk` / `strcat_chk` / `strncat_chk` | Linux FORTIFY：识别 `__builtin___*_chk` 并剥离 `__builtin_` 前缀，链接到 libc `__*_chk` 符号；汇编输出 `call __memcpy_chk` |
| `__builtin_clear_cache` / `__builtin___clear_cache` | x86_64 上为 no-op (缓存一致)；其他架构需确认实现 |
| `__builtin_cpu_init` | x86_64 上为 no-op (CPUID 始终可用) |
| `__builtin_cpu_supports` | 运行时 CPU 特性检测；简化实现返回 0，完整实现需 CPUID 指令 |
| `__builtin_shl_overflow` / `__builtin_shr_overflow` | 移位溢出检测；检查移位量是否在有效范围内 (0 <= shift < type_width) |
| `__builtin_shuffle` / `__builtin_shufflevector` | 向量 shuffle 操作；当前为 stub 实现 (返回第一个参数) |
| `__builtin_convertvector` | 向量类型转换；当前为 stub 实现 (返回第一个参数) |

## 内联汇编

| 特性 | 说明 |
|------|------|
| 内联 asm 约束 | `"r"` / `"m"` / `"=r"` / `+m` / `memory` clobber |
| 内联 asm volatile 语义 | `asm volatile` 阻止优化器删除/移动 asm 语句；AST (`Expr::AsmExpr` / `Stmt::AsmGoto`) 保留 volatile 标记并传播到 SSA (`InstKind::InlineAsm { volatile }`)；指令调度中 volatile asm 作为完整屏障；DCE 始终保留 volatile asm；asm goto 始终为 volatile (GCC 语义) |
| 内联 asm 优化器集成 | SSA DCE 对 asm 采用精细策略：volatile asm 始终保留；带输出的 asm 在结果未使用时可消除；带 memory clobber 的 asm 因副作用保留；纯 asm (无输出、无 clobber、非 volatile) 在结果未用时消除；指令调度将 asm memory clobber 及任何 `__dcc_asm_*` 符号引用视为调度屏障；寄存器分配器统计 asm 标记寄存器压力 |
| 内联 asm clobber 完整支持 | `"cc"` 条件码 (x86 静默接受) / `"memory"` 编译器屏障 (mfence) / `"st"`/`"st(N)"` x87 FPU 栈寄存器 / `"xmm0"`..`"xmm15"` 从 XMM 池排除 / GP 寄存器名 (如 `"rax"`/`"rbx"`/`"eax"` 等) 从 GP 池排除；`parse_clobber_registers` 解析并返回排除集合 |
| 内联 asm 约束扩展 | `"i"` 立即数 / `"p"` 内存地址 / `"g"` 通用 / `"X"` 常量 / `"0..9"` 复用 / `"&"` early-clobber / `"%"` 交换约束 / 多重约束 `"rm"` / XMM `"x"` / `"Y"` / 数字标签 `"%"` / `offsetof` 约束 / `"q"` GP 寄存器 / `"Q"` 更宽松字节寄存器 / x86 整数常量范围 `"I"`/`"J"`/`"K"`/`"L"`/`"M"`/`"N"`/`"O"`/`"P"` / ARM/AArch64 `"l"`/`"h"`/`"k"`/`"G"`/`"H"` / RISC-V `"v"` / MIPS `"B"`/`"C"`/`"T"`/`"U"`/`"R"` / 其他单字母约束通过回退机制接受为架构特定约束 |
| x86 特定寄存器约束 | `"a"` eax/rax / `"b"` ebx/rbx / `"c"` ecx/rcx / `"d"` edx/rdx / `"S"` esi/rsi / `"D"` edi/rdi / `"q"` 字节寄存器 (a/b/c/d) / `"Q"` 更宽松字节寄存器 / `"p"` 合法地址; `alloc_gp_for_constraint` 按约束字母分配固定寄存器, 输出/输入双路径均支持; `ConstraintKind::FixedReg` 枚举变体; 内核 `__cmpxchg` 等关键模式依赖 `"a"` 约束指定 eax |
| 内联 asm 约束类型校验 | codegen 统一检查 matched constraint、多重约束、显式寄存器和 x87/MMX/XMM 分类；约束与表达式类型不匹配时发 `W0005` warning 且不阻断编译（如 `"r"`/`"rm"` 绑定浮点），GCC 对同类输入通常报 `impossible constraint` error |
| asm `x` 约束 XMM | 独立 `input_xmm_set` + `prepare_asm_xmm_binding` + `writeback_asm_operand` xmm8–15；early-clobber `xmm_pool` |
| asm 段寄存器约束 `={gs}`/`={fs}` | `mov %seg, [r13+off]` (0x8C) 写回；`prepare_asm_seg_binding` 加载段寄存器值到内存 |
| asm 段寄存器 ↔ GPR 的 `mov` 编码方向 | 0x8C（`mov %segreg, %reg`）与 0x8E（`mov %reg, %segreg`）按 SDM 2B 口径：**ModRM.reg = 段寄存器号、ModRM.r/m = 通用寄存器**，REX.R 扩段号 bit3、REX.B 扩 GPR bit3；六段字节锁定测试 `asm_mov_seg_to_gpr_keeps_sreg_in_modrm_reg_field`（`8C /r` 的 modrm 依次 C0/C8/D0/D8/E0/E8），内核 `sync_core.h` 的 `mov %%ss,%0` 现场依赖此方向 |
| asm 段寄存器前缀 `%gs:`/`%fs:` 内存操作数 | 内核 per-cpu 变量访问模式：`"add %%gs:%1, %0"` 等操作数中含段前缀；`emit_asm_line` 剥离操作数文本中的内联段前缀 (`%gs:`/`%fs:`/`%ds:` 等) 并在指令前发射对应段覆盖字节 (0x65/0x64/0x3E 等)；`emit_asm_alu` 和 `emit_asm_unary_rm` 支持 `SymDisp` (符号 RIP-relative) 操作数模式；`asm_seg_prefix_and_modifiers_runtime` 测试验证编码正确性 |
| asm x87 FPU 约束 `f`/`t`/`u` | `fstp [r13+off]` (D9/DD) 写回 st(0)；`prepare_asm_x87_binding` 用 `fld` 推栈加载输入值；`+t` 读写约束支持 |
| asm MMX 寄存器约束 `y` | `movq/movd [r13+off], mm` (0F 7F/7E) 写回；`prepare_asm_mmx_binding` 用 `movq/movd mm, [r13+off]` (0F 6F/6E) 加载输入；MMX 指令 `por`/`pand`/`pxor`/`padd*`/`psub*`/`pcmpeq*`/`pcmpgt*` 已支持 |
| asm GCC 条件码约束 `@ccz`/`@ccs`/`@ccc` 等 | `setcc %al; movzx %al, %eax; mov %rax, [r13+off]` 写回（push/pop rax 保护其他输出）；`cc_letter_to_setcc_opcode` 映射全部 16 条件码字母序列到 setcc 操作码；不可见操作数不在模板中替换 |
| asm 显式子寄存器约束 `{eax}`/`{cx}`/`{cl}` | 按宽度假 8/16/32/64 位写回 (`mov [r13+off], r8/r16/r32/r64`)；`parse_reg_name_bits` 解析全部 GP 子寄存器名；`{gs}`/`{fs}` 段寄存器也支持 |
| asm goto 行内 `#` 注释 | `tests/fixtures/asm/asm_goto.c`；`jump_label.h` objtool 标注 |
| asm goto 扩展标签表达式 | 支持 `%lN` (按索引) / `%l[name]` (按名称) / `%c[label]` (常量标签引用) / `label+offset` (标签加减偏移，如 `%l[done]+8` 或 `%l0-4`)；多架构后端 (共享 `resolve_asm_template_enhanced` + x86_64 独立路径) 均支持 |
| asm goto 输出约束 | fall-through 路径写回，跳转路径保留原值；跨函数 `&&label` + asm goto 混用触发 warning |
| asm 调试信息 | `-g` 下含 asm 的函数正常生成 DWARF 行号表 + DIEs；asm 块起始 PC 记录到 `asm_line_entries` 并生成精确 `.debug_line` 条目；asm 块内每条指令生成独立 `.debug_line` 条目 (`asm_insn_debug_entries`)，使用 `DW_LNE_set_discriminator` 区分同一源行的不同指令，使 GDB 能单步进入 asm 块内部；SSA pipeline 跳过含 asm 函数避免重建丢失行号映射 |
| asm `%0` 约束 `"i"` 展开 | 带 `$` 前缀的 AT&T 立即数 |
| asm 模板修饰符 `%b`/`%w`/`%k`/`%q`/`%a`/`%P`/`%l`/`%c` | `%bN`/`%b[name]`: 8 位子寄存器; `%wN`: 16 位; `%kN`: 32 位; `%qN`: 64 位; `asm_reg_modifier_subst` 按修饰符映射到子寄存器名; `%aN`/`%a[name]`: 地址形式 (寄存器同名, 立即数/内存去前缀); `%PN`/`%P[name]`: 原始符号名 (去 % / $ 前缀); `%lN`/`%l[name]`: asm goto 标签名 (边界安全多位索引，索引越界走 W0004 warning); `%c[label]`: 常量标签引用; `label+N`/`label-N`: 标签加减偏移; 立即数含运算符时自动加括号保护优先级 |
| asm 模板 `%%` 字面寄存器保护 | `%%k1`/`%%zmm0` 这类字面寄存器必须在 GCC 修饰符替换**之前**把 `%%` 换成占位符（`ESC_PCT`），否则 `%k1` 会被当成「操作数 1 的 16 位名」修饰符吞掉，导致 `vpcmpgtb %%zmm4,%%zmm1,%%k1` 的掩码操作数丢失；替换结束再还原并走 `unescape_asm_template`。测试 `avx512_evex_zmm_and_mask_register_encode_correctly` |
| asm 寄存器名大小写不敏感 | GAS 口径寄存器名不分大小写（内核 `lib/raid6/avx512.c` 实际写 `%%Zmm14`）；`parse_asm_operand_str` → `parse_asm_reg`/`parse_asm_seg` 先 `to_ascii_lowercase()` 再查表 |
| Mini x86 asm 局部/C 标签 | `N:` / `N:insn` / `found:` |
| 端口 I/O 单操作数形（隐含累加器） | `inl %dx` = `in (%dx),%eax`（`ED`）、`inb %dx`（`EC`）、`inw %dx`（`66 ED`）、`outl %dx` = `out %eax,(%dx)`（`EF`）、`outb/outw %dx`（`EE`/`66 EF`），立即端口同理（`inb $0x60` → `E4 60`、`outb $0x80` → `E6 80`）；`emit_asm_in`/`emit_asm_out` 本就只写隐含累加器，只缺一操作数入口 —— 内核 `drivers/misc/vmw_balloon.c` 的 VMware 后门直接写 `asm volatile("inl %%dx" : "=a"(…))`，以前整份 TU 报 `E0311: 'inl %dx'`。测试 `port_io_single_operand_implicit_accumulator`（逐字节对 GAS 真值 `ed`/`ef`/`e4 60`） |
| Mini x86 asm Linux legacy aliases | `cmpxchg8b` / `pushfl` / `popfl` / `iret` / `iretl` / 全条件码 `cmov*`（含宽度后缀别名）/ 裸 `in`/`out` / memory-indirect port / `shldw` / `shrdw` / 裸段前缀已覆盖；`asm_*_has_opcode_and_disassembly` 测试校验 `.text` 字节和 objdump 反汇编，固化不再降级为 nop |
| Mini x86 asm 全指令覆盖 | `mov`（含段寄存器 / MMX `movq`/`movd`）/ `push`/`pop` / `lea` / ALU / `test` / 移位 / `imul2`/`imul3` / `cmpxchg`/`cmpxchg8b`/`cmpxchg16b` / `xadd` / `xchg` / `jmp`/`jcc`/`call` / `setcc` / `movzx`/`movsx` / `bsf`/`bsr` / `bt`/`bts`/`btr`/`btc` / `popcnt` / `crc32` / `movbe` / `bswap` / `movnt*` / `prefetch`/`prefetchnta`/`prefetcht0`/`prefetcht1`/`prefetcht2` / `clflush` / `lfence`/`mfence`/`sfence` / `int`/`iret`/`iretl`/`iretq`/`sysenter`/`sysexit` / `pushf`/`pushfl`/`pushfq`/`popf`/`popfl`/`popfq` / `swapgs`/`invlpg`/`wbinvd`/`cpuid`/`rdtsc`/`rdtscp` / `ud2` / `vmxon`/`vmread`/`vmwrite`/`vmptrld`/`vmptrst`/`vmclear` / `wrussq` (CET) / `lar` / MMX 逻辑 (`por`/`pand`/`pxor`) / MMX 算术 (`paddb/w/d`/`psubb/w/d`) / MMX 比较 (`pcmpeq*`/`pcmpgt*`)；`lock` 前缀 (0xF0) 通用处理覆盖 `lock add/sub/and/or/xor/inc/dec/cmpxchg/xadd`；`kernel_asm_instr_coverage_runtime` 测试验证内核 arch/x86/ 使用的全部指令编码正确 |
| SSE mov / SSE arith | xmm-xmm, mem-xmm, xmm-mem, SegMem 变体完整支持 |
| VEX 2-op 宽度/方向/高寄存器 | `emit_asm_vex_2op` 的 VEX.L 由寄存器类推出（xmm=0、ymm=1），搬运族按方向选 opcode（0x10/0x11、0x28/0x29、0x6F/0x7F、0x12/0x13、0x16/0x17），rm/base 为 r8-r15 时自动改用 4 字节 VEX（C4）的 B 位；crc32 兜底臂的守卫收窄为 `map==0 && opcode∈{0xF0,0xF1}`，不再吞掉 `vmovdqa` 的 mem→reg。实测锚点：`arch/x86/kvm/fpu.h` 的 `_kvm_read/write_avx_reg`（`vmovdqa %ymm0,(%rbx)` → `c5 fd 7f 03`） |
| mini-asm SIMD 扩展 | VEX/EVEX 前缀 + AVX/AVX2/AVX-512 + SSE3–4.2 + AES-NI/SHA + FMA/F16C + TSX + AMX + AVX-VNNI (VEX 形式 vpdpbusd/vpdpbssd/vpdpwssd)；`pinsr*` / `pextr*` GPR + `tmm` / `ymm` / `zmm` / `k` 寄存器；APX EGPR r16-r31 寄存器名解析 (含 d/w/b 后缀)；AArch64 NEON SIMD: `v0`-`v31`/`d0`-`d31`/`s0`-`s31` 向量寄存器, `fadd`/`fsub`/`fmul`/`add`/`sub`/`mul` 向量形式 + `ld1`/`st1` 向量 load/store, arrangement specifier `.16b`/`.8h`/`.4s`/`.2d`；AArch64 SVE: `z0`-`z31` 可伸缩向量寄存器 + `p0`-`p15` 谓词寄存器, `ptrue`/`whilelt`/`fadd`/`add` SVE 形式 + `ld1w`/`st1w` SVE load/store；CPUID 检测 AVX-VNNI (leaf 7 ECX[4]) / AVX10.1 (leaf 7 sub-1 EDX[19]) / AVX10.1-256 (sub-1 EBX[17]) / AVX10.1-512 (sub-1 EBX[18]) / APX Foundation (sub-1 EDX[21])；CLI `-mavxvnni`/`-mno-avxvnni`/`-mavx10.1-256`/`-mavx10.1-512`/`-mapx`/`-mno-apx` |
| mini-asm AVX-512 EVEX 编码 | `emit_evex_prefix_x(r,x,b,map,w,v,l,pp,mask)` 发 `62 P0 P1 P2`：P0=`R̄ X' B̄ R' 00 mm`（x 为 SIB.index 的 bit3）、P1=`W vvvv' 1 pp`、P2=`z L'L b V' aaa`（`v≥16` 置 V'，L'L: xmm=0/ymm=1/zmm=2）；pp 取值 1=66 / 2=F3 / 3=F2。`emit_asm_evex_2op` 按方向选 opcode（0x10→0x11、0x28→0x29、0x6F→0x7F），Mem/SegMem 走 `emit_evex_prefix_x` 带 index，SymDisp 走 RIP-relative；`emit_asm_evex_3op` 为 AT&T `rm,vvvv,dst` 且 dst 允许 `k` 类；`emit_asm_evex_shift_imm` 的 vvvv=目的、r/m=源。已覆盖 `vmovdqa64/32`、`vmovdqu64/32`、`vmovapd`、`vmovntdq`、`vmovntdqa`、`vpmovm2b`、`vpcmpgtb`、`vpaddb`、`vpxorq/vpandq/vporq/vpandnq` 及 d 变体、`vpsraw/vpsll*/vpsrl*`、`vpshufb`、`vpbroadcastb/w/d/q`（EVEX 下 q 用 W1，VEX 用 W0）、`vbroadcasti64x2/i32x4`、SSE `movntdq` 存形态、`vptest`。实测锚点：`lib/raid6/{avx512,recov_avx512,sse2,avx2}.o` 与 `net/netfilter/nft_set_pipapo_avx2.o` 全量编译通过，逐条 objdump 与 GAS 真值比对一致、objtool 全部 rc=0 |
| mini-asm 扩展操作数形式 | `rdrand`/`rdseed` 寄存器形态按 SDM 编码（RDRAND = `0F C7 /6`、RDSEED = `0F C7 /7`，64 位带 REX.W、r8-r15 带 REX.B；`rdrand %rax` → `48 0f c7 f0`）+ 内存+符号操作数 (RIP-relative)；`ljmp`/`lcall` 无后缀(默认 32 位) + 间接内存 + `$seg,$off` + 符号偏移；`retf`/`lret` imm16+符号；`xbegin` rel16/rel32/label + `xabort` imm8/符号；AES-NI/SHA/pshuf*/palignr/pblendw/insertps 内存源+符号源 (RIP-relative)；`pinsr*`/`pextr*`/`extractps` 内存+符号源/目标；`vpinsr*`/`vpextr*`/`vcvtps2ph` 内存+符号源/目标；`vextractpd` XMM 寄存器目标；`pshufw` MMX 寄存器+内存+符号源；`tilezero` tmm 寄存器 |
| mini-asm `push $label` 绝对地址重定位 | `pushq $1f` 这类立即数是**绝对地址**（GAS 口径 `R_X86_64_32S`），不是相对位移。ET_REL 下对命中本文件的标号发 `R_X86_64_32S <节符号> + 节内偏移`（`.text` 或 pushsection 自定义节），未命中符号同样降级为 32S；ET_EXEC 下直接写 `entry + dst`；测试 `asm_push_local_label_emits_abs32_relocation` / `asm_push_local_label_exec_mode_uses_virtual_address`，内核 `sync_core.h` 的 `iret_to_self` 依赖此路径 |
| mini-asm 未知指令诊断 | 未识别 mnemonic 或已识别指令的不合法操作数在 `-c` 编码路径产生 `E0311` hard error，不再 warning 后发 `nop` |
| asm `.rept`/`.endr` 重复块 | `AsmDirectiveExpander::parse_rept` 解析重复次数, 递归展开体内指令 |
| asm `.irp`/`.irpc` 迭代块 | `.irp sym, v1, v2, ...` 按值列表迭代 / `.irpc sym, chars` 按字符迭代; 体内 `\sym` 替换为当前值 |
| asm `.macro`/`.endm` 宏定义与调用 | `parse_macro_def` 解析参数列表, `try_expand_macro_call` 按调用参数替换 `\arg` / `\(arg)` 并展开 |
| asm `.include "file"` | `parse_include` 读取文件内容并递归展开; 文件不存在时静默跳过 (GCC 兼容) |
| asm `.if`/`.else`/`.endif` 条件汇编 | `parse_conditional` + `collect_conditional_block` 支持 `.if`/`.ifdef`/`.ifndef`/`.else`/`.elseif`/`.endif`; 简单整数表达式求值 (`eval_simple_expr`) |
| asm `.intel_syntax`/`.att_syntax` 语法切换 | 识别并透传至 `-S` 输出; `AsmDirectiveExpander::intel_syntax` 状态跟踪 |
| asm `.altmacro`/`.noaltmacro` 交替宏模式 | 识别并透传; `AsmDirectiveExpander::alt_macro` 状态跟踪 |
| VEX 3-op 前缀归一化（map/L/B） | `emit_asm_vex_3op_imm8_check` 的 96 个调用点历史上混用「浮点组 `(w,opcode,pp)`」与「整数组 `(pp,opcode,map)`」两套约定，map=0 被原样写进 VEX.mmmmm（保留值 ⇒ 非法指令）、L 位硬编码 0、VEX3（C5）带不动 B/X 扩展。现在按第 6 参数归一化 `(w,pp,map)`、按目的寄存器类推 L（ymm=1）、base/index/r/m ≥8 时改走 4 字节 VEX 并新增 `emit_vex4_prefix_x` 填 X 位。实测锚点：`lib/raid/xor/x86/xor-avx.c` 的 `vxorps m(%r12)` → `c4 c1 7c 57 04 24`，objtool rc=0（旧产物 `.text:0x131` 不可解码） |
| asm 内存位移常量表达式 | `parse_asm_mem` 改为从末尾配对 `(...)` 切分寻址组（不再取第一个 `(`），位移交给 `fold_asm_disp_number` 折成常量。锚点：`lib/raid/xor/x86/xor-sse.c` 的 `OFFS(x)` 宏展开 `16*(0 + 1)(%[p1])` → `movaps 0x10(%rax),%xmm1`；同时消除 `constraint.rs` 里第二份 `parse_asm_mem` 复制（改为委托 `operand.rs`） |
| asm 满宽立即数（u64 补码） | `$18446744073709551615` / `$0xffffffffffffffff` 这类超 i64 字面量按 64 位补码收成 `Imm(-1)`；旧实现解析失败退成符号，整条 ALU 报 `unsupported ALU operand pattern`。锚点：`lib/crypto/x86/curve25519.h` 常数时间 cswap 的 `add $18446744073709551615, %0` |
| BMI2/ADX/VMX/SVM 指令补齐 | `mulx` 支持内存源与 `mulxl/mulxq`（W 跟后缀，VEX.NDS.128.F2.0F38.W{0,1} F6，锚点 `mulxq 40(%rax),%r9,%rbx` → `c4 e2 bb f6 0a`）；新增 `adcx/adcxq/adox/adoxq`（66/F3 0F 38 F6 /r）；`vmptrld/vmptrst/vmclear` 从错误的 0F 01 /3,/7,/4（LIDT/INVLPG/SMSW）改到 0F C7 /6,/7、66 0F C7 /6；新增 `invvpid/invept`（66 0F 38 81/80 /r）；SVM 组补 `vmrun(D8)/vmload(DA)/vmsave(DB，原错走 LMSW)/skinit(DE)`。实测 kvm `vmx.c`/`svm.c` 与 `curve25519.c` 均编出且 objtool rc=0 |
| 传统 SSE 双操作必须非 VEX | `pshufb`/`aesenc`..`aesimc`/`sha1*`/`sha256*`/`pabsb,w,d`/`pmulhrsw`/`pmaddubsw`/`phminposuw`/`pmuldq`/`pmulld`/`pmuludq`/`pmin*`/`pmax*`/`pcmpeqq`/`pcmpgtq`/`pmovsx*`/`pmovzx*` 原先统一走 `emit_asm_vex_2op`，产物是 AVX 形式（`pshufb %xmm3,%xmm4` → `c4 e2 79 00 e3`）。语义虽等价，但内核在 SSSE3/AES-NI 运行时探测后才调用它们，在只有 SSSE3 没有 AVX 的 CPU（Core 2/Westmere）上会 #UD。新增 `emit_asm_sse_2op(src,dst,pp,map,opcode)`（`66 [REX] 0F [38] /r`，含 Mem/SegMem/SymDisp 与 REX.R/X/B）并把这批助记符全部改走它。锚点：`lib/raid6/recov_ssse3.c` 的 `pshufb %xmm11,%xmm12` → `66 45 0f 38 00 e3`（与 GAS 逐字节一致），objtool rc=0 |
| AVX2 三操作 / 移位立即数 / 广播 | 新增 `vpshufb %ymm,%ymm,%ymm`（VEX.NDS.66.0F38.W0 00 /r，锚点 `vpshufb %ymm9,%ymm4,%ymm14` → `c4 42 5d 00 f1`）；新增 `vpsllw/vpsrlw/vpsraw/vpslld/vpsrld/vpsrad/vpsllq/vpsrlq`（立即数走 `VEX.66.0F 71/72/73 /ext ib`，注意这组形状是**目的在 vvvv、源在 r/m**，锚点 `vpsraw $4,%ymm1,%ymm3` → `c5 e5 71 e1 04`；计数寄存器走 `VEX.NDS.66.0F F1/D1/E1/F2/D2/E2/F3/D3 /r`）与 `vpslldq/vpsrldq`（73 /7、/3）；新增 `vpbroadcastb/w/d/q`（VEX.66.0F38.W0 78/79/58/59 /r，源可为 xmm 或 m8..m64），`emit_asm_vex_2op` 的 VEX.L 改为取源/目的较宽者（`vpbroadcastb xmm→ymm` 与 `vcvtpd2ps ymm→xmm` 都靠这条正确发 256 位）。锚点：`lib/raid6/recov_avx2.c` 全文件编过，objtool rc=0 |
| SSE2 打包整数双操作（xmm/MMX 同码） | 打包整数族共用 `0F` 操作码：目的为 `%mm` 不带前缀、为 `%xmm` 补 `0x66`。`emit_asm_mmx_2op` 原来只认 MMX，`pxor (%rbx),%xmm9` 等 xmm 形态全报 `unsupported MMX operand pattern`；现补 xmm Reg/Reg、Mem/Reg、Reg/Mem、SymDisp/Reg 四个分支（REX.R=d、REX.B=s，base/index 取 B/X）。同时新增 `emit_asm_packed_shift_imm`/`emit_asm_packed_shift`：`psllw/psrlw/psraw/pslld/psrld/psrad/psllq/psrlq/pslldq/psrldq` 的组指令形态 `66 0F 71/72/73 /ext ib`。锚点：`lib/raid6/recov_ssse3.c` 的 `pxor (%rbx),%xmm9` → `66 44 0f ef 0b`、`psraw $4,%xmm9` → `66 41 0f 71 e1 04` |
| 位域 RMW 扫描：sanitizer 插桩剥壳 | KASAN 把位域自增的操作数改写成 `PostInc{ e: Comma(check, lvalue) }`，发射侧 `gen_inc_dec`/赋值分支会剥壳，静态扫描侧以前不剥 ⇒ `bf_rmw_max_depth` 算成 0，发射期 `bf_rmw_slot` 断言。新增 `bf_rmw_strip_sanitizer_wrappers` 供 `bf_rmw_chain_depth` 的 Assign/Inc/Dec 站点判定使用。锚点：`fs/lockd/clntlock.c` 的 `!host->h_reclaiming++`，连同 `net/ethernet/eth.c`、`net/sched/act_mirred.c` 三个真实文件已编过 |
| 跨架构内联 asm 操作数处理 | aarch64/riscv64/mips/mips64/arm 后端完整实现 `emit_inline_asm`: 约束解析 (`resolve_asm_operands`) → 输入加载 (inout `+r` 和纯输入 `r`) → 模板替换 → asm 发射 (-S 文本/-c mini-assembler 编码) → 输出写回 (`=r`/`+r`) → 表达式结果 (第一输出寄存器→返回值寄存器); 架构屏障: aarch64 DMB ISH / riscv64 FENCE / mips SYNC / arm DMB |
| `asm_output` 属性 (GCC15) | `__attribute__((asm_output("...")))` 解析并存储到 `FuncDecl::asm_output_template`; 属性合并逻辑支持 |
| 非 x86_64 后端 inline asm | aarch64/riscv64/mips/mips64/arm 后端完整处理 `Decl::GlobalAsm` / `Stmt::AsmGoto` / `Expr::AsmExpr`; 共享约束解析模块 `asm_constraints.rs` 解析 `=r`/`r`/`+r`/`m`/`i`/matched/memory/cc 约束并从架构调用者保存寄存器池分配; `-S` 模式输出带架构实际寄存器名的汇编文本 (AArch64 w0-w15 / RISC-V a0-a7,t0-t6 / MIPS $v0-$t9 / ARM r0-r3,r12); 增强版模板替换 `%N`→寄存器名 / `%[name]`→名称查找 / `%lN`→标签 / `%wN`/`%xN`→AArch64 宽度修饰; memory clobber 发射架构屏障指令 (AArch64 DMB ISH / RISC-V FENCE / MIPS SYNC / ARM DMB ISH); `-c` 模式 mini-assembler 编码机器码 (`mini_asm.rs` 支持 nop/dmb/dsb/isb/ret/mov/add/sub/br/blr/svc/fence/sync 等常见指令) |
| `loop`/`loope`/`loopne` 标号操作数（rel8） | 内核 `drivers/firmware/google/gsmi.c:223` 的 `"1:      loop 1b\n"`；旧实现只接受立即数偏移，标号形态报 E0311 `loop needs imm8 offset`。现 `emit_asm_loop8` 从 `self.labels` 取回跳目标偏移（数字标签 `1b` 经 `NumericLabels::substitute` 已是唯一符号名）就地编码 `E2/E1/E0 cb`，越界与前向引用（`loop 1f`）如实报缺口。不得改写成 `dec`+`jnz`（会破坏 `%rcx` 计数值） |

## x86_64 codegen

| 特性 | 说明 |
|------|------|
| 向量/SIMD | 全局 SIMD 向量复制 + 浮点 SIMD 标量逐元素 + 非 Ident 向量 rvalue + 同尺寸 vector/scalar、vector/vector、complex/vector cast；IR validator 对 binop/unop/cast 使用显式白名单，并用 E1007/E1008 测试拒绝不同尺寸或未枚举转换 |
| 复数 | `_Complex` 算术完整支持 + 字面量 + `__real__` / `__imag__` 关键字；IR validator 对 binop/unop/cast 使用显式白名单，并固化 complex/vector 同尺寸边界与 complex→signed integer 枚举转换 |
| `_Imaginary` 类型 | C99 `_Imaginary` 类型支持：`_Imaginary` / `_Imaginary float` / `_Imaginary double` / `_Imaginary long double`；字面量构造 (`3.0if`)；算术运算 (+/-/*/%)；与 `_Complex` 混合运算；x86_64 codegen 完整实现；IR validator 白名单覆盖。`_Imaginary long double` 走 x87 st(0) 通道（与 `long double` 同通道），SSA→AST 重建与 parser.rs 二元类型推导一致：imag±imag→imag、imag*imag/imag→real、real±imag→complex、real*imag/real/imag→imag；`emit_operand_to_st0` 与 `float_in_st0` 单一真源识别 `Type::Imaginary(inner)` 并委托 `inner.base`，避免把 st(0) 已算好的结果用 `fild qword [rsp]` 覆盖 |
| float 取模 | 软件 fmod = l - trunc(l/r) * r，零 libc 依赖；float validator 支持 `%` 并拒绝未枚举运算/转换 |
| 帧偏移守门人与值通道统一 | x86_64 帧分配由 `SretRule` 枚举 + `reconcile_frame_demand` 扫描单一真源：位域 RMW 不再手写帧偏移、trampoline band 按深链向量深度动态预留（`vec_need = max_vec_chain_depth × slot 字节`，替代原固定 512）、Decl 初始化 save/restore 与 sret watermark 配对；双通道（GP/x87 st(0)）经 `emit_operand_to_st0` 单一交界入口，`float_in_st0` 单一谓词识别标量浮点与 `Type::Imaginary(inner)`；REX 卫生门禁 (`scripts/checks/rex_hygiene.sh`) 对 678 个「夹具×档位」组合零违规 |
| 向量临时槽带零预留与 complex LD 物化槽口径 | `vec_band_reserve(0) == 0`：没有任何向量类型的函数不再白开 512B，`vec_temp` 在 `vec_reserve=0` 且真被调用时 assert 报错而非静默越界；`sret_bytes_expr` 按 `complex_ld_slot`（每槽 32B）登记 `_Complex long double` 在比较、按值实参、叶子 rvalue 处的物化需求，`Expr::Binop` 左右子树求和（发射侧是 bump 分配，`||`/`&&` 左支不回收），避免 `complex-7.c` 等用例在冷缓存/无向量下报 E1128。 |
| 复合字面量去重键 | `compound_lit_cache` 以 **AST 节点地址 + 对象尺寸** 为键（`(e as *const Expr as usize, sz)`），不序列化 `Expr` 的 Debug：内核类型图是递归指针图，`format!("{:?}", e)` 按字段指数膨胀（etnaviv_perfmon.c 6 个信号时单键申请 2.75GB，rc=137）。同一 TU 内 AST 不可变、地址稳定，节点身份正好等价于「同一复合字面量重复到访」。测试: `compound_literal_key_does_not_expand_recursive_struct_graph`（4 叉 × 12 层递归结构体） |
| int128 `&&` / `||` | `or rdx, dst` 合并高 64 位后再 test |
| 用户标签发射名单射化 | 发射形从 `.Ll_<函数名>_<标签>` 改为 `.Ll_<函数名>_.<标签>` —— 旧拼接非单射（`sata_pmp_eh_recover` 的 `pmp_fail` 与 `sata_pmp_eh_recover_pmp` 的 `fail` 拼出同一个 `.Ll_sata_pmp_eh_recover_pmp_fail`），实测 `drivers/ata/libata-pmp.c` 报 E1101 并行合并撞名；`a2_required_edges` 的前缀匹配同步改为 `format!(".Ll_{}_.", …)` |
| 全局数组 RIP+SIB | `emit_load_global_indexed`：`[rip+disp32+idx*scale]` 单指令加载 |
| 浮点字面量 rodata | `v.to_le_bytes()` 直接写入 `.rodata`，IEEE 754 精确 |
| 跨函数 LEA | `[r13+off]` + RIP-relative + `emit_load_global_indexed` |
| object_size FORTIFY | `__builtin_object_size` + `__builtin___memcpy_chk` 等 |
| apply/return | `__builtin_apply` / `__builtin_return` |
| return thunk | `-mfunction-return=thunk-extern` 将 C 函数尾声、空 global asm 函数和 mini-asm `ret`/`retq` 发射为外部 `__x86_return_thunk` 跳转；`-mfunction-return=keep` 保留裸 `ret` |
| prefetch | `__builtin_prefetch(addr, rw, locality)` 生成实际 prefetch 指令：`prefetchnta` (locality=0) / `prefetcht2` (locality=1) / `prefetcht1` (locality=2) / `prefetcht0` (locality=3) / `prefetchw` (rw=1) |
| unknown expression fallback | unsupported expression / 非标量 InitList rvalue 输出带源位置 warning，并发射 `ud2` 后清零目标寄存器，避免静默返回 0 |
| `-mno-sse` x87 FPU 回退 | 内核中断上下文禁用 XMM 寄存器，浮点运算使用 x87 FPU 指令 (fld/fstp/faddp/fsubrp/fmulp/fdivrp/fucomip)；降级为 W0300 警告而非硬错误 |
| `-mcmodel=kernel` 代码模型 | 内核运行在 -2GB 高地址空间，定义 `__code_model_kernel__` 宏；函数和数据符号地址均使用直接 PC-relative (R_X86_64_PC32/PLT32) 而非 GOT 间接寻址；全局变量 load/store/取地址均走 RIP-relative 路径，不经过 GOT |
| `-ftrivial-auto-var-init=zero` | 安全特性，CONFIG_INIT_STACK_ALL_ZERO 依赖；零初始化整个栈帧：x86_64 使用 rep stosq，AArch64 使用 stp xzr/xzr，RISC-V64 使用 sd zero/sp，ARM 使用 str r0/[fp,#off]，MIPS 使用 sw zero/fp_off(fp) |
| 栈保护非可重定位路径 | canary 失败始终调用 `__stack_chk_fail`（STB_GLOBAL/STT_FUNC 未定义符号），不再对 ET_EXEC 走 exit(255) syscall；`m3_10_stack_canary` 测试验证 |
| 无符号整数 ↔ 浮点转换 | Cast 节点完整覆盖 unsigned (Bool/UChar/UShort/UInt/ULong/ULongLong) ↔ float/double 双向转换；<=32 位无符号零扩展后 cvtsi2ss/sd；64 位无符号 shr+convert+double 算法；浮点→无符号 cvttss2si/cvttsd2si + 负值钳位/2^64 校正；AArch64 使用 FCVTZS/FCVTZU (float→int) 和 SCVTF/UCVTF (int→float)；RISC-V 使用 FCVT.W.S/FCVT.WU.S (float→int) 和 FCVT.S.W/FCVT.S.WU (int→float) |
| Assign 通用 lvalue 回退 | Expr::Assign 在 Ident/Index/Deref/Member/Real/Imag 之外增加通用 `gen_lvalue_addr` 回退，覆盖 Cast-lvalue 等非标量左值 |
| ET_EXEC 外部符号优雅处理 | `collect_exec_symbols` 预注册外部函数声明为 SHN_UNDEF 符号；`resolve` 对未解析符号发出 E1100 诊断而非 panic |
| ftrace 插桩 | `-pg` 在函数 prologue 后插入 `call mcount`；`-mfentry` 在函数标签后立即（prologue 前）插入 `call __fentry__`；`-mrecord-mcount` 同时生成 `__mcount_loc` 段记录所有 call site 地址（带 R_X86_64_64 重定位指向 .text）；三种模式均添加对应未定义符号到 ELF 符号表。`-mrecord-mcount` 与插桩旗标解耦：单独出现（vdso 这类过滤掉 `-pg/-mfentry` 的 TU）也生**空** `__mcount_loc` 节，表项则只在同时开了插桩时才有（旧实现在 entries 为空时连带把整节漏掉） |
| 栈保护 guard 寄存器自定义 | `-mstack-protector-guard-reg=gs` 支持内核 per-CPU canary（`%gs:0x28`）；prologue canary 加载和 epilogue canary 校验均使用可配置段前缀（fs: 0x64 / gs: 0x65）；默认 `%fs:0x28` 用于用户态 |
| `-fstack-protector-strong` 逐函数判据 | 插桩范围按 GCC 语义**逐函数**判定：数组局部 / 含 VLA 的局部 / 地址被取过（`ast_gvn::addr_escaped_names` 根名 ∩ 本函数绑定名）才插，纯标量函数不插；`-fstack-protector`(basic) 与 `-all` 保持「所有函数都插」，naked 函数一律不插。判据只取保守方向（漏插只降低加固强度，不改语义）。`stackprot_strong` 反汇编快照锁 2/4 函数的插桩集合。内核 `native_write_cr4()` 属于纯标量函数，无条件插桩会在 GS 基址尚未建立的早期启动窗口读线性地址 0x28 → #PF → #DF |
| `-mstack-protector-guard-symbol=<sym>` | canary 寻址改为 RIP-relative：`mov %gs:sym(%rip),%rax` / `xor %gs:sym(%rip),%r11`，同时在 ELF 里登记 `R_X86_64_PC32 sym-0x4`（链接期经 `vmlinux.lds.S` 的 `PROVIDE(__ref_stack_chk_guard = __stack_chk_guard)` 解析到 `.data`），与 GCC 产物同形。缺该旗标时退回固定偏移形态。内核 `arch/x86/Makefile` 在 `CONFIG_STACKPROTECTOR=y && SMP=y` 时必传此旗标，缺了会让 canary 走 `%gs:0x28` 绝对偏移（`stackprot_guard_gs` 反汇编快照锁寻址形态） |
| `-fstack-clash-protection` | 全架构 (x86_64/aarch64/riscv64/mips/mips64/arm) 大块栈分配（> 4096 字节）时逐页探测 guard page；发射探测循环：先减剩余字节，再循环每页探测（x86_64: `sub rsp,4096` + `mov byte [rsp],0`；aarch64: `sub sp,sp,#4096` + `strb wzr,[sp]`；riscv64: 双 `addi sp,sp,-2048` + `sb zero,0(sp)`；mips: `subu $sp,$sp,$t1` + `sb $zero,0($sp)`；arm: `sub sp,sp,#4096` + `strb r0,[sp]`）触发缺页异常；小帧保持普通分配 |
| Retpoline 完整验证 | `-mfunction-return=thunk-extern` 与内核侧 `__x86_return_thunk` 符号兼容；objtool ORC 帧信息正确生成；`-mindirect-branch=thunk-extern` 已实现（见 objtool / ORC 行） |
| `-fcf-protection=branch/full` | 每个函数入口发 `endbr64`（F3 0F 1E FA），位置与 gcc 一致：`-fpatchable-function-entry=16,16` 的 16 字节 nop 前缀之后、函数符号处（实测对齐 `arch/x86/mm/fault.o`）。`none`/`return` 不发；未传该选项时不发，普通产物字节不受影响。内核 `arch/x86/Makefile` 在 `CONFIG_X86_KERNEL_IBT=y` 时经 `cc-option` 必传此项，缺了会让 C 代码在 IBT 硬件上间接调用直接 `#CP` |
| `-fstrict-aliasing` / `-fno-strict-aliasing` | strict aliasing 下 `member_store_forward` 可跨可证明不重叠的标量记录字段转发存储；`-fno-strict-aliasing` 关闭跨类型不别名推断。common initial sequence、聚合包含、union、`may_alias`、volatile、VLA、位域、数组与不透明写保持保守；尚不支持通用 TBAA |
| `-fno-strict-overflow` | 优化器不假设有符号溢出为未定义行为；常量折叠使用 wrapping 算术（与 C 标准整数模语义一致）；循环优化不做基于无溢出的范围推断；标志存储于 Target 供未来优化 pass 参考 |
| `-fshort-wchar` | `wchar_t` 为 2 字节（UTF-16LE）模式；预处理器定义 `__WCHAR_TYPE__` 为 `short unsigned int`、`__WCHAR_MAX__` 为 65535；parser 宽字符串/字符字面量编码为 UTF-16LE（含代理对处理）；null 终止符为 2 字节 |
| `-fno-common` | 公共符号（tentative definition）直接放入 `.bss` 而非合并到 common 段；当前 codegen 已默认按此行为处理未初始化全局变量；链接器 resolve.rs 处理跨 TU tentative definition 合并 |
| `-fcached` / `--incremental` | 增量编译：基于源文件内容 + 编译标志的哈希指纹跳过未变更文件的编译；缓存目录 `.dcc-cache/`；与 `-j<N>` 正交 |
| `-mavx` / `-mno-avx` | 显式启用/禁用 AVX 指令集；默认由 CPUID 动态检测；禁用 AVX 同时禁用 AVX2/FMA |
| `-mavx2` / `-mno-avx2` | 显式启用/禁用 AVX2；`-mavx2` 隐含 `-mavx` |
| `-mavx512f` / `-mno-avx512f` | 显式启用/禁用 AVX-512 Foundation；`-mavx512f` 隐含 `-mavx`；需要 OS 启用 XCR0 AVX-512 状态 |
| `-mavx512bw` / `-mavx512vl` / `-mavx512dq` | AVX-512 子特性；均隐含 `-mavx512f` |
| `-mfma` / `-mno-fma` | Fused Multiply-Add；隐含 AVX |
| `-mbmi` / `-mbmi2` | Bit Manipulation Instructions 1/2 |
| `-mcet` / `-mcet-ss` / `-mno-cet` | Control-flow Enforcement Technology - Shadow Stack |
| `-mcet-ibt` / `-mno-cet-ibt` | CET Indirect Branch Tracking |
| `-v` CPU 特性输出 | verbose 模式下输出 `dcc: cpu features: sse3,ssse3,sse4.1,sse4.2,avx,avx2,...` 显示当前检测到的 CPU 特性列表 |
| `-fno-plt` | 接受但无操作；内核不使用 PLT，DCC codegen 不生成 PLT 入口 |
| `-falign-jumps=N` / `-falign-loops=N` | `=1` 接受但无操作（等价于不对齐）；其他值发出警告（DCC 不执行代码对齐） |
| `-mpreferred-stack-boundary=N` | `=2`（4 字节对齐）接受但无操作（内核默认）；其他值发出警告（DCC 不调整栈对齐） |
| 未知 `-m*`/`-f*` 标志警告 | 未显式列出的 `-m*` 和 `-f*` 标志不再静默接受，而是收集到 `cli_warnings` 并在编译开始时通过 stderr 输出 `dcc: warning: ignoring unknown option '...'`；已知无操作标志（`-fno-pic`、`-fno-delete-null-pointer-checks`、`-mno-mmx` 等）显式列出，不触发警告 |

## 多架构支持

| 架构 | 状态 | 说明 |
|------|------|------|
| x86_64 | ✅ 完整 | 主后端 |
| aarch64 | ✅ 完整（compile/ELF 层） | 谓词指令 (CCMP/CSEL/CSINC/CSNEG) + 双精度浮点比较 + 后置/前置索引寻址 + 扩展寄存器寻址 + 缓存维护 (dc/ic/dsb/isb) + BL/ADR/LDR 范围校验 + HFA store + TLSDESC 序列 + 嵌套 sret (>16B 多层调用链) + `__atomic_*`/`__sync_*` 内建函数 (LDAR/STLR/LDAXR/STLXR 原子指令) |
| riscv64 | ✅ 完整（compile/ELF 层） | 压缩指令 C 扩展 (自动 4→2 字节压缩优化: C.ADDI/C.LI/C.LUI/C.MV/C.ADD/C.LW/C.SW/C.LD/C.SD) + FP D 扩展双精度 + RVV 完整向量指令集 (宽化/窄化/掩码/浮点向量) + 特权指令/CSR + JAL 范围校验 + HFA 分类 + `__atomic_*`/`__sync_*` 内建函数 (AMO/LR/SC 原子指令) + TLS Local Exec 支持 (tp 寄存器) |
| mips | ✅ 完整 | ELF32, big-endian, MIPS32 O32 ABI; ET_EXEC 可执行 + ET_REL 可重定位; 分支回填 + 全局变量初始化 + 字符串字面量 (.rodata) + switch/do-while/break/continue |
| mips64 | ✅ 完整 | ELF64, big-endian, MIPS64 N64 ABI; ET_EXEC 可执行 + ET_REL 可重定位; 64-bit LD/SD 指令 + 帧布局适配 |
| arm | ✅ 完整 | ELF32, little-endian, ARM AAPCS; ET_EXEC 可执行 + ET_REL 可重定位; 分支回填 + 全局变量初始化 + 字符串字面量 (.rodata) + switch/do-while/break/continue |

跨平台 Triple 解析：`cli.rs` + `target.rs` 接受 `mips` / `mips64` / `arm` / `aarch64` / `riscv64` 的 `--target` 字符串。
Musl sysroot：`--sysroot=<path>` + `TargetTriple::musl_loader_path()`。

## 聚合类型 ABI

| 特性 | 说明 |
|------|------|
| x86_64 聚合类型 ABI 分类 | 完整 SysV AMD64 ABI 结构体/联合体分类算法: NoClass/Integer/Sse/SseUp/X87/X87Up/ComplexX87/Memory 八种类别; 三阶段算法 (初始化→逐字段分类合并→后处理); 覆盖对齐填充结构体、混合浮点/整数字段、SIMD 向量成员、嵌套结构体/联合体、位域; 测试: `tests/fixtures/c/struct_abi_extended.c` |
| 聚合类型 by-ref | aarch64/riscv64 `gen_call` 检测 `ValueType::Aggregate` / `Array` / `Complex`，local 参数传地址 |
| 聚合类型 sret 返回 | 返回 > 16 字节时 caller 分配 `<sret>` local；aarch64 `memcpy_sp_to_x0`；riscv64 `memcpy_sp_to_a0`；aarch64 嵌套 sret 支持多层调用链 (gen_function 入口保存 x0 到 `<sret_ptr>`, return 时恢复) |
| aarch64/riscv64 整数除/取模 | aarch64 `sdiv` + `msub`；riscv64 RV64M `div` / `rem` |
| aarch64/riscv64 浮点函数调用 | 浮点表达式中的 `ExprKind::Call` 复用普通调用路径；AArch64 结果保留在 `s0/d0`，RISC-V 结果保留在 `fa0`，compile/ELF 层有回归测试 |
| aarch64/riscv64 移位 | aarch64 `lslv` / `lsrv` / `asrv` (有符号右移算术移位)；riscv64 `sll` / `srl` / `sra` (有符号右移算术移位)；32 位操作数移位量由硬件自动掩码到 5 位 (AArch64) 或 6 位 (RISCV64)，与 C 标准行为一致 |
| aarch64 va_arg GP + float + 栈溢出 | x0..x7 + v0..v7 保存区 + 顺序读；>8 个变参从 caller 栈读取 |
| riscv64 va_arg GP + float + 栈溢出 | a0..a7 + fa0..fa7 保存区 + 顺序读；>8 个变参从 caller 栈读取 |
| mips va_arg GP | $a0-$a3 保存区 + 顺序读；超出 4 个从 caller 栈读取；O32 ABI |
| arm va_arg GP | r0-r3 保存区 + 顺序读；超出 4 个从 caller 栈读取；AAPCS ABI |
| aarch64 gen_float_expr Local/Conditional | 浮点局部变量从栈加载到 s0；浮点条件表达式用分支实现；避免未处理表达式静默返回 0.0 |
| aarch64/riscv64 整数提升 | 窄类型 (char/short) 从 32 位栈槽加载后需符号/零扩展到完整宽度；AArch64 使用 SXTB/SXTH (有符号) 和 UXTB/UXTH (无符号) 指令；RISC-V 使用 SLLI+SRAI (有符号) 和 SLLI+SRLI (无符号) 指令对；与 x86_64 movsx/movzx 语义一致 |
| aarch64/riscv64 浮点↔整数转换 | Cast 节点处理 float↔int 双向转换：AArch64 float→int 使用 FCVTZS/FCVTZU，int→float 使用 SCVTF/UCVTF；RISC-V float→int 使用 FCVT.W.S/FCVT.WU.S/FCVT.W.D/FCVT.WU.D，int→float 使用 FCVT.S.W/FCVT.S.WU；支持 float/double 与 signed/unsigned int 全部组合 |

## C++ 前端

| 特性 | 说明 |
|------|------|
| dcc++ 端到端编译 | `dcc -x c++ foo.cpp` / `dcc foo.cpp`（按扩展名自动识别） |
| dcc++ 局部类变量 + 方法调用改写 | `Counter c;` → `struct Counter c; _ZN7CounterC1Ev(&c);` |
| dcc++ 隐式 this 注入 | 类方法体内未限定成员 `n_` 自动改写为 `this->n_` |
| dcc++ 多类 + 隐式 this | `tests/integration/cpp_lang.rs` |
| dcc++ 复合操作符 / C 关键字 | `->` / `->*` / `--` / `-=` / `++` / `+=` 等 23 个复合操作符 |
| dcc++ 完整 SFINAE | `src/cpp/m10.rs::SfinaeCtx` + `try_substitute` |
| dcc++ partial specialization | `template <T> class Foo<T*> {}` 偏特化匹配；多形参 pattern |
| dcc++ 完整 concept 求值 | `sizeof(T)<=N` / `same_as<T,U>` / `derived_from<T,Base>`；解析 + 简化求值；运行时测试 `semantic_enum_type_traits_runtime` |
| dcc++ enum 语义保留 | 常规 enum / scoped enum (`enum class`) / 匿名 enum；运行时测试验证枚举值与底层类型 |
| dcc++ coroutines | `co_await` / `co_yield` / `co_return` 真降级（`src/cpp/coroutine_lower.rs`）：协程帧 == promise 对象、局部状态提升为帧字段、挂起点重排为 switch+fallthrough 状态机、promise_type/awaiter 协议、同一 promise_type 多协程函数经帧内归属号路由；tests `cpp_coroutine_state_machine` + `cpp_coroutine_runtime` + `cpp_coroutine_co_await_runtime` + `cpp_coroutine_shared_promise_runtime`（均与 `g++ -std=c++20` 退出码对照） |
| dcc++ module BMF 序列化 | `DCC_BMF_V1` 文本接口; `to_bmf`/`from_bmf` round-trip; M28 行格式向后兼容演进 (`E C` 布局带 `@class/@base:` + 逐成员访问级, `E F` 尾部 `@virtual/@const/@private`, `E T ... @body=` 携带模板原文); 导出/导入实体统一用 mangled 链接名作发射符号; tests `cpp_modules_bmf` + `cpp_module_cross_tu_import` + `cpp_module_partition_import_runtime` + `cpp_module_private_fragment_internal_linkage` + `cpp_module_cross_tu_private_access_rejected` + `cpp_module_cross_tu_template_runtime` + `cpp_module_cross_tu_virtual_runtime` + `cpp_module_mangled_linkage_no_name_collision` + `cpp_module_imported_polymorphic_ctor_not_duplicated` + ODR tests |
| dcc++ 模块导出虚函数跨 TU | M28.5: `E C` 记基类 (`@base:`) 与 `@virtual`（沿基类不动点传播），导入端回放后虚调用打到派生 override；导入 TU **不发射** `_ZTV/_ZTI/_ZTS`、也**不定义**导入多态类的隐式 ctor/dtor（重放副本不写 vptr，会与导出 TU 的 weak 定义同名不同内容 → 链接顺序敏感段错），两者分别由 `ModuleLinkagePlan::drop_data` / `externalize` 执行; tests `cpp_module_cross_tu_virtual_runtime` + `cpp_module_imported_polymorphic_ctor_not_duplicated` |
| dcc++ GCC 兼容运行时 | `__cxa_guard_acquire/release/abort` / `__dynamic_cast` / `initializer_list`（均 weak，多 TU 安全） |
| dcc++ operator-> 重载链 | 类型名含 `Ptr` / `Wrapper` / `Iter` 识别 |
| dcc++ 完整 RTTI dynamic_cast | 跨虚继承通过 vtable RTTI 查找 |
| dcc++ typeid(e) 真 RTTI | M27: 多态表达式通过 vtable RTTI slot (`__vptr[0]`) 获取运行时真实类型；非多态表达式用静态 `(&__dcc_ti_<class>)` |
| dcc++ 构造委托 / 继承链 ctor | `using Base::Base;` 转发 |
| dcc++ 成员函数指针 | `&Class::method` 降级为 `&_member_fn_<Class>_<method>` |
| dcc++ `obj.*ptr_to_member` | M27: `.*` 与 `->*` 解引类型不再硬编码 `int*`，而是查找字段真实类型（weak，多 TU 安全） |
| dcc++ vtable/typeinfo 多文件链接 | `_ZTV` / `_ZTI` / `__dcc_mbr_*` 均 weak，多 TU 包含相同类定义不报 multiple definition |
| dcc++ `__cxa_guard_*` 线程安全 init guard | 静态局部变量状态机 0/1/2 |
| dcc++ std::initializer_list | `{1, 2, 3}` 降级为复合字面量 |
| dcc++ 模板完整单态化 | `TemplateRegistry` 注册 + 缓存 + 偏特化匹配；模板-id `T<U>` 解析；M27: `mangle_to_c_ns` Template 分支直接走 `instantiated_class_name`，与 template.rs 单态化完全对接 |
| dcc++ 模板偏特化排序 | M27: GCC/Clang 风格 specialization 排序，多候选时选最特化（精确匹配 > 指针模式 > 通配符） |
| dcc++ 模板基类 | `class Derived : public Base<int>` 模板基类实例化 + 嵌入继承 |
| dcc++ 模板友元 | `friend class Foo<T>` 模板友元声明解析 + 跳过 |
| dcc++ `export template` | `export template <T> class Foo` 模板导出; M28.4: 模板**原文**随 `E T` 的 `@body=` 带走, 导入端注入解析 -> 跨 TU 实例化可调用成员 (test `cpp_module_cross_tu_template_runtime`) |
| dcc++ concept 与 SFINAE 联动 | concept 定义注册 + requires 子句展开 + SFINAE 约束过滤 |
| dcc++ module ODR 检查 | M27/M28.6: `OdrChecker` 比较键 = mangled 链接身份 (`_Z3foov` 与 `_Z3fooi` 不再撞键), 签名/类布局/模板原文不一致时报 **`error[E0103]` 硬错误** (非 warning); `import` 的 BMF 找不到时报 `error[E0104]`; tests `cpp_odr_conflict_rejected` + `cpp_odr_overload_not_conflict` + `cpp_module_import_not_found_diagnostic` |
| dcc++ `virtual` 继承完整布局 | 传递虚基 DFS 去重、`__vbptr` + `__vbt_<C>` vbtable（vbase_offset 项）、虚基子对象嵌入对象尾部、自动默认 ctor 初始化 vbptr 并调用虚基 ctor、成员访问与上转型经 vbtable 运行时 this-adjust；同时修复 dcc C 后端 `ptr->field` 成员访问偏移 bug |
| dcc++ 标准库模板实参 | `std::vector<int>` 等限定名模板实参语法解析 + 局部变量声明支持；std::vector<T> 为真正类模板，单态化由 `TemplateRegistry` 完成 |
| dcc++ 动态 RTTI | typeinfo/vtable 生成 + 继承虚方法检测 + RTTI slot |
| dcc++ 继承成员访问 | 递归继承链查找 + `__base_BaseName` 路径改写 |
| dcc++ `__dcc_mbr` 继承成员 | 继承成员偏移辅助函数 + `__base_` 链路径计算 |
| dcc++ `auto` 类型推导 | int / `const char*` / class 真推导 |
| dcc++ `decltype` / `decltype(auto)` | 函数返回类型注册表 + 成员调用/成员字段类型推导 + `new T`→`T*`；自由函数调用改为与定义一致的 mangled 名 |
| dcc++ `operator new[]` / `delete[]` | Itanium ABI `_Znam` / `_ZdaPv` 符号 |
| dcc++ `new T[n]` 数组分配 | `CppExpr::NewArr` + `_Znam` |
| dcc++ `placement new` | `new (ptr) T(args)` 原地构造 |
| dcc++ `static` 类成员 | C `static` 字段 + Itanium ABI mangling |
| C++ 修饰符 | `noexcept` / `noexcept(expr)` 异常可能性分析（函数调用查 noexcept 注册表、`new`/`dynamic_cast`/多态 `typeid` 视为可抛、内建运算/字面量/cast 不抛、析构函数隐式 `noexcept` per C++11 [except.spec]/3） / `final` / `override` / `mutable`（M27: 跟踪 mutable 字段，C 端输出 `/* mutable */` 注释标记，const 方法中可写） / `volatile` / `explicit` / `friend` / `alignas` / `alignof` |
| 模板嵌套深度 | `MAX_TEMPLATE_DEPTH = 900`（`src/cpp/template_depth.rs`），与 GCC 默认一致（Clang 为 1024），含深度超限诊断 |
| `if constexpr` | 编译期分支：const_eval 在 lower 端选分支 |
| C++ 标准库扩展 | `<iostream>` / `<iterator>` / `<array>` / `<numeric>` / `<ratio>` / `<functional>` / `<tuple>` / `<utility>` / `<initializer_list>` / `<type_traits>` / `<memory>` (unique_ptr/shared_ptr/weak_ptr/make_unique/make_shared) / `<shared_mutex>` / `<optional>` / `<string_view>` / `<any>` / `<chrono>` / `<thread>` / `<mutex>` / `<condition_variable>` / `<filesystem>` / `<expected>` / `<flat_map>` / `<regex>` / `<ranges>` / `<span>` / `<concepts>` / `<coroutine>` / `<compare>` / `<print>` / `<stdfloat>` |
| C++23 多维下标 | `obj[i,j,k]` → `__dcc_multi_index_N` |
| Itanium C++ ABI 名字修饰 | 成员函数 / 运算符 / vtable / typeinfo / 模板形参 |
| C++→C 降级 | struct 字段 / 隐式 this / 命名空间扁平化 / 基类嵌入 / vtable 符号 / typeinfo 符号 / 异常 / lambda 闭包 / 模板完整单态化 |
| dcc++ C++11 `using` 类型别名 | `using Name = Type;` 等价 `typedef Type Name;`，降级为 C typedef 输出 |

## C 前端补洞

| 特性 | 说明 |
|------|------|
| 括号化声明符组（任意层括号） | C11 6.7.6 允许声明符整体被括号包裹，包括 `ret ((*f)(params))`（成员/typedef/文件作用域）。struct 成员与 typedef 路径均已支持并在内层未配成时回滚保留旧分支；产出类型是 `Ptr(Func(ret, params))`，不多包指针。锚点: mlx5 sws `dr_ste.h` 的 `DR_STE_CTX_BUILDER` 宏（`E0003 expected type, got LParen`）。测试: `paren_wrapped_function_pointer_declarator` |
| 括号包名字带数组后缀 `T (*(name[N]))[M]` | 名字外面多一层括号、名字自身带数组维（C11 6.7.6 合法）：`static const u16 (*(init_data_tb[]))[2] = { ... };`。旧代码在 `( name` 之后直接 `expect ')'`，遇到 `[` 报 E0001（`expected ')', got LBracket`）。`parse_func_ptr_inner_inner` 与 `parse_field_declarator` 双双补上维度收集，并在声明构造完成后按 `Array` 从内到外包回；同时按 `deduce_incomplete_array_dim` 从初始化器补齐不完整维度（否则 sizeof 与对象尺寸都是 0）。锚点：`drivers/media/usb/gspca/spca508.c:1339` |
| 指针中间层限定符 `T * const *` | `parse_ptr_suffix_with_quals` 以前把每颗 `*` 之后写的限定符只存进 `decl_quals`，遇到下一颗 `*` 就清空丢弃 ⇒ `const struct attribute *const *` 与 `const struct attribute **` 被当成同一类型。现改把上一颗 `*` 的 trailing 限定符落进下一层 `QualType.quals`。后果修复：`include/linux/sysfs.h:290` 的 `ATTRIBUTE_GROUPS` 里 `_Generic` 四分支全不中（`drivers/edac/edac_pci_sysfs.c:143`、`edac_device_sysfs.c:166`、`drivers/platform/x86/bitland-mifs-wmi.c:597`）。注意第一颗 `*` 前的限定符仍只落第一层（`const char **` 不得变成 `const char *const *`） |
| `__alignof__ expr`（GNU 无括号形） | GNU 拼写 `__alignof__`/`__alignof` 允许直接跟一元表达式而不必加括号：`BUILD_BUG_ON(__alignof__ *vq->avail > VRING_AVAIL_ALIGN_SIZE)`。旧实现要求 `(`，否则 E0001 `expected '(' after _Alignof`。标准拼写 `_Alignof` 仍要求括号。锚点：`drivers/vhost/vhost.c:2070` |
| static local mangled 名避开 `.cold` 子串 | objtool 把**任何名字含 `.cold` 的符号**当成冷子函数，再用 `.cold` 前缀找父函数（`tools/objtool/elf.c:577`）。旧命名 `.Lsl<N>.<func>.<name>` 在函数名以 `cold` 开头时造出 `.Lsl0.coldboot_seq._entry`，objtool 去找 `.Lsl0` 这个函数 ⇒ `can't find parent function`（`drivers/staging/greybus/arche-apb-ctrl.c`，`--orc` 阶段失败）。改为全下划线 `.Lsl<N>_<func>_<name>`（点号替换为 `_`），唯一性由全 TU 递增的 `<N>` 保证 |
| MS 扩展 | `__declspec(align/noreturn/thread/dllimport/dllexport)` 接受无 codegen 差异 / `_ms_restrict` / `__pragma` 接受无操作 |
| `__attribute__((cleanup(fn)))` | 变量离开作用域时插入 `cleanup_fn(&var)` |
| `__attribute__((target_clones(...)))` | 链接期生成 `.text.ifunc` 节，包含 x86_64 CPUID 检测机器码；resolver 运行时选择最优变体 (支持 sse4.2/avx/avx2/avx512f/default)；生成 STT_GNU_IFUNC 符号 + R_X86_64_IRELATIVE 重定位 |
| `__attribute__((no_sanitize(...)))` | 按通道关闭 sanitizer 插桩 |
| `__attribute__((copy(fn)))` | 生成 `fn` 的别名符号 |
| `__attribute__((returns_nonnull))` | codegen 强制非空检查：`test rax, rax; jnz .ok; ud2` |
| `__attribute__((visibility("...")))` | ELF 符号可见性控制：`default`/`hidden`/`protected` 三态。解析存入 `FuncDecl.visibility` / `VarDecl.visibility`，codegen 映射到 ELF `st_other` 字段 (STV_DEFAULT/STV_HIDDEN/STV_PROTECTED)。`-c` 模式写入 ELF 符号表，`-S` 模式发射 `.visibility` 汇编指令。内置链接器正确处理 hidden 符号 (不导出到动态符号表)。测试: `tests/fixtures/c/visibility_attr.c` |
| `__attribute__((__may_alias__))` | 类型属性：struct/union 及 typedef 派生记录保留 `may_alias` 元数据；标量字段存储转发遇到该类型或包含该类型成员的聚合时，不做跨类型不别名推断。内核 `__bitwise` 类型 (`__le32`/`__be32` 等) 的类型双关保持保守。测试: `tests/fixtures/c/may_alias.c` |
| `__attribute__((weak(...)))` / `#pragma weak` | codegen 写 `STB_WEAK` 绑定 |
| `__attribute__((constructor/destructor(priority)))` | 按 priority 排序 |
| `__attribute__((alias("target")))` | 函数与变量别名：解析存入 `FuncDecl.alias_name` / `VarDecl.alias_name`，codegen 创建 ELF 别名符号 (STT_FUNC / STT_OBJECT) 指向目标符号的同一位置；x86_64/aarch64/riscv64/mips/arm 全后端支持；`-S` asm 输出模式发射 `.set alias, target` 指令；内核 `__weak` + `alias` 符号覆盖模式完整支持。变量别名不分配存储：`static typeof(x) sym __attribute__((used, alias("x")))`（MODULE_DEVICE_TABLE）不造 `.bss.sym` 实体且保持 LOCAL（否则两个 TU 各出 GLOBAL 别名 → multiple definition）；`extern` 别名仍登记为外部引用（GLOBAL UND + 重定位），函数体引用不退化成隐式局部。测试: `tests/fixtures/c/attr_alias.c`, `attr_alias_var.c`, `attr_alias_weak.c` + `static_alias_does_not_emit_duplicate_definition` / `extern_alias_is_registered_as_external` |
| `__attribute__((ifunc/retain/used/flatten/error/warning/deprecated))` | 全部实装 |
| `__attribute__((hot))` | 热函数放入 `.text.hot` 段（与 `cold` → `.text.unlikely` 对称） |
| `case` 标签落在 `if` 的 then 块里 | `if (c) { fallthrough; case X: body } else E;` 这种 GNU 形状（`fs/ntfs3/super.c` 的 `ntfs_fiemap`）：`parse_block` 在 case 处提前终止（Duff 机制），`}` 要等到 `parse_cases` 才被消费，而 `else` 在 case 体之后。新增 `duff_close_fixups`（与 `pending_close_brace` 同步的收尾表）：`KwIf` 发现 then 块因 case 提前终止时登记 `(if_span, skip_label)` 并推迟 else；`parse_cases` 消费 `}` 时再解析 else，把 `If.else_` 接成 `Block([E, Goto(skip)])`（无 else 时纯 `Goto(skip)`）并在 `}` 处插 `Label(skip)`，使「条件为假只走 else、不进 case 体」与 GCC 一致。回归测试 `case_label_inside_if_then_block_with_else` |
| 括号化结构成员声明符 `T *(a[N])` | `struct matroxfb_driver* (drivers[MATROXFB_MAX_FB_DRIVERS]);` 这类把名字与数组维包在括号里的成员声明符，`parse_field_declarator` 以前把括号当下一成员的类型起始 ⇒ E0003。新增分支按 `Array(Ptr(T), N)` 构造（括号内维度叠在元素类型外，括号后的尾随维度再叠一层）。锚点：`drivers/video/fbdev/matrox/matroxfb_base.h:386` |
| `__attribute__((pure/const))` | 无副作用/纯函数提示（解析存储，codegen 暂未利用） |
| `__attribute__((returns_twice))` | 函数可多次返回（如 setjmp） |
| `__attribute__((no_instrument_function))` | 禁止 profiling/sanitizer 插桩 |
| `__attribute__((malloc))` | 返回指针不别名已有内存 |
| `__attribute__((alloc_size(N[,M])))` | 参数 N(,M) 指定分配大小 |
| `__attribute__((assume_aligned(N)))` | 返回指针对齐至少 N 字节 |
| `__attribute__((warn_unused_result))` | 返回值不应被忽略 |
| `__attribute__((sentinel))` | 可变参函数需 NULL 结尾 |
| `__attribute__((format_arg(N)))` | 第 N 个参数是格式字符串 |
| `__attribute__((transparent_union))` | struct 字段类型透明联合 |
| `__attribute__((externally_visible))` | 阻止 LTO 隐藏符号 |
| `__attribute__((mode(__DI__)))` | 类型模式映射（QI/HI/SI/DI/word/SF/DF/TF/pointer） |
| `__asm__("label")` GNU asm 标签 | 变量和函数声明后的 `__asm__("name")` 覆盖 ELF 符号名；解析存入 `VarDecl.asm_label` / `FuncDecl.asm_label`，codegen 使用 asm_label 作为 ELF 符号名而非 C 标识符名；用于内核符号重命名、ABI 兼容等场景。测试: `tests/fixtures/asm/asm_label_test.c` |
| `__attribute__((naked))` | 不生成 prologue/epilogue，函数体完全由内联汇编组成；x86_64/aarch64/riscv64/arm/mips/mips64 全后端支持；用于内核异常向量、系统调用入口等低级入口点 |
| 结构体字段级 `__attribute__((aligned(N)))` | 精确控制每个字段的对齐要求；解析存入 `Field.field_align`，布局时 `layout_struct_with_pack()` 使用 `field_align` 覆盖类型自然对齐；与 `#pragma pack` 交互：pack 限制最大对齐，字段 aligned 不能突破 pack 限制；结构体整体对齐取所有字段对齐的最大值。测试: `tests/fixtures/c/field_aligned_attr.c` |
| `noreturn` (`_Noreturn` / `__attribute__((noreturn))` / `__noreturn__` / `__declspec(noreturn)`) | 函数末尾插入 trap 指令 (x86_64 `ud2`)，防止执行流落入后续代码；接受 `noreturn` 宏 (`stdnoreturn.h` 展开为 `_Noreturn`)；x86_64 后端启用；测试：`tests/fixtures/c/noreturn_trap.c` |
| `__seg_fs` / `__seg_gs` / `__seg_cs` / `__seg_ds` / `__seg_es` / `__seg_ss` 地址空间限定符 | x86 段寄存器限定符。解析器在 decl-specifier / 类型与 `*` 之间 / `*` 与标识符之间 / cast / typedef / typeof / struct 字段 / 函数指针声明符 / sizeof / _Alignof 等所有合法位置接受这些关键字。`__seg_gs` / `__seg_fs` 存入 `VarDecl.addr_space` 和 `QualType.addr_space`，用于 Linux 内核 per-cpu 变量访问。`parse_ptr_suffix` 将 `__seg_gs`/`__seg_fs` 传播到指针类型的 `QualType.addr_space`，使代码生成阶段在解引用 `__seg_gs` 指针时自动发射 `%gs:`/`%fs:` 段前缀字节。内联汇编中 `%%gs:` / `%%fs:` 段前缀完整支持。测试：`tests/fixtures/c/percpu_access.c`, `tests/fixtures/c/percpu_full.c`, `tests/fixtures/asm/asm_seg_prefix_percpu.c` |
| Per-CPU 变量支持 | Linux 内核 per-cpu 区域完整访问: `DEFINE_PER_CPU` / `DECLARE_PER_CPU` / `DEFINE_PER_CPU_SHARED_ALIGNED` 宏展开为 `.data..percpu` section 变量；`__percpu` 类型限定符展开为 `__attribute__((section(".data..percpu"))) __seg_gs`；`__get_cpu_var(var)` 通过 `__seg_gs` 指针解引用生成 `%gs:` 段前缀访问当前 CPU 副本；`per_cpu(var, cpu)` 使用 `per_cpu_offset(cpu)` 计算目标 CPU 偏移并通过 `__seg_gs` 指针访问 (注: `per_cpu_offset()` 由内核 `arch/*/include/asm/percpu.h` 提供，编译器层面已够用，无需特殊实现)；`__this_cpu_read` / `__this_cpu_write` / `__this_cpu_add` / `__this_cpu_inc` / `__this_cpu_dec` 等访问宏使用内联汇编配合 `%%gs:` 段前缀；`__builtin_dcc_this_cpu_read` / `__builtin_dcc_this_cpu_write` / `__builtin_dcc_this_cpu_add` 编译器内建函数直接生成段前缀指令；`this_cpu_read` / `this_cpu_write` 宏支持。测试：`tests/fixtures/c/percpu_full.c`, `tests/fixtures/c/percpu_access.c`, `tests/fixtures/c/percpu_offset.c` |
| `__attribute__` 传播（声明符/函数指针/枚举/结构体/typedef） | `parse_func_ptr_inner` 内全部 6 个 `skip_attributes()` 调用点已替换为 `parse_attributes()`，函数指针声明符上的 `section`/`used`/`retain`/`alias`/`aligned` 等属性正确传递到 `FuncDecl`/`VarDecl`；枚举前后、`__attribute__((packed))` 旧路径（`skip_attributes_packed`）已删除并合并到统一的 `parse_attributes()`，`is_packed` 加入 `ParsedAttrs`；struct/union 前后体三个位点的自定义括号计数属性解析已重构为 `parse_attributes()`，型属性（`packed`/`aligned`/`may_alias`）提取后用 `decl_attrs` 传播其余属性；typedef 名后 `skip_attributes()` 改为 `parse_attributes()`，属性存入 `decl_attrs`；测试：`tests/fixtures/c/attr_propagation.c`
| const_eval 完整化 | `ConstValue` 枚举；浮点算术（含浮点取模 `%`）；字符串字面量 FNV-1a；`&ident` / `&arr[i]` / `&&label`；`#embed` 字节数；`sizeof`/`alignof`/`offsetof` 常量折叠；二元算术/位运算/比较折叠；三元条件求值；类型转换截断/符号扩展；一元运算 (Neg/Not/BitNot/Plus)；语句表达式 `({...})` 求值（含局部变量绑定跟踪）；`__real__`/`__imag__` 复数常量提取；`ComplexLit` 常量求值；内建函数折叠 (`__builtin_clz/ctz/popcount/ffs/bswap`)；`ptr->field` 箭头偏移计算；`__builtin_object_size` 扩展（Cast/AddrOf/CompoundLit/指针 Add）；未知 `__builtin_*` 报错 |
| 运行时检查 | `-fbounds-check` 定长数组下标边界检查 (codegen 级 x86_64, `__ubsan_handle_out_of_bounds`)；VLA 边界检查由 UBSAN AST 插桩全架构覆盖 (`__ubsan_handle_vla_bound_not_positive`)；`-ftrapv` 有符号算术溢出 trap (Add/Sub/Mul/Div + Neg 取负溢出，根据类型尺寸选择 32/64 位 `neg` 指令确保 OF 正确置位) |
| 严格类型检查 | `-Wint-truncation` / `-Wint-conversion`；仅 warning 不阻塞 |
| QualType 限定符系统 | Clang 式 `QualType { base: Type, quals: QualifierFlags }` 包装；`Type` 递归变体 (`Ptr`/`Array`/`Func`/`Complex`/`Imaginary`/`Vector`/`Atomic`/`Enum`) 使用 `Box<QualType>` 实现多级指针限定符传播；`QualifierFlags` 位标志 (`CONST`/`VOLATILE`/`RESTRICT`/`ATOMIC`/`NODEREF`)；IR 层 `TypedExpr.quals` 传播到后端；volatile 表达式受 `is_side_effect_free`/`gvn_key_string` 保护不被优化消除；BTF/DWARF 输出 `BTF_KIND_CONST`/`VOLATILE`/`RESTRICT` 节点。测试：`tests/fixtures/c/qual_type.c` |
| GNU 扩展 | 嵌套函数 (直接调用通过 `__builtin_call_with_static_chain` + upvar 静态链访问; 取地址时生成栈上 trampoline 设置 r10=父帧指针后跳转) / computed goto 跨函数 / `Expr::Unary` 浮点取负 / `AddrOf` REX.R 编码 / `_Complex` 字面量 / `__real__`/`__imag__` / switch/case range (`case low ... high`) 有符号/无符号比较正确性 (根据 switch 表达式类型选择 jl/jg 或 jb/ja) + gen_expr 求值 case 边界后从栈重新加载 switch 值防止 rcx 被覆写 |
| case range 的 `...` 紧贴操作数 | `case 5...7:` / 宏展开成 `1...B` 时，数字扫描不能把紧跟的 `.` 当前小数点吞掉（否则词法出 `FloatLit 5.`，报 `expected identifier`）。`src/tokens.rs` 的十六进制与十进制两条扫描路径都加了 `!(peek(1)=='.' && peek(2)=='.')` 判定，把 `...` 留给 `Ellipsis`。锚点：`sound/soc/codecs/max98520.c`/`max98388.c`/`max98396.c`；回归测试 `gnu_case_range_adjacent_ellipsis_compiles_and_runs` |
| 二维数组行退化为地址常量 | `const u8 *p = regs2[3];`（`regs2` 是 `const u8[N][M]`）等价 `&regs2[3][0]`（C11 6.3.2.1p3），是链接期可重定位常量。`const_eval::eval_full` 新增 `Expr::Index { ty: Type::Array(..) }` 臂，复用 `AddrOf` 求值（与已有 `Member{ty:Array}` 臂同一口径）；产出 `R_X86_64_64 sym+row_bytes*idx`。锚点：`drivers/clk/qcom/dispcc-sm8550.c` 的 `.regs = clk_alpha_pll_regs[CLK_ALPHA_PLL_TYPE_LUCID_OLE]` |
| `!字符串` / `!&符号` 常量折叠 | 取地址/字符串字面量恒非空，`!` 恒为 0（GCC 同样折叠）。两处 `UnOp::Not` 求值都接受 `ConstValue::Str`/`ConstValue::Addr` 并返回 `Int(0)`；内核 `LGM_GATE` 宏的 `.num_parents = !_pname ? 0 : 1` 靠它（`drivers/clk/x86/clk-lgm.c` E1006） |
| 嵌套块重声明 (C99 6.2.1) | 函数体内遮蔽允许 (不同类型不报 E0007)；文件作用域类型不匹配仍报 E0007 |
| K&R 函数 | 解析自动检测 + `is_old_style` |
| `(*name)[N]` 指针到数组声明符 | `pmd_t (*early_pgts)[512]` 形式；局部变量 + 全局变量 |
| `__auto_type` / C23 `auto` 类型推导 | 由初始化表达式推导类型；支持多声明符 |
| 预置 C11 `atomic_*` 宏 | hosted 模式预置 `atomic_int`/`atomic_bool`/`memory_order_*`/`atomic_thread_fence`/`kill_dependency`/`ATOMIC_*_LOCK_FREE` 等；freestanding 模式 `__STDC_HOSTED__=0` + `__STDC_NO_ATOMICS__=1` 且不预置 |
| C89 多字符字符常量 | `'ab'` / `'abc'` 形式 GCC 兼容大端拼接：`'ab' = ('a' << 8) | 'b'`；`Expr::Char.v` 扩展为 `i128` 支持多字符值；`parse_chr()` 完整转义序列 (`\xNN`/`\uNNNN`/`\UNNNNNNNN`/`\NNN` 八进制/`\a`/`\b`/`\f`/`\v`)。测试：`tests/fixtures/c/multichar_const.c` |
| C99 十六进制浮点常量 | `0x1.5p3` 形式：词法分析支持十六进制整数/小数部分 + `p/P` 二进制指数；`parse_hex_float()` 计算 `mantissa * 2^exponent`；支持 `f`/`l` 后缀。测试：`tests/fixtures/c/hex_float.c` |
| C99 Unicode 字符名 | 标识符中支持 `\uXXXX` (4 位) 和 `\UXXXXXXXX` (8 位) 通用字符名；词法分析器在标识符起始和延续位置接受 UCN；无效 UCN 回退到普通标识符终止。测试：`tests/fixtures/c/c99_unicode_ident.c` |
| C89 const 正确性 | 解析器跟踪变量限定符 (`var_quals` HashMap)；赋值和复合赋值目标为 `const` 限定变量时报 E0030 错误 ("assignment to read-only variable")。文件作用域变量的限定符另存 `global_var_quals`（`var_quals` 换函数会整体清空，因为函数体顶层局部也登记在 depth==1，无法按深度区分），`_Generic` 等跨作用域查询先查当前作用域再回退这张表。测试：`tests/fixtures/c/const_correct.c`, `tests/fixtures/errors/e0030_const_assign.c` |
| `_Generic` 控制表达式里的 const 数组退化 | 数组名做 `_Generic` 控制表达式时按 C11 6.3.2.1p3 退化为**带元素限定符**的首元素指针：`static const u8 tbl[]` 控制时匹配 `const u8 *`。限定符从 `var_qual_of()` 取，取不到再回退 `global_var_quals`。锚点：`drivers/net/ethernet/intel/ice/ice_common.c` 的 `pack_fields`；回归测试 `generic_const_array_control_decays` |
| typedef 名后的 storage class | `bool static f(...)` / `u32 extern f(...)`：typedef 名之后出现 `static`/`extern` 等 storage class 是合法的旧式写法（类型说明符可任意顺序，`typedef` + 类型名已经构成完整类型）。回归测试 `storage_class_after_typedef_return_type` |
| C89 volatile 语义 | `QualifierFlags::VOLATILE` 在 AST→IR→SSA 全流程保留；SSA 变换使用 `local_quals` HashMap 跟踪变量限定符；`collect_local_decls_stmt` 覆盖 switch/label 内声明确保限定符回退路径完整；volatile 变量加载/存储生成独立 SSA 值不被 CSE/GVN 消除；`is_side_effect_free` 对 volatile 返回 false。测试：`tests/fixtures/c/volatile_semantics.c`, `tests/fixtures/c/ssa_qualifier_fallback.c` |
| C89 void* 隐式转换 | `void*` 与任意对象指针类型隐式转换 (C89 3.3.16, C99 6.3.2.3)；`check_assign` 对 `void*` ↔ `T*` 返回兼容。测试：`tests/fixtures/c/void_ptr_implicit.c` |
| GNU 范围初始化器 | `[first ... last] = val` 形式数组初始化；解析器 `parse_init_designator` 支持 `...` 范围语法。测试：`tests/fixtures/c/gnu_range_init.c` |
| C99 标准库内建宏 | `<inttypes.h>`: `__PRId8/16/32/64`/`__PRIu*`/`__PRIx*`/`__SCNd*` 格式宏 (LP64/ILP32 感知)；`<float.h>`: `__FLT_RADIX__`/`__FLT_*`/`__DBL_*`/`__LDBL_*`/`__DECIMAL_DIG__`；`<limits.h>`: `__MB_LEN_MAX__`/`__LLONG_MIN__`/`__ULLONG_MAX__`；`<errno.h>`: `EDOM`/`ERANGE`/`EILSEQ`；`<signal.h>`: `__SIGHUP`..`__SIGTERM`/`__SIG_DFL/IGN/ERR`；`<tgmath.h>`: `__tg_<fn>` 类型通用数学宏 (基于 `_Generic` 分发)。测试：`tests/fixtures/c/c99_std_macros.c` |

## 链接器

| 特性 | 说明 |
|------|------|
| 跨 TU LTO | `-flto` 生成 `.llvm.lto`；`-r` 多 `.o` 经内置路径合并 |
| `-static` 静态链接 | host `ld` 直驱路径不再写 `-dynamic-linker`/PT_INTERP，`-lc` 落向 `libc.a`，并按 gcc 顺序串 `--start-group -lc -lgcc -lgcc_eh --end-group`（`libc.a` 的 `.cold` 分区成片引用 `_Unwind_Resume` / `__gcc_personality_v0`，缺 `libgcc_eh` 会报一屏未定义；实测 `dcc -static` 产出 `statically linked` 且可执行）；host cc 退路原样透传 `-static`；内置链接器的 `Executable` 本来就是静态 ET_EXEC |
| `.llvm.lto` 摘要版本 | `.llvm.lto` 使用 `DCC_LTO\0` + version 1，解析器拒绝非当前版本 |
| LTO dead symbol 剔除 | `-ffunction-sections` + `ld --gc-sections` + objcopy strip |
| LTO 跨函数内联 | cost model：≤8 语句 / 16 表达式 / 无递归；`InlineCtx` 跟踪内联决策；内部函数 (.L/__dcc_local_) 优先；`InlineStats` 统计内联指标 |
| LTO 跨 TU 常量传播 | `ConstPropagationCtx` 跨 TU 收集 const 全局；常量折叠支持整数/浮点二元运算和一元运算；地址被取走的常量不传播；`ConstPropagationStats` 统计传播指标 |
| LTO 跨 TU 全局优化 | DCE + DAE |
| LTO 跨 TU IR 合并 | `MergedModule` 合并多个 `BitcodeModule` 为单一模块；符号去重规则：公开符号优先于内部符号，有初始化器的全局优先；`MergedModuleStats` 统计合并结果 |
| LTO 跨 TU 死存储消除 | `DeadStoreCtx` 分析全局存储/读取；识别写入但从未读取的变量；`DeadStoreStats` 统计消除结果；`run_cross_tu_dse()` 入口 |
| LTO 跨 TU 别名分析 | `AliasCtx` 跟踪指针别名关系；`AliasResult` 三态查询 (NoAlias/MayAlias/MustAlias)；`AliasStats` 统计别名集合；`run_cross_tu_alias_analysis()` 入口 |
| LTO 4 pass 增强 | `LtoConfig` 配置化 + Pass 7 no_semantic_interposition |
| LTO IPA-SRA / PGO 集成 | `src/ipa_sra.rs` + `src/profile/pgo_integration.rs` |
| LTO bitcode verbose 追踪 | `-v -flto` 输出 `.llvm.lto` 摘要大小/函数数；`-r -v -flto` 追加 `.dcc.lto` 位码大小/函数数/全局数。位码只在 `-r` 合并时发射（`-c -flto` 只带摘要，避免每个 `.o` 背上 2–3 倍体积）|
| `gc_sections_root` 自动选根 | 无显式根时自动选所有 STB_GLOBAL/STB_WEAK 符号 |
| object reader 输入边界 | 接受 ELF64 little-endian (x86_64/AArch64/RISC-V) 和 ELF32 (MIPS big-endian/ARM little-endian) ET_REL；支持 SHT_REL 和 SHT_RELA 重定位；ELF32 符号表 16 字节/条目，ELF64 24 字节/条目；同时接受 COFF/PE AMD64 目标文件 (machine 0x8664)，自动检测格式 |
| Windows COFF codegen | `--target x86_64-pc-windows-msvc` 生成 COFF/PE AMD64 可重定位目标文件；`src/codegen/coff.rs` 实现 COFF 文件头、节头、符号表、重定位表和字符串表；节名映射 (.text/.rdata/.data/.bss/.rdata$T/.bss$T)；COFF 重定位类型 (ADDR64/ADDR32/ADDR32NB/REL32)；符号存储类映射；object reader 可解析 COFF 输入 |
| Windows PE executable link | `--target x86_64-pc-windows-msvc` 可链接生成 PE32+ (64-bit) 可执行文件；`src/link/pe.rs` 实现 DOS 头、PE 签名、COFF 文件头、PE32+ 可选头和节表；节映射 (.text/.rdata/.data/.bss)；默认 ImageBase 0x140000000；SectionAlignment 4KB；FileAlignment 512B；Subsystem Console；`OutputFormat::Pe` 在 `LinkConfig` 中按目标 OS 自动选择 |
| relocation 支持边界 | 按当前架构白名单分发 relocation；未枚举或错架构命名空间的 relocation 返回 `UnsupportedType` |
| `.gnu.hash` TIE 压缩 | ELF 64-bit GNU hash（bloom filter + buckets + chain） |
| `.eh_frame_hdr` 搜索表 | 二分搜索表（按 initial_location 排序） |
| IFUNC 解析 | `STT_GNU_IFUNC` → `R_X86_64_IRELATIVE` 重定位 |
| IFUNC `target_clones` 多版本 | 链接期生成 `.text.ifunc` 节，包含 x86_64 CPUID 检测机器码；resolver 按优先级 (AVX512 > AVX2 > AVX > SSE4.2 > default) 运行时选择最优变体；支持 XCR0/OSXSAVE 检测确保 OS 已启用扩展寄存器 |
| `--exclude-libs` 隐藏静态库符号 | 被排除归档库中全局符号打 `STV_HIDDEN` |
| `--build-id=sha1/uuid/md5/none` | 内置 SHA-1 / MD5 / UUID v4 写 `.note.gnu.build-id` |
| `--no-undefined-version` | 缺版本 `.symver` 引用 → 错误 |
| `.symver` 完整版本表 | `.gnu.version` 16-bit 索引表 + `.gnu.version_d` VERDEF |
| `-z relro` / `-z now` / `-z lazy` / `-z execstack` / `-z noexecstack` | 段处理完整；未知或参数非法的 `-z` 选项严格报错 |
| `-z ibt` / `-z shstk` | CET/IBT/SHSTK 开关进入 `.gnu.property` 与安全 PLT 配置 |
| `-z max-page-size` / `-z common-page-size` | 解析 K/M/G 后缀 |
| `-z pack-relative-relocs` | 生成 `.gnu.pack.relocs` 段（SHT_GNU_RELR） |
| `-rpath` / `-rpath-link` / `-runpath` | `.dynamic` 写 `DT_RPATH` / `DT_RUNPATH` |
| `-fuse-ld=<name>` | `LinkerBackend` 枚举 + `resolve_linker_backend` |
| `-fno-semantic-interposition` | LTO 阶段控制函数符号插入语义 |
| `--gdb-index` | 最小 `.gdb_index` 节 |
| `--compress-debug-sections=zlib\|zstd` | miniz_oxide / zstd 压缩 .debug_* 节 |
| `SHF_GNU_RETAIN` 节标志 | 元数据节自动打 `0x200000` |
| `__dso_handle` / `.fini_array` 调度 | `FiniArrayBuilder` 收集 destructor 符号按 priority 排序；`.init_array` / `.fini_array` / `.preinit_array` 输出使用正确 ELF 节类型 (SHT_INIT_ARRAY=14 / SHT_FINI_ARRAY=15 / SHT_PREINIT_ARRAY=16) 而非 SHT_PROGBITS |
| `-r` 自研路径 | `OutputKind::Relocatable` + `write_elf_relocatable`；完全替代 host `ld -r` + `objcopy`，包括 LTO 模式；`inject_lto_section_from_bundle()` 从输入提取 `.dcc.lto` 节、运行跨 TU 优化、将合并位码直接嵌入输出节，无需外部工具。`-r` 直接接受 `.c` 输入（先编成临时对象再合并），位码因此无需落在 `-c` 产物里 |
| `-r` + `-T` 链接器脚本组合 | `link_relocatable_with_script()` 支持 `-r -T script.lds` 组合，内核模块构建流程需要此组合；内置 relocatable 路径传递 linker_script 到 LinkConfig，由布局引擎的 `build_with_linker脚本()` 处理 |
| `--whole-archive` / `--no-whole-archive` | 强制从静态库提取所有成员（而非仅解析未定义符号的成员）；支持独立参数和 `-Wl,` 前缀形式；`ar_archive.rs` 解析 Unix ar 格式归档，提取所有 .o 成员到临时文件后加入 InputBundle；内核静态链接场景需要此功能 |
| DSO 缓存与 -lxxx 解析 | `DsoCache` 按 (path, mtime, size) 三元组去重缓存 .so 解析结果；`resolve_library()` 支持 -L 搜索路径、sysroot 前缀和标准系统路径；`parse_dso_file()` 提取动态符号表；`resolve_and_load()` 结合搜索+缓存+解析；链接时自动将 DSO 动态符号加入允许未定义列表。**「允许未定义」有前提**：只有产物真会交给动态加载器（带 `PT_INTERP`）或是 `-r` 可重定位输出时才放行；内置链接器的静态 ET_EXEC 里被真重定位引用的 libc/libgcc 入口一律 `error[E0302]` 并归因到「这是内置链接器、没有 PT_INTERP，去掉 `-fbuiltin-linker` 可得动态产物」。旧写法把 `printf`/`memcpy`/`sqrt` 这一族解成地址 0，链「成功」等于交付一个进不了 `main` 的产物（实测 rc=139）。判据：`target_clones_libc_links_via_host_cc_and_builtin_failure_is_attributed`。|
| 共享库 PLT (lazy/CET/BIND_NOW) | `plt_got.rs` .plt (lazy) / .plt.sec (CET/IBT) / .plt.got (BIND_NOW) 生成；`-z ibt` 启用 endbr64 安全 PLT + `.gnu.property` CET 标记；`-z now` 启用 GOT-resolved PLT 无 lazy stub |
| 自定义 dynamic linker 路径 | `PT_INTERP` 程序头 + `.interp` 节；生成的 PIE/动态 ELF 依赖 host `ld.so`，dcc 自身可用 musl 静态链接 |
| vDSO 集成 | `--vdso=<path>` 或自动检测系统 vDSO ELF（搜索 /sys/devices/system/cpu/vdso、/proc/self/maps、sysroot 路径），解析并嵌入 `.text.vdso` + `.note.GNU-vdso` 元信息节 + FUNC 符号表；`detect_system_vdso()` 支持多架构 (x86_64/aarch64)；无 vDSO 环境静默跳过不影响链接 |
| PIE/Shared 输出 | 多架构 `_start` 入口桩 (x86_64/aarch64/riscv64/arm/mips/mips64) |
| AArch64/RISC-V/MIPS/ARM ELF 输出 | `elf_exec.rs` 多架构包装函数 |
| x86-64 重定位（36 种） | `NONE` / `64` / `COPY` / `PC32` / `PLT32` / `GLOB_DAT` / `JUMP_SLOT` / `RELATIVE` / `GOTPCREL` / `32` / `32S` / `16` / `PC16` / `8` / `PC8` / `PC64` / `TPOFF64` / `TPOFF32` / `GOTTPOFF` / `TLSGD` / `TLSLD` / `DTPOFF32` / `DTPOFF64` / `DTPMOD64` / `GOT64` / `GOTOFF64` / `GOTPC32` / `GOTPC64` / `GOTPCREL64` / `GOTPLT64` / `PLTOFF64` / `SIZE32` / `SIZE64` / `GOTPC32_TLSDESC` / `IRELATIVE`；覆盖内核全部关键重定位（函数调用 PC32/PLT32、数据访问 64/32/32S、GOT GOTPCREL、TLS LE TPOFF32/64、TLS IE GOTTPOFF、TLS GD/LD TLSGD/TLSLD/DTPOFF/DTPMOD、per-cpu 变量、COPY 数据复制）；19 个单元测试验证各类型计算公式正确性 |
| AArch64 重定位（46 种） | `ABS64` / `ABS32` / `ABS16` / `PREL64` / `PREL32` / `PREL16` / `CALL26` / `JUMP26` / `ADR_PREL_LO21` / `ADR_PREL_PG_HI21` / `ADR_PREL_PG_HI21_NC` / `ADD_ABS_LO12_NC` / `LDST{8,16,32,64,128}_ABS_LO12_NC` / `MOVW_UABS_G0..G3` / `MOVW_SABS_G0..G2` / `TLSDESC_*` (8 种) / `TLSIE_*` (2 种) / `TLSLE_MOVW_TPREL_G2/G1/G1_NC/G0/G0_NC` / `TLSLE_ADD_TPREL_HI12/LO12/LO12_NC` |
| RISC-V 重定位（29 种） | `64` / `32` / `32_PCREL` / `JAL` / `BRANCH` / `CALL` / `CALL_PLT` / `PCREL_HI20` / `PCREL_LO12_{I,S}` / `HI20` / `LO12_{I,S}` / `TPREL64` / `TPOFF64` / `TPREL_HI20` / `TPREL_LO12_{I,S}` / `ALIGN` / `RELAX` / `RVC_BRANCH` / `RVC_JUMP` / `SET{6,8,16,32}` / `SUB{6,8,16,32}` |
| MIPS 重定位（24 种） | `NONE` / `16` / `26` / `HI16` / `LO16` / `32` / `64` / `REL32` / `GPREL16` / `GPREL32` / `GOT16` / `GOT_HI16` / `GOT_LO16` / `CALL16` / `CALL_HI16` / `CALL_LO16` / `PC16` / `HIGHER` / `HIGHEST` / `TLS_GD` / `TLS_LDM` / `TLS_DTPREL_HI16` / `TLS_DTPREL_LO16` / `TLS_GOTTPREL` |
| ARM 重定位（18 种） | `NONE` / `ABS32` / `ABS16` / `ABS8` / `PREL32` / `PC24` / `CALL` / `JUMP24` / `THM_CALL` / `THM_JUMP24` / `THM_JUMP19` / `MOVW_ABS_NC` / `MOVT_ABS` / `MOVW_PREL_NC` / `MOVT_PREL` / `THM_MOVW_ABS_NC` / `THM_MOVT_ABS` / `THM_MOVW_PREL_NC` / `THM_MOVT_PREL` |
| TLS 重定位 | x86-64: `TPOFF64` / `TPOFF32` / `GOTTPOFF` / `TLSGD` / `TLSLD` / `DTPOFF32` / `DTPOFF64` / `DTPMOD64` / `GOTPC32_TLSDESC`; AArch64: TLSDESC/TLSIE/TLSLE 全序列; RISC-V: `TPREL64` / `TPOFF64` / `TPREL_HI20` / `TPREL_LO12_I` / `TPREL_LO12_S` |
| TLS codegen | `_Thread_local` → `.tdata` / `.tbss`、`STT_TLS`；AArch64 TLSDESC 经典序列 (3 重定位) + 优化序列 (5 重定位: OFF_G1/OFF_G0_NC/LDR/ADD/CALL) + IE/LE 序列；RISC-V TLS Local Exec 序列 (tp 寄存器 + TPREL_HI20/LO12_I 重定位)；linker 全类型解析 |
| `__attribute__((tls_model("model")))` | 解析存入 `VarDecl.tls_model`，codegen 预扫描收集到 `tls_var_models` 映射；支持 `local-exec` / `initial-exec` / `local-dynamic` / `global-dynamic` 四种模型；ET_REL 模式 TLS 重定位根据模型选择类型 (LE/IE → `R_X86_64_TPOFF32`；GD/LD 降级为 LE)；内核 per-cpu 变量使用 `local-exec`。测试: `tests/fixtures/c/tls_model_codegen.c` |
| ET_EXEC symtab | `build_elf_exec_x86_64` 输出 `.symtab` / `.strtab` |
| 链接脚本 OVERLAY 支持 | `OVERLAY [addr] : [NOCROSSREFS] [AT(lma)] { ... }` 完整解析与执行；所有子节共享相同 VMA 但可有不同的 LMA；支持 NOCROSSREFS 防止交叉引用、AT() 指定加载地址、子节内符号赋值和输入节匹配；测试: `tests/fixtures/c/overlay_test.lds` |
| wchar_t libc 转发 | wcs*/wmem* 11 个入口在 link implicit undef 白名单 |
| signal libc 转发 | `sigaction` / `sigaltstack` / `signal` 白名单 |
| 复杂数学 libm 转发 | `cproj` / `cabs` / `carg` 白名单 |
| 符号解析: 强/弱/未定义 | `resolve.rs` 实现完整符号解析规则：强 vs 强 → 错误；强 vs 弱 → 强胜；弱 vs 弱 → size 最大者胜；弱未定义 → 解析为 0 (NULL)；强未定义 → 报错 (允许列表除外)；`nm` 可见未定义符号 (U) 和弱符号 (W)；17 个单元测试覆盖全部解析路径（含 COMMON/weak/tentative 边界场景） |
| COMMON 符号合并 | `SHN_COMMON` 符号作为强定义 (tentative definition) 处理；多个 COMMON 或 COMMON + tentative 自动合并取最大 size；与 GNU ld `-fno-common` 行为一致；`-fno-common` 标志下 codegen 直接放入 `.bss` 跳过 COMMON |
| Tentative definition 合并 | 跨 TU 的未初始化全局变量 (`int x;`) 多个强定义自动合并 (取最大 size)，与 GCC common symbol 行为一致；仅适用于 `STT_OBJECT`/`STT_NOTYPE`，函数重复定义仍报错 |
| 未定义符号输出 .symtab | 允许列表中的未定义符号和弱未定义符号均写入输出 `.symtab`，`nm` 显示为 `U` (undefined)；ELF `st_shndx = SHN_UNDEF (0)` |
| 链接器脚本 MEMORY 块 | `MEMORY { name [(attr)] : ORIGIN = expr, LENGTH = expr }` 定义内存区域及属性；支持内核 vmlinux.lds 物理内存区域映射 |
| 链接器脚本 ORIGIN()/ORG()/LENGTH() | `ORIGIN(region)` / `ORG(region)` 获取内存区域起始地址；`LENGTH(region)` 获取内存区域长度；用于节起始地址计算和断言检查 |
| 链接器脚本 NEXT()/LOG2CEIL() | `NEXT(expr)` 对齐到下一个 8 字节边界；`LOG2CEIL(x)` 向上取整 log2；两者均在脚本执行阶段正确求值，已通过 `exec_next_alignment` / `exec_log2ceil_range` 验证 |
| 链接器脚本 EXCLUDE_FILE | `*(EXCLUDE_FILE(file_pattern) section_patterns)` 排除特定文件的输入节；内核按文件过滤节广泛使用 |
| 链接器脚本 SORT 完整支持 | `SORT(pattern)` / `SORT_BY_NAME(pattern)` 按节名升序排序；`SORT_BY_ALIGNMENT(pattern)` 按对齐值降序排序；支持组合嵌套如 `SORT_BY_NAME(SORT_BY_ALIGNMENT(...))` 实现多级排序（先按对齐值，再按节名）；支持多层嵌套 `SORT(SORT_BY_NAME(SORT_BY_ALIGNMENT(...)))`；与 `KEEP` 正确交互：`KEEP(*(SORT(...)))` 和 `*(KEEP(SORT(...)))` 均正确设置 keep 标志；每个模式独立排序后按模式顺序追加，未包裹 SORT 的模式保持文件出现顺序；initcall 节通过脚本定义顺序保证正确初始化顺序 |
| 链接器脚本浮点表达式 | 表达式求值器支持浮点字面量 (`3.14`/`1e3`/`2.5E-2`) 和浮点算术运算；整数与浮点混合运算时自动提升为浮点；最终结果截断为 `u64`；位运算在混合类型时回退为整数操作 |
| 链接器脚本 COMMON 符号 | `*(COMMON)` 特殊处理 COMMON 符号（`SHN_COMMON` tentative definitions）；识别 `st_shndx == 0xfff2` 的 COMMON 符号，跨 TU 合并取最大 size，在输出节中分配 NOBITS 空间并更新符号地址 |
| 链接器脚本 :NONE PHDR 映射 | `:NONE` 表示输出节不属于任何程序头（LOAD 段）；解析器将 `NONE` 作为特殊 PHDR 名收集，执行器设置 `is_none_phdr` 标记，布局时该节被排除在所有 LOAD 段之外；用于将调试节等排除在加载段外 |
| 链接器脚本 PHDRS 执行 | `PHDRS { name PT_type FLAGS(N); }` 解析后在执行阶段生成 `ScriptSegment`，包含段类型/标志/包含节列表/VMA/filesz/memsz；layout 层优先使用脚本定义的段而非默认 2-segment 模型；已通过 `exec_phdr_segment_generation` 验证 PT_LOAD/PT_NOTE 等类型和 FLAGS 正确传播 |
| 链接器脚本 INPUT()/GROUP() | `INPUT(file1, file2, ...)` / `GROUP(lib1, lib2, ...)` 指定输入文件和库 |
| 链接器脚本 NOCROSSREFS | `NOCROSSREFS(section1, section2, ...)` 禁止跨节引用检查；解析和执行时构建符号→输出节映射，用于内核节隔离 |
| 链接器脚本 INSERT 命令 | `INSERT AFTER section` / `INSERT BEFORE section` 解析和执行均支持；`execute_script()` 在所有输出节放置后按 INSERT 命令重排节顺序 |
| 链接器脚本 VERSION 块 | `VERSION { version_id [(@parent)] { global: sym; local: sym; }; }` 完整解析符号版本控制块；支持多版本节点、父版本继承、global/local 符号列表、通配符 `*`；解析结果导入 VersionTable 与 `.symver` 指令统一生成 `.gnu.version` / `.gnu.version_d` 节 |
| 链接器脚本 REGION_ALIAS | `REGION_ALIAS(alias, region)` 内存区域别名；架构特定脚本中使用 |
| COMDAT 组 (SHF_GROUP/SHT_GROUP) | 完整解析 ELF COMDAT 组：识别 `SHT_GROUP` 节，读取 flag word (`GRP_COMDAT`) 和成员节索引列表，通过关联符号表解析组签名；链接时按签名去重，相同签名的多个 COMDAT 组只保留第一份，丢弃其余组的成员节；保留的 COMDAT 组在输出 ELF 中正确发射 `SHT_GROUP` 节头（含 flag word + 成员节索引），成员节设置 `SHF_GROUP` 标志；x86_64/AArch64/RISC-V 后端在代码生成时为 `__attribute__((weak))` 函数创建 COMDAT 组并发射 `STB_WEAK` 符号绑定；汇编输出中 weak 函数使用 `.weak` 指令；支持 C++ 模板实例化、内联函数、`-flto` 等场景产生的重复定义 |

## IR 优化

| 特性 | 说明 |
|------|------|
| `-O0` always_inline | `tests/fixtures/c/always_inline.c` |
| `-O1` 常量折叠 + 内联 | — |
| `-O2` GVN/CSE/LICM/分支折叠 | `ast_gvn.rs` + `loop_opt.rs` |
| `-O3` 循环展开 + 向量元素循环向量化 | 小 trip≤4；VNNI dot-product 模式检测 (int16 `sum += a[i]*b[i]`), AVX2=16 lanes / AVX-512=32 lanes |
| `-march=<name>` / `-mtune=<name>` / `-mcpu=<name>` | 微架构精确调优: x86-64-v2/v3/v4、native、sandybridge/haswell/skylake/icelake-server/sapphirerapids/granite-rapids；ARM cortex-a53/a72/a76/neoverse-n1/v1；`-march=native` 使用 CPUID 检测结果；`-mcpu=` ARM 等价 -march + -mtune |
| `-Ofast` / `-ffast-math` / `-ffp-contract=` | `-Ofast` 等价 `-O3 -ffast-math`；`-ffast-math` 允许浮点重结合/倒数/非IEEE快速路径, 隐含 `-fno-strict-aliasing -fno-strict-overflow`；`-ffp-contract=fast\|on\|off\|default` 控制 FP 收缩 (FMA) 策略 |
| 向量化指示 | `#pragma simd` / `#pragma vector always` / `#pragma unroll[N]` 向量化指示由预处理收集到 `openmp_pragmas`; Fortran 风格 `!DIR$ IVDEP` / `!DIR$ VECTOR ALWAYS` / `!DIR$ UNROLL(N)` 等价支持; driver 据此设置循环 `vectorize_hint` (Always/Never/Ivdep/Unroll) |
| SSA pass 全家族 (16 pass) | P1 跨函数 DCE (call graph reachability, 删除不可达 static) / P2 强度削减 (Mul→Shl, 无符号 Div→Shr) / P3 归纳变量优化 (回边检测) / P4 别名分析 (Steensgaard union-find, 支持 strict-aliasing 类型区分) / P5 指令调度 (BB 内 list scheduling) / P6 PGO (profdata hot/cold) / P7 自动并行 (`#pragma omp simd` 标注插入) / P8 循环分块 (tile_size=4, 外层+内层+尾部循环) / P9 循环交换 (block_order swap) / P10 TCO (尾递归→Jump) / P11 函数属性传播 (cold/hot/noreturn) / P12 寄存器分配 (SSA 物理寄存器家 + spill 物化, 见上一行) / P13 别名集合 (identity/disjoint/overlap) / P14 投机执行 (纯计算外提) / P15 SCCP (lattice + worklist) / P16 软件流水 (prologue/kernel/epilogue 标注) |
| const/volatile/restrict 限定符优化利用 | `qualifier_aware_optimization()` pass 在 `-O2` 及以上启用：**const** 收集全局 `const` 变量为只读集合，检测对 const 全局变量的存储操作；**volatile** 访问 volatile 全局变量的函数跳过 SSA 优化以保护 load/store 顺序不被重排；**restrict** 函数参数 restrict 限定符信息可供未来别名分析改进使用（当前 P4 别名分析为类型不敏感，保守处理） |

## 调试信息

| 特性 | 说明 |
|------|------|
| DWARF v4 | x86_64 / AArch64 / RISC-V / MIPS / MIPS64 / ARM 全部架构 |
| `.BTF` | x86_64 / AArch64 / RISC-V（完整类型转储：int/float/struct/union/enum/ptr/typedef/array/func/var/datasec 等）；`.BTF.ext` 节包含 func_info + line_info（BPF verifier 需要） |
| `.eh_frame` | CIE + FDE；setjmp CFI 寄存器保存表；内联汇编中的 `.cfi_*` 指令完整支持（`.cfi_startproc`/`.cfi_endproc`/`.cfi_def_cfa_offset`/`.cfi_def_cfa`/`.cfi_offset`/`.cfi_restore`/`.cfi_remember_state`/`.cfi_restore_state`/`.cfi_adjust_cfa_offset`/`.cfi_def_cfa_register`/`.cfi_return_column`/`.cfi_signal_frame`/`.cfi_window_save`/`.cfi_negate_ra_state`），`-S` 文本模式保留为汇编输出，`-c` 二进制模式静默接受 |
| `.orc_unwind_ip` / `.orc_unwind` | 由 objtool 统一生成，dcc 不输出（避免 "file already has .orc_unwind section" 冲突） |
| DWARF line table | `-g1` 下自动去重; `DW_LNE_set_discriminator` 支持同 PC 多行条目 (asm 逐指令调试) |
| DWARF type info | 位域成员 `DW_AT_bit_size` + `DW_AT_bit_offset`；完整基类型/指针/数组/聚合体/枚举/函数类型 DIE |
| `-gsplit-dwarf` / `-gpubnames` | `.dwo` 文件生成 |
| DWARF subprogram 源位置 | `DW_AT_decl_file` + `DW_AT_decl_line` 发射到每个 `DW_TAG_subprogram` DIE，GDB  backtrace 显示正确源位置 |
| DWARF 参数位置信息 | `DW_AT_location` (`DW_OP_fbreg`) 发射到 `DW_TAG_formal_parameter` DIE，GDB 可检查函数参数值 |
| DWARF 词法块 + 局部变量 | `DW_TAG_lexical_block` 支持嵌套作用域；`DW_TAG_variable` 发射局部变量名、类型、栈位置 |
| `-gmlt` （行号表模式） | `-gmlt` / `-g1` 只发行号表 + 子程序骨架：类型 DIE、局部变量 DIE、BTF 全不发（与 clang 口径一致）。`fill_dwarf_local_vars` 同样按 `debug_line_tables_only` 门跳过，不再为空表付 `ast_type_to_dwarf` 的值语义递归代价（实测 `kernel/trace/trace_sched_wakeup.c` 曾经 2183 MB → OOM，codegen 286 s → 13 s） |
| IR→DWARF 富信息传递 | `build_dwarf_cu()` 从 IR module + AST source 提取函数声明行号、返回类型、参数名/类型，所有 6 个架构后端统一使用 |
| GDB 函数级调试 | `.rela.debug_info` / `.rela.debug_line` / `.rela.debug_aranges` 重定位确保链接后地址正确；`DW_LNE_set_address` 设置函数绝对地址；GDB 可在函数上设置断点、运行、单步执行 |

## 诊断

| 特性 | 说明 |
|------|------|
| 诊断 snapshot 格式锁定 | E0001-E0018 / E0100-E0102 / E0200-E0210 / E0300 / E1001-E1010 / W0001 / W0004-W0005 / W0007-W0008 / W0200-W0201 |
| `-fdiagnostics-color` | `always` / `never` / `auto` |
| `-fdiagnostics-format` | `github` / `clang` / `msvc` / `vi` / `sarif` |
| `-fdiagnostics-show-template-tree` | 模板树显示 |
| format 属性 | `format_check.rs`：`-Wformat` / `W0003` arity 检查 |
| asm goto 标签验证 | `W0004`：asm 模板中引用的标签不在 goto label 列表中 |
| asm 语义校验 | `E0014`: 输出约束缺少 `=`/`+` 前缀; `W0005`: 约束与表达式类型不匹配 (如 `r` 约束绑浮点); `W0007`: 命名/位置操作数混用; `W0008`: 模板占位符索引越界、命名操作数不存在、matching constraint 数字无效、重复操作数名等非法 asm 操作数均 warning; P0-5: 未识别 mnemonic 或不合法操作数模式产生 `E0311` hard error，不再 warning 后发 `nop`; `asm_constraints.rs` 早期验证约束字母合法性 |
| 严格类型 / permissive | 默认未知 typedef → `E0009`；`-fpermissive` → `W0002` + int；C99/GNU99+ 未声明用户函数调用默认 `E0017`，`-fpermissive` 或 C89/GNU89 → `W1000` + int；`__builtin_*` / `__atomic_*` / `__sync_*` 仍按编译器内建处理 |

## 内联 asm 优化器集成

| 能力 | 说明 |
|------|------|
| asm 周围指令重排别名分析 | 指令调度将任何 `__dcc_asm_*` 符号引用视为调度屏障; memory clobber 产生 Store 到 `__dcc_asm_memory_barrier` 被 Store 分支捕获; 防御性检查扩展到 Bin/Un/Load/Cast 操作数 |
| DCE 不消除无副作用无输出 asm | 所有 inline asm 视为潜在副作用，DCE 不消除 (GCC 兼容) |
| 寄存器分配器 asm 统一规划 | P12 物理寄存器家已落地（见上）：asm clobber 经 `parse_clobber_registers` 从候选池排除，early-clobber 在 Phase 6.1 已重构为 per-asm 纯值对象；旧 stub 时期的 asm 压力统计与 entry-BB hint 指令已删除（历史注释见 `src/ssa/rebuild.rs`）。 |

## 内联 asm 调试信息

| 能力 | 说明 |
|------|------|
| DWARF 行号精度 | `-g` 下 asm 块起始 PC 记录到 `asm_line_entries`; 有 asm 行号时重新生成带 `line_entries` 的完整 DWARF CU; `addr2line` 可定位到 asm 语句起始行 |
| GDB step-into asm 体验 | asm 块内每条指令生成独立 `.debug_line` 条目 (`asm_insn_debug_entries`); 块级条目 `is_stmt=true` 标记语句边界, 后续指令 `is_stmt=false` + 递增 discriminator; `write_line_entry` 支持 `DW_LNE_set_discriminator` 扩展操作码; GDB 可单步进入 asm 块内部每条指令 |

## 内联 asm 测试覆盖

| 场景 | 说明 |
|------|------|
| 多 TU 跨文件 asm goto 跳转 | `asm_goto_multi_tu_compiles_and_runs`: 分别编译两个 `.o` 后 gcc 链接，验证 asm goto 跨 TU 符号解析 |
| asm goto 输出约束跨路径写回 | `asm_goto_output_paths_compiles_and_runs`: 验证跳转路径不写回、fall-through 路径正确写回 |
| SIMD 指令端到端运行验证 | `asm_avx512_runtime_compiles_and_runs`: 使用 SSE2 标量指令验证运行时结果正确性 |
| asm goto 与 `&&label` 混合 | `asm_goto_label_addr_mix_compiles_and_runs`: 同一 CU 内 asm goto 与 computed goto 共存 |
| 嵌套 asm `.macro` / `.rept` 块 | `asm_nested_macro_rept_compiles_and_runs`: 多层 `.rept`/`.irp` 嵌套展开验证 |
| memory clobber + 优化器重排 | `asm_memory_clobber_optimizer_compiles_and_runs`: `-O2` 下 memory clobber 编译器屏障端到端验证 |
| 逐指令 asm 调试信息 | `asm_per_insn_debug_insn_entries`: `-g -c` 下多指令 asm 块生成独立 `.debug_line` 条目，`.debug_line` 节包含 `DW_LNE_set_discriminator`; 运行时结果验证 |

## 杂项

| 特性 | 说明 |
|------|------|
| `setjmp` / `longjmp` | libc + DWARF CFI 兼容寄存器保存表 |
| `alloca` | `__builtin_alloca` codegen: sub rsp + 16 字节对齐 |
| 信号 | `sigaction` / `sigaltstack` / `signal` 运行时验证通过 |
| TLS dtv / TLS 描述符 | AArch64 TLSDESC 经典 4 指令序列 + 3 重定位 + 优化 MOVW 对 5 重定位；IE/LE 路径；RISC-V TLS Local Exec (tp 寄存器 + addi/lui 序列)；linker 全类型支持 |
| AArch64 vector 表达式 | 支持 16B vector 局部槽位、aggregate initializer、local load/store、call/return 参数、assignment、cast、conditional、lane index 和二元算术/按位路径；覆盖非二元表达式不再落到零值 fallback |
| non-x86 QEMU runtime matrix | `non_x86_qemu_runtime_matrix_runs_when_available` + 四个扩展测试（`non_x86_qemu_runtime_hello/control_flow/aggregate_abi/va_arg`）在 `qemu-aarch64`、`qemu-riscv64`、`qemu-mips`、`qemu-mips64`、`qemu-arm` 存在时运行 hello、control-flow、aggregate ABI、va_arg 语义门禁，缺少 qemu-user 时显式 skip |
| AArch64/RISC-V HFA ABI | AArch64 HFA 1–8 元素 + >8 sret fallback（`aarch64_hfa_abi_compile_and_elf_structure` / `aarch64_hfa_asm_output_has_all_functions`）；RISC-V HFA 1–4 + >4 sret fallback（`riscv64_hfa_abi_compile_and_elf_structure` / `riscv64_hfa_asm_output_has_all_functions`）；ELF machine/type 验证 |
| non-x86 inline asm 测试 | `-S` 全局 asm 文本保留验证五架构（`non_x86_asm_minus_s_preserves_global_asm_text`）；`-c` asm goto 警告验证（`non_x86_asm_minus_c_warns_on_asm_goto`）；arm/mips/mips64 asm 表达式警告（`non_x86_asm_arm_mips_warn_on_inline_asm_expr`）；约束解析寄存器名替换验证四架构（`non_x86_asm_constraint_resolution_minus_s`）；memory clobber 屏障五架构（`non_x86_asm_memory_clobber_barrier`） |
| unsupported target 负向测试 | 6 个未知架构 (wasm32/avr/msp430/xtensa/powerpc64/loongarch64) `unknown arch` 错误验证（`unsupported_target_arch_rejected`）；Windows MSVC COFF 输出 + Darwin ELF 输出验证（`windows_darwin_triple_object_format`），Windows MSVC 生成 COFF AMD64 目标文件，Darwin 仍输出 ELF |
| atexit / `__cxa_atexit` | `FiniArrayBuilder` 按 priority 排序 |
| `printf` / `scanf` format string | 完整 flag/width/precision/length/type 匹配 + 指针类型验证 |
| `wchar_t` / 宽字符字面量 `L"..."` | wcs*/wmem* libc 转发 |
| `char16_t` / `char32_t` (C11/C++11) | uint16/uint32 + u""/U"" 字符串 |
| 原子混合大小 | `__atomic_*` 1/2 字节变体（lock xadd/xchg/cmpxchg 8/16 位）；AArch64 全尺寸 (1/2/4/8B LDAR/STLR/LDAXR/STLXR)；RISC-V 全尺寸 (1/2/4/8B AMO/LR/SC) |
| `stdatomic.h` 全部 | `atomic_flag` / `atomic_signal_fence` / `atomic_thread_fence` |
| 浮点环境 (`fenv.h`) | `fegetround`/`fesetround`/`feclearexcept`/`feraiseexcept`/`fetestexcept`/`fegetexceptflag`/`fesetexceptflag`/`fetestexceptflag`/`fegetenv`/`fesetenv`/`feholdexcept`/`feupdateenv` 内联为架构特定指令 (不依赖 libm)：x86_64 使用 MXCSR/x87 指令，AArch64 使用 FPCR/FPSR (MRS/MSR 系统寄存器)，RISC-V 使用 CSR (frm/fflags/fcsr via CSRRW/CSRRS/CSRC)；`pragma STDC FENV_ACCESS` ON/OFF/DEFAULT 驱动 opt 阶段浮点折叠开关 |
| 复杂数学函数 | `cproj` / `cabs` / `carg` 走 libm |
| executable `.pushsection` jump targets | `.fixup` / `.altinstr_replacement` code moved from `.text` keeps valid PC32 relocations for objtool jump-destination checks; executable section alignment padding is emitted as `nop` bytes so objtool can keep decoding through function/section tails |
| per-function section | `-ffunction-sections` / `-flto` 默认 `.text.<name>` |
| jump_label 静态 key 声明 | `_DECLARE_STATIC_KEY_0/1` |
| rela 引用标记 | `elf::referenced_symbol_names` → `lto::mark_references_from_objects` |
| CLI 多输入 | `-r a.o [b.o…] -o merged.o` 链接模式；`-c a.c b.c ...` 多源文件并行编译 (`-j<N>` 控制 worker 数) |
| 响应文件 `@file` | GCC 兼容响应文件支持: 命令行中 `@file` 展开为文件内容; 支持空白/换行分隔参数; 双引号/单引号包裹含空白参数; 双引号内 `\\`/`\"` 转义; `#` 注释行; 递归展开 (上限 64 层); `@-` 从 stdin 读取 |
| 管道输入/输出 `-` | GCC 兼容管道支持: `-` 作为输入从 stdin 读取; `-o -` 输出到 stdout; 支持 `-E -`/`-c -o -`/`-S -o -` 全模式; `-` 输入默认输出 `a.o`/`a.s` (与 GCC 一致) |
| Bootstrap 回归对比 | `src/bootstrap.rs`：字节级 / 语义级三层对比 |
| `-ffile-prefix-map` / `-fmacro-prefix-map` | `-ffile-prefix-map=OLD=NEW` 重映射 DWARF 调试信息中的源文件路径；`-fmacro-prefix-map=OLD=NEW` 重映射 `__FILE__` 宏展开的路径前缀；支持多个 map 叠加，首次匹配生效 |
| `-fno-*` 标志补全 | 内核 Makefile 常用 `-fno-*` 标志全部忽略但接受：`-fno-omit-frame-pointer` / `-fno-reorder-blocks` / `-fno-reorder-blocks-and-partition` / `-fno-stack-clash-protection` / `-fno-ssa-backprop` / `-fno-var-tracking` / `-fno-var-tracking-assignments` / `-fno-sched-interblock` / `-fno-sched-spec` / `-fno-schedule-insns` / `-fno-schedule-insns2` / `-fno-store-merging` / `-fno-thread-jumps` / `-fno-tree-loop-vectorize` / `-fno-tree-slp-vectorize` / `-fno-unroll-loops` / `-fno-peel-loops` / `-fno-gcse` / `-fno-crossjumping` / `-fno-aggressive-loop-optimizations` / `-fno-ipa-cp` / `-fno-ipa-icf` / `-fno-lto` / `-fno-eliminate-unused-debug-types` / `-fno-eliminate-unused-debug-symbols` / `-fno-builtin-wcslen` |
