# DCC 脚本索引

`scripts/` 按领域一层分组；入口、用途与调用方见下表。文件名在目录内去掉重复前缀，新增脚本必须落进既有领域目录并在本文件登记（`scripts/checks/repo_layout.sh` 强制检查）。

## 共通约定

| 变量 | 含义 |
|------|------|
| `DCC` | 待测编译器路径，默认几乎都是 `target/release/dcc`；唯一例外是 `scripts/kernel/feature_test.sh` 默认 `./target/debug/dcc` |
| `DCC_REPO` / `REPO_ROOT` | 仓库根，多数脚本自行推导，可覆盖 |
| `KERNEL_DIR` | 内核树路径（内核脚本用；Makefile 默认 `/root/linux-7.1`） |
| `JOBS` | 并发度。Makefile 默认 `nproc`，测试用例脚本按 `-j2` / `--test-threads=2` 限流 |
| 退出码 | 0 = 通过；非 0 = 已点名问题。缺外部工具时打印显式 `SKIP` 而不是静默通过，需要“不许 SKIP”时用各自的 STRICT 开关 |

## 常用入口

| 用途 | 入口 |
|------|------|
| PR 必绿（Tier 0） | `make test`：`scripts/ci/cargo_test_summary.sh`、`scripts/fixtures/check.sh`、`scripts/fixtures/selftest.sh` |
| 端到端冒烟 | `make test-all` → `scripts/ci/test_all.sh` |
| 本地钩子安装 | `make hooks` → `scripts/hooks/install.sh` |
| 内核全树验收 | `scripts/kernel/full_check.sh` |
| 覆盖索引刷新 | `scripts/fixtures/coverage_index.sh` |

## `ci/` — CI 入口、测试汇总与本地维护

| 文件 | 用途 |
|------|------|
| `scripts/ci/cargo_test_summary.sh` | 跑 `cargo test --release` 并给出跨 target 总计 + 失败/忽略清单；退出码透传 cargo，自身不判绿。原始日志最上面带元信息头（开始/结束时间按北京时间、命令行、git 版本、耗时、cargo 退出码）—— cargo 原话开头必然是编译 `warning:`，没这个头看着像日志被截断 |
| `scripts/ci/cleanup_disk.sh` | `make clean-cache`：清调试与内核编译残留、缓存，并盘点 `.work_tmp/` |
| `scripts/ci/test_all.sh` | `tests/fixtures/smoke` 端到端冒烟的薄编排，不复制断言逻辑；由 `make test-all` 接入 |
| `scripts/ci/trigger.sh` | 显示当前 remote/分支/HEAD 并 `git push` 触发 CI（见 `docs/guides/ci_guide.md`） |

## `hooks/` — git 钩子（安装、提交前门禁、cargo 结论缓存）

| 文件 | 用途 |
|------|------|
| `scripts/hooks/install.sh` | 把上面那个钩子复制到 `.git/hooks/`（`make hooks`）；只复制不改任何 git 配置，内容不同时默认不覆盖，`--force` 才先备份再覆盖 |
| `scripts/hooks/pre-commit` | 提交门禁默认只跑 -O0，四档全量归 `make test-all`。 |
| `scripts/hooks/test_stamp.sh` | 给钩子里的 `cargo test --release` 做结论复用：按「工作区全部文件内容 + rustc/cargo 版本 + `RUSTFLAGS`/`CARGO_TARGET_DIR`/`RUSTC_WRAPPER` + 门禁命令」算指纹，相同就不重跑。`run` 真跑并记录，`check` 命中静默返回 0，`clear` 删戳记，`PRECOMMIT_NO_TEST_CACHE=1` 强制真跑。换命令（`DCC_TEST_GATE_CMD`）会算进指纹，因此伪造不出真实门禁的戳记 |

## `build/` — 自举、静态构建与 sanitizer 运行时构建

| 文件 | 用途 |
|------|------|
| `scripts/build/bootstrap.sh` | `make bootstrap`：dcc0 → dcc1 → dcc2 与字节/语义对比 |
| `scripts/build/msan_runtime.sh` | 构建 dcc 自带的 MemorySanitizer 运行时。 |
| `scripts/build/static.sh` | musl 全静态构建 dcc 自身（见 `docs/guides/static_build.md`） |

## `checks/` — 产物 / 仓库不变量门禁与只读对账

