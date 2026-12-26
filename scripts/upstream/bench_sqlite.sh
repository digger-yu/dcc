#!/bin/bash
# Note: do not default DCC_MIR_FALLBACK=1 here.  That variable selects the
# legacy-compatible diagnostic path, which would make the runtime benchmark
# measure the old AST pipeline instead of the unified SSA->MIR path.
# scripts/upstream/bench_sqlite.sh — SQLite amalgamation 的 gcc vs dcc 基准（编译期 + 运行时）
#
# 这是 SQLite 侧**唯一**的基准脚本，两份报告共用它的输出：
#   * 编译期中位数 / 峰值 RSS → `docs/reports/dcc-gcc-bench-report.md` 第 7 节（`make bench-report` 渲染）
#   * 运行时 speedtest1 墙钟 / Verification Hash → `docs/reports/dcc-sqlite-build-verify-report.md` 第 5 节
#
# 三个相位，8 配置（gcc/dcc × O0..O3）交错轮转取中位数：
#   1. 编译期: `sqlite3.c + shell.c` 单命令直编，记墙钟与峰值 RSS。
#   2. 运行时: 上游 `test/speedtest1.c`（`--verify --testset main,cte,orm,fp`）best-of-rounds。
#   3. 正确性: 比 `Verification Hash`（全部查询结果的内容哈希），跨档与跨编译器都必须同号。
#
# 为什么运行时用 speedtest1 而不是自写 SQL：自写 10 段 SQL 只有「输出 MD5 相同」这一个
# 判据，覆盖的是同样的建表/聚合/排序几条链；speedtest1 是 SQLite 官方性能工具，自带
# `--verify` 校验步骤与内容哈希，既是更强的正确性判据，也是上游可复现的负载。
# （历史上本脚本曾有第二种驱动 `bench_sqlite_st1.sh`，两者运行时测量重叠约六成，
#  已合并到这里；`git log` 可查拆分与合并的完整理由。）
#
# 与上游 benchmark_sqlite.sh (V2) 的必要差异：
#   1) 计时用 bash 内建 time + 交错轮转，不依赖 /usr/bin/time（本机没装，上游的
#      `/usr/bin/time -v` 会直接报错）。峰值 RSS 用 /proc/<pid>/status 的 VmHWM 轮询采样
#      （VmHWM 是单调高水位，粗采样也能抓到峰值）。
#   2) 运行时样本是**一次** speedtest1 执行（约 4–9 s），不再像旧自写负载那样一个样本
#      连跑 6 次短程；中位数直接取各轮单次执行的时间。
#
# 历史上还需要给两个编译器都加 `-Wno-incompatible-pointer-types`：dcc 曾把「经函数
# 指针成员调用、且该指针返回函数指针」的表达式类型取成被调者自身的签名（`sqlite3.c`
# 里 `return pVfs->xDlSym(...)` 因此被判 E1207）。该缺陷已在 parser 的字段声明符里修掉，
# 现在两个编译器都不带任何额外开关，产物 SQL 输出仍与 gcc 逐字节一致。
#
# 用法:
#   SQLITE_DIR=/root/sqlite-src-3540100 bash scripts/upstream/bench_sqlite.sh
#   PIN_CPU=2 bash scripts/upstream/bench_sqlite.sh          # 宿主有降频时务必绑核
#   COMPILE_ROUNDS=3 RUN_ROUNDS=5 bash scripts/upstream/bench_sqlite.sh
#   需要 rtree testset 时: ST1_TESTSETS=main,cte,orm,fp,rtree ST1_TIMEOUT=1800
# 产出: bench-results/sqlite/（summary tsv、正确性 hash、各配置原始输出）
set -o pipefail

