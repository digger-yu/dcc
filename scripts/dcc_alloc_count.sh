#!/usr/bin/env bash
# scripts/dcc_alloc_count.sh —— 对一条 dcc 命令做分配计数（报告 §8.22/§8.23 的口径）。
#
# 用法：
#   bash scripts/dcc_alloc_count.sh <tag> -- <dcc 及参数…>
#   DCC_ALLOC_REPS=3 bash scripts/dcc_alloc_count.sh open-i -- \
#       ./target/release/dcc -O2 -c -o /tmp/open.o /root/build-7.1-all/fs/open.i
#
# 输出：每轮末尾各一份 `TOTAL …` 行 + 尺寸直方图；末轮汇总打印到 stdout。
# 落在 `$OUT`（默认 `scripts/baselines/alloc_count/`）。
#
# 纪律：只读诊断，不改产物字节、不参与门禁。拦截器转发到 glibc 的 `__libc_*`，
# 因此对 Rust 的 `System` 分配器（= malloc 族）完整可见；带线程时靠原子计数。
set -u
cd "$(dirname "$0")/.." || exit 2
TAG=${1:?需要 tag}
shift
[ "${1:-}" = "--" ] && shift
[ $# -gt 0 ] || { echo "需要 dcc 命令" >&2; exit 2; }
OUT=${OUT:-$PWD/scripts/baselines/alloc_count}
REPS=${DCC_ALLOC_REPS:-1}
mkdir -p "$OUT"
SO="$OUT/alloc_count.so"
if [ ! -x "$SO" ] || [ scripts/dcc_alloc_count.c -nt "$SO" ]; then
    gcc -O2 -fPIC -shared -o "$SO" scripts/dcc_alloc_count.c -ldl || {
        echo "缺 gcc，无法构建拦截器" >&2; exit 2; }
fi
RAW="$OUT/$TAG.raw"
: >"$RAW"
for r in $(seq 1 "$REPS"); do
    LD_PRELOAD="$SO" DCC_ALLOC_OUT="$RAW" "$@" >/dev/null 2>&1 || {
        echo "第 $r 轮失败：$*" >&2; exit 2; }
done
echo "raw: $RAW（$REPS 轮追加写入）"
awk -v tag="$TAG" '
    # 直方图行：`  <=      16  calls=    14744726 bytes=     159037795`
    /^TOTAL/ {
        for (i = 2; i <= NF; i++) { split($i, kv, "="); tot[kv[1]] += kv[2] }
        n++
        next
    }
    /^ *<=/ {
        # 字段布局：`<=` `16` `calls=` `9919` `bytes=` `58664`
        size = $2
        for (i = 3; i < NF; i += 2) {
            tag2 = $i; sub(/=$/, "", tag2)
            sz[size, tag2] += $(i + 1)
        }
        next
    }
    END {
        printf "[%s] blocks=%d (每轮一份 TOTAL)\n", tag, n
        printf "  calls=%d bytes=%d frees=%d reallocs=%d\n",
               tot["calls"] / n, tot["bytes"] / n, tot["frees"] / n, tot["reallocs"] / n
        # 固定顺序打印（awk 关联数组无序；尺寸集合与 dcc_alloc_count.c 的 edges 一致）
        m = split("16 32 64 128 256 512 1024 2048 4096 8192 16384 32768 65536 131072 1048576 999999999", order, " ")
        for (j = 1; j <= m; j++) {
            s = order[j]
            printf "  <=%-10s calls=%12d bytes=%14d\n", s, sz[s, "calls"] / n, sz[s, "bytes"] / n
        }
    }
' "$RAW"
