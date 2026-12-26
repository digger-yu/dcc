#!/bin/bash
# Note: do not default DCC_MIR_FALLBACK=1 here (see bench_sqlite.sh): the
# benchmark must measure the default unified SSA->MIR pipeline.
# scripts/perf/bench_vs_gcc.sh — gcc 与 dcc 的运行时 / 编译期 / 体积基准
#
# 为什么要交错测量而不是连续跑同一份产物:
# 宿主存在降频与邻居噪声, 同一二进制单次运行在 0.27s ~ 0.68s 之间摆动 (实测)。
# 串行测法 (hyperfine 一类) 会把这段漂移整段算在"当时正在跑的那个配置"头上,
# 于是同一颗编译器能得出 2x 差异的假结论。这里每一轮把所有配置各跑一次,
# 且轮转顺序, 漂移对每个配置等量分摊; 报告只用**中位数**。
#
# 口径:
#   * 运行时样本 = 同一二进制重复 REPEAT 次 (默认 10), 单样本 ~1-3s,
#     bash 内建 time 计时, 不额外 fork, 3 位小数 (1ms) 分辨率足够。
#   * 编译期样本 = 同一 TU 连续编译 COMPILE_REPEAT 次 (默认 5), 摊薄进程启动。
#   * 硬件计数器 (perf) 仅在 PMU 可见时采集; 读数为 0 视为不可用, 报告如实标注。
#   * 正确性: 四个用例的输出 MD5 必须与 gcc -O0 完全一致, 否则 exit 1。
#
# 用法:
#   bash scripts/perf/bench_vs_gcc.sh              # 默认 4 配置 x 12 轮
#   PIN_CPU=2 ROUNDS=20 bash scripts/perf/bench_vs_gcc.sh
#   TM_DIR=/path/to/turing_machine bash scripts/perf/bench_vs_gcc.sh
# 产出: bench-results/ (metadata.txt, configs.tsv, runtime_summary.tsv, ...)
#       渲染件由 bench_report.sh 写到 docs/reports/dcc-gcc-bench-report.md
set -o pipefail

