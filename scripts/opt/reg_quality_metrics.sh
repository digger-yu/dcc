#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# reg_quality_metrics.sh — 代码质量三列读数（指令数 / 栈帧访问数 / 循环体形态）
#
# 为什么要有这个脚本：本仓「寄存器分配与指令选择」那条结论（dcc -O2 的循环体
# 是 gcc 的 3 倍长、每轮固定若干次栈访问）此前是靠一次性 python 片段量出来的，
# 既不可复跑，也没法在改动前后逐列对比。这里把它固化成唯一真源：
#
#   insn        函数体指令条数
#   frame_mem   函数体里「基址是帧寄存器」的访存条数（dcc 的帧基是 r13，
#               gcc 用 rbp/rsp；按 --cc 取值，口径写在下面 frame_regs()）
#   loop_insn   最大回边区间（近似最内层热点循环体）的指令条数
#   loop_mem    同一区间内的帧访存条数
#   frame_span  函数体里帧寄存器上出现的最大位移绝对值（帧大小代理量）
#
# 口径（本脚本即真源）：
#   * 反汇编一律 `objdump -d`（AT&T），一行一条指令，不数伪指令与空行。
#   * 「循环体」= 向后跳转里跨度最大的那一对 (目标标签, 跳转指令]；
#     不做 CFG 归约，因此对多重嵌套循环给的是「最外层那个最大区间」，
#     这正好是我们要对比的「热点循环」形态。无回边的函数记 `-`。
#   * 计数只看指令行，不看注释/符号行。
#
# 用法：
#   bash scripts/opt/reg_quality_metrics.sh --cc dcc --opt -O2 --src p8.c --fn run
#   bash scripts/opt/reg_quality_metrics.sh --cc gcc --opt -O2 --obj /tmp/x.o --fn run,main
#   bash scripts/opt/reg_quality_metrics.sh --cc dcc --opt -O2 --src p8.c --fn run --run 100000000
#
#   --cc     dcc | gcc（决定编译器路径与帧寄存器集合）
#   --opt    传给编译器的优化旗标，默认 -O2
#   --src    C 源；不给则必须给 --obj
#   --obj    现成目标文件（跳过编译）
#   --fn     逗号分隔的函数名列表；默认统计 .text 里所有全局函数
#   --run    给了就在统计后跑一次产物（毫秒），缺省不跑
#   --label  输出行的 label 列（A/B 时填 before/after）
set -u

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
DCC=${DCC:-$REPO/target/release/dcc}
CC=dcc
OPT=-O2
SRC=
OBJ=
FNS=
RUN_ITERS=
LABEL=-

while [ $# -gt 0 ]; do
    case "$1" in
        --cc) CC=$2; shift 2 ;;
        --opt) OPT=$2; shift 2 ;;
        --src) SRC=$2; shift 2 ;;
        --obj) OBJ=$2; shift 2 ;;
        --fn) FNS=$2; shift 2 ;;
        --run) RUN_ITERS=$2; shift 2 ;;
        --label) LABEL=$2; shift 2 ;;
        -h|--help) sed -n '2,40p' "$0"; exit 0 ;;
        *) echo "未知参数: $1" >&2; exit 2 ;;
    esac
done

if [ -z "$OBJ" ] && [ -z "$SRC" ]; then
    echo "必须给 --src 或 --obj" >&2
    exit 2
fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# 编译到目标文件。GNU 栈保护/加固旗标一律不带，否则 -O2 下会多出
# __stack_chk 相关访存，把「帧访问数」这一列污染成编译器旗标差异。
cflags=(-O0)
case "$OPT" in
    -O*) cflags=("$OPT") ;;
esac

if [ -z "$OBJ" ]; then
    case "$CC" in
        dcc) cc_bin=$DCC ;;
        gcc) cc_bin=gcc ;;
        *) echo "--cc 只认 dcc/gcc: $CC" >&2; exit 2 ;;
    esac
    OBJ=$TMP/obj.o
    if ! "$cc_bin" "${cflags[@]}" -fno-stack-protector -c "$SRC" -o "$OBJ" >"$TMP/cc.log" 2>&1; then
        echo "编译失败（$CC $OPT $SRC）:" >&2
        sed -n '1,20p' "$TMP/cc.log" >&2
        exit 1
    fi
fi

objdump -d "$OBJ" > "$TMP/dis.txt" 2>/dev/null || {
    echo "objdump 失败: $OBJ" >&2
    exit 1
}

python3 - "$TMP/dis.txt" "$CC" "$LABEL" "$OPT" "${SRC:-$OBJ}" "$FNS" <<'PY'
import re
import sys

dis_path, cc, label, opt, src, fns = sys.argv[1:7]
fns = [f for f in fns.split(',') if f]

