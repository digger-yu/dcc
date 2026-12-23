# DCC 性能模型 (第一性原理)

## 目标

在 ubuntu-latest 免费 runner 上 (2 cores, 7GB), 用 `defconfig -O2` 编 linux 7.1 内核:
- GCC: 30-60 分钟 (cold), 15-30 分钟 (warm)
- DCC: 目标 < 30 分钟 cold, < 15 分钟 warm

## 加速来源 (理论)

```
T_dcc = T_gcc / (S_macro * S_header * S_type * S_opt * S_dbg * S_codegen * S_io)
```

各因子:

| 因子 | 含义 | DCC 加速 | 理由 |
|------|------|----------|------|
| S_macro | 宏不重解析 | 2-5x | 宏 = AST 节点插入,不再走 lexer/parser |
| S_header | Header 缓存 | 3-10x | mmap 共享的全局类型表 |
| S_type | 跨 TU 类型共享 | 2-4x | typedef/struct 全局一致,无需重复定义 |
| S_opt | 按需优化 | 2-3x | 只跑已知收益高的 pass,跳过 LLVM 风格的多 pass |
| S_dbg | 调试信息直出 | 1.5-2x | AST 留类型,直接 emit DWARF |
| S_codegen | 并行代码生成 | 2x | `-O2+` 函数级 `std::thread` worker 池；`DCC_NO_PARALLEL=1` 可关 |
| S_multifile | 多文件并行编译 | N/core | `dcc -c a.c b.c ... -j<N>` work-stealing；内置链接器多源并行编译 |
| S_incr | 增量编译 (源哈希缓存) | 10-100x (hit) | `-fcached` 跳过未变更文件的预处理/解析/codegen；仅 stat + hash 对比 |
| S_io | mmap 输入 | 1.2-1.5x | `src/mmap_io.rs` 零拷贝读源（ADR-006） |
| S_pp | 预处理输出精简 | 3.4x | 阶段3移除注释+跳过空行, 343K→100K 行 |

**理论上限**: 36-180x 加速。但实际受限于:
- 磁盘 IO (kernel 编译大头是 -j 时的 IO 抖动)
- 链接阶段（默认交宿主 `ld`；`-fbuiltin-linker` 走自研 ELF 链接器，吞吐尚未成为优势）
- make 的 fork/exec 开销

**现实预期**: 3-10x 加速, 即 DCC 编内核 < 6-10 分钟 warm。

> 该预期是 2024 年的推演，**已被实测取代**：下面「本轮实测」各轮 `--check` 的 median 比率
> 为 ×0.976–×1.016，即同机同旗标下与 GCC 基本持平。本节保留为理论上限推导，不作承诺；
> 当前真实读数以下文 `scripts/baselines/perf.json` 与 `perf_raw/` 为准。

## 实际测量 (Linux 6.1 init/main.c)

| 指标 | GCC 13.2 | DCC v0.1 | 比率 |
|------|----------|----------|------|
| 预处理行数 | 99,124 | 100,831 | 1.02x |
| 预处理字节 | 2.8 MB | 4.3 MB | 1.5x |
| 空行数 | 0 | 0 | — |
| 注释行数 | 0 | 0 | — |
| 预处理时间 | — | 0.72s | — |
| lib/vsprintf.c -fsyntax-only | — | 0 error, 无 OOM | — |

## 峰值内存优化

- **解析阶段**: 预处理输出字符串 ~4.3MB
- **解析后**: `drop(preprocessed)` 立即释放, codegen 阶段不再占用
- **节省**: ~8MB 峰值内存 (原为 ~12MB)

## 类型错误恢复

- **原则**: 编译器应当能从缺失的类型定义中恢复
- **实现**: 未知标识符在类型上下文中降级为 `int` + warning
- **效果**: `devicetable-offsets.c` 等内核辅助文件通过编译

每个 PR 触发 `bench-free` job:
1. 浅克隆 linux-7.1
2. defconfig
3. `make HOSTCC=... vmlinux` 三次: GCC baseline / DCC cold / DCC warm
4. 写 summary 到 GitHub Step Summary
5. 与历史 PR 对比, 退化 > 20% 自动开 issue

## 关键指标 (KPI)

| 指标 | 目标 | 监控 |
|------|------|------|
| 内核编译时间 (warm) | < GCC/2 | GitHub Actions 趋势 |
| 二进制大小 (a.out) | 跟 GCC 同档 | CI artifact |
| 错误诊断 LOC | 每条 < 200 字符 | `tests/targets/errors.rs` snapshot；码表 [diagnostics.md](diagnostics.md) |
| 自举差 (dcc1 vs dcc2 字节差) | = 0 | CI diff |

