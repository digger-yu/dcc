#!/usr/bin/env bash
# D176 门禁探针: 把 GCC configure 用来判定「这台机器的 C++ 编译器支持 C++14」的
# Autoconf 特性探针 (config/ax_cxx_compile_stdcxx.m4) 按 `namespace test_*` 逐块
# 拆开, 每块单独成一个 TU 编一遍, 输出 通过/失败 与首错, 用来量化
#   configure: error: *** A compiler with support for C++14 language features is required.
# 这条墙还剩几块砖。
#
# WHY 逐块而不是整体: 整体探针只有一个「过/不过」位, 修了一块看不出进展;
# 而 GCC 的 configure **必须**整块全过才会往下走, 所以「还差哪几块、各自差在
# 哪个特性」才是可执行的工单。WHY 从 m4 现抽而不是抄一份 conftest.cpp:
# m4 是唯一真源, 升级 GCC 时探针内容会变, 抄本会悄悄失真。
#
# 用法:
#   scripts/gcc/configure_cxx14_probe.sh                        # 用仓库 target/release/dcc
#   DCC_BIN=/path/to/dcc scripts/gcc/configure_cxx14_probe.sh    # 固定二进制快照
#   scripts/gcc/configure_cxx14_probe.sh --compiler=g++          # 真值对照 (应全过)
#   scripts/gcc/configure_cxx14_probe.sh --std=c++17             # 换标准档
#
# 环境变量:
#   GCC_SRC   GCC 源码根 (默认 /root/gcc-15.3.0)
#   DCC_BIN   dcc 二进制 (默认 <repo>/target/release/dcc)
#   WORK_DIR  日志目录 (默认 <repo>/.work_tmp/cxx14-probe)
#   JOBS      并行度 (默认 1; 本探针只跑小块, 无需并行)
#
# 退出码: 0 = 全部块通过 (configure 的 C++14 门禁已闭合); 2 = 仍有失败块; 1 = 环境错误
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/cxx14-probe}"
JOBS="${JOBS:-1}"
COMPILER="dcc"
STD="gnu++14"
M4="$GCC_SRC/config/ax_cxx_compile_stdcxx.m4"

for arg in "$@"; do
    case "$arg" in
        --compiler=*) COMPILER="${arg#*=}" ;;
        --std=*)      STD="${arg#*=}" ;;
        -h|--help)    sed -n '1,30p' "$0"; exit 0 ;;
        *) echo "未知参数: $arg" >&2; exit 1 ;;
    esac
done

BIN="$DCC_BIN"
if [[ "$COMPILER" == "g++" ]]; then
    BIN="g++"
elif [[ ! -x "$DCC_BIN" ]]; then
    echo "找不到 dcc: $DCC_BIN (先 cargo build --release)" >&2
    exit 1
fi
[[ -f "$M4" ]] || { echo "缺 m4 探针源: $M4" >&2; exit 1; }

OUT="$WORK_DIR/${STD}_${COMPILER}"
rm -rf "$OUT"; mkdir -p "$OUT/blk"

# ---- 从 m4 抽块 -------------------------------------------------------------
# testbody_<N> 由 testbody_new_in_11 / _14 / _17 串起来; 抽出每个 new_in_* 段,
# 段内按 `namespace test_X {` 配平花括号切块, 每块配上「段首 + 段尾」保证
# #if/#else/#endif 与 `namespace cxx11 {` 的闭合都原样成立。
python3 - "$M4" "$STD" "$OUT/blk" <<'PY'
import io, re, sys

m4path, std, outdir = sys.argv[1], sys.argv[2], sys.argv[3]
src = io.open(m4path, encoding='utf-8').read()

def macro_body(name):
    """取 m4_define([name], [[body]]) 里的 body (方括号配平)。"""
    i = src.find('m4_define([%s],' % name)
    if i < 0:
        return None
    j = src.index('[[', i) + 2
    depth, k = 1, j
    while k < len(src) and depth:
        if src[k] == '[':
            depth += 1
        elif src[k] == ']':
            depth -= 1
            if depth == 0:
                break
        k += 1
    # 外层 [[ ]] 各多一个右括号, 去掉收尾的 ']]'
    return src[j:k].rstrip().rstrip(']').rstrip()