# 帧寄存器集合：dcc 的帧基固定为 r13（见 emit/func_setup.rs）；gcc 用 rbp/rsp。
frame_regs = ('r13',) if cc == 'dcc' else ('rbp', 'rsp')
frame_re = re.compile(r'\(%(?:' + '|'.join(frame_regs) + r')\)')

lines = open(dis_path, encoding='utf-8', errors='replace').read().splitlines()
# 切函数：`0000000000000000 <run>:` 到下一个同形行
funcs = []
cur = None
for ln in lines:
    m = re.match(r'^[0-9a-f]+ <([^>]+)>:\s*$', ln)
    if m:
        cur = {'name': m.group(1), 'body': []}
        funcs.append(cur)
        continue
    if cur is not None and re.match(r'^\s+[0-9a-f]+:\s', ln):
        cur['body'].append(ln.rstrip())

def split_line(ln):
    """一行反汇编 → (地址, 指令文本)。地址是判定回边目标的唯一可靠锚点：
    本地标签在 objdump 里不带名字，跳转写成 `jne 4011a8 <run+0x18>`。"""
    m = re.match(r'^\s+([0-9a-f]+):\s+(?:[0-9a-f]{2}\s+)*\s*(.*)$', ln)
    if not m:
        return None, ''
    return int(m.group(1), 16), m.group(2).strip()

def analyze(body):
    pairs = [split_line(b) for b in body]
    pairs = [(a, t) for a, t in pairs if t]
    texts = [t for _, t in pairs]
    insn = len(texts)
    mem = sum(1 for t in texts if frame_re.search(t))

    # 地址 → 下标，再找向后跳转里跨度最大的那一对
    addr_idx = {a: i for i, (a, _) in enumerate(pairs)}
    labels = {t[:-1]: i for i, t in enumerate(texts) if re.match(r'^[.\w$]+:$', t)}
    best = None
    for i, (_, t) in enumerate(pairs):
        m = re.match(r'^j\w+\s+([0-9a-f]+)\b', t)
        tgt = addr_idx.get(int(m.group(1), 16)) if m else None
        if tgt is None:
            m2 = re.match(r'^j\w+\s+([.\w$]+)', t)
            tgt = labels.get(m2.group(1)) if m2 else None
        if tgt is not None and tgt < i:
            span = (tgt, i)
            if best is None or span[1] - span[0] > best[1] - best[0]:
                best = span
    max_disp = 0
    for t in texts:
        for d in re.findall(r'(-?\d+)\(%', t):
            try:
                max_disp = max(max_disp, abs(int(d)))
            except ValueError:
                pass
    if best is None:
        return insn, mem, None, None, max_disp
    seg = texts[best[0]:best[1] + 1]
    seg = [t for t in seg if not re.match(r'^[.\w$]+:', t)]
    lmem = sum(1 for t in seg if frame_re.search(t))
    return insn, mem, len(seg), lmem, max_disp

print("label\tcc\topt\tsrc\tfn\tinsn\tframe_mem\tloop_insn\tloop_mem\tframe_span")
for f in funcs:
    if fns and f['name'] not in fns:
        continue
    if not fns and f['name'].startswith('.'):
        continue
    insn, mem, linsn, lmem, disp = analyze(f['body'])
    li = '-' if linsn is None else str(linsn)
    lm = '-' if lmem is None else str(lmem)
    print(f"{label}\t{cc}\t{opt}\t{src}\t{f['name']}\t{insn}\t{mem}\t{li}\t{lm}\t{disp}")
PY

# 运行时间（只在给了 --run 且是 --src 时跑，产物已经编好）
if [ -n "$RUN_ITERS" ] && [ -n "$SRC" ]; then
    case "$CC" in
        dcc) cc_bin=$DCC ;;
        gcc) cc_bin=gcc ;;
    esac
    bin=$TMP/run.bin
    if "$cc_bin" "${cflags[@]}" -o "$bin" "$SRC" -lm >"$TMP/link.log" 2>&1; then
        best=999999
        for _ in 1 2 3; do
            s=$(date +%s%N)
            "$bin" "$RUN_ITERS" >/dev/null 2>&1
            e=$(date +%s%N)
            ms=$(( (e - s) / 1000000 ))
            [ "$ms" -lt "$best" ] && best=$ms
        done
        printf '%s\t%s\t%s\t%s\trun_ms\t%s\t-\t-\t-\t-\n' \
            "$LABEL" "$CC" "$OPT" "$SRC" "$best"
    else
        echo "链接失败，跳过 --run（$CC）:" >&2
        sed -n '1,10p' "$TMP/link.log" >&2
    fi
fi