REPO=${DCC_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
RESULTS_DIR=${RESULTS_DIR:-$REPO/bench-results}

TM_DIR=${TM_DIR:-$REPO/tests/bench/turing_machine}
TM_REPO=${TM_REPO:-https://github.com/dinesh-GDK/turing_machine}
TM_MAIN=${TM_MAIN:-main.c}

REPEAT=${REPEAT:-10}
ROUNDS=${ROUNDS:-12}
COMPILE_REPEAT=${COMPILE_REPEAT:-5}
COMPILE_ROUNDS=${COMPILE_ROUNDS:-15}
PERF_EVENTS=${PERF_EVENTS:-cycles,instructions,cache-references,cache-misses,branches,branch-misses,task-clock}

# 基准负载：busy beaver 5 (停机步数 47176870), 以链表指针追逐为主
BENCH_CARD=${BENCH_CARD:-cards/bb5.txt}
BENCH_TAPE=${BENCH_TAPE:-tapes/bb.txt}
BENCH_MAX=${BENCH_MAX:-999999999}

# 正确性用例: name:card:tape:max_steps
CORRECTNESS_CASES=(
    "bb3:cards/bb3.txt:tapes/bb.txt:1000"
    "bb4:cards/bb4.txt:tapes/bb.txt:100000"
    "unary_add:cards/unary_addition.txt:tapes/unary_addition.txt:1000"
    "bb5:cards/bb5.txt:tapes/bb.txt:999999999"
)

die() { echo "error: $*" >&2; exit 1; }

# 绑核: 直接以 taskset 重入本脚本, 子进程继承亲和性。
# 为什么不在每条命令前加 taskset: 那样每个样本多一次 fork+exec (~2ms), 对 85ms
# 的样本是 2% 的固定开销; 而重入后 shell 自身与所有被测进程都已在同一核上。
PIN_CPU=${PIN_CPU:-}
if [ -n "$PIN_CPU" ] && [ -z "${_BENCH_PINNED:-}" ] && command -v taskset >/dev/null 2>&1; then
    export _BENCH_PINNED=1
    export _BENCH_ORIG_CPUS _BENCH_VISIBLE_CPUS
    _BENCH_ORIG_CPUS=$(awk '/^Cpus_allowed_list:/ {print $2}' /proc/self/status)
    # 绑核后 `nproc` 会报 1（它跟着亲和性走），所以可用核数必须在 re-exec 前取
    _BENCH_VISIBLE_CPUS=$(nproc 2>/dev/null || echo '?')
    exec taskset -c "$PIN_CPU" bash "$0" "$@"
fi

# 编译阶段还原满核: dcc 是多线程编译器, 绑单核测出来的「编译慢」是被剥夺并行度的
# 结果而不是编译质量; gcc 单线程, 还原满核不影响它, 两边仍公平。
UNPIN_CMD=()
if [ -n "${_BENCH_PINNED:-}" ] && [ -n "${_BENCH_ORIG_CPUS:-}" ]; then
    UNPIN_CMD=(taskset -c "$_BENCH_ORIG_CPUS")
fi

# --- 前置检查 ---------------------------------------------------------------
[ -x "$DCC" ] || die "dcc 不可执行: $DCC (先 cargo build --release, 或设 DCC=...)"
command -v gcc >/dev/null 2>&1 || die "gcc 不在 PATH"

if [ ! -f "$TM_DIR/$TM_MAIN" ]; then
    echo "== 未找到测试程序 $TM_DIR/$TM_MAIN, 尝试浅克隆 turing_machine =="
    mkdir -p "$(dirname "$TM_DIR")" || die "无法创建 $TM_DIR 的父目录"
    git clone --depth 1 "$TM_REPO" "$TM_DIR" >/dev/null 2>&1 \
        || die "克隆失败 ($TM_REPO); 可用 TM_DIR=/path/to/turing_machine 指定现有副本"
fi
[ -f "$TM_DIR/$TM_MAIN" ] || die "$TM_DIR/$TM_MAIN 不存在"

# --- 配置清单 ---------------------------------------------------------------
# 四档全测（用户要求，不再只跑 O0/O2）：每个编译器各 O0..O3。
# 顺序按「档位优先、编译器交错」排列，轮转取中位数时相邻样本分布在不同编译器上。
CONFIG_NAMES=("gcc-O0" "dcc-O0" "gcc-O1" "dcc-O1" "gcc-O2" "dcc-O2" "gcc-O3" "dcc-O3")
CONFIG_CC=("gcc" "$DCC" "gcc" "$DCC" "gcc" "$DCC" "gcc" "$DCC")
CONFIG_FLAGS=("-O0" "-O0" "-O1" "-O1" "-O2" "-O2" "-O3" "-O3")
NCONF=${#CONFIG_NAMES[@]}

# 只清本脚本自己的产物, 保留兄弟负载的数据 (sqlite/ 由 bench_sqlite.sh 写)。
# 以前是整目录 rm -rf, 结果 `make bench` 会把刚跑完的 SQLite 数据一起删掉, 报告里那一节
# 就凭空消失, 且看不出来是「没跑」还是「被删了」。
mkdir -p "$RESULTS_DIR"
for entry in "$RESULTS_DIR"/*; do
    [ -e "$entry" ] || continue
    case $(basename "$entry") in
        sqlite) continue ;;
    esac
    rm -rf "$entry"
done
mkdir -p "$RESULTS_DIR"/{binaries,assembly,size,correctness,perf,hyperfine,compile} \
    || die "无法创建 $RESULTS_DIR"

: > "$RESULTS_DIR/configs.tsv"
for ((i = 0; i < NCONF; i++)); do
    printf '%s\t%s\t%s\n' "${CONFIG_NAMES[$i]}" "${CONFIG_CC[$i]}" "${CONFIG_FLAGS[$i]}" \
        >> "$RESULTS_DIR/configs.tsv"
done

echo "== 编译 =="
CFG_BIN=()
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    cc=${CONFIG_CC[$i]}
    flags=${CONFIG_FLAGS[$i]}
    bin="$RESULTS_DIR/binaries/$name"
    CFG_BIN[$i]=$bin

    # shellcheck disable=SC2086 # flags 需要分词
    ( cd "$TM_DIR" && "$cc" $flags "$TM_MAIN" -o "$bin" ) \
        > "$RESULTS_DIR/${name}.compile.log" 2>&1 \
        || die "$name 编译失败 (见 $RESULTS_DIR/${name}.compile.log)"

    # shellcheck disable=SC2086
    ( cd "$TM_DIR" && "$cc" $flags -S "$TM_MAIN" -o "$RESULTS_DIR/assembly/$name.s" ) \
        > /dev/null 2>&1 \
        || die "$name 生成汇编失败"

    size "$bin" > "$RESULTS_DIR/size/$name.txt" 2>/dev/null || true
    nm -S --size-sort "$bin" > "$RESULTS_DIR/size/${name}_symbols.txt" 2>/dev/null || true

    insn=$(grep -cE '^[[:space:]]+(mov|add|sub|push|pop|call|jmp|je|jne|jg|jl|jle|jge|cmp|lea|xor|ret|test|set|imul|idiv|shr|shl|and|or|not|neg|inc|dec|nop|ud2|cdq|cqto|movs|pxor|movups|mul|div|sal|sar)' \
        "$RESULTS_DIR/assembly/$name.s" || true)
    lines=$(wc -l < "$RESULTS_DIR/assembly/$name.s")
    printf 'total_lines=%s\ninstruction_count=%s\n' "$lines" "${insn:-0}" \
        > "$RESULTS_DIR/assembly/${name}_stats.txt"

    echo "  $name: ${lines} 行汇编, ~${insn:-0} 条指令"
done

# --- 正确性 -----------------------------------------------------------------
echo "== 正确性 =="
declare -A HASH
FAILED=0
for spec in "${CORRECTNESS_CASES[@]}"; do
    IFS=':' read -r case_name card tape max_steps <<< "$spec"
    for ((i = 0; i < NCONF; i++)); do
        name=${CONFIG_NAMES[$i]}
        out="$RESULTS_DIR/correctness/${name}_${case_name}.txt"
        "${CFG_BIN[$i]}" -c "$TM_DIR/$card" -t "$TM_DIR/$tape" -m "$max_steps" > "$out" 2>&1 || true
        HASH["${case_name}_${name}"]=$(md5sum "$out" | cut -d' ' -f1)
    done
done

SUMMARY="$RESULTS_DIR/correctness/summary.txt"
{
    echo "Correctness Verification Summary"
    echo "================================"
    echo ""
} > "$SUMMARY"

for spec in "${CORRECTNESS_CASES[@]}"; do
    IFS=':' read -r case_name card tape max_steps <<< "$spec"
    ref=${HASH["${case_name}_gcc-O0"]}
    status=PASS
    for ((i = 0; i < NCONF; i++)); do
        [ "${HASH["${case_name}_${CONFIG_NAMES[$i]}"]}" = "$ref" ] || status=FAIL
    done
    echo "Test Case: $case_name" >> "$SUMMARY"
    if [ "$status" = PASS ]; then
        echo "  Status: PASS (all outputs match)" >> "$SUMMARY"
        echo "  ${case_name}: PASS"
    else
        echo "  Status: FAIL (outputs differ)" >> "$SUMMARY"
        echo "  ${case_name}: FAIL"
        FAILED=1
    fi
    for ((i = 0; i < NCONF; i++)); do
        printf '  %-8s %s\n' "${CONFIG_NAMES[$i]}:" "${HASH["${case_name}_${CONFIG_NAMES[$i]}"]}" >> "$SUMMARY"
    done
    echo "" >> "$SUMMARY"
done

# --- 计时基础设施 -----------------------------------------------------------
TIMEFORMAT='%R %U %S'

# 运行时循环: 一个样本 = REPEAT 次完整执行
runtime_loop() {
    local bin=$1 i
    for ((i = 0; i < REPEAT; i++)); do
        "$bin" -c "$TM_DIR/$BENCH_CARD" -t "$TM_DIR/$BENCH_TAPE" -m "$BENCH_MAX" > /dev/null 2>&1
    done
}

# 编译循环: 一个样本 = COMPILE_REPEAT 次 -c (摊薄进程启动)
compile_loop() {
    local cc=$1 flags=$2 obj=$3 i
    for ((i = 0; i < COMPILE_REPEAT; i++)); do
        # shellcheck disable=SC2086
        "${UNPIN_CMD[@]}" "$cc" $flags -c -o "$obj" "$TM_DIR/$TM_MAIN" > /dev/null 2>&1
    done
}

# 用 bash 内建 time 计时一个函数/命令, 输出 "real_ms user_ms sys_ms"
# 不用 date +%s%N: 那每次都 fork 一个进程, 对 85ms 样本的误差不可接受。
time_run() {
    local out real user sys
    out=$( { time "$@" > /dev/null 2>&1; } 2>&1 )
    read -r real user sys <<< "$out"
    if [ -z "$real" ]; then
        echo "0.0 0.0 0.0"
        return
    fi
    awk -v r="$real" -v u="$user" -v s="$sys" \
        'BEGIN { printf "%.1f %.1f %.1f\n", r*1000, u*1000, s*1000 }'
}

# --- 运行时交错测量 ---------------------------------------------------------
echo "== 运行时测量: ${NCONF} 配置 x ${ROUNDS} 轮 (每样本 ${REPEAT} 次执行) =="
RT_TSV="$RESULTS_DIR/runtime_samples.tsv"
: > "$RT_TSV"

# 预热一次, 不计入样本 (页缓存 / dcc 头文件缓存 / 动态加载)
for ((i = 0; i < NCONF; i++)); do
    runtime_loop "${CFG_BIN[$i]}" > /dev/null 2>&1
done

for ((r = 0; r < ROUNDS; r++)); do
    for ((j = 0; j < NCONF; j++)); do
        idx=$(( (r + j) % NCONF ))
        read -r real user _sys <<< "$(time_run runtime_loop "${CFG_BIN[$idx]}")"
        printf '%s\t%s\t%s\n' "${CONFIG_NAMES[$idx]}" "$real" "$user" >> "$RT_TSV"
    done
done

# --- 编译期交错测量 ---------------------------------------------------------
echo "== 编译期测量: ${NCONF} 配置 x ${COMPILE_ROUNDS} 轮 (每样本 ${COMPILE_REPEAT} 次编译) =="
CC_TSV="$RESULTS_DIR/compile_samples.tsv"
: > "$CC_TSV"

for ((i = 0; i < NCONF; i++)); do
    compile_loop "${CONFIG_CC[$i]}" "${CONFIG_FLAGS[$i]}" /tmp/dcc-bench-warm.o > /dev/null 2>&1
done

for ((r = 0; r < COMPILE_ROUNDS; r++)); do
    for ((j = 0; j < NCONF; j++)); do
        idx=$(( (r + j) % NCONF ))
        obj="/tmp/dcc-bench-${CONFIG_NAMES[$idx]}.o"
        read -r real user _sys <<< "$(time_run compile_loop "${CONFIG_CC[$idx]}" "${CONFIG_FLAGS[$idx]}" "$obj")"
        printf '%s\t%s\t%s\n' "${CONFIG_NAMES[$idx]}" "$real" "$user" >> "$CC_TSV"
    done
done

# --- 汇总中位数 -------------------------------------------------------------
# 输入 name<TAB>real<TAB>user, 输出 name<TAB>median<TAB>min<TAB>max<TAB>user_median
summarize() {
    local src=$1 dst=$2 name med min max umed
    : > "$dst"
    cut -f1 "$src" | sort -u | while read -r name; do
        med=$(awk -F'\t' -v n="$name" '$1==n{print $2}' "$src" | sort -g | \
            awk '{a[NR]=$1} END{ if (NR%2) printf "%.1f", a[(NR+1)/2]; else printf "%.1f", (a[NR/2]+a[NR/2+1])/2 }')
        min=$(awk -F'\t' -v n="$name" '$1==n{print $2}' "$src" | sort -g | head -1)
        max=$(awk -F'\t' -v n="$name" '$1==n{print $2}' "$src" | sort -g | tail -1)
        umed=$(awk -F'\t' -v n="$name" '$1==n{print $3}' "$src" | sort -g | \
            awk '{a[NR]=$1} END{ if (NR%2) printf "%.1f", a[(NR+1)/2]; else printf "%.1f", (a[NR/2]+a[NR/2+1])/2 }')
        printf '%s\t%s\t%s\t%s\t%s\n' "$name" "$med" "$min" "$max" "$umed"
    done > "$dst"
}

summarize "$RT_TSV" "$RESULTS_DIR/runtime_summary.tsv"
summarize "$CC_TSV" "$RESULTS_DIR/compile_summary.tsv"

echo "== 运行时中位数 (ms) =="
while IFS=$'\t' read -r name med min max umed; do
    printf '  %-8s median=%8s  min=%8s  max=%8s  user=%8s\n' "$name" "$med" "$min" "$max" "$umed"
done < "$RESULTS_DIR/runtime_summary.tsv"

echo "== 编译期中位数 (ms, 每样本 ${COMPILE_REPEAT} 次) =="
while IFS=$'\t' read -r name med min max umed; do
    printf '  %-8s median=%8s  min=%8s  max=%8s\n' "$name" "$med" "$min" "$max"
done < "$RESULTS_DIR/compile_summary.tsv"

# --- perf 硬件计数器 (可选) -------------------------------------------------
HAVE_PERF=0
if command -v perf >/dev/null 2>&1 && \
   perf stat -e cycles true 2>&1 | grep -qE '^[[:space:]]*[1-9][0-9,]*[[:space:]]+cycles'; then
    HAVE_PERF=1
fi

if [ "$HAVE_PERF" -eq 1 ]; then
    echo "== perf 硬件计数器 =="
    for ((i = 0; i < NCONF; i++)); do
        name=${CONFIG_NAMES[$i]}
        perf stat -e "$PERF_EVENTS" -o "$RESULTS_DIR/perf/$name.txt" \
            "${CFG_BIN[$i]}" -c "$TM_DIR/$BENCH_CARD" \
            -t "$TM_DIR/$BENCH_TAPE" -m "$BENCH_MAX" > /dev/null 2>&1 || true
    done
else
    echo "== perf 不可用 (PMU 被屏蔽或 paranoid 过高), 报告将只用墙钟/用户态计时 =="
    echo "unavailable" > "$RESULTS_DIR/perf/unavailable.txt"
fi

# --- hyperfine 补充统计 (可选) ----------------------------------------------
if command -v hyperfine >/dev/null 2>&1; then
    echo "== hyperfine 补充统计 (串行, 仅供参考) =="
    HYPER_ARGS=()
    for ((i = 0; i < NCONF; i++)); do
        HYPER_ARGS+=( -n "${CONFIG_NAMES[$i]}" \
            "for i in \$(seq $REPEAT); do ${CFG_BIN[$i]} -c $TM_DIR/$BENCH_CARD -t $TM_DIR/$BENCH_TAPE -m $BENCH_MAX > /dev/null; done; true" )
    done
    hyperfine --warmup 2 --runs 5 \
        --export-json "$RESULTS_DIR/hyperfine/benchmark.json" \
        --export-markdown "$RESULTS_DIR/hyperfine/benchmark.md" \
        "${HYPER_ARGS[@]}" > /dev/null 2>&1 || true

    CMP_ARGS=()
    for ((i = 0; i < NCONF; i++)); do
        CMP_ARGS+=( -n "${CONFIG_NAMES[$i]}" \
            "${CONFIG_CC[$i]} ${CONFIG_FLAGS[$i]} -c -o /tmp/dcc-bench-hf.o $TM_DIR/$TM_MAIN" )
    done
    hyperfine --warmup 2 --runs 10 \
        --export-json "$RESULTS_DIR/compile/benchmark.json" \
        --export-markdown "$RESULTS_DIR/compile/benchmark.md" \
        "${CMP_ARGS[@]}" > /dev/null 2>&1 || true
fi

# --- 元数据 -----------------------------------------------------------------
# 只记**实测到的事实**：容器里 `nproc --all` 报的是宿主核数（本机 128），真正的
# 可用核由 cgroup cpuset 决定（本机 0-7）；把两者都写下来，报告里才不会被读成
# 「在这台 8 核机器上绑了核」还是「在 128 核机器上跑单核」。
PERF_CYCLES_PROBE=$(perf stat -e cycles true 2>&1 | awk '$2 == "cycles" {print $1; exit}' 2>/dev/null)
{
    echo "date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "hostname=$(hostname)"
    echo "kernel=$(uname -r)"
    echo "cpu=$(grep -m1 'model name' /proc/cpuinfo | cut -d: -f2 | xargs)"
    # nproc 会跟随亲和性报 1 (绑核后), 所以这里用 nproc --all 与 cgroup 两组事实
    echo "nproc=$(nproc --all 2>/dev/null || nproc 2>/dev/null || echo '?')"
    echo "cpus_visible=${_BENCH_VISIBLE_CPUS:-$(nproc 2>/dev/null || echo '?')}"
    echo "cgroup_cpuset=$(cat /sys/fs/cgroup/cpuset.cpus.effective 2>/dev/null || echo n/a)"
    echo "cgroup_cpu_max=$(cat /sys/fs/cgroup/cpu.max 2>/dev/null || echo none)"
    echo "mem_total_kb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null)"
    echo "gcc_version=$(gcc --version | head -1)"
    echo "dcc_version=$("$DCC" --version 2>/dev/null | head -1)"
    echo "dcc_path=$DCC"
    echo "dcc_sha256=$(sha256sum "$DCC" 2>/dev/null | awk '{print $1}')"
    echo "dcc_git=$(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo n/a)"
    if git -C "$REPO" diff --quiet 2>/dev/null; then echo "dcc_git_dirty=no"; else echo "dcc_git_dirty=yes"; fi
    echo "perf_available=$HAVE_PERF"
    echo "perf_cycles_probe=${PERF_CYCLES_PROBE:-n/a}"
    echo "perf_event_paranoid=$(cat /proc/sys/kernel/perf_event_paranoid 2>/dev/null || echo n/a)"
    echo "pin_cpu=${PIN_CPU:-none}"
    echo "pin_scope=runtime-only"
    echo "repeat=$REPEAT"
    echo "rounds=$ROUNDS"
    echo "compile_repeat=$COMPILE_REPEAT"
    echo "compile_rounds=$COMPILE_ROUNDS"
    echo "bench_card=$BENCH_CARD"
    echo "bench_tape=$BENCH_TAPE"
    echo "bench_max=$BENCH_MAX"
    echo "tm_dir=$TM_DIR"
} > "$RESULTS_DIR/metadata.txt"

echo ""
echo "== 完成: $RESULTS_DIR =="
echo "生成报告: bash scripts/perf/bench_report.sh"
exit "$FAILED"
