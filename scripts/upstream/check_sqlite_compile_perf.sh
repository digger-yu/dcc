#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/upstream/check_sqlite_compile_perf.sh — SQLite 四档（-O0..-O3）编译期回归门禁。
#
# 口径来自 docs/reports/dcc-sqlite-build-verify-report.md：
#   * 源文件：/root/sqlite-src-3540100/sqlite3.c（SQLite 3.54.1，单 TU）
#   * 命令：  dcc -O<level> -c sqlite3.c -o <obj>
#   * 基线：  5fdc69e9 的四档 dcc/gcc 比值：
#             O0 3745/2754, O1 7461/8113, O2 9554/17585, O3 9695/23975 ms
#   * 上限：  每档基线 × 1.10（相对基线不超过 10%，不可调高）
#
# 主机负载会让绝对毫秒漂移；脚本用同机同档 gcc 时间按各档基线
# dcc/gcc 比值标定基线，再比较该档 dcc 的 ROUNDS 轮中位数。
# 同时打印首轮的 DCC_PHASE_TIMES 分阶段读数（preprocess/parse/optimize/codegen），
# 便于发现单一阶段退化（例如 codegen 变慢但总时间被其它阶段掩盖）。
# 只输出红/绿并透传退出码。可用 LEVELS="0 1 2 3" 指定档位（默认全部四档）。
set -u

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=${DCC_REPO:-$(cd "$HERE/../.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
GCC=${GCC:-gcc}
SQLITE_C=${SQLITE_C:-/root/sqlite-src-3540100/sqlite3.c}
ROUNDS=${ROUNDS:-3}
LEVELS=${LEVELS:-"0 1 2 3"}
LIMIT_PCT=10

# 5fdc69e9 文档基线（dcc ms / gcc ms）。
baseline_dcc_ms() {
    case "$1" in
        0) echo 3745 ;;
        1) echo 7461 ;;
        2) echo 9554 ;;
        3) echo 9695 ;;
        *) echo "" ;;
    esac
}
baseline_gcc_ms() {
    case "$1" in
        0) echo 2754 ;;
        1) echo 8113 ;;
        2) echo 17585 ;;
        3) echo 23975 ;;
        *) echo "" ;;
    esac
}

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
command -v "$GCC" >/dev/null 2>&1 || { echo "FAIL: 找不到 gcc（用 GCC=<cmd> 指定）" >&2; exit 1; }

for lvl in $LEVELS; do
    [ -n "$(baseline_dcc_ms "$lvl")" ] || { echo "FAIL: 未知档位 -O$lvl" >&2; exit 1; }
done

SRC_DIR=$(dirname "$SQLITE_C")
SRC_BASE=$(basename "$SQLITE_C")
TMPDIR_PERF=$(mktemp -d "${TMPDIR:-/tmp}/dcc-sqlite-compile.XXXXXX") || exit 1
trap 'rm -rf "$TMPDIR_PERF"' EXIT

fail=0
for lvl in $LEVELS; do
    samples=()
    phase_log=
    for ((r = 0; r < ROUNDS; r++)); do
        obj="$TMPDIR_PERF/sqlite3-O$lvl-$r.o"
        err="$TMPDIR_PERF/sqlite3-O$lvl-$r.err"
        t0=$(date +%s%N)
        if [ "$r" -eq 0 ]; then
            ( cd "$SRC_DIR" && DCC_PHASE_TIMES=1 "$DCC" -O$lvl -c "$SRC_BASE" -o "$obj" ) >/dev/null 2>"$err"
        else
            ( cd "$SRC_DIR" && "$DCC" -O$lvl -c "$SRC_BASE" -o "$obj" ) >/dev/null 2>"$err"
        fi
        rc=$?
        t1=$(date +%s%N)
        ms=$(( (t1 - t0) / 1000000 ))
        if [ "$rc" -ne 0 ]; then
            echo "FAIL: $SRC_BASE -O$lvl 编译失败（rc=$rc）" >&2
            tail -20 "$err" >&2
            exit 1
        fi
        if [ ! -s "$obj" ]; then
            echo "FAIL: $SRC_BASE -O$lvl 未产出非空目标文件" >&2
            exit 1
        fi
        samples+=("$ms")
        if [ "$r" -eq 0 ]; then phase_log=$err; fi
        echo "  -O$lvl round $((r + 1))/$ROUNDS: ${ms} ms"
    done

    mapfile -t sorted < <(printf '%s\n' "${samples[@]}" | sort -n)
    median=${sorted[$((ROUNDS / 2))]}

    cmd_gcc=("$GCC" "-O$lvl" "-c" "$SRC_BASE" "-o" "$TMPDIR_PERF/sqlite3-gcc-O$lvl.o")
    gcc_err="$TMPDIR_PERF/sqlite3-gcc-O$lvl.err"
    t0=$(date +%s%N)
    ( cd "$SRC_DIR" && "${cmd_gcc[@]}" ) >/dev/null 2>"$gcc_err"
    gcc_rc=$?
    t1=$(date +%s%N)
    if [ "$gcc_rc" -ne 0 ] || [ ! -s "$TMPDIR_PERF/sqlite3-gcc-O$lvl.o" ]; then
        echo "FAIL: gcc -O$lvl 标定编译失败（rc=$gcc_rc）" >&2
        tail -20 "$gcc_err" >&2
        exit 1
    fi
    gcc_ms=$(( (t1 - t0) / 1000000 ))
    base_dcc=$(baseline_dcc_ms "$lvl")
    base_gcc=$(baseline_gcc_ms "$lvl")
    baseline_ms=$(( (base_dcc * gcc_ms + base_gcc / 2) / base_gcc ))
    limit_ms=$(( (baseline_ms * (100 + LIMIT_PCT) + 99) / 100 ))
    delta_pct=$(( (median - baseline_ms) * 100 / baseline_ms ))

    phase_summary=
    if [ -n "$phase_log" ] && [ -f "$phase_log" ]; then
        phase_summary=$(awk '$1=="DCCPHASE" {
            tag=$2; t=0
            for (i=3;i<=NF;i++) {
                split($i,a,"=")
                if (a[1]=="total_us") t=a[2]+0
            }
            total[tag]=t
        }
        END {
            p=total["preprocess"]; q=total["parse"]; o=total["optimize"]; c=total["codegen"]
            if (p>0 && q>0 && o>0 && c>0)
                printf "preprocess=%.0fms parse=%.0fms optimize=%.0fms codegen=%.0fms ",
                    p/1000, (q-p)/1000, (o-q)/1000, (c-o)/1000
        }' "$phase_log")
    fi
    echo "SQLite -O$lvl compile: median ${median} ms (samples: ${samples[*]})"
    echo "gcc -O$lvl calibration: ${gcc_ms} ms -> baseline ${baseline_ms} ms, limit ${limit_ms} ms (+${LIMIT_PCT}%), delta ${delta_pct}%"
    [ -n "$phase_summary" ] && echo "phase -O$lvl: ${phase_summary}"
    if [ "$median" -gt "$limit_ms" ]; then
        echo "FAIL: -O$lvl median ${median} ms > limit ${limit_ms} ms" >&2
        fail=1
    fi
done

if [ "$fail" -eq 0 ]; then
    echo "RESULT: PASS (SQLite compile perf, levels: $LEVELS)"
    exit 0
fi
echo "RESULT: FAIL (SQLite compile perf regression)" >&2
exit 1