| 文件 | 用途 |
|------|------|
| `scripts/checks/arm_mips_golden.sh` | ARM/MIPS 字节基线；`make golden-cross` 跑 `verify` 模式——基线缺失或产物漂移都置红，禁止 CI 里悄悄重写 |
| `scripts/checks/asm_text_parity.sh` | `-c` 直产 vs `-S --asm-fallback=gas` 经真 `<triple>-as` 汇编后的指令文本一致（CI `ci.yml` 的 parity job） |
| `scripts/checks/backend_features.sh` | 后端能力行为探针，与 `docs/reference/backend_feature_matrix.md` 逐格对账，不一致即 CI 红（`ci.yml` 的 matrix job） |
| `scripts/checks/debug_key_allowlist.txt` | Debug-key 静态普查 allowlist（W09） |
| `scripts/checks/debug_key_census.sh` | — Debug-key 静态普查门。 |
| `scripts/checks/disasm_coverage.sh` | 自家 `-S` 反汇编逐字命中率；`make disasm-cov` 传 `LEVELS="0 2" CEILING=0`，CEILING 必须是显式数字，否则上限=本次实测值、永不红 |
| `scripts/checks/facts_vs_objdump.sh` | S1 指令事实层的**外部 oracle**：拿 objdump 对同一串 raw 字节反解目的号，与 `raw_writes` 的答对账（`DCC_FACTS_DUMP=1`）；只对账强主张那一侧。`sext` 形除了查目的号还查**助记符必须属于 `movsxd`/`movsx*`/`mov r64,imm32` 那三族**（只查号抽不出「号对但扩展错」这一类错） |
| `scripts/checks/gcc_diff.sh` | 同一份 C 源 gcc / dcc 差分执行比对；被 `tests/integration/c_abi_vararg.rs` 与若干夹具 README 引用 |
| `scripts/checks/int128_float_args.sh` | 生成 `tests/diff/fixtures/int128_float_args.c`（`__int128` 与 float 混排形参），分别用 gcc 与 dcc 编译运行并比对退出码 |
| `scripts/checks/link_gate.sh` | dcc 多 TU 链接门禁 (D175 / D181 / D182 的验收面) |
| `scripts/checks/opt_equivalence.sh` | 优化档位执行等价：全语料 × `-O0/-O2/-O3` 与 gcc 差分 |
| `scripts/checks/orphan_check.sh` | 检测从未参与编译的孤立源文件 |
| `scripts/checks/pipe_structure.sh` | P16 软件流水的两个独立读数交叉：`DCC_PIPE_DUMP` 的接受/拒因，与 objdump 比较默认产物和 `DCC_SSA_OFF=pipe` 产物 |
| `scripts/checks/repo_layout.sh` | - 仓库目录归位与行数门禁。 |
| `scripts/checks/reproducible_output.sh` | 编译产物可复现性（CI `ci.yml` 的 reproducibility job）。默认 `MODES="-c |
| `scripts/checks/rex_hygiene.sh` | 以 objdump 为权威扫产物：多余 REX 位 = 0、`%ah..%bh` = 0 |
| `scripts/checks/shared_object.sh` | dcc `-shared` 产物：ELF 结构断言 + 真实加载 |
| `scripts/checks/x86_16_verify.sh` | — `-m16` 轨道的产物与断言装置。 |

## `fixtures/` — 测试夹具门禁、扫描与覆盖索引生成

| 文件 | 用途 |
|------|------|
| `scripts/fixtures/check.sh` | fixture 引用完整性 / 命名 / 目录规则，硬失败无过渡开关 |
| `scripts/fixtures/coverage_index.sh` | 重写 `docs/reference/test_coverage.md` 生成区并跑全部交叉校验；改完 `tests/**` 后运行 |
| `scripts/fixtures/scan_all.sh` | 全量扫描 `tests/fixtures/c/*.c`，与 gcc 逐字符差分 |
| `scripts/fixtures/selftest.sh` | 元测试用例：5 类反向注入逐条 `exit 1`，证明上一条真的会红 |
| `scripts/fixtures/update_error_snapshots.sh` | 生成/刷新 `tests/fixtures/errors/*.stderr.snap`（`DCC_UPDATE_SNAPSHOTS=1`） |

## `probes/` — 只读诊断、读数与手工复现探针

| 文件 | 用途 |
|------|------|
| `scripts/probes/asm_compare.sh` | 同一夹具下 dcc 与 gcc 的汇编逐条对照 |
| `scripts/probes/count_fn_insns.sh` | count_fn_insns.sh <obj> <sym> — 函数体指令口径统计 |
| `scripts/probes/dcc_alloc_count.c` | **分配次数 / 字节直方图**（分配归因工具）：`LD_PRELOAD` 一个拦截器，转发到 glibc 的 `__libc_malloc/calloc/realloc/free`（**不能**用 `dlsym(RTLD_NEXT)`，它在构造期重入），按 16 档尺寸累计调用数与请求字节，进程退出时写 `$DCC_ALLOC_OUT`；`REPS` 轮取均值并按固定尺寸序打印。用途是把「编译器变慢」拆成「分配更多」还是「每次分配更贵」——`perf` 只给时间占比、`DCC_BIG_ALLOC_TRACE` 只看大块。只读诊断，不改产物字节、不参与门禁 |
| `scripts/probes/dcc_alloc_count.sh` | **分配次数 / 字节直方图**（分配归因工具）：`LD_PRELOAD` 一个拦截器，转发到 glibc 的 `__libc_malloc/calloc/realloc/free`（**不能**用 `dlsym(RTLD_NEXT)`，它在构造期重入），按 16 档尺寸累计调用数与请求字节，进程退出时写 `$DCC_ALLOC_OUT`；`REPS` 轮取均值并按固定尺寸序打印。用途是把「编译器变慢」拆成「分配更多」还是「每次分配更贵」——`perf` 只给时间占比、`DCC_BIG_ALLOC_TRACE` 只看大块。只读诊断，不改产物字节、不参与门禁 |
| `scripts/probes/dcc_alloc_sites.c` | scripts/probes/dcc_alloc_sites.c —— 小分配（默认 <=16B）的调用点归因（只读诊断）。 |
| `scripts/probes/dcc_alloc_sites.sh` | — 小分配调用点归因（只读诊断，不参与门禁）。 |
| `scripts/probes/dead_value_scan.sh` | — 机器层的「值有没有人读」扫描（只读产物，不改编译）。 |
| `scripts/probes/fn_opcode_heat.sh` | fn_opcode_heat.sh — computed-goto 函数的「按 opcode 区间」静态体量 + 采样热度 |
| `scripts/probes/frame_band_probe.sh` | **帧带漏扫探针**：用 debug 二进制把全量 gcc-c-torture 跑一遍，只认按需帧带的 fail-closed 断言（`cx_rvalue_off` / `bf_rmw_slot` / `vec_temp` / `gen_trampoline` 与 E1128/E1136/E0321）；判据是「命中集合与 HEAD 一致」 |
| `scripts/probes/gate0_probe.sh` | 产物性能根治方案的 **Gate 0 三探针**：0a 影子槽表（`DCC_SLOT_SHADOW=1`）/ 0b raw 归因两列 / 0c 按方案口径的 dcc-vs-gcc 分桶 |
| `scripts/probes/hot_cold_census.sh` | computed-goto 函数的「三账 + 落脚」普查（entry/hot/out 拆开且同列），冷尾类改动的机制判据源 |
| `scripts/probes/hot_weights.sh` | 「哪条 VM 指令被执行了多少次」的权重采集（阶段6 批0c） |
| `scripts/probes/kpi_share_probe.sh` | **分配器份额探针**（报告与方案的实测口径）：同一份预处理 TU 连编 R 次，按 `perf report -s comm,symbol` 的 dcc self-time 归属算 malloc 家族（malloc/free/cfree/realloc/calloc/unlink_chunk/memmove）与 clone+drop（clone/drop_in_place）占比。必须在**内核 TU 口径**下判：torture60 语料上这两个份额只有 0.5–2.8%，同一二进制换语料能差 20–50 倍，口径混了就判错。**必须用未 strip 的二进制**（`CARGO_PROFILE_RELEASE_STRIP=none`）：strip 后 clone/drop_in_place 符号不可见，clone 份额会读成 0.00%；脚本对 0 读数会打警告。可复现报告里的 52.28%/11.40% 读数 |
| `scripts/probes/scan_asm_symreg.py` | **内联 asm「符号位移 + 非 RIP 基址」源码扫描**：定位 `sym(%rax)` / `16+sym(%rax)` / `sym(,%rdi,8)` 这类操作数的 TU（修复前会被当成 `SymDisp` 编成 `0x0(%rip)` + PC32，寄存器基址静默丢失，见报告）。**必须扫源码而不是产物**：错编产物本身就是 `(%rip)` 形式，与合法 RIP 相对引用在机器码层面完全不可区分。寄存器名用白名单（printf 格式串 `foo(%d)` 是首版 14190 误报的主源）、符号与 `(` 之间不允许空白（挡住 `nopl\t-42(%rax)` 把助记符当符号名）、非 x86 的 `arch/` 子树整体跳过。`--objects` 输出可直接喂重编。实测全树（.c/.h）只命中 `arch/x86/kernel/kvm.c` 的 2 处 |
| `scripts/probes/temp_access_buckets.sh` | 把某个函数的 `[r13+off]` 帧访存按**精确偏移**分成「变量家 / 表达式深度槽 / 其它帧带」三桶。调用 dcc 时开 `DCC_TEMP_BUCKET_DUMP=1` / `DCC_VAR_DUMP=1` / `DCC_FRAME_DUMP=<fn>`，再与 objdump 对账；`DCC=` 指定 dcc 路径。实测 `move` 的 37 次里 33 次落在 `_t*` 编译器临时变量上、表达式深度槽 0 次 —— 这决定了「合并表达式临时槽」不是性能杠杆。只读诊断，不参与门禁 |

## `perf/` — 性能基准、对照与动态归因

| 文件 | 用途 |
|------|------|
| `scripts/perf/bench_gap_baseline.sh` | — gcc / dcc-old / dcc-current 三方基线。 |
| `scripts/perf/bench_phase_e.sh` | 阶段 E 性能冒烟：mmap + 分块 codegen + `-O2`（`docs/reference/support_features.md` 登记） |
| `scripts/perf/bench_report.sh` | 把 `bench-results/` 渲染成入仓的 `docs/reports/dcc-gcc-bench-report.md`（`make bench-report`）：纯 bash/awk，不依赖 python/jq；PMU 不可读时明说不给 cycles/instructions，不臆造 IPC |
| `scripts/perf/bench_vs_gcc.sh` | gcc vs dcc 全流程基准（`make bench`）：图灵机 bb5 负载的运行时、单 TU 编译期、体积与静态汇编规模。**8 配置（gcc/dcc × O0..O3）**，每轮把全部配置各跑一次并**轮转顺序**再取中位数——串行计时会把宿主降频整段算到先跑的配置头上（实测同一二进制单次运行能差 2x）。正确性 oracle 固定是 `*_gcc-O0`。绑核只作用于运行时，编译阶段还原满核（dcc 是多线程编译器，绑单核会把「被剥夺并行度」记成「编译慢」） |
| `scripts/perf/cg_func_diff.sh` | — 两份 callgrind 输出的**按函数**动态指令差（Ir）。 |
| `scripts/perf/e_per_step.sh` | 按 opcode 执行权重折算的「每 VM 步机器指令数」E/步（静态条数不当墙钟代理时的中间量） |
| `scripts/perf/gprofng_attr.sh` | 按**函数**归因运行时时间（第 8 条补的手段） |
| `scripts/perf/ir_category.sh` | — 动态指令分类：把 Callgrind 的「地址 → 执行次数」 |
| `scripts/perf/meta_gate.sh` | 元判据：静态代理（体量 / 条每步 / taken 分支每步）能不能预测墙钟（滴定砝码 + Spearman 秩相关） |
| `scripts/perf/optimize_baseline.sh` | 各优化档位产物基线采集（手工） |
| `scripts/perf/pass_stats.sh` | — 优化 pass 体检：-O2 vs -O1 的**命中率**与**耗时**。 |
| `scripts/perf/performance_benchmark.sh` | 快速编译耗时基准（手工，完整基准见 `bench_phase_e.sh`） |

## `opt/` — 优化 pass 审计、A/B 与优化实验

| 文件 | 用途 |
|------|------|
| `scripts/opt/aa_layout.sh` | A/A 空臂：同一份语义、只有布局不同的产物族（阶段6 批0c） |
| `scripts/opt/ab_pair.sh` | 同轮交替配对计时（median(r) + 95%CI + 符号检验 + 同二进制 dup 臂）：所有墙钟判据的唯一口径 |
| `scripts/opt/frame_cs_plan_ab.sh` | **callee-saved 按需化的帧收益 A/B**：用构建树里的 `.<base>.o.cmd` 重编同一 TU 两遍，一遍默认、一遍 `DCC_CS_PLAN_ALL=1`（旧的四个保存槽），输出逐函数帧和 / 中位数 / 改善数 |
| `scripts/opt/mir_coverage_scoreboard.sh` | 汇总 `DCC_MIR_STATS` 接受/拒绝原因，可用 callgrind 估算 MIR 动态指令覆盖率 |
| `scripts/opt/mir_fixture_acceptance.sh` | 目标夹具 `-O0..-O3` MIR 接受率门禁（排除永久例外后必须 ≥95%，当前 100%） |
| `scripts/opt/pass_audit.sh` | **中端管线体检**（`docs/reports/dcc-kernel-build-verify-report.md`）：逐 pass 量两件事实 —— 命中率（`DCC_OPT_SKIP=<pass>` 后 `.o` 字节变不变）与边际耗时（同一对交替 `REPS` 次取中位数，与 `ab_pair.sh` 同一轮配对纪律）。pass 名单从 `src/opt.rs` 的 `opt_skipped("…")` 现抽，不两份清单；`REPS=1 TIMING=0` 是只量命中率的快档（一个内核 `.i` 在 -O2 就 12 s） |
| `scripts/opt/reg_quality_metrics.sh` | **寄存器分配/指令选择的三列读数**（`insn` / 帧访存条数 / 最大回边区间的 instr+访存），TSV 输出便于 A/B。口径写在脚本头：AT&T 反汇编、按 `--cc` 选帧寄存器集合（dcc=`r13`、gcc=`rbp/rsp`）、循环体取「向后跳转里跨度最大的一对」。配套微基准在 `tests/bench/regpressure/p{4,8,12}.c`；读数与结论见 `docs/design/arch-perf-refactor-plan.md` §10.1 |
| `scripts/opt/region_home_sweep.sh` | 区内家开着时的**值等价全语料扇扫**：每份源在 -O1/-O2/-O3 各编两遍（门关 vs `DCC_REGION_HOME=1`），比的是方案的**四元组**：退出码、stdout sha256、stderr sha256、**执行目录落盘文件树** sha256（指针打印归一化手法与 `opt_equivalence.sh` 一致），并先跑一次「门关 vs 门关」自比对证明判据本身稳定（不稳报 `REGION-UNSTABLE` 而不是拿它判机制）。为什么不复用 `opt_equivalence.sh`：它比的是「同一产物四档互等」，而本机制的判据是「**开与关**两档互等」——推迟/缓存类前提被破坏时症状是别处读垃圾，只有拿门关当参照才看得见。`DEFER=0` 可只扇读侧服务那一半 |

## `kernel/` — Linux 内核构建、验证、复现与启动矩阵

| 文件 | 用途 |
|------|------|
| `scripts/kernel/arch_x86_compile.sh` | 批量编译 `arch/x86/` 的 C 文件，复用内核命令模板 |
| `scripts/kernel/audit_jump_label_sites.py` | **`__jump_table` 站点形态审计**：按 `__jump_table` 的代码/键重定位逐条核对站点指令 —— key 低 2 位 bit1=1（init 位，`ARCH_STATIC_BRANCH_ASM`）必须是 5 字节 NOP，bit1=0（`arch_static_branch_jump`）必须是 `jmp rel32`。x86 的 `arch_jump_label_transform_static()` 是空实现，`.o` 形态即最终形态，写反会让同一个 static key 在镜像里一半函数读 true、一半读 false（实测 #122 因此 `lruvec_memcg()` 返回 NULL 而 `count_memcg_events()` 继续执行，启动 144s Oops）。默认跳过不参与链接的根目录 `vmlinux.o`；有任一不符即退出码 1 |
| `scripts/kernel/audit_void_ptr_step.py` | **零步长自增审计**：`Type::Void.size()` 是 0 而 C 的 `sizeof(void)` 是 1，修复前 `void *p; p++` 会编译成 `add $0x0`（指针原地不动，见报告）。判据只认确凿骨架——`add $0x0,%rX` 前后 2 条内夹着同一寄存器的 `push`/`pop`（后缀自增形态），或 `imul $0x0`；合法的「偏移 0 地址计算」不会被该骨架命中。`-v` 逐站点打印，`--include-vmlinux-o` 把根目录陈旧的 LTO 中间物也纳入；有站点即退出码 1，用于重编后全树复审（实测 40105 个 `.o` 归零） |
| `scripts/kernel/boot_gate.sh` | **启动门禁两档**：gate 档未压缩 cpio，判据到 `Run /init as init process` 且无 stack guard page/panic；target 档 `debug_pagealloc=on`+gzip，**必须等到 init 收尾标记**（`GATE_INIT_GRACE`）——陈旧 initramfs 里旧 init 直接 `return 0` 会让「到了 /init 就死」假 PASS（详见报告） |
| `scripts/kernel/boot_only.mk` | Helper included via MAKEFILES= to build a goal that lives in |
| `scripts/kernel/build_fixdep_dcc.sh` | 把 Rust `fixdep` 装进内核树替代 C fixdep |
| `scripts/kernel/build_initramfs.sh` | busybox(static) + `/init` 的最小 initramfs |
| `scripts/kernel/build_runtime_initramfs.sh` | 构建运行时/模块闭环用的 initramfs： |
| `scripts/kernel/build_smoke.sh` | vmlinux / bzImage 冒烟（`BUILD_BZIMAGE=1` 才建 bzImage；其 16 位 setup 由 `src/codegen/x86_16/` 直编） |
| `scripts/kernel/build_with_wrappers.sh` | **统一内核构建配方**：所有门禁脚本都必须经它构建，禁止各自拼 `make`。dcc 侧固定 `CC=scripts/kernel/dcc-kernel-cc.sh`、`HOSTCC=scripts/kernel/dcc-host-wrapper.sh`、`DCC_CODEGEN_THREADS=1`、`ulimit -s 262144`，并在 PATH 前置 gcc/cc/cc1/g++/c++/clang/ld.bfd 陷阱（命中记日志并 exit 99）；gcc 侧用独立 BUILD 树 |
| `scripts/kernel/cc_asm_repro.sh` | 缺陷的可执行复现：命名 `"+m"` 输出与不可见 `"=@ccz"` 输出同处一条 asm 时绑错帧槽；退出码 0 = 已修 |
| `scripts/kernel/dcc-host-wrapper.sh` | Kbuild `HOSTCC` 包装：编译与链接都交给 dcc（链接由 dcc 直驱 `ld`），含参数白名单翻译 |
| `scripts/kernel/dcc-kernel-cc.sh` | 内核 `CC` 包装：全部 C/asm 交给 `target/release/dcc`，不再代编任何文件（`DCC_KERNEL_ALLOW_GCC_FALLBACK=1` 是唯一显式保底） |
| `scripts/kernel/dcc_kernel_tu.sh` | 用内核构建树里现成的 .cmd 旗标编译一个临时 C 文件（不进 kbuild）： |
| `scripts/kernel/feature_test.sh` | 6 项内核构造夹具：dcc `-c` → gcc 链接 → 运行，外加 readelf 的 WEAK 断言 |
| `scripts/kernel/frame_baseline.sh` | **帧基线 ratchet**：帧 = 序言 push 数×8 + 首个 `sub rsp,<imm>`（VLA 单列、naked/thunk 排除），`--check` 判 adjusted 总和与 p95 不退化（实测 351 808 B ×0.999、p95 304 B） |
| `scripts/kernel/frame_hist.sh` | 序言帧大小直方图（只数每函数第一条 `sub rsp`），帧经济的 dcc / gcc 对拍口径 |
| `scripts/kernel/full_build.sh` | 旧的全树 `-k` 首跑扫描器（裸 `CC=$DCC HOSTCC=gcc`）；现行验收用 `pvh_verify.sh` 的包装器 |
| `scripts/kernel/full_check.sh` | modpost / prepare0 / bzImage / QEMU / vmlinux 编排；`STRICT_FULL_BUILD=1` 时核心步骤不许 SKIP（16 位 C 已由 `src/codegen/x86_16/` 覆盖，可按需设 `BUILD_BZIMAGE=1`） |
| `scripts/kernel/gen_elfconfig_h.sh` | 从 `empty.o` 的 ELF 头生成 `elfconfig.h` |
| `scripts/kernel/modpost_link.sh` | modpost 三 TU 链接 + Rust fixdep |
| `scripts/kernel/objtool_regress.sh` | `.eh_frame` FDE / ORC 回归 |
| `scripts/kernel/pahole_regress.sh` | BTF 回归（pahole 或 llvm-objcopy） |
| `scripts/kernel/perf_baseline.sh` | **跨 PR 编译性能基线**：固定 6 个内核 `.i`，轮内配对测 `-O0/-O1/-O2` 墙钟与峰值 RSS，写/查 `scripts/baselines/perf.json`（`--write`/`--check`，R≥15 + median 比值 + 符号检验）。**同轮还测 gcc 腿**：从 `$GCC_REF`（默认 `/root/build-gcc-ref`）的 kbuild `.cmd` 取原命令、`cwd=O=`、只改 `-o` 与 `-O*`，每格写 `gcc_ns`/`gcc_rc`/`ratio_dcc_gcc`（目标 0.5）；`--check` 打印 `RATIO:` 但默认只报不判红（`PERF_RATIO_GATE=1` 才按 `PERF_RATIO_MAX` 判）。`-O0` 档 gcc 编不了内核 TU（`impossible constraint in ‘asm’`），该档记 rc 并 SKIP。注意基线冻结时机必须早于被考核的改动，否则看不见重构自身的回归（已踩过的教训） |
| `scripts/kernel/pp_unit.sh` | 把内核 TU 的预处理产物（dcc -E 的结果）做成「最小复现件」的脚本对： |
| `scripts/kernel/prepare0_check.sh` | prepare0 窄目标 / 全链路 |
| `scripts/kernel/prepare0_full.sh` | prepare0 窄目标 / 全链路 |
| `scripts/kernel/probe_cc.sh` | 用真树头文件编译一个探针 .c（沿用 8250_platform.o 的完整命令行），只报陷阱符号引用数。 |
| `scripts/kernel/purge_stale_objects.sh` | 清掉「不该再留着」的内核对象，让下一次 `make` 用**当前** dcc 重编：Kbuild 的 `if_changed` 只比对命令行串（串里是包装器路径，换 dcc 二进制它不认），`make clean` 又会连宿主工具一起清掉 |
| `scripts/kernel/pvh_verify.sh` | 内核「全程 dcc」的 PVH 验收编排：`--partial` / `--config` / `--build` / `--boot`（gcc 陷阱 + delegate 计数 + objtool + QEMU 到用户空间） |
| `scripts/kernel/qemu_boot_matrix.sh` | QEMU 启动矩阵；`REQUIRE_QEMU_BOOT=1` 时启动失败即红 |
| `scripts/kernel/reduce_unit.sh` | 把「只有真树才复现」的预处理产物 .i 自动缩减成最小复现件（ddmin，按行成块删）。 |
| `scripts/kernel/replay_detached.sh` | 重放**单个**内核 TU 的原始 Kbuild 命令行，但把产物与依赖文件改道到 /tmp。 |
| `scripts/kernel/replay_targets.sh` | 回放一批内核目标的原始 Kbuild 命令行，用当前 dcc 二进制逐个重编并按错误签名汇总。 |
| `scripts/kernel/repro_kbuild_tu.sh` | 复现单个 kbuild TU：读取构建树里的 .<obj>.cmd savedcmd，改写 -o 到指定输出， |
| `scripts/kernel/runtime_closure.sh` | **产物链闭包三审计**：`--audit-artifacts`（18 项）/ `--audit-dtc`（17 个输入逐字节）/ `--audit-cc1`（全树 `.cmd` 首 token + 产物 `.comment`），另有 `--stress`（-smp 4 + virtio-net 两侧 RT\ |
| `scripts/kernel/scan_jump_table.sh` | vmlinux 的 `__jump_table` 逐条解码 code 目标首指令（0xeb/0xe9 正常，0x90 NOP 要配 init 位），是链接后的第二道闸；`.o` 级的第一道是 `audit_jump_label_sites.py` |
| `scripts/kernel/stack_chain.sh` | **栈链门禁**：37 个符号链的静态帧峰和 ≤ 冻结基线 ×1.01；「PID 1 深链 ≤10 500 B」判据的来源（实测 10 320 B） |
| `scripts/kernel/trap_symbol_replay.sh` | 把「陷阱符号残留」清单上的对象用**指定二进制**重放到临时目录，逐条报这些符号还在不在。 |
| `scripts/kernel/vmlinux_regress.sh` | vmlinux 级 pahole / objtool 严格回归（需 ET_EXEC vmlinux） |

## `cpp/` — C++ ABI / TU 差分与探针

| 文件 | 用途 |
|------|------|
| `scripts/cpp/abi_gcc_cross_check.sh` | 逐夹具分别用 g++（真值）与 dcc 编译链接并比对；被 `tests/targets/cpp_abi_gcc_cross_check.rs` 调用 |
| `scripts/cpp/abi_layout_gcc_diff.sh` | C++ ABI 布局**对真实 GCC/libcpp 类型**的差分仪器（**免链接**实现） |
| `scripts/cpp/native_feature_gap_report.sh` | Step 0 — 把"现状"变成可重跑的事实 (C++ native 缺口报告的第一步； |
| `scripts/cpp/probe1.sh` | 单文件探针: dcc -c + 宿主链接 + 跑值, 并与 g++ 逐行对照。 |
| `scripts/cpp/repro_run.sh` | 手工复现某个 C++ 夹具：dcc 编译 → g++ 链接 → 运行 |
| `scripts/cpp/shim_header_odr_check.sh` | D182/D183 判据脚本: 用**宿主 g++** 检验 dcc 的 C++ 替身头层 |
| `scripts/cpp/tu_error_table.sh` | tu_error_table.sh —— **全局读数**: 把一批 C++ TU 的**首错**归成「错误族」表。 |
| `scripts/cpp/tu_snapshot.sh` | 把 54 TU 自举的每个 TU 首错存成一份可 diff 的快照。 |
| `scripts/cpp/ucross.sh` | D65/D66 cross-check: same source through g++ and dcc(native), compare stdout. |

## `gcc/` — 用 dcc 构建 GCC/libcpp/libiberty 与相关探针

| 文件 | 用途 |
|------|------|
| `scripts/gcc/blockers_gate.sh` | blockers_gate.sh —— 「dcc 编译 GCC 自身」这条工程线的**总门禁**。 |
| `scripts/gcc/build_with_dcc.sh` | dcc-only 编译 GCC 15.3.0 的可复现入口（2026-11-10）。 |
| `scripts/gcc/c_probe.sh` | Probe: compile GCC 15.3.0 C source files with dcc, collect failures. |
| `scripts/gcc/cc1plus_bootstrap.sh` | 以 dcc 为 `CC`/`CXX` 配置并构建 cc1/cc1plus，产出进度报告，xfail 跟踪收敛 |
| `scripts/gcc/configure_cxx14_probe.sh` | D176 门禁探针: 把 GCC configure 用来判定「这台机器的 C++ 编译器支持 C++14」的 |
| `scripts/gcc/cpp_probe.sh` | Probe: compile GCC 15.3.0 C++ (.cc) source files with dcc, collect failures. |
| `scripts/gcc/libcpp_native_archive.sh` | 证明 libcpp.a 里的每个 .o 都出自 dcc 自己, 而不是宿主 cc (D1 的完成判据)。 |
| `scripts/gcc/libiberty_o2_sweep.sh` | =========================================================================== |
| `scripts/gcc/tpl_probe_one.sh` | 用探针记录的真实 flags 复现单个 generator TU, 并把模板调试输出留在文件里。 |
| `scripts/gcc/tree_cpp_probe.sh` | 批量用 dcc 编译 GCC 源码树 C++ TU，暴露前端缺口 |

## `upstream/` — 上游官方测试套件（torture / gcc.dg / SQLite / Lua）

| 文件 | 用途 |
|------|------|
| `scripts/upstream/bench_lua.sh` | Lua 5.5.1 **运行时**性能对比基准（手工）：四档 dcc vs gcc 构建 + `luafull.lua` 功能正确性判据 + `fib(32)` best-of-N 计时（`docs/reports/dcc-lua-build-verify-report.md` 的数据来源）。每档先 `make clean`——`make` 不跟踪 CFLAGS，只删二进制会复用上一档 `.o` |
| `scripts/upstream/bench_sqlite.sh` | SQLite amalgamation 基准（`make bench-sqlite`）：`sqlite3.c`+`shell.c` 的**8 配置（gcc/dcc × O0..O3）**编译墙钟 / 峰值 RSS（轮询 `VmHWM`），加**上游 speedtest1**（`--verify --testset main,cte,orm,fp`）运行时墙钟与 `Verification Hash`（全部查询结果的内容哈希，跨档也必须同号）。SQLite 侧**唯一**的基准脚本：编译期数据喂 `docs/reports/dcc-gcc-bench-report.md` 第 7 节，运行时/哈希喂 `docs/reports/dcc-sqlite-build-verify-report.md`。不带任何额外开关（历史上那枚 `-Wno-incompatible-pointer-types` 是绕 dcc 的 E1207 误报——字段声明符把外层 `(params)` 接到了错误的层级，现已修）。默认 testset 不含 `rtree`：`--verify` 下第 111 步连 gcc 参照也跑不完（实测两个二进制同过 150 s 未返回）；`json`/`star` 只出空哈希，同样不进默认集 |
| `scripts/upstream/build_sqlite_wide_fixture.sh` | 造**宽能力 testfixture**（在 `$SQ_RUN/argv-ref.txt` 的官方 recipe 上叠加 FTS3/FTS3_PARENTHESIS/FTS4/STAT4/SNAPSHOT/RTREE/UNLOCK_NOTIFY），专治 `check_sqlite_allfiles.sh` 里 174 个 NO-CAP（95 个 `fts*` 首当其冲）。能力宏只影响源码文本里出现该宏的 TU，故只重编 **10/88** 个（`sqlite3.c`、`test1.c`、`test_config.c`、`test_tclsh.c`、`test_thread.c`、`ext/fts3/fts3_term.c`、`ext/fts3/fts3_test.c`、`ext/rtree/test_rtreedoc.c`、`src/test_rtree.c`、`tclsqlite-ex.c`）再与其余未动对象链接；产物与 `$SQ_RUN` 同构（src 符号链接、argv-ref.txt、testfixture-ref/testfixture-dcc-O$L、带编译器指纹的 summary.txt），可直接喂给上一条。用 `PRAGMA compile_options` 自证能力（`sqlite3_compileoption_used` 是 C API，testfixture 无同名 TCL 命令）；只重编 `sqlite3.c` 不够——`ext/fts3/fts3_term.c` 在无 FTS3 时编成空对象，链接死在 `undefined reference to sqlite3Fts3InitTerm`。默认不列 FTS5（dcc -O2 编该 TU 峰值 6.8 GB 被 OOM 杀）与 SCANSTATUS（宏名是 `SQLITE_ENABLE_STMT_SCANSTATUS`）。宽能力下 163 个候选里 121 个开始真实执行（349 988 用例，全部一致），其余 42 个需要的是**相反**的能力（`!wal`/`!vtab`/`!crashtest`…）或 ICU |
| `scripts/upstream/check_lua_suite_diff.sh` | Lua 5.5 官方 `all.lua` 三条路径（路径 A = `ltests` 内部断言构建，路径 B-full = stock `make linux` 产物跑全量，路径 B = 同一 stock 产物加 `-e "_U=true"` 用户模式）× dcc `-O0`…`-O3` vs gcc `-O$REF_LEVEL` 基线。除结构判据（rc、`final OK !!!`、`***** FILE` 个数硬相等、进度点宽带）外，还跑两条自证：**同一棵 gcc 树跑两遍归一化后必须相同**（证明噪声分类表完整），以及往基线里注入语义差异**必须逐个判红**（证明本脚本不恒绿） |
| `scripts/upstream/check_sqlite_allfiles.sh` | 补 `quick.test` 失败名集合之外的**逐文件完整覆盖**：`test/*.test` 去掉 13 个 runner（all/quick/full/permutations/soak/…）后逐个**独立进程**跑完，gcc -O2 参照与 dcc 各档比「归一化结果行逐字相同 + `0 errors out of N tests` + N 相同 + rc=0」。gcc 自己失败/崩溃/超时/能力关闭的文件不判 dcc，但仍比失败名集合，dcc 多出的失败名或崩溃照判。结果行必须归一化：失败态是 `name...`（不带 Ok），个别性能用例把实测毫秒写进行内，`walsetlk*` 把 pid 写进名字（`...-1.3.(504266)`），`thread002` 多线程输出顺序不定，故还必须抹掉 `.(<digits>)` 并按名字排序；不归一化会把同一个通过记成差异。**结果行为空但汇总行仍写 `0 errors out of 1 tests` 的文件记 `NO-CAP` 而不算通过**（`ifcapable !xxx` 只调 `finish_test`，它自己算一条伪用例：首版脚本会把 174 个能力关闭的文件记成假绿）；空日志 + rc=0 的记 `NO-TESTS`，与「跑到一半崩了」的 `REF-INCOMPLETE` 分开。可疑项重跑一对复核；参照或 dcc 自身两遍不一致的记 `UNSTABLE`（`crash.test` 实测同一 gcc 连跑四次得到 900/927/900/885 条子用例），不误判。每文件独立超时，超时后按名字清理 fork 出来的子 testfixture；沿用同一把机器级锁与 `$SQ_RUN` 前置。读数：-O2 全树 1 183 个文件里 1 000 个真实执行（977 757 用例，998 一致 + 2 个两侧都不稳定），174 个 NO-CAP，9 个参照自身不干净（8 个没汇总行 + `zipfile` 在 gcc 下也失败 1 例）；-O3 同构 |
| `scripts/upstream/check_sqlite_compile_perf.sh` | SQLite `-O0..-O3` 四档单 TU 编译期回归门禁（`make check-sqlite-compile`）：按文档基线 `5fdc69e9` 的各档 dcc/gcc 比值用同机同档 gcc 标定负载，dcc 每档 3 轮中位数不得超标定基线 10%；同时输出 `DCC_PHASE_TIMES` 的 preprocess/parse/optimize/codegen 分阶段读数；只输出 PASS/FAIL 并透传退出码 |
| `scripts/upstream/check_sqlite_runtime_perf.sh` | SQLite `speedtest1 -O2` 运行时回归门禁（`make check-sqlite-runtime`）：gcc/dcc 交错运行取中位数，验证 Verification Hash 一致且 dcc/gcc 比值不超过基线 2.15 × 1.08 |
| `scripts/upstream/check_sqlite_suite.sh` | SQLite 官方 TCL 套（默认 `test/quick.test`）gcc 基线 vs dcc 各档。判据取**失败测试名集合**的差（`comm -13`），gcc 自己也失败的项不判 dcc 红；判红两类：`DCC-BUILD-FAIL` / `SUITE-DIFF`，另有一类只点名不直接判红：`SUITE-INCOMPLETE`（没跑到汇总行）。退出码：0 PASS / 1 判红 / 2 前置不满足（含基线自己跑不完——参照集残缺时不再比 dcc）/ 3 抢不到锁 / 4 只有 `SUITE-INCOMPLETE` 且无新增失败名（历史上这一档容的是「dcc 跑 quick.test 中途 SIGSEGV」那族缺陷，最后一个已在 2026-10-27 修完，四档都能跑到汇总行；再出 rc=4 就是新问题，得看日志。把这类也算 1 的话，超时/机器抖动也会判红，红/黄由调用方定）。`SUITE`/`LEVELS` 的分隔符空格、逗号、分号均可（`LEVELS="0,1,2,3"` 与 `"0 1 2 3"` 等价，非 0-9 的档位当场报错）—— workflow_dispatch 输入框里人手很容易写逗号版，旧写法会把整串当成一个档拼成 `-O0,1,2,3` 交给编译器。以 root 跑会自动降权到 `$SUITE_USER`（`attach-6.2` 靠权限断言，root 下整套提前退出，故 root 而缺 `runuser` 时直接报错而不是默默当 root 跑）；非 root（CI 的 `runner`）直接用当前身份跑，因此提前叫一次 `$DCC --version` 把权限/缺库问题与编译器本身坏了分开。testfixture 用 capture 桩拿 `main.mk` 的真实 argv 后**逐 TU 独立进程编译**（单进程扫 88 个 TU 不回收内存，会在 `sqlite3.c` 前被 OOM 杀掉）。`SUITE-INCOMPLETE` 的档也会在崩溃前的输出里算一次新增失败名：否则「没跑到汇总行」会把「跑到的部分里有新失败」一起吞掉，`INCOMPLETE` 就成了另一种假绿 |
| `scripts/upstream/check_sqlite_verify.sh` | SQLite 的「逐字同果」验证，给的是 `check_sqlite_suite.sh` 给不出的那两类证据（后者的判据是**失败名集合**，不看单文件端到端的结果行内容，也不看整负载哈希）。A 段：`select1~5.test` 逐文件跑完，与 gcc 参照比**用例结果行逐字相同** + `0 errors out of N tests` + rc=0；B 段：上游 `speedtest1 --verify` 的 **Verification Hash** 逐档 vs gcc 参照同号，并出 best-of-N 墙钟。前置依赖 `check_sqlite_suite.sh` 留下的源码树/argv/对象集（缺档就地 `BUILD_ONLY` 补齐，绝不跳档）；沿用同一把机器级锁。注意：`sqllogictest` 不在 SQLite 发布包里（独立项目），`select*.test` 是 TCL 格式只有 testfixture 认；3.54.0 树里没有 `test/evidence/`；`main.mk` 的 `src-verify`/`verify-source` 是源码完整性检查，与查询结果无关 |
| `scripts/upstream/gcc_dg_summary.sh` | 解析日志输出 Actions Summary |
| `scripts/upstream/gcc_dg_test.sh` | `tests/gcc-dg` 语料驱动，跳过清单在 `tests/skip/gcc_dg_skip.txt` |
| `scripts/upstream/lua_suite_norm.sh` | 上一条用的**噪声归一化对拍器**（纯 bash + 系统 ERE，不用 python；本机 awk 是 mawk，没有 gawk 的捕获数组）。20 类噪声（种子、pid、临时路径、耗时、GC 计数/内存、进度点、`done (with N kills)`…）按类别改写为占位符，每类带**取值校验**（短路边号 ∈{0,1}、随机区间 0≤lo≤hi≤1、日期成形、ppm 与 SIGINT 次数的下限），越界就退出码 2 而不是静默吞掉。`--selftest` 共 45 条：一半是“真差异必须判红”；`--audit` 逐类给出命中数与样例。退出码 0=归一化后相同 / 1=有差异 / 2=用法或越界 |
| `scripts/upstream/setup_sqlite_suite.sh` | 拉取/解压 SQLite **完整源码树**（含 `test/*.test` 与 `configure`，不是 amalgamation）到 `$SQLITE_SRC`；本地与 CI 同一入口 |
| `scripts/upstream/setup_torture.sh` | 稀疏下载 gcc.c-torture 到 `tests/gcc-torture/`，并按源码 `#include` 补齐 `gcc.dg` / `gcc.target` 兄弟文件 |
| `scripts/upstream/torture_compile_test.sh` | compile 档 |
| `scripts/upstream/torture_execute_test.sh` | execute 档 |
| `scripts/upstream/torture_gate.sh` | 与 `tests/skip/torture_known_fail_*.txt` 基线对比，只允许失败集合收缩 |
| `scripts/upstream/torture_ratio.sh` | **`-O2/-O0` 比探针**：60 个 torture 单元全编算一轮，两档各跑 R 轮取中位再相除（判据 ≤2.3×，失败时退出码 1）。**总时间不可跨二进制比较**：带 debuginfo 的参考二进制（90 MB）每进程启动开销更大，能把总时间抬高三倍；能比的只有比值 |
| `scripts/upstream/torture_stamp.sh` | gcc.c-torture 全绿结论的戳记（读/写/校验） |
| `scripts/upstream/torture_summary.sh` | 解析两份日志生成 GitHub Actions Summary |
| `scripts/upstream/torture_test.sh` | 总驱动（`compile` / `execute` / `all`）。自我 re-exec 跑 `LEVELS`（默认 `0 1 2 3`），`extract_dg_options` 末尾追加 `-O${TORTURE_LEVEL}`——旧版白名单会把 `-O*` 吞掉，导致 torture 实际只跑 O0 |

## `lib/` — 脚本共享 shell 库

| 文件 | 用途 |
|------|------|
| `scripts/lib/bench_common.sh` | — Lua / SQLite 运行时基准共用的脚手架。 |
| `scripts/lib/frame_extract.sh` | — objdump 帧口径的唯一实现（共用）。 |
| `scripts/lib/tree_isolation.sh` | — 编译器身份铁律与两棵树配置一致性校验。 |

## `baselines/` — 基线数据（不逐个索引）

`scripts/baselines/` 存放性能 / 帧 / 迭代基线原始数据与生成配置（`perf.json`、`frames.json`、`frame_objs.txt`、`pid1_chain.txt`、`stack_chain.json`、`torture60.txt`、`alloc_count/`、`perf_raw/`、`frames_raw/`、`test_failures.txt` 等）。这些是历史证据与对照基线，由对应脚本按相对路径读取，不参与目录索引门禁。