### 本轮实测 (2026-11-25, R=15, `--check`)

基线写入 `scripts/baselines/perf.json`（raw: `perf_raw/20261125T184402`）后，在同一构建树、
同一冻结配置上以 `--check` 复跑 15 轮；判据为 median 比率 + 成对符号检验，RSS 逐档核对。

| 编译单元 | -O0 (ms) | -O1 (ms) | -O2 (ms) |
|----------|---------:|---------:|---------:|
| fs/open.i | 2789.4 | 2899.4 | 4539.5 |
| kernel/sched/core.i | —（该档不可编译） | 8883.6 | 21901.2 |
| kernel/sched/fair.i | 5674.5 | 6305.5 | 14243.8 |
| mm/memory.i | — | 4978.8 | 15123.5 |
| mm/page_alloc.i | 3947.5 | 4427.9 | 9405.5 |
| net/core/dev.i | — | — | 27120.7 |

14 个可比档全部 PASS：median 比率 0.992–1.016，符号检验 p 0.035–1.000，RSS 偏差 < 0.1%。
4 个 `-O0` 档因 `impossible constraint in 'asm'`（`i` 立即数约束绑到非常量，详见
`errors.tsv`）不可编译——基线与本轮一致，按判据跳过。结论：`PASS: 性能基线未退化`
（`PERF_CHECK2_RC=0`，raw: `perf_raw/check-20261125T192814`）。

### 本轮实测 (2026-11-26, R=15, `--write` → `--check`)

`void *` 步长修复（报告 第 8.18 节）把编译器换成了新的冻结产物（sha256 `4f9cd194…`），基线因此
重建：先 `--write` 冻结 15 轮（raw: `perf_raw/20261126T101223`，`config_sha256 fdc6ac16…`
与上一版一致，说明构建配置未动），紧接着在同一构建树、同一机器状态上 `--check` 复跑 15 轮
（raw: `perf_raw/check-20261126T110112`），判据同前。

| 编译单元 | -O0 (ms) | -O1 (ms) | -O2 (ms) |
|----------|---------:|---------:|---------:|
| fs/open.i | 2851.5 | 2987.8 | 4676.1 |
| kernel/sched/core.i | — | 9032.6 | 22714.7 |
| kernel/sched/fair.i | 5768.1 | 6503.9 | 14655.0 |
| mm/memory.i | — | 5062.4 | 15500.2 |
| mm/page_alloc.i | 4011.1 | 4517.3 | 9671.4 |
| net/core/dev.i | — | — | 27728.4 |

14 个可比档全部 PASS：median 比率 0.976–1.001，符号检验 p 0.001–1.000，RSS 最大偏差 3.1%
（`fair.i -O0` 从 574 MB 降到 556 MB）。4 个不可编译档（`core`/`memory`/`dev` 的 `-O0`
与 `dev` 的 `-O1`）与上一轮相同，按判据 SKIP。结论：`PASS: 性能基线未退化`
（`CHECK_RC=0`）。

`--audit-cc1` 收口与 #127 重链（报告 第 8.21 节）之后，同一冻结 dcc（`bin/dcc-kernel`，md5
`5468af9f…`）又在空载机器上复跑一轮 `--check`（R=15，raw:
`perf_raw/check-20261126T172419`）：14 个可比档 median 比率 ×0.977–×0.998（全部快于
基线），RSS 最大偏差 0.54%，4 个不可编译档与基线完全一致。结论同上：
`PASS: 性能基线未退化`（`CHECK_RC=0`）。

### 本轮实测 (2026-12-02, R=15, `--write` → `--check`)

`E0311`（`"i"` 操作数的常量链断在内联临时量上）修好后，**冻结 `.i` 的 18 档全部可编译**，
基线整体重建：`--write`（raw: `perf_raw/20261202T130133`，`dcc_sha256 eca31826f33e`，
`config_sha256 fdc6ac16…` 与前几轮一致 ⇒ 构建配置没动，`status=MEASURED`、`errors={}`）
之后紧接着 `--check`（raw: `perf_raw/check-20261202T141655`），判据同前。

| 编译单元 | -O0 (ms) | -O1 (ms) | -O2 (ms) |
|----------|---------:|---------:|---------:|
| fs/open.i | 1533.8 | 1694.0 | 2646.2 |
| kernel/sched/core.i | 4984.4 | 6784.6 | 14081.2 |
| kernel/sched/fair.i | 3122.8 | 4318.9 | 10690.8 |
| mm/memory.i | 3319.5 | 4457.3 | 14410.7 |
| mm/page_alloc.i | 2469.0 | 3327.5 | 8196.6 |
| net/core/dev.i | 5709.6 | 7354.8 | 16826.8 |

