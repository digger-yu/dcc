#!/bin/bash
# scripts/bench_sqlite.sh — SQLite amalgamation 的 gcc vs dcc 基准（编译期 + 运行时）
#
# 来源: /root/compare-claude-compiler/scripts/benchmark_sqlite.sh (V2) 的负载与相位,
# 适配成 dcc 可跑的形态, 口径与本仓 bench_vs_gcc.sh 一致（交错轮转 + 中位数）。
#
# 与上游脚本的两处必要差异, 每一处都有理由:
#
# 1) 两个 `hex(randomblob(...))` 换成确定性表达式。随机列会进结果集, 让「输出逐字节
#    相等」这个判据永远失败; 只改这两处, 其余 SQL 与原版 V2 完全相同。
#
# 2) 计时用 bash 内建 time + 交错轮转, 不依赖 /usr/bin/time（本机没装, 上游脚本的
#    `/usr/bin/time -v` 在这里会直接报错）。峰值 RSS 用 /proc/<pid>/status 的 VmHWM
#    轮询采样（VmHWM 是单调高水位, 粗采样也能抓到峰值）。
#
# 历史上还有第三处差异 —— 需要给两个编译器都加 `-Wno-incompatible-pointer-types`:
# dcc 曾把「经函数指针成员调用、且该指针返回函数指针」的表达式类型取成被调者自身的
# 签名（`struct V { void (*(*xDlSym)(struct V*, void*, const char*))(void); };` 的
# `return p->xDlSym(p,h,s);` 被误判 E1207, sqlite3.c:27932 因此编不过）。该缺陷已在
# parser 的字段声明符里修掉（外层后缀必须落在**返回类型**上, 不能当成形参表），现在
# 两个编译器都不带任何额外开关, 产物 SQL 输出仍与 gcc 逐字节一致（每轮校验）。
#
# 用法:
#   SQLITE_DIR=/root/sqlite-src-3540100 bash scripts/bench_sqlite.sh
#   PIN_CPU=2 bash scripts/bench_sqlite.sh          # 宿主有降频时务必绑核
#   COMPILE_ROUNDS=3 RUN_ROUNDS=5 bash scripts/bench_sqlite.sh
# 产出: bench-results/sqlite/（summary tsv、正确性 hash、各配置原始输出）
set -o pipefail

