#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/upstream/check_sqlite_runtime_perf.sh — SQLite speedtest1 运行时回归门禁。
#
# 口径：同一 SQLite 源码树、-O2、speedtest1 --verify --testset main,cte,orm,fp。
# 编译 sqlite3.c + test/speedtest1.c（gcc / dcc 各一份），统一用宿主 gcc 链接。
# gcc 与 dcc 二进制交错运行 ROUNDS 轮取中位数；要求验证哈希一致，且
# dcc/gcc 时间比不超过文档基线 2.15 × 1.08。
# 只输出红/绿并透传退出码。
set -u

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
REPO=${DCC_REPO:-$(cd "$HERE/../.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
GCC=${GCC:-gcc}
SQLITE_SRC=${SQLITE_SRC:-/root/sqlite-src-3540100}
ST1_SRC=${ST1_SRC:-$SQLITE_SRC/test/speedtest1.c}
ROUNDS=${ROUNDS:-3}
BASELINE_RATIO_MILLI=${BASELINE_RATIO_MILLI:-2150}
LIMIT_PCT=${LIMIT_PCT:-8}
ST1_TESTSETS=${ST1_TESTSETS:-main,cte,orm,fp}
ST1_TIMEOUT=${ST1_TIMEOUT:-300}

[ -x "$DCC" ] || { echo "FAIL: dcc 不可执行: $DCC" >&2; exit 1; }
[ -f "$SQLITE_SRC/sqlite3.c" ] || { echo "FAIL: 缺 $SQLITE_SRC/sqlite3.c" >&2; exit 1; }
[ -f "$ST1_SRC" ] || { echo "FAIL: 缺 $ST1_SRC" >&2; exit 1; }
command -v "$GCC" >/dev/null 2>&1 || { echo "FAIL: 找不到 gcc" >&2; exit 1; }
[ "$ROUNDS" -ge 1 ] 2>/dev/null || { echo "FAIL: ROUNDS 必须 >= 1" >&2; exit 1; }

TMP=$(mktemp -d "${TMPDIR:-/tmp}/dcc-sqlite-runtime.XXXXXX") || exit 1
trap 'rm -rf "$TMP"' EXIT
DEFS=(-DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_ENABLE_RTREE -DSQLITE_THREADSAFE=1)
LIBS=(-lpthread -ldl -lm)

build_st1() { # <cc> <tag>
    local cc=$1 tag=$2 od="$TMP/$1"
    mkdir -p "$od"
    ( cd "$SQLITE_SRC" && "$cc" -O2 "${DEFS[@]}" -I. -c sqlite3.c -o "$od/sqlite3.o" ) \
        >"$TMP/$tag-core.log" 2>&1 || {
            echo "FAIL: $tag 编译 sqlite3.c 失败" >&2; tail -10 "$TMP/$tag-core.log" >&2; return 1;
        }
    ( cd "$SQLITE_SRC" && "$cc" -O2 "${DEFS[@]}" -I. -c "$ST1_SRC" -o "$od/speedtest1.o" ) \
        >"$TMP/$tag-driver.log" 2>&1 || {
            echo "FAIL: $tag 编译 speedtest1.c 失败" >&2; tail -10 "$TMP/$tag-driver.log" >&2; return 1;
        }
    "$GCC" -no-pie -o "$TMP/st1-$tag" "$od/sqlite3.o" "$od/speedtest1.o" "${LIBS[@]}" \
        >"$TMP/$tag-link.log" 2>&1 || {
            echo "FAIL: $tag 链接 speedtest1 失败" >&2; tail -10 "$TMP/$tag-link.log" >&2; return 1;
        }
}

build_st1 "$GCC" gcc || exit 1
build_st1 "$DCC" dcc || exit 1

run_one() { # <bin> <out> -> ms on stdout
    local bin=$1 out=$2 t0 t1 rc
    t0=$(date +%s%N)
    timeout "$ST1_TIMEOUT" "$bin" --verify --testset "$ST1_TESTSETS" --memdb :memory: \
        >"$out" 2>"$out.err"
    rc=$?
    t1=$(date +%s%N)
    if [ "$rc" -ne 0 ]; then
        echo "FAIL: $(basename "$bin") 运行失败 rc=$rc" >&2
        tail -5 "$out.err" >&2
        return 1
    fi
    echo $(( (t1 - t0) / 1000000 ))
}

hash_of() { grep -oE 'Verification Hash: [0-9]+ [0-9a-f]+' "$1" 2>/dev/null | tail -1 | awk '{print $3, $4}'; }

gcc_samples=()
dcc_samples=()
for ((r = 0; r < ROUNDS; r++)); do
    if (( r % 2 == 0 )); then order=(gcc dcc); else order=(dcc gcc); fi
    for who in "${order[@]}"; do
        ms=$(run_one "$TMP/st1-$who" "$TMP/run-$who-$r.out") || exit 1
        if [ "$who" = gcc ]; then gcc_samples+=("$ms"); else dcc_samples+=("$ms"); fi
        echo "  round $((r + 1))/$ROUNDS $who: ${ms} ms"
    done
done

ghash=$(hash_of "$TMP/run-gcc-0.out")
dhash=$(hash_of "$TMP/run-dcc-0.out")
if [ -z "$ghash" ] || [ -z "$dhash" ] || [ "$ghash" != "$dhash" ]; then
    echo "FAIL: Verification Hash 不一致 gcc='$ghash' dcc='$dhash'" >&2
    exit 1
fi

median() { mapfile -t s < <(printf '%s\n' "$@" | sort -n); echo "${s[$(( ${#s[@]} / 2 ))]}"; }
gcc_ms=$(median "${gcc_samples[@]}")
dcc_ms=$(median "${dcc_samples[@]}")
ratio_milli=$(( dcc_ms * 1000 / (gcc_ms > 0 ? gcc_ms : 1) ))
limit_milli=$(( BASELINE_RATIO_MILLI * (100 + LIMIT_PCT) / 100 ))

echo "SQLite speedtest1 -O2: gcc median ${gcc_ms} ms, dcc median ${dcc_ms} ms, ratio $(awk "BEGIN{printf \"%.3f\", $ratio_milli/1000}")"
echo "baseline ratio $(awk "BEGIN{printf \"%.2f\", $BASELINE_RATIO_MILLI/1000}"), limit $(awk "BEGIN{printf \"%.3f\", $limit_milli/1000}") (+${LIMIT_PCT}%), hash ${dhash}"
if [ "$ratio_milli" -le "$limit_milli" ]; then
    echo "RESULT: PASS (SQLite runtime perf)"
    exit 0
fi
echo "RESULT: FAIL (SQLite runtime ratio ${ratio_milli} > ${limit_milli} milli)" >&2
exit 1
