.PHONY: all build test test-all opt-eq golden-cross bootstrap kernel-full-build \
         kernel-full-check clean-cache torture-setup torture torture-all hooks msan-runtime \
         bench bench-sqlite bench-all bench-report check-sqlite-compile \
         check-sqlite-runtime \
         gcc-dg gcc-dg-1 gcc-dg-2 gcc-dg-3 gcc-dg-4 gcc-dg-5 gcc-dg-6 gcc-dg-7 gcc-dg-8

DCC_REPO ?= $(CURDIR)
KERNEL_DIR ?= /root/linux-7.1
DCC ?= $(DCC_REPO)/target/release/dcc
JOBS ?= $(shell nproc 2>/dev/null || echo 4)
LOG ?= $(DCC_REPO)/build.log

# MIR rejection is a hard error by default (E0323). Test and kernel-build
# paths explicitly opt back into legacy fallback; set DCC_MIR_FALLBACK=0 on
# the make command line to exercise strict mode here.
DCC_MIR_FALLBACK ?= 1
export DCC_MIR_FALLBACK

all: build test-all kernel-full-build

# dcc 自带的 MemorySanitizer 运行时。`-fsanitize=memory` 发射的是自有 ABI
# （__msan_check_load_N / __msan_poison …），宿主 cc 没有可链接的库，driver
# 按 $DCC_MSAN_RUNTIME → <dcc 同级>/lib/ → <dcc 上级>/lib/ → 源码树 lib/ 查找。
# 与 build 一起产出，避免「编译能过、链接报 undefined reference」。
MSAN_RT := $(DCC_REPO)/lib/dcc_msan_runtime.o

$(MSAN_RT): src/runtime/dcc_msan_runtime.c scripts/build/msan_runtime.sh
	bash scripts/build/msan_runtime.sh "$(MSAN_RT)"

msan-runtime: $(MSAN_RT)

build: $(MSAN_RT)
	cargo build --release

# Tier 0 权威清单见 tests/README.md 第 1.1 节，四条缺一即 Tier 0 不成立：
#   1) cargo build --tests   —— 全部 test target 必须能构建
#   2) cargo test --release  —— 全部 target 通过；由 cargo_test_summary.sh 跑，
#      它额外给出**跨 target 总计**（测试项总数 / 失败 / 忽略）与失败、忽略列表 ——
#      cargo 自己只按 target 各打一行，原先要自己数。退出码仍透传 cargo 的，
#      汇总器不判绿（否则就是新的假绿源）。它自带 -j6 / --test-threads=2 限流，
#      所以这里**不传 JOBS**（本文件默认的 JOBS=$(nproc) 会把机器顶满）；
#      要改并发用 `JOBS=... TEST_THREADS=... make test` 显式覆盖。
#   3) check.sh     —— fixture 门禁本体
#   4) selftest.sh —— 元门禁（证明 3 真的会红）
# 失败即红 —— 不设 `|| true`，不做任何降级。
test:
	cargo build --tests -j6
	DCC_REPO="$(DCC_REPO)" bash scripts/ci/cargo_test_summary.sh
	DCC_REPO="$(DCC_REPO)" bash scripts/fixtures/check.sh
	DCC_REPO="$(DCC_REPO)" bash scripts/fixtures/selftest.sh

# test-all = Tier 0 全量 + tests/fixtures/smoke 端到端冒烟（scripts/ci/test_all.sh 只做薄编排，
# 不复制任何断言逻辑；以前它没有任何调用点，此处接入）。门禁不在这里重复跑。
# 末尾再接入优化档位执行等价门禁：Tier 0 不跑 -O 档位，而优化器的正确性定义恰好
# 是「不改行为」—— 本轮修完的一批静默误编译（死循环/SEGV/截断）全部由它暴露。
opt-eq: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" bash scripts/checks/opt_equivalence.sh

# x86_64 产物的 REX 卫生不变式（以 objdump 为权威）：多余位 = 0，`%ah..%bh` = 0。
# 为什么不只靠 `rex_matrix` 那套穷举矩阵：矩阵只能覆盖能被独立调用的发射点，而表达式
# 发射器（位域/原子/蹦床…）藏在 IR 上下文里。这条门禁扫**产物**，所以任何发射点写坏
# 都会被点名（正是靠它把 42 条存量一次性点名到 0）。
rex-hygiene: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" bash scripts/checks/rex_hygiene.sh

