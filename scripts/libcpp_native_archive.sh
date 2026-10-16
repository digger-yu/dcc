#!/usr/bin/env bash
# 证明 libcpp.a 里的每个 .o 都出自 dcc 自己, 而不是宿主 cc (方案 Step 2 的完成判据 D1、
# Step 8 的 L0 交付判据)。
#
# 为什么需要它: 此前文档记录的「libcpp 14/14 完成」是 legacy 路径把降级出的 C 文本交给
# 宿主 `cc` 编译的结果 —— 产物确实是「编出来了」, 但不是 dcc 编的, 于是所有基于它的
# 完成度结论都无效 (§0.3 D1)。Step 2 删掉那条路径后, 必须有一个**可复跑的客观判据**
# 来防止同样的事以另一种形式再发生, 所以这里用 ELF 指纹逐只 .o 判定来源。
#
# 指纹判据 (两个方向一起用, 避免单一特征误判):
#   * GCC/binutils 的 -c 产物一定带 `.comment` 段 (内容含 "GCC:") 与 `.note.gnu.property`;
#     dcc 两者都不生成 —— 缺这两段是「非宿主 cc 产物」的必要条件。
#   * dcc 的 .o 必须带 `.text` 且有已定义的函数符号 (证明它真被编译过, 不是空壳)。
#   更强、也更直接的判据是让 dcc 在自己的产物里写 `.comment = dcc <version>`; 那会牵动
#   ELF section 表与既有字节级快照/reproducible 测试, 登记为独立项, 不在本脚本里偷做。
#
# 用法:
#   scripts/libcpp_native_archive.sh                 # 编译 14 个真 TU + 归档 + 逐只验指纹
#   scripts/libcpp_native_archive.sh --no-build      # 只校验已存在的 .o
#   KEEP_OBJECTS=1 ...                               # 保留 .o 便于排查
# 环境变量:
#   GCC_SRC   GCC 源码根 (默认 /root/gcc-15.3.0)
#   DCC_BIN   dcc 二进制 (默认 <repo>/target/release/dcc)
#   JOBS      并行度 (默认 2, 方案 §0 的资源约束要求限流, 不放 nproc)
#   WORK_DIR  输出目录 (默认 <repo>/.work_tmp/libcpp-archive)
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/.." && pwd)"
GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
JOBS="${JOBS:-2}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/libcpp-archive}"
BUILDDIR="$GCC_SRC/build"

# makeucnid / makeuname2c 是构建期表生成器 (方案 §0.1 说明与 §3 Step 8), 归 L1 单独处理,
# 所以 libcpp.a 的真实目标是这 14 个 TU。
REAL_TUS="charset directives errors expr files identifiers init lex line-map macro mkdeps pch symtab traditional"
DO_BUILD=1
for arg in "$@"; do
    case "$arg" in
        --no-build) DO_BUILD=0 ;;
        -h|--help)  sed -n '1,32p' "$0"; exit 0 ;;
        *)          echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

[ -x "$DCC_BIN" ] || { echo "缺 dcc 二进制: $DCC_BIN (先 cargo build --release -j2)" >&2; exit 1; }
INC="-DHAVE_CONFIG_H -I$BUILDDIR/libcpp -I$GCC_SRC/libcpp -I$GCC_SRC/include -I$GCC_SRC/libcpp/include"

mkdir -p "$WORK_DIR/obj" "$WORK_DIR/log"

if [ "$DO_BUILD" = 1 ]; then
    echo "== 用 dcc 编译 libcpp 的 14 个真 TU (JOBS=$JOBS, 限流) =="
    printf '%s\0' $REAL_TUS | xargs -0 -P "$JOBS" -I{} bash -c '
        src="'"$GCC_SRC"'/libcpp/{}.cc"
        out="'"$WORK_DIR"'/obj/{}.o"
        log="'"$WORK_DIR"'/log/{}.log"
        if nice -n 10 '"$DCC_BIN"' -c '"$INC"' -o "$out" "$src" >"$log" 2>&1 && [ -s "$out" ]; then
            :
        else
            rm -f "$out"
        fi
    '
fi

echo "== 逐只 .o 验来源指纹 =="
fail_hostish=0; fail_empty=0; ok=0; missing=()
for tu in $REAL_TUS; do
    o="$WORK_DIR/obj/$tu.o"
    if [ ! -f "$o" ]; then missing+=("$tu"); continue; fi
    # 判据 1: 不得是宿主 cc/binutils 产物
    comment=$(readelf -p .comment "$o" 2>/dev/null | tr -d '\n')
    notes=$(readelf -S "$o" 2>/dev/null | grep -c "note.gnu.property")
    if [ -n "$comment" ] || [ "$notes" != "0" ]; then
        echo "  HOST-CC 指纹: $tu.o  (comment='$comment' note=$notes)"
        fail_hostish=$((fail_hostish + 1))
        continue
    fi
    # 判据 2: 必须真的有代码。两条子判据**分别**取证后再判定: 只说「空壳」会把
    # 「readelf/nm 本身没跑成」误读成「dcc 没编出代码」(实测踩过一次不可复现的
    # directives.o 空壳判定, 复查同一只 .o 两条子判据都过), 而这条判据的产出正是
    # 用来区分「前端缺口」与「基建短板」的, 判据自己不能是模糊的。
    has_text=$(readelf -S "$o" 2>/dev/null | grep -c ' \.text ')
    n_defined=$(nm --defined-only -g "$o" 2>/dev/null | grep -cE ' [TWD] ')
    if [ "$has_text" = "0" ] || [ "$n_defined" = "0" ]; then
        echo "  空壳: $tu.o  (.text 段数=$has_text, 已定义外部符号数=$n_defined, 大小=$(stat -c%s "$o") 字节)"
        fail_empty=$((fail_empty + 1))
        continue
    fi
    ok=$((ok + 1))
done

echo "  dcc 产物且非空: $ok / $(echo $REAL_TUS | wc -w)"
[ "${#missing[@]}" -gt 0 ] && echo "  未编出 .o 的 TU: ${missing[*]}"
[ "$fail_hostish" = 0 ] || echo "  ✗ 有 $fail_hostish 只 .o 带宿主 cc 指纹 (D1 未消除)"
[ "$fail_empty" = 0 ]    || echo "  ✗ 有 $fail_empty 只 .o 是空壳"

if [ "$fail_hostish" = 0 ] && [ "$fail_empty" = 0 ] && [ "${#missing[@]}" = 0 ]; then
    echo "== 归档 libcpp.a =="
    rm -f "$WORK_DIR/libcpp.a"
    ar rcs "$WORK_DIR/libcpp.a" "$WORK_DIR"/obj/*.o
    echo "  $WORK_DIR/libcpp.a ($(members=$(ar t "$WORK_DIR/libcpp.a" | wc -l) 个成员))"
    echo "PASS: libcpp.a 的每个 .o 都可由 readelf 证明出自 dcc"
    exit 0
fi
echo "FAIL: 尚不满足 Step 2/Step 8 的产物来源判据"
exit 1
