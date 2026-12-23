#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# 分配器份额探针（`docs/reports/dcc-kernel-build-verify-report.md`）：
# 把同一份预处理的 TU 连编 R 次，用 `perf report -s comm,symbol` 的 self-time 归属，
# 算 malloc 家族（malloc/free/cfree/realloc/calloc/unlink_chunk/memmove）与
# clone+drop（clone/drop_in_place）各占 dcc self-time 的比例。
#
# 为什么必须按内核 TU 口径：torture60 语料上这两个份额只有 0.5–2.8%，而
# 27%/11% 基准与内核 TU 同量级；同一二进制换语料能差 20–50 倍，口径混了就判错。
#
# 用法：scripts/probes/kpi_share_probe.sh <dcc 二进制> [--tu FILE.i] [--runs N] [--tag NAME] [--out DIR]
#   默认 TU 取内核构建树的 fs/open.i（可用 DCC_KERNEL_TREE 覆盖根），R=3。
#
# **必须用未 strip 的二进制**（`CARGO_PROFILE_RELEASE_STRIP=none cargo build --release`）：
# release profile 默认 `strip="symbols"`，strip 后 `clone`/`drop_in_place` 等 Rust 符号
# 不可见，clone+drop 会读成 0.00%（假读数），malloc 家族只少数几个点。脚本检测到
# clone 份额为 0 时会打印警告。
# 只读诊断：不改产物、不参与门禁；需要 perf。
set -u
cd "$(dirname "$0")/../.." || exit 2

DCC="${1:-}"; shift || true
[ -n "$DCC" ] || { echo "用法: $0 <dcc> [--tu FILE.i] [--runs N] [--tag NAME] [--out DIR]" >&2; exit 2; }
case "$DCC" in /*) ;; *) DCC="$PWD/$DCC" ;; esac

TREE="${DCC_KERNEL_TREE:-/root/build-7.1-all}"
TU="$TREE/fs/open.i"
RUNS=3
TAG=""
OUT="$PWD/tmpx/perfshares"
while [ $# -gt 0 ]; do
    case "$1" in
        --tu)   TU="$2"; shift 2 ;;
        --runs) RUNS="$2"; shift 2 ;;
        --tag)  TAG="$2"; shift 2 ;;
        --out)  OUT="$2"; shift 2 ;;
        *) echo "未知参数: $1" >&2; exit 2 ;;
    esac
done
[ -f "$TU" ] || { echo "找不到 TU: $TU" >&2; exit 2; }
[ -n "$TAG" ] || TAG="$(basename "${TU%.i}")-$(basename "$DCC")"
command -v perf >/dev/null || { echo "需要 perf" >&2; exit 2; }
mkdir -p "$OUT"

O=$(mktemp -d); trap 'rm -rf "$O"' EXIT
data="$OUT/$TAG-ktu.data"
# 编译失败时 `perf record` 自己仍返回 0（子 shell 的退出码不穿透），夹具会拿一段
# 只跑到诊断点的残样算份额 ⇒ 用标记文件把「整轮都编过」钉住，否则样本一律作废。
marker="$O/ran_ok"
rm -f "$marker"
perf record -e cpu-clock -F 999 -q -o "$data" -- bash -c \
    'for i in $(seq 1 '"$RUNS"'); do "'"$DCC"'" -O2 -c -o '"$O"'/o$i.o "'"$TU"'" || exit 2; done; : > '"$marker"'' 2>&1 | tail -1
[ -f "$marker" ] || { echo "编译失败：$TU 在 $DCC 下没编过，本次样本不可用（份额会偏读）" >&2; exit 3; }
perf report -i "$data" --stdio -s comm,symbol --percent-limit 0 > "$OUT/$TAG-ktu.txt" 2>/dev/null || exit 2

python3 - "$TAG" "$OUT/$TAG-ktu.txt" <<'PY'
import re, sys
tag, path = sys.argv[1], sys.argv[2]
pat = re.compile(r'^\s*([\d.]+)%\s+(\S+)\s+\[(.)\]\s+(\S+)')
rows = [m.groups() for m in (pat.match(l) for l in open(path, errors='replace')) if m]
dcc = [(float(p), k, s) for p, c, k, s in rows if c == 'dcc']
tot = sum(p for p, _, _ in dcc)
user = sum(p for p, k, _ in dcc if k == '.')
def share(rx):
    r = re.compile(rx)
    return sum(p for p, _, s in dcc if r.search(s))
mem = share(r'malloc|free|cfree|realloc|calloc|unlink_chunk|memmove')
clo = share(r'clone|drop_in_place')
print(f'[{tag}] dcc self={tot:.1f}pts user={user:.1f}pts')
print(f'  malloc family {mem:.2f}pts = {100*mem/tot:.2f}% of self, {100*mem/user:.2f}% of user')
print(f'  clone+drop    {clo:.2f}pts = {100*clo/tot:.2f}% of self, {100*clo/user:.2f}% of user')
if tot > 0 and clo == 0.0:
    print('  警告：clone+drop 读数为 0，大概率是二进制被 strip 了符号；'
          '请用 CARGO_PROFILE_RELEASE_STRIP=none 重建后再测')
PY