# 交叉后端的字节基线（arm/mips）。`verify` 模式：基线缺失或产物漂移都置红，
# 不允许在 CI 里悄悄重写基线。这个门禁曾经没有任何调用点且实为空跑（夹具路径全部
# 不存在、目标开关写错），现在既修了脚本也接进了这里。
golden-cross: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" bash scripts/checks/arm_mips_golden.sh verify

# P16 软件流水的产物级核对。流水有一类失败是 gcc 差分**查不出来**的：准入闸门被重构
# 弄得永不触发时，产物只是「少优化」，依旧与 gcc 逐字节一致。所以这里用两个独立读数
# 交叉确认：`DCC_PIPE_DUMP` 的接受/拒因记录，与 objdump 比较「默认」和
# `DCC_SSA_OFF=pipe` 同一函数的反汇编。反向对照已验：给 dcc 包一层永久
# `DCC_SSA_OFF=pipe` 后本门禁报 6 项并 exit 1。
pipe-structure: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" bash scripts/checks/pipe_structure.sh

# 自家反汇编（`-S` 读数）的逐字命中率。`# UNKNOWN` 不影响产物，所以没有任何用例会
# 因它变多而红；而 rex_matrix 那 15 个矩阵的判据止于「读回来的名字必须是意图那个」，
# 读不出就没读数。CEILING 必须给**显式数字**：不设时上限等于本次实测值，这条判据
# 就永远不会红。当前值 = 实测 0（指令行分母 390229：-O0 190745 + -O2 199484，全语料
# 读不出 0 条 ⇒ 此后**任何一条** UNKNOWN 都会红）。历史：235 →（补齐反解码器）26 →
# （字符串指令族 STOS/SCAS/CMPS + rdtsc/int3/cwt + 三处 REX 路径重复 take 造成的整页
# 错位）13 → 0 →（合并进来的上游 ifunc 解析器新发 `0f a2` cpuid / `0f 01 d0` xgetbv
# 两形，反解码器没有这两条臂 ⇒ 162）→ 0（补臂，不是抬上限）。降到 0 靠的是五处根因，
# 没有一处是「把名字猜出来」：
#   * ALU `/r` 收敛成一张按位算的表（旧的四份清单同时漏了 adc/sbb）；
#   * MOVSXD 曾把 REX.B 双重施加到 rm ⇒ `rm==4`(SIB) 变成 12 ⇒ 漏读 SIB 与位移 ⇒
#     长度少算 ⇒ 后面整条指令流错位；
#   * x87 D8..DF 按 objdump 逐格对账补齐真名（mod=3 的 512 格 + 内存形 64 格），旧实现
#     打的是 `f???` 占位符；
#   * shift/rotate `/digit` 收敛成一张表（REX 那三份漏了 rcl/rcr，兜底臂打成假助记词
#     `shift`）；
#   * cpuid / `0f 01` 的 mod=3 寄存器形（xgetbv/xsetbv/rdtscp）按 objdump 拼写补进
#     `decode_two_byte`；`0f 01` 其余子命令本仓不发，仍走 `unknown_len` 兜底切长度。
# 本仓的纪律：CEILING 只按当场实测写死，脚本自己会提醒「少了 N 条就砍」。
# 残留清单由脚本自己按字节序列聚合打印，就是待补清单。
# 这条指标有两个盲区，所以脚本里另有一条每函数指令条数探测器（详见脚本注释）：
# 错位之后读出来的是**有名字**的假指令（实测残渣 `fmuls 99(%rcx)`、`movsxd (%r12)`），
# `# UNKNOWN` 一条都不报；`f???`、`shift` 这类有名无实的占位符同样是计数盲区。
disasm-cov: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" LEVELS="0 2" CEILING=0 bash scripts/checks/disasm_coverage.sh

test-all: test
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" bash scripts/ci/test_all.sh
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" bash scripts/checks/opt_equivalence.sh
	$(MAKE) rex-hygiene
	$(MAKE) pipe-structure
	$(MAKE) disasm-cov
	$(MAKE) golden-cross
	$(MAKE) torture-all

torture-setup:
	bash scripts/upstream/setup_torture.sh

# 安装本地 git 钩子（当前只有 pre-commit：gcc.c-torture -O0 fail 必须为 0）。
# 判据看 scripts/hooks/pre-commit 的头注释，这里不重述；它不代替 `make test`。
# 四档全量的 torture 归 `make torture-all`（test-all 末尾会调用），钩子只跑 -O0：
# 把 29 分钟的档位扫描塞进每次提交，结果是所有人都去加 --no-verify。
hooks:
	bash scripts/hooks/install.sh