**18/18 档 PASS，`== perf check: 0 failed, 0 skipped`**：median 比率 ×0.986–×1.008，
RSS 18/18 PASS。原来一直 SKIP 的四格（`core.i`/`memory.i`/`dev.i` 的 `-O0` 与 `dev.i -O1`）
现在是可比项：×0.993 / ×1.000 / ×0.999 / ×0.991。

⚠ 与前几轮的数字**不可跨基线比较**：这一版 dcc 本身就比 11-26 的冻结产物快一倍上下
（`fs/open.i -O0` 2851.5 → 1533.8 ms，与第 8 节的 ×0.53 对得上），差额是编译器提速，不是
机器状态变化。

**12-02 当天晚些时候，`net/core/dev.o -O1` 的源码级 `E0311` 也关掉了。**先前的判读
（`nf_hook` 的 `__inl15440$_key` 是「另一处缺口」）不准确：kbuild 的 `dcc-kernel-cc.sh`
默认走 11-26 的冻结副本 `bin/dcc-kernel`，而那枚旧二进制没有本轮的常量初值链修复。
用 `net/core/.dev.o.cmd` 的同一组旗标直接喂新 dcc，`dev.c -O1` 当场编过；把冻结副本
原子替换为新产物（`sha256 e252fbd4…`）后，`make KCFLAGS=-O1 net/core/dev.o` 实测 rc=0，
随后已把对象恢复成默认档（`.cmd` 里无 `KCFLAGS`）。

替换前还撞到新产物在 `scripts/mod/modpost.c` 报 `E1194: increment of read-only
parameter 'patterns'`：`const char *const patterns[]` 退化后的指针本身不带 `const`，
旧口径误把 `*const` 记成形参顶层 qualifier（C11 6.7.6.3p15）。修正后 host tool 也编过。
⚠ 因此 `perf.json` 里的 `dcc_sha256 eca31826…` 是重录当时的值：新产物只多了这一处解析
修正，`--check` 的判据不读该字段。当晚 `R=15 PERF_INPUT_FILTER=net/core/dev.i --check`
读到 ×1.040–1.061（p=0.000），但把 HEAD（只有常量链修复、无解析修正）的二进制与
新产物交替各编 5 次 `dev.i -O0`，中位数 5985 ms vs 5975 ms —— **两枚二进制同速**，
那 4–6% 是基线录制后 9 小时的机器状态漂移，不是这处修正的代价（判据 2% 容差在跨时段
比较时本就偏紧）。要用当天的判据，需在同一个时段重录。

### 第 9 节 收尾审计的用户态读数（2026-11-26/27）

**torture 60 的 `-O2/-O0` 比**（R=3，取中位；`scripts/upstream/torture_ratio.sh`）：final
1006 ms → 1084 ms = **×1.08**，HEAD（`7f9794b8`）3968 ms → 4045 ms = ×1.02。两腿都远低于
第 9 节 的 2.3× 门。注意总时间不能跨二进制比较：HEAD 参考二进制 90 MB（带 debuginfo），
60 个进程的启动开销把总时间抬高约 3 倍；能比的是比值。

**分配器份额**（`perf record -e cpu-clock`，`-s comm,symbol` 的 dcc self-time 归属，R=20）。
这是 第 2.1 节 两个 KPI 的实测值，两种语料口径差 20–50 倍，判据必须按内核 TU 口径读：

| 语料 | 二进制 | malloc 家族 | clone+drop |
|---|---|---:|---:|
| torture60，逐进程 | HEAD | 1.20%（user 4.20%） | 0.05%（0.18%） |
| torture60，逐进程 | final | 2.83%（8.48%） | 0.51%（1.54%） |
| torture60，单进程批 | HEAD | 0.64%（2.23%） | 0.03%（0.10%） |
| torture60，单进程批 | final | 2.39%（5.70%） | 0.49%（1.18%） |
| `fs/open.i -O2`×3 | HEAD | **51.30%**（53.82%） | 10.86%（11.39%） |
| `fs/open.i -O2`×3 | final | **52.28%**（54.28%） | **11.40%**（11.83%） |