REPO=${DCC_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
RESULTS_DIR=${RESULTS_DIR:-$REPO/bench-results}
OUT=$RESULTS_DIR/sqlite

SQLITE_DIR=${SQLITE_DIR:-$REPO/tests/bench/sqlite}
SQLITE_URL=${SQLITE_URL:-https://www.sqlite.org/2024/sqlite-amalgamation-3460000.zip}

COMPILE_ROUNDS=${COMPILE_ROUNDS:-3}
RUN_ROUNDS=${RUN_ROUNDS:-5}
PIN_CPU=${PIN_CPU:-}

die() { echo "error: $*" >&2; exit 1; }

if [ -n "$PIN_CPU" ] && [ -z "${_BENCH_PINNED:-}" ] && command -v taskset >/dev/null 2>&1; then
    export _BENCH_PINNED=1
    # 记下绑核前的可用核集合, 编译阶段要还原（见下）
    export _BENCH_ORIG_CPUS
    _BENCH_ORIG_CPUS=$(awk '/^Cpus_allowed_list:/ {print $2}' /proc/self/status)
    exec taskset -c "$PIN_CPU" bash "$0" "$@"
fi

# 编译阶段不绑核: dcc 是多线程编译器（本机 8 核, `sqlite3.c -O2` 实测 user≈246s /
# wall≈50s, 约 5 路并行）。把整个脚本绑到单核后 wall 从 50s 涨到 117s——那衡量的是
# 「被剥夺并行度」, 不是「编译慢」。gcc 单线程, 还原满核对其无影响, 因此两边公平。
UNPIN_CMD=()
if [ -n "${_BENCH_PINNED:-}" ] && [ -n "${_BENCH_ORIG_CPUS:-}" ]; then
    UNPIN_CMD=(taskset -c "$_BENCH_ORIG_CPUS")
fi

[ -x "$DCC" ] || die "dcc 不可执行: $DCC"
command -v gcc >/dev/null 2>&1 || die "gcc 不在 PATH"

# --- SQLite 源 --------------------------------------------------------------
if [ ! -f "$SQLITE_DIR/sqlite3.c" ] || [ ! -f "$SQLITE_DIR/shell.c" ]; then
    echo "== $SQLITE_DIR 缺少 sqlite3.c/shell.c, 尝试下载 amalgamation =="
    mkdir -p "$SQLITE_DIR" || die "无法创建 $SQLITE_DIR"
    tmpzip=/tmp/sqlite-amalgamation.zip
    command -v curl >/dev/null 2>&1 && curl -fsSL "$SQLITE_URL" -o "$tmpzip" \
        || die "下载失败: $SQLITE_URL (可用 SQLITE_DIR=/path/to/sqlite 指定现有源码)"
    ( cd "$SQLITE_DIR" && unzip -o -q "$tmpzip" && cp sqlite-amalgamation-*/sqlite3.c \
        sqlite-amalgamation-*/sqlite3.h sqlite-amalgamation-*/shell.c \
        sqlite-amalgamation-*/sqlite3ext.h . ) || die "解压失败"
fi
[ -f "$SQLITE_DIR/sqlite3.c" ] || die "$SQLITE_DIR/sqlite3.c 不存在"

SQLITE_VER=$(sed -n 's/^#define SQLITE_VERSION  *"\([^"]*\)".*/\1/p' "$SQLITE_DIR/sqlite3.h" 2>/dev/null | head -1)
SQLITE_VER=${SQLITE_VER:-unknown}

mkdir -p "$OUT"/{logs,raw} || die "无法创建 $OUT"

# --- 负载: 上游 speedtest1 ---------------------------------------------------
# 驱动来自源码树的 test/ 目录；amalgamation-only 包里没有它。
ST1_SRC=${ST1_SRC:-$SQLITE_DIR/test/speedtest1.c}
[ -f "$ST1_SRC" ] || die "缺上游驱动 $ST1_SRC（需要完整源码树；只有一条 .c 的 amalgamation 包里没有 test/）"
# 与 check_sqlite_verify.sh 同一套开关：RTREE 供 rtree testset，THREADSAFE=1 是上游默认，
# MATH_FUNCTIONS 供 speedtest1 的部分表达式。
ST1_DEFS=(-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1)
# 默认 testset 的剔除理由与 check_sqlite_verify.sh 同一份实测：
#   * `rtree` 配 `--verify` 的第 111 步（复查 20000 次 intersect）连 gcc 参照也跑不完
#     （两个二进制同过 150 s 未返回，rc=124）⇒ 留在默认集里会让基准无界挂起；
#   * `json` / `star` 只出空哈希 ⇒ 没有内容判据。
# 需要 rtree 时显式 ST1_TESTSETS=main,cte,orm,fp,rtree ST1_TIMEOUT=1800 拉开。
ST1_TESTSETS=${ST1_TESTSETS:-main,cte,orm,fp}
ST1_TIMEOUT=${ST1_TIMEOUT:-300}
ST1_ARGS=(--verify --testset "$ST1_TESTSETS" --memdb :memory:)

# --- 配置 -------------------------------------------------------------------
# 四档全测：每个编译器各 O0..O3（与 bench_vs_gcc.sh 同口径）。
CONFIG_NAMES=("gcc-O0" "dcc-O0" "gcc-O1" "dcc-O1" "gcc-O2" "dcc-O2" "gcc-O3" "dcc-O3")
CONFIG_CC=("gcc" "$DCC" "gcc" "$DCC" "gcc" "$DCC" "gcc" "$DCC")
CONFIG_FLAGS=("-O0" "-O0" "-O1" "-O1" "-O2" "-O2" "-O3" "-O3")
NCONF=${#CONFIG_NAMES[@]}

# 两个编译器吃同一套开关：现在没有额外开关（历史上那枚 -Wno-incompatible-pointer-types
# 是绕 dcc 的 E1207 误报，缺陷已修，见文件头）。
COMMON_FLAGS=()
LINK_LIBS=(-lpthread -ldl -lm)

TIMEFORMAT='%R %U %S'

# 上面那种「后台跑 + 轮询」拿不到精确墙钟，改用：前台计时 + 后台采样。
# 采样器读 /proc/<pid>/status，不计入被测进程自身开销。
sample_peak_rss() { # pid -> 后台采样, 结果落文件
    local pid=$1 dest=$2 peak=0 v p
    while kill -0 "$pid" 2>/dev/null; do
        for p in "$pid" $(pgrep -P "$pid" 2>/dev/null); do
            v=$(awk '/^VmHWM:/ {print $2}' "/proc/$p/status" 2>/dev/null)
            [ -n "$v" ] && [ "$v" -gt "$peak" ] 2>/dev/null && peak=$v
        done
        sleep 0.2
    done
    echo "$peak" > "$dest"
}

# --- 编译期基准 -------------------------------------------------------------
echo "== SQLite $SQLITE_VER: 编译期基准 (${NCONF} 配置 x ${COMPILE_ROUNDS} 轮) =="
mkdir -p "$OUT/bin"
CC_TSV=$OUT/compile_samples.tsv
: > "$CC_TSV"

for ((r = 0; r < COMPILE_ROUNDS; r++)); do
    for ((j = 0; j < NCONF; j++)); do
        idx=$(( (r + j) % NCONF ))
        name=${CONFIG_NAMES[$idx]}
        echo "  [$((r + 1))/${COMPILE_ROUNDS}] $name"
        bin="$OUT/bin/$name"
        rssfile="$OUT/logs/rss-$idx-$r.txt"

        # 后台启动构建, 前台计时等待, 同时采样 RSS（构建用满核, 见 UNPIN_CMD）
        ( cd "$SQLITE_DIR" && exec "${UNPIN_CMD[@]}" "${CONFIG_CC[$idx]}" "${CONFIG_FLAGS[$idx]}" \
            "${COMMON_FLAGS[@]}" -o "$bin" sqlite3.c shell.c "${LINK_LIBS[@]}" ) \
            > "$OUT/logs/build-$idx-$r.log" 2>&1 &
        build_pid=$!
        sample_peak_rss "$build_pid" "$rssfile" &
        sampler_pid=$!

        start_ns=$(date +%s%N)
        wait "$build_pid"
        rc=$?
        end_ns=$(date +%s%N)
        wait "$sampler_pid" 2>/dev/null

        if [ "$rc" -ne 0 ]; then
            echo "error: $name 构建失败 (round $r), 见 $OUT/logs/build-$idx-$r.log" >&2
            tail -5 "$OUT/logs/build-$idx-$r.log" >&2
            exit 1
        fi
        wall_ms=$(( (end_ns - start_ns) / 1000000 ))
        rss=$(cat "$rssfile" 2>/dev/null)
        printf '%s\t%s\t%s\n' "$name" "$wall_ms" "${rss:-0}" >> "$CC_TSV"
    done
done

# --- 运行时基准 -------------------------------------------------------------
echo "== 运行时基准: ${NCONF} 配置 x ${RUN_ROUNDS} 轮 (每样本 1 次 speedtest1 执行) =="
RUN_TSV=$OUT/run_samples.tsv
: > "$RUN_TSV"
mkdir -p "$OUT/bin-st1" "$OUT/obj"

# speedtest1 是独立程序（链接 test/speedtest1.c），与编译期相位的 shell.c 产物不同：
# 那个相位只量「编译 sqlite3.c + shell.c」，这里量「编译后跑上游负载」。
build_st1() { # $1=idx  $2=name
    local idx=$1 name=$2 od="$OUT/obj/$name"
    mkdir -p "$od"
    ( cd "$SQLITE_DIR" && exec "${UNPIN_CMD[@]}" "${CONFIG_CC[$idx]}" "${CONFIG_FLAGS[$idx]}" \
        "${ST1_DEFS[@]}" -I. -c sqlite3.c -o "$od/sqlite3.o" ) \
        > "$OUT/logs/st1-core-$name.log" 2>&1 || return 1
    ( cd "$SQLITE_DIR" && exec "${UNPIN_CMD[@]}" "${CONFIG_CC[$idx]}" "${CONFIG_FLAGS[$idx]}" \
        "${ST1_DEFS[@]}" -I. -c test/speedtest1.c -o "$od/speedtest1.o" ) \
        > "$OUT/logs/st1-driver-$name.log" 2>&1 || return 1
    gcc -no-pie -o "$OUT/bin-st1/$name" "$od"/*.o "${LINK_LIBS[@]}" \
        > "$OUT/logs/st1-link-$name.log" 2>&1
}

st1_hash() { grep -oE 'Verification Hash: [0-9]+ [0-9a-f]+' "$1" 2>/dev/null | tail -1 | awk '{print $3, $4}'; }

st1_run_to() { # $1=bin $2=outfile ⇒ 墙钟/用户态 ms；输出落 $2
    local bin=$1 dest=$2
    local out real user sys rc
    out=$( { time timeout "$ST1_TIMEOUT" "$bin" "${ST1_ARGS[@]}" > "$dest" 2>"$dest.err"; } 2>&1 )
    rc=$?
    read -r real user sys <<< "$out"
    if [ "$rc" -ne 0 ]; then
        echo "error: $(basename "$bin") rc=$rc $(head -1 "$dest.err" 2>/dev/null)" >&2
        return 1
    fi
    awk -v r="$real" -v u="$user" 'BEGIN { printf "%.1f %.1f\n", r*1000, u*1000 }'
}

# 逐配置建一次 speedtest1（构建失败即红，不给失败产物计时）
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    echo "  构建 speedtest1: $name"
    build_st1 "$i" "$name" || die "speedtest1 构建失败: $name（见 $OUT/logs/st1-*-$name.log）"
done

# 预热：每配置跑一次，输出丢弃
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    timeout "$ST1_TIMEOUT" "$OUT/bin-st1/$name" "${ST1_ARGS[@]}" > /dev/null 2>&1 || true
done

for ((r = 0; r < RUN_ROUNDS; r++)); do
    for ((j = 0; j < NCONF; j++)); do
        idx=$(( (r + j) % NCONF ))
        name=${CONFIG_NAMES[$idx]}
        raw="$OUT/raw/${name}.txt"
        read -r real user <<< "$(st1_run_to "$OUT/bin-st1/$name" "$raw")" \
            || die "speedtest1 运行失败: $name（round $r）"
        printf '%s\t%s\t%s\n' "$name" "$real" "$user" >> "$RUN_TSV"
        # 哈希取最后一轮：每个 --verify 运行都会打印同一份内容哈希。
        cp -f "$raw" "$OUT/raw/${name}.last.txt"
    done
done

# --- 正确性：Verification Hash 必须与 gcc-O0 同号 ---------------------------
# --verify 的哈希覆盖全部查询结果；跨档也必须同号（-O3 只该改速度，改了结果就是误编译）。
echo "== 正确性 (speedtest1 Verification Hash) =="
CORR=$OUT/correctness.txt
: > "$CORR"
declare -A VHASH
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    VHASH[$name]=$(st1_hash "$OUT/raw/${name}.last.txt")
    printf '%-8s %s\n' "$name" "${VHASH[$name]:-nohash}" >> "$CORR"
done

STATUS=PASS
BASE_HASH=${VHASH[gcc-O0]}
[ -n "$BASE_HASH" ] || STATUS=FAIL
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    [ "${VHASH[$name]}" = "$BASE_HASH" ] || STATUS=FAIL
done
echo "status: $STATUS" >> "$CORR"
echo "  status: $STATUS (baseline gcc-O0 hash: ${BASE_HASH:-nohash})"

# --- 汇总（中位数；RSS 取各轮最大） ----------------------------------------
summarize_compile() {
    local src=$1 dst=$2 name
    : > "$dst"
    for name in "${CONFIG_NAMES[@]}"; do
        awk -F'\t' -v n="$name" '$1==n' "$src" | sort -t$'\t' -k2,2g | \
            awk -F'\t' -v n="$name" '
                { v[NR]=$2; r[NR]=$3; if ($3 > maxrss) maxrss=$3 }
                END{
                    if (NR == 0) exit
                    if (NR % 2) med=v[(NR+1)/2]; else med=(v[NR/2]+v[NR/2+1])/2
                    printf "%s\t%.0f\t%s\t%s\t%s\n", n, med, v[1], v[NR], maxrss
                }' >> "$dst"
    done
}

summarize_run() {
    local src=$1 dst=$2 name
    : > "$dst"
    for name in "${CONFIG_NAMES[@]}"; do
        awk -F'\t' -v n="$name" '$1==n' "$src" | sort -t$'\t' -k2,2g | \
            awk -F'\t' -v n="$name" '
                { v[NR]=$2; u[NR]=$3 }
                END{
                    if (NR == 0) exit
                    if (NR % 2) med=v[(NR+1)/2]; else med=(v[NR/2]+v[NR/2+1])/2
                    if (NR % 2) umed=u[(NR+1)/2]; else umed=(u[NR/2]+u[NR/2+1])/2
                    printf "%s\t%.1f\t%.1f\t%.1f\t%.1f\n", n, med, v[1], v[NR], umed
                }' >> "$dst"
    done
}

summarize_compile "$CC_TSV" "$OUT/compile_summary.tsv"
summarize_run "$RUN_TSV" "$OUT/run_summary.tsv"

{
    echo "sqlite_version=$SQLITE_VER"
    echo "sqlite_dir=$SQLITE_DIR"
    echo "sqlite3_lines=$(wc -l < "$SQLITE_DIR/sqlite3.c")"
    echo "shell_lines=$(wc -l < "$SQLITE_DIR/shell.c")"
    echo "ccap=$DCC"
    # 钉住被测产物与源码状态: git hash 单独不足以标识二进制（它可能早于收尾时的
    # HEAD），sha256 才是比对基准。与 bench_vs_gcc.sh 的 metadata 保持同一字段名。
    echo "dcc_sha256=$(sha256sum "$DCC" 2>/dev/null | awk '{print $1}')"
    echo "dcc_git=$(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo n/a)"
    if git -C "$REPO" diff --quiet 2>/dev/null; then echo "dcc_git_dirty=no"; else echo "dcc_git_dirty=yes"; fi
    echo "common_flags=${COMMON_FLAGS[*]}"
    echo "compile_rounds=$COMPILE_ROUNDS"
    echo "run_rounds=$RUN_ROUNDS"
    echo "run_repeat=1"
    echo "st1_testset=$ST1_TESTSETS"
    echo "st1_timeout=$ST1_TIMEOUT"
    echo "st1_baseline_hash=${BASE_HASH:-nohash}"
    echo "pin_cpu=${PIN_CPU:-none}"
    echo "status=$STATUS"
    echo "date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/metadata.txt"

echo ""
echo "== 编译期（中位数，ms；峰值 RSS 为采样值）=="
while IFS=$'\t' read -r name med min max rss; do
    printf '  %-8s median=%7s ms  min=%7s  max=%7s  peak_rss=%8s KB\n' "$name" "$med" "$min" "$max" "$rss"
done < "$OUT/compile_summary.tsv"

echo "== 运行时（speedtest1 --verify，单次执行，ms；testset=$ST1_TESTSETS）=="
while IFS=$'\t' read -r name med min max umed; do
    printf '  %-8s median=%8s ms  min=%8s  max=%8s  user=%8s  hash=%s\n' \
        "$name" "$med" "$min" "$max" "$umed" "${VHASH[$name]:-nohash}"
done < "$OUT/run_summary.tsv"

echo ""
echo "== 完成: $OUT =="
echo "生成报告: bash scripts/perf/bench_report.sh"
[ "$STATUS" = PASS ] || exit 1