torture: build torture-setup
	bash scripts/upstream/torture_test.sh all

# 四档（-O0/-O1/-O2/-O3）全语料。提交钩子只跑 -O0，这一档是它的超集，
# 由 `make test-all` 收尾调用。
torture-all: build torture-setup
	LEVELS="0 1 2 3" JOBS="$(JOBS)" bash scripts/upstream/torture_test.sh all

kernel-full-build: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" KERNEL_DIR="$(KERNEL_DIR)" JOBS="$(JOBS)" LOG="$(LOG)" bash scripts/kernel/full_build.sh

kernel-full-check: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" KERNEL_DIR="$(KERNEL_DIR)" bash scripts/kernel/full_check.sh

clean-cache:
	bash scripts/ci/cleanup_disk.sh --all

# gcc vs dcc 基准：运行时 / 编译期 / 体积。测试程序默认放在
# tests/bench/turing_machine（首次运行自动浅克隆，已 gitignore），结果落 bench-results/。
# 报告由 bench_report.sh 用纯 bash 渲染，不依赖 python。
# 宿主有降频时务必绑核：make bench PIN_CPU=2
bench: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" PIN_CPU="$(PIN_CPU)" \
	  bash scripts/perf/bench_vs_gcc.sh

# SQLite amalgamation 基准（编译期 + 运行时）。源码默认放 tests/bench/sqlite
# （首次运行自动下载 amalgamation，已 gitignore）；已有源码用
# SQLITE_DIR=/root/sqlite-src-3540100 make bench-sqlite
bench-sqlite: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" PIN_CPU="$(PIN_CPU)" \
	  SQLITE_DIR="$(SQLITE_DIR)" COMPILE_ROUNDS="$(COMPILE_ROUNDS)" \
	  RUN_ROUNDS="$(RUN_ROUNDS)" bash scripts/upstream/bench_sqlite.sh

bench-all: bench bench-sqlite

# SQLite -O0..-O3 四档编译期回归门禁：相对 5fdc69e9 文档基线各档不得超 10%。
# 源文件可用 SQLITE_C=<sqlite3.c> 覆盖；中位数 3 轮，只认 PASS/FAIL。
check-sqlite-compile: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" SQLITE_C="$(SQLITE_C)" \
	  bash scripts/upstream/check_sqlite_compile_perf.sh

# SQLite speedtest1 -O2 运行时回归门禁（交错中位数 + Verification Hash）。
check-sqlite-runtime: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" SQLITE_SRC="$(SQLITE_SRC)" \
	  bash scripts/upstream/check_sqlite_runtime_perf.sh

# 渲染件写到 docs/reports/dcc-gcc-bench-report.md（入仓）；原始样本在 bench-results/（gitignore）。
bench-report:
	DCC_REPO="$(DCC_REPO)" REPORT_OUT="$(REPORT_OUT)" bash scripts/perf/bench_report.sh

# ── gcc.dg 套件拆分 (解决单跑太久、中间无输出) ──
# 把 gcc.dg 套件按文件号均匀切成 8 片, 每片是一个可独立运行/调试的
# 测试单元 (compile + run 各取该片)。用法:
#   make gcc-dg-3          # 只跑第 3/8 片
#   make gcc-dg            # 顺序跑全部 8 片, 各落 dg-<N>.log
# 单片落盘日志: dg-<N>.log (compile 段 + run 段)。
# 注: 用显式目标而非模式规则, 避免 GNU Make 把 gcc-dg-<N> 误匹配到内置隐含规则。
gcc-dg-1: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 1/8 2>&1 | tee dg-1.log
gcc-dg-2: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 2/8 2>&1 | tee dg-2.log
gcc-dg-3: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 3/8 2>&1 | tee dg-3.log
gcc-dg-4: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 4/8 2>&1 | tee dg-4.log
gcc-dg-5: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 5/8 2>&1 | tee dg-5.log
gcc-dg-6: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 6/8 2>&1 | tee dg-6.log
gcc-dg-7: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 7/8 2>&1 | tee dg-7.log
gcc-dg-8: build
	DCC="$(DCC)" DCC_REPO="$(DCC_REPO)" JOBS="$(JOBS)" \
	  bash scripts/upstream/gcc_dg_test.sh all --shard 8/8 2>&1 | tee dg-8.log

gcc-dg: build
	@for n in 1 2 3 4 5 6 7 8; do \
	  $(MAKE) gcc-dg-$$n || true; \
	done

bootstrap: build
	DCC="$(DCC)" bash scripts/build/bootstrap.sh