# 标准档 -> 需要串起来的 testbody 段
segs = {'11': ['new_in_11'],
        '14': ['new_in_11', 'new_in_14'],
        '17': ['new_in_11', 'new_in_14', 'new_in_17'],
        '20': ['new_in_11', 'new_in_14', 'new_in_17', 'new_in_20']}
key = re.sub(r'^c\+\+', '', std.replace('gnu++', ''))
want = segs.get(key)
if want is None:
    sys.exit('不支持的标准档: %s (可用 11/14/17/20)' % std)

BLOCK = re.compile(r'namespace\s+(test_[A-Za-z_0-9]+)\s*\{')
made = 0
for seg in want:
    body = macro_body('_AX_CXX_COMPILE_STDCXX_testbody_%s' % seg)
    if body is None:
        sys.exit('m4 里找不到段: testbody_%s' % seg)
    spans = [(m.group(1), m.start(), None) for m in BLOCK.finditer(body)]
    if not spans:
        continue
    first = spans[0][1]
    prefix, suffix = body[:first], None
    # 每块的收尾用「最后一块之后的全部文本」, 这样段尾的 `} // namespace cxx11`
    # 与 #endif 一定跟着, 条件编译与名字空间闭合天然平衡。
    last_end = None
    out = []
    for name, s, _ in spans:
        i = body.index('{', s)
        depth, k = 0, i
        while k < len(body):
            if body[k] == '{':
                depth += 1
            elif body[k] == '}':
                depth -= 1
                if depth == 0:
                    break
            k += 1
        out.append((name, s, k + 1))
        last_end = k + 1
    suffix = body[last_end:]
    for name, s, e in out:
        fn = '%s/%s__%s.cpp' % (outdir, seg.replace('new_in_', ''), name)
        io.open(fn, 'w', encoding='utf-8').write(prefix + body[s:e] + suffix + '\n')
        made += 1
print('blocks=%d' % made)
PY

mapfile -t TUS < <(ls "$OUT"/blk/*.cpp 2>/dev/null)
if [[ ${#TUS[@]} -eq 0 ]]; then
    echo "没抽出任何块 (m4 结构变了?)" >&2
    exit 1
fi

# ---- 逐块编译 --------------------------------------------------------------
run_one() {
    local tu="$1" name base log rc
    name="$(basename "${tu%.cpp}")"
    log="$OUT/${name}.log"
    if [[ "$COMPILER" == "g++" ]]; then
        "$BIN" -std="$STD" -fsyntax-only "$tu" > "$log" 2>&1; rc=$?
    else
        "$BIN" -std="$STD" -c -o "$OUT/${name}.o" "$tu" > "$log" 2>&1; rc=$?
    fi
    [[ $rc -eq 0 ]] && echo "PASS $name" || echo "FAIL $name"
}
export -f run_one
export BIN STD COMPILER OUT

RESULTS="$(printf '%s\n' "${TUS[@]}" | nice -n 19 xargs -P "$JOBS" -I{} bash -c 'run_one {}' | sort)"
printf '%s\n' "$RESULTS" > "$OUT/results.txt"

pass=$(grep -c '^PASS' "$OUT/results.txt")
fail=$(grep -c '^FAIL' "$OUT/results.txt")
echo "== C++14 configure 门禁探针 ($COMPILER -std=$STD): PASS=$pass FAIL=$fail"
if [[ "$fail" -gt 0 ]]; then
    echo "-- 失败块首错:"
    awk '$1=="FAIL"{print $2}' "$OUT/results.txt" | while read -r b; do
        printf '%-40s %s\n' "$b" \
            "$(grep -m1 -E 'error|Error|undefined' "$OUT/${b}.log" 2>/dev/null | cut -c1-74)"
    done | sort
    echo "报告: $OUT/results.txt"
    [[ "$COMPILER" == "dcc" ]] && exit 2
fi
exit 0
