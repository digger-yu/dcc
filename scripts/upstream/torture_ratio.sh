#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# KPI 探针：torture60 的 `-O2/-O0` 墙钟比（判据 ≤2.3×）。
# 60 个单元全编一遍算一轮，两档交替各跑 R 轮，取中位数再相除。
#
# 注意：**总时间不能跨二进制比较**。带 debuginfo 的参考二进制（90 MB）每进程启动
# 开销更大，能把总时间抬高三倍；能比的是同一二进制内的比值。
#
# 用法：scripts/upstream/torture_ratio.sh <dcc 二进制> [--runs N] [--list FILE]
#   `--list` 默认 `scripts/baselines/torture60.txt`（首列文件名，`#` 注释）。
# 只读诊断，不参与门禁。
set -u
cd "$(dirname "$0")/../.." || exit 2

DCC="${1:-}"; shift || true
[ -n "$DCC" ] || { echo "用法: $0 <dcc> [--runs N] [--list FILE]" >&2; exit 2; }
case "$DCC" in /*) ;; *) DCC="$PWD/$DCC" ;; esac

RUNS=3
LIST="scripts/baselines/torture60.txt"
while [ $# -gt 0 ]; do
    case "$1" in
        --runs) RUNS="$2"; shift 2 ;;
        --list) LIST="$2"; shift 2 ;;
        *) echo "未知参数: $1" >&2; exit 2 ;;
    esac
done
[ -f "$LIST" ] || { echo "找不到清单: $LIST" >&2; exit 2; }

mapfile -t files < <(awk '!/^#/ && NF {print $1}' "$LIST")
[ "${#files[@]}" -gt 0 ] || { echo "清单为空: $LIST" >&2; exit 2; }
O=$(mktemp -d); trap 'rm -rf "$O"' EXIT

for lvl in 0 2; do
    ts=()
    for _ in $(seq 1 "$RUNS"); do
        s=$(date +%s%N)
        for f in "${files[@]}"; do
            "$DCC" "-O$lvl" -c -w -o "$O/x.o" "$f" >/dev/null 2>&1 \
                || { echo "FAIL $f -O$lvl" >&2; exit 2; }
        done
        e=$(date +%s%N); ts+=($(( (e - s) / 1000000 )))
    done
    printf -v "T$lvl" '%s\n' "${ts[@]}"
done

python3 - "$(basename "$DCC")" "$T0" "$T2" <<'PY'
import statistics, sys
tag, a, b = sys.argv[1], [int(x) for x in sys.argv[2].split()], [int(x) for x in sys.argv[3].split()]
m0, m2 = statistics.median(a), statistics.median(b)
print(f'[{tag}] units={len(a)}runs  -O0 {m0} ms {a}  -O2 {m2} ms {b}  ratio={m2/m0:.2f}x  (<=2.3x)')
sys.exit(0 if m2 <= 2.3 * m0 else 1)
PY