REPO=${DCC_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
DCC=${DCC:-$REPO/target/release/dcc}
RESULTS_DIR=${RESULTS_DIR:-$REPO/bench-results}
OUT=$RESULTS_DIR/sqlite

SQLITE_DIR=${SQLITE_DIR:-$REPO/tests/bench/sqlite}
SQLITE_URL=${SQLITE_URL:-https://www.sqlite.org/2024/sqlite-amalgamation-3460000.zip}

COMPILE_ROUNDS=${COMPILE_ROUNDS:-3}
RUN_ROUNDS=${RUN_ROUNDS:-5}
RUN_REPEAT=${RUN_REPEAT:-6}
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

# --- 负载 SQL（上游 V2 的相位, 加两处确定性替换） ---------------------------
SQL_FILE=$OUT/sqlite_workload.sql
cat > "$SQL_FILE" << 'SQLEOF'
.timer on

-- === PHASE 1: Table creation and bulk insert ===
CREATE TABLE test1(a INTEGER PRIMARY KEY, b TEXT, c REAL, d INTEGER);
BEGIN;
WITH RECURSIVE cnt(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM cnt WHERE x<100000)
INSERT INTO test1 SELECT x, 'text_value_' || x, x * 1.5, x % 1000 FROM cnt;
COMMIT;

-- === PHASE 2: Aggregation queries (CPU-intensive) ===
SELECT COUNT(*), SUM(c), AVG(c), MIN(c), MAX(c) FROM test1;
SELECT d, COUNT(*), AVG(c) FROM test1 GROUP BY d ORDER BY COUNT(*) DESC LIMIT 20;
SELECT d, SUM(c), AVG(a) FROM test1 GROUP BY d HAVING SUM(c) > 10000;

-- === PHASE 3: Sorting (CPU-intensive) ===
SELECT a, b, c FROM test1 ORDER BY c DESC LIMIT 100;
SELECT a, b, c FROM test1 ORDER BY b LIMIT 100;
SELECT a, b FROM test1 ORDER BY c ASC, a DESC LIMIT 100;

-- === PHASE 4: Index creation and indexed queries ===
CREATE INDEX idx_test1_b ON test1(b);
CREATE INDEX idx_test1_c ON test1(c);
CREATE INDEX idx_test1_d ON test1(d);

SELECT COUNT(*) FROM test1 WHERE b LIKE 'text_value_5%';
SELECT * FROM test1 WHERE c BETWEEN 1000.0 AND 2000.0 LIMIT 10;
SELECT * FROM test1 WHERE d = 500;

-- === PHASE 5: Join tests (CPU-intensive) ===
CREATE TABLE test2 AS SELECT a, 'copy_' || b as b2, c * 2 as c2 FROM test1 WHERE a % 10 = 0;
SELECT COUNT(*) FROM test1 INNER JOIN test2 ON test1.a = test2.a;
SELECT t1.a, t1.b, t2.b2 FROM test1 t1 JOIN test2 t2 ON t1.a = t2.a WHERE t1.c > 50000 LIMIT 20;

-- === PHASE 6: Subquery tests ===
SELECT COUNT(*) FROM test1 WHERE a IN (SELECT a FROM test2);
SELECT * FROM test1 WHERE c > (SELECT AVG(c2) FROM test2) LIMIT 10;
SELECT a, b, c FROM test1 WHERE a NOT IN (SELECT a FROM test2) AND d < 100 LIMIT 10;

-- === PHASE 7: Update and Delete (write performance) ===
BEGIN;
UPDATE test1 SET c = c * 2 WHERE a % 3 = 0;
COMMIT;

BEGIN;
UPDATE test1 SET b = 'updated_' || b WHERE d < 50;
COMMIT;

BEGIN;
DELETE FROM test1 WHERE a % 7 = 0;
COMMIT;

SELECT COUNT(*) FROM test1;

-- === PHASE 8: Aggregate computation ===
SELECT d % 100 as bucket, COUNT(*), SUM(c), AVG(c), MIN(a), MAX(a)
FROM test1 GROUP BY d % 100 ORDER BY SUM(c) DESC LIMIT 20;

-- === PHASE 9: Re-insert and more computation ===
-- 上游是 hex(randomblob(8))：随机值会进结果集，无法逐字节比对，改成确定性表达式
CREATE TABLE test3(id INTEGER PRIMARY KEY, val TEXT, num REAL);
BEGIN;
WITH RECURSIVE cnt(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM cnt WHERE x<50000)
INSERT INTO test3 SELECT x, printf('%016x', x*7919), (x * 7 % 1000) * 0.01 FROM cnt;
COMMIT;

SELECT t1.a, t3.val FROM test1 t1 JOIN test3 t3 ON (t1.a % 50000 + 1) = t3.id LIMIT 100;
SELECT num, COUNT(*) FROM test3 GROUP BY CAST(num * 10 AS INTEGER) ORDER BY COUNT(*) DESC LIMIT 20;

-- === PHASE 10: Cleanup ===
DROP TABLE test2;
DROP TABLE test3;
DROP TABLE test1;

.quit
SQLEOF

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

time_run() {
    local out real user sys
    out=$( { time "$@" > /dev/null 2>&1; } 2>&1 )
    read -r real user sys <<< "$out"
    [ -n "$real" ] || { echo "0.0 0.0 0.0"; return; }
    awk -v r="$real" -v u="$user" -v s="$sys" 'BEGIN { printf "%.1f %.1f %.1f\n", r*1000, u*1000, s*1000 }'
}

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
echo "== 运行时基准: ${NCONF} 配置 x ${RUN_ROUNDS} 轮 (每样本 ${RUN_REPEAT} 次执行) =="
RUN_TSV=$OUT/run_samples.tsv
: > "$RUN_TSV"

sql_loop() { # bin rawfile
    local bin=$1 raw=$2 i
    for ((i = 0; i < RUN_REPEAT; i++)); do
        "$bin" :memory: < "$SQL_FILE" > "$raw" 2>&1
    done
}

# 预热
for ((i = 0; i < NCONF; i++)); do
    sql_loop "$OUT/bin/${CONFIG_NAMES[$i]}" /dev/null > /dev/null 2>&1
done

for ((r = 0; r < RUN_ROUNDS; r++)); do
    for ((j = 0; j < NCONF; j++)); do
        idx=$(( (r + j) % NCONF ))
        name=${CONFIG_NAMES[$idx]}
        raw="$OUT/raw/${name}.txt"
        read -r real user _sys <<< "$(time_run sql_loop "$OUT/bin/$name" "$raw")"
        printf '%s\t%s\t%s\n' "$name" "$real" "$user" >> "$RUN_TSV"
    done
done

# --- 正确性：去掉 .timer 的计时行后逐字节比对 -------------------------------
echo "== 正确性 (stdout 去计时行后 MD5) =="
CORR=$OUT/correctness.txt
: > "$CORR"
declare -A HASH
for ((i = 0; i < NCONF; i++)); do
    name=${CONFIG_NAMES[$i]}
    grep -vE '^(Run Time|CPU Time):' "$OUT/raw/$name.txt" > "$OUT/raw/${name}.filtered.txt"
    HASH[$name]=$(md5sum "$OUT/raw/${name}.filtered.txt" | cut -d' ' -f1)
    printf '%-8s %s\n' "$name" "${HASH[$name]}" >> "$CORR"
done

STATUS=PASS
for ((i = 1; i < NCONF; i++)); do
    [ "${HASH[${CONFIG_NAMES[$i]}]}" = "${HASH[gcc-O0]}" ] || STATUS=FAIL
done
echo "status: $STATUS" >> "$CORR"
echo "  status: $STATUS"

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
            awk -F'\t' -v n="$name" -v rep="$RUN_REPEAT" '
                { v[NR]=$2; u[NR]=$3 }
                END{
                    if (NR == 0) exit
                    if (NR % 2) med=v[(NR+1)/2]; else med=(v[NR/2]+v[NR/2+1])/2
                    if (NR % 2) umed=u[(NR+1)/2]; else umed=(u[NR/2]+u[NR/2+1])/2
                    printf "%s\t%.1f\t%.1f\t%.1f\t%.1f\n", n, med/rep, v[1]/rep, v[NR]/rep, umed/rep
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
    echo "run_repeat=$RUN_REPEAT"
    echo "pin_cpu=${PIN_CPU:-none}"
    echo "status=$STATUS"
    echo "date=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$OUT/metadata.txt"

echo ""
echo "== 编译期（中位数，ms；峰值 RSS 为采样值）=="
while IFS=$'\t' read -r name med min max rss; do
    printf '  %-8s median=%7s ms  min=%7s  max=%7s  peak_rss=%8s KB\n' "$name" "$med" "$min" "$max" "$rss"
done < "$OUT/compile_summary.tsv"

echo "== 运行时（单次执行，ms）=="
while IFS=$'\t' read -r name med min max umed; do
    printf '  %-8s median=%8s ms  min=%8s  max=%8s  user=%8s\n' "$name" "$med" "$min" "$max" "$umed"
done < "$OUT/run_summary.tsv"

echo ""
echo "== 完成: $OUT =="
echo "生成报告: bash scripts/bench_report.sh"
[ "$STATUS" = PASS ] || exit 1
