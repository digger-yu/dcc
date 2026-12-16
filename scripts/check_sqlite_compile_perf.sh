#!/bin/bash
# scripts/check_sqlite_compile_perf.sh — SQLite -O2 编译期回归门禁。
#
# 口径来自 docs/dcc-sqlite-build-verify-report.md：
#   * 源文件：/root/sqlite-src-3540100/sqlite3.c（SQLite 3.54.1，单 TU）
#   * 命令：  dcc -O2 -c sqlite3.c -o <obj>
#   * 基线：  5fdc69e9 的 -O2 墙钟 9554 ms（同报告 gcc -O2 为 17585 ms）
#   * 上限：  基线 × 1.10（相对基线不超过 10%，不可调高）
#
# 主机负载会让绝对毫秒漂移；脚本用同机同源的 gcc -O2 时间按基线
# dcc/gcc 比值 9554/17585 标定基线，再比较 dcc 的 3 轮中位数。
# 只输出红/绿并透传退出码。
set -u

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=${DCC_REPO:-$(cd "$HERE/.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
GCC=${GCC:-gcc}
SQLITE_C=${SQLITE_C:-/root/sqlite-src-3540100/sqlite3.c}
ROUNDS=${ROUNDS:-3}

BASELINE_DCC_MS=9554
BASELINE_GCC_MS=17585
LIMIT_PCT=10

[ -x "$DCC" ] || { echo "FAIL: dcc 不可执行: $DCC" >&2; exit 1; }
if [ ! -f "$SQLITE_C" ]; then
    for cand in "$REPO/tests/bench/sqlite/sqlite3.c" /root/sqlite/sqlite3.c; do
        if [ -f "$cand" ]; then
            SQLITE_C=$cand
            break
        fi
    done
fi
[ -f "$SQLITE_C" ] || {
    echo "FAIL: 找不到 SQLite amalgamation（用 SQLITE_C=<path> 指定）" >&2
    exit 1
}
[ "$ROUNDS" -ge 1 ] 2>/dev/null || { echo "FAIL: ROUNDS 必须 >= 1" >&2; exit 1; }

SRC_DIR=$(dirname "$SQLITE_C")
SRC_BASE=$(basename "$SQLITE_C")
TMPDIR_PERF=$(mktemp -d "${TMPDIR:-/tmp}/dcc-sqlite-compile.XXXXXX") || exit 1
trap 'rm -rf "$TMPDIR_PERF"' EXIT

samples=()
for ((r = 0; r < ROUNDS; r++)); do
    obj="$TMPDIR_PERF/sqlite3-$r.o"
    err="$TMPDIR_PERF/sqlite3-$r.err"
    t0=$(date +%s%N)
    ( cd "$SRC_DIR" && "$DCC" -O2 -c "$SRC_BASE" -o "$obj" ) >/dev/null 2>"$err"
    rc=$?
    t1=$(date +%s%N)
    ms=$(( (t1 - t0) / 1000000 ))
    if [ "$rc" -ne 0 ]; then
        echo "FAIL: $SRC_BASE -O2 编译失败（rc=$rc）" >&2
        tail -20 "$err" >&2
        exit 1
    fi
    if [ ! -s "$obj" ]; then
        echo "FAIL: $SRC_BASE -O2 未产出非空目标文件" >&2
        exit 1
    fi
    samples+=("$ms")
    echo "  round $((r + 1))/$ROUNDS: ${ms} ms"
done

mapfile -t sorted < <(printf '%s\n' "${samples[@]}" | sort -n)
median=${sorted[$((ROUNDS / 2))]}

# 同机标定：gcc -O2 墙钟随负载/频率变化，按文档基线对 dcc/gcc 的比值缩放。
command -v "$GCC" >/dev/null 2>&1 || { echo "FAIL: 找不到 gcc（用 GCC=<cmd> 指定）" >&2; exit 1; }
gcc_obj="$TMPDIR_PERF/sqlite3-gcc.o"
gcc_err="$TMPDIR_PERF/sqlite3-gcc.err"
t0=$(date +%s%N)
( cd "$SRC_DIR" && "$GCC" -O2 -c "$SRC_BASE" -o "$gcc_obj" ) >/dev/null 2>"$gcc_err"
gcc_rc=$?
t1=$(date +%s%N)
if [ "$gcc_rc" -ne 0 ] || [ ! -s "$gcc_obj" ]; then
    echo "FAIL: gcc -O2 标定编译失败（rc=$gcc_rc）" >&2
    tail -20 "$gcc_err" >&2
    exit 1
fi
gcc_ms=$(( (t1 - t0) / 1000000 ))
baseline_ms=$(( (BASELINE_DCC_MS * gcc_ms + BASELINE_GCC_MS / 2) / BASELINE_GCC_MS ))
limit_ms=$(( (baseline_ms * (100 + LIMIT_PCT) + 99) / 100 ))
delta_pct=$(( (median - baseline_ms) * 100 / baseline_ms ))

echo "SQLite -O2 compile: median ${median} ms (samples: ${samples[*]})"
echo "gcc -O2 calibration: ${gcc_ms} ms -> baseline ${baseline_ms} ms, limit ${limit_ms} ms (+${LIMIT_PCT}%), delta ${delta_pct}%"

if [ "$median" -le "$limit_ms" ]; then
    echo "RESULT: PASS"
    exit 0
fi
echo "RESULT: FAIL (median ${median} ms > limit ${limit_ms} ms)" >&2
exit 1