**12-02 复测更正（这一格以前读的是残样）**：上表 `fs/open.i` 的两行是在该 TU
「跑到诊断点就退出」的残样上量的——这几天内核 TU 根本编译不过，3.59 M 次分配只是
完整编译（85.4 M 次）的 4%。内核 TU 打通后（`docs/design/alloc-arena-interning-plan.md` §8.10），
同口径（perf self-time，R=10）实读：malloc 家族 **71.53%**（user 72.54%）、
clone+drop **7.86%**；同机同旗标下，当前二进制相对 11-26 基线二进制墙钟 **×2.78**、
分配次数 **×1.73**。⇒ 结论方向不变（未达标）。那两格「×2.78 / ×1.73」后来查明是
`implicit_builtins::rewrite` 每个函数体整份克隆保护集（O(N²)，11-27 的大提交引入）造成的
自身退化，已修：修后同一 TU 3.95 s、43.2 M 次、malloc 家族 51.38%、clone+drop 10.66%
（见 `docs/design/alloc-arena-interning-plan.md` §8.11），即**回到 11-26 基线的水平**；基线那两格（51.30%/10.86%）是老二进制 R=3 的记录，老二进制已 strip
（无符号表）⇒ 无法同机复测份额，只能与墙钟/分配次数（可对比）一起看。

按内核 TU 口径，两个 KPI（≤18% / ≤5%）**未达标**，且重构前后基本未动。另需说明：第 2.1 节/第 5.13 节
引用的「现状 27%/11%」是 perf 报告第一/第三行（`SipHasher::write` 27.87%、`do_user_addr_fault`
10.84%）的误读，同一文件里真实 malloc 家族只有 0.53 pts、clone+drop 0.06 pts（报告 第 8.23.4 节）；
真实起点按内核 TU 口径是 51%/11%。

W11–W16 实际拿到的是「`_int_malloc` 单次成本」的改善（同为 `fs/open.i`，move 腿
7 578 样本 → clone 腿 2 696）与总体 ×1.018–×1.048 CPU，不是份额。要降份额需 arena +
`Type` interning，已作为后续工作项写入方案 第 9.1.1 节/第 9.1.2 节；该两项的落地设计见
`docs/design/alloc-arena-interning-plan.md`（分配策略：arena + interning，
带实测尺寸表与 P0–P5 阶段判据）与 `docs/design/cross-block-regalloc-plan.md`
（跨块寄存器分配器，带 R1–R6 阶段与失败形态清单）。

**启动门禁**：gate 档（未压缩 cpio）在 #127 上 87 s 到达 `/init`，无 stack guard page/panic
（`1 passed, 0 skipped, 0 failed`）；target 档（`debug_pagealloc=on` + gzip initramfs）在 #127
上 90 s 到达 `/init`，init 依次打印 `proc`/`sys`/`uname` 后正常 reboot；判据已硬化为
「必须出现 init 收尾标记」（报告中 第 8.23.2 节 记录了第一次因陈旧 initramfs 而假 PASS 的教训）。

**kselftest**：#127 上 8 个 collection 串行复跑，栈类 crash 为零。完成的 7 个共 **55 ok / 1 not ok**，
唯一失败是 `breakpoints/step_after_suspend_test # exit=1`，与 #126 逐字相同，已定性为上游
qemu/KVM 环境问题。rseq 在 2 vCPU 上 scale-bound：三次尝试（`-o 1200` / `-o 3300` / `-o 4800`）
分别被切在 test 2 / test 6 的 1 967 of 2 048 / test 2，最好的那轮 5 ok / 0 not ok；其 test 9
另撞上游 `kernel/entry/common.c` 锁递归缺陷（`f8184588`，未在本树），属环境事实而非编译器
产出（报告 第 8.23.6 节）。

### 本轮实测 (2026-12-09, R=15, `--check`)

12-04～12-09 的优化重构把 `-O0/-O1` 的墙钟与峰值 RSS 抬了起来。按与 12-03 基线同协议
（`PERF_JOBS=6`、`shard=tu`、`R=15`）跑 `--check`，一开始 **25 档判红**；根因两处，修完
后 **18/18 PASS**（`== perf check: 0 failed, 0 skipped`，raw:
`perf_raw/check-checkfix3-20261209T175709`）。

两处根因都在「快路径该在多大规模上生效」这一层：

1. **预处理 token 快路径没有规模上限**（`1a55e0af`/`fe02ab44` 引入）。`.i` 整份被当作
   一个 active 块送进 `try_lexical_expand`（`emit_expanded_source` 只在 `#` 指令边界
   切块），`mm/memory.i` 的 5.3 MB 块物化成 ~1.36 M 个 token（每个带 `String` +
   `HashSet`）：预处理 0.10 s / 27 MB → 0.41 s / 100 MB，进程峰值 202 MB → 331 MB，
   而整块只查一次展开缓存，拿不到任何复用收益。现在超过 64 KiB 的块交回旧文本路径
   （`TOKEN_PATH_MAX_BLOCK`，`DCC_PP_TOKEN_MAX` 可覆盖）；`macro_tokens::expand` 另加
   131 072 token 的输出上限，超限回落（两条路径语义等价）。
