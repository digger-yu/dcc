#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/probes/dcc_alloc_sites.sh —— 小分配调用点归因（只读诊断，不参与门禁）。
#
# 用法：
#   bash scripts/probes/dcc_alloc_sites.sh -- ./target/release/dcc -std=gnu11 -O2 \
#        -c -o /tmp/open.o /root/build-7.1-all/fs/open.i
#
# 环境变量：
#   DCC_SITE_MAX   只采样 <= 该字节数，默认 16
#   DCC_SITE_RATE  每 N 次采样 1 次，默认 50
#   OUT            输出目录，默认 /tmp/dcc_alloc_sites
set -u
cd "$(dirname "$0")/../.." || exit 2
[ "${1:-}" = "--" ] && shift
[ $# -gt 0 ] || { echo "需要 dcc 命令" >&2; exit 2; }

OUT=${OUT:-/tmp/dcc_alloc_sites}
BIN=${BIN:-./target/release/dcc}
MAXSZ=${DCC_SITE_MAX:-16}
MINSZ=${DCC_SITE_MIN:-0}
RATE=${DCC_SITE_RATE:-50}
mkdir -p "$OUT"
SO="$OUT/dcc_alloc_sites.so"
RAW="$OUT/sites.raw"

gcc -O2 -fPIC -shared -o "$SO" scripts/probes/dcc_alloc_sites.c -ldl || {
    echo "缺 gcc，无法构建拦截器" >&2; exit 2; }

: >"$RAW"
DCC_SITE_OUT="$RAW" DCC_SITE_MAX="$MAXSZ" DCC_SITE_MIN="$MINSZ" \
    DCC_SITE_RATE="$RATE" \
    LD_PRELOAD="$SO" "$@" >/dev/null 2>&1
rc=$?

echo "=== 采样 ${MINSZ}..${MAXSZ}B  间隔 1/${RATE}  退出码 ${rc} ==="
head -1 "$RAW"

python3 - "$RAW" "$BIN" <<'PY'
import subprocess, sys, collections
raw, binpath = sys.argv[1], sys.argv[2]
rows = []
for line in open(raw, encoding='utf-8', errors='replace'):
    line = line.strip()
    if not line or line.startswith('#'):
        continue
    parts = line.split()
    if len(parts) < 2:
        continue
    rows.append((int(parts[0]), parts[1:]))

# 收集所有需要符号化的地址
addrs = sorted({a for _, fr in rows for a in fr})
sym = {}
if addrs:
    p = subprocess.run(['addr2line', '-f', '-C', '-e', binpath] + addrs,
                       capture_output=True, text=True)
    lines = p.stdout.splitlines()
    for i, a in enumerate(addrs):
        fn = lines[2 * i].strip() if 2 * i < len(lines) else '??'
        loc = lines[2 * i + 1].strip() if 2 * i + 1 < len(lines) else '??'
        sym[a] = (fn, loc)

# 选「第一个 dcc 自身的帧」作为归因键（跳过 std/core/alloc 分配机制）
STD_PREFIX = ('std::', 'core::', 'alloc::', '<*const', '<alloc::',
              '<std::', '<core::', '??')
def is_std(fn):
    return fn.startswith(STD_PREFIX)

agg = collections.Counter()
where = {}
for n, fr in rows:
    key = None
    for a in fr:
        fn, loc = sym.get(a, ('??', '??'))
        if not is_std(fn):
            key = (a, fn, loc)
            break
    if key is None:
        key = (fr[-1], *sym.get(fr[-1], ('??', '??')))
    agg[key[1:]] += n

total = sum(agg.values())
print(f"=== 采样点总数 {total}，唯一调用点 {len(agg)} ===")
print(f"{'次数':>8} {'占比':>7}  {'函数':<46} 位置")
for (fn, loc), n in agg.most_common(25):
    f2 = fn if len(fn) <= 46 else fn[:43] + '...'
    print(f"{n:8d} {n/total*100:6.1f}%  {f2:<46} {loc}")
PY