2. **`-O1` 的显式 `inline` 展开没有档位预算**（`807b502b` 让 `-O1` 也展开显式 inline，
   bcp-1.c / 990208-1.c 的正确性押在它上面）。它沿用 `-O2` 的 200 节点语句预算，内核 TU
   上一个 `-O1` 多出 ~2.3 万次内联：`.text` +30%、opt 阶段 +2.2 s / +45 MB。现在
   `-O1` 的非强制调用点单独一档：语句位置 12 节点、单点 48 节点
   （`INLINE_COST_LIMIT_STMT_O1` / `INLINE_COST_LIMIT_SINGLE_SITE_O1`，量级≈ gcc 的
   `early-inlining-insns`），`always_inline`/`flatten` 不受限。

同机交替（12-02 的 `bin/dcc-kernel` vs 本轮产物，R=5，取中位）：

| 编译单元 | 档 | 12-02 (ms / MB) | 本轮 (ms / MB) | 时间比 |
|---|---|---|---:|---:|
| fs/open.i | -O0 | 1541 / 203 | 1504 / 202 | ×0.98 |
| mm/memory.i | -O1 | 4459 / 272 | 4164 / 277 | ×0.93 |
| net/core/dev.i | -O1 | 7302 / 379 | 6748 / 390 | ×0.92 |
| kernel/sched/core.i | -O2 | 13335 / 732 | 8696 / 423 | ×0.65 |

其余 `-O1` 档与全部 `-O2` 档都快于 12-02（`-O2` 的时间/RSS 大幅下降主要来自单 TU
并行发码改为 opt-in）；`-O1` 的 `.text` 比 12-02 小 5%。`make opt-eq` 报的 5 条 OPT-DIFF
（`c_enum.c -O3`、`c_nested_loops_run.c -O2/-O3`、`c_uint64_to_double_rounding.c
-O2/-O3`）在 12-02 二进制上逐条复现，属存量缺陷，与本轮改动无关。

### 2026-12-16 编译期门禁与 P0–P4 性能整改

- **P0 门禁**：`scripts/upstream/check_sqlite_compile_perf.sh` 从单一 `-O2` 扩为 `-O0..-O3`
  四档，按文档基线 `5fdc69e9` 的每档 dcc/gcc 比值做同机同档 gcc 标定，并输出
  `DCC_PHASE_TIMES=1` 的 preprocess/parse/optimize/codegen 分阶段读数；新增
  `scripts/upstream/check_sqlite_runtime_perf.sh`（`make check-sqlite-runtime`）校验
  speedtest1 `-O2` 的交错中位数比值与 Verification Hash。
  最终四档编译期中位数：O0 2445 / O1 5959 / O2 9923 / O3 10439 ms，全部 PASS；
  speedtest1 `-O2`：gcc 4158 ms vs dcc 7474 ms（比值 1.797，基线 2.15），哈希一致 PASS。
- **P1 SSA/regalloc**：`plan_for` 在无候选/无局部时提前返回，跳过 liveness、跨调用与
  call-site 全函数扫描；`definitely_assigned` 延迟到第一个真正需要该判据的候选；
  `compute_splits` 对空位置表跳过 `reserved_names` 扫描。
- **P2 内联**：`function_inline` 的内联表改为先扫描原始模块事实/调用点，再只克隆真正
  被直接调用目标的函数体快照；无强制内联定义的 TU 跳过第二轮全表遍历。
- **P3 MIR**：保持 `DCC_MIR` 显式 opt-in；环境变量读取改为 `OnceLock`，结构准入在
  AST 克隆前完成；图着色简化阶段改为低度集合 + 惰性 spill 堆，保持原选择顺序的同时
  去掉最坏 O(V²) 的重复扫描。
- **P4 运行时代码**：x86_64 SysV 调用中，8 字节标量栈实参若为有符号 imm32 内的整型/
  字符常量，直接发 `movq $imm, off(%rsp)`，不再先物化到 `%rax` 再存一次；同时修复
  IPA 常量特化克隆取到同名前置原型（无体）导致产物留下 `undefined reference` 的缺陷；
  巨型 amalgamation TU 与 `-O3` 下禁止特化克隆再内联（小克隆在普通 TU 仍可内联以折掉
  常量分支），避免 SQLite 代码体与编译期膨胀。
