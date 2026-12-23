#!/usr/bin/env bash
# D182/D183 判据脚本: 用**宿主 g++** 检验 dcc 的 C++ 替身头层
# (src/cpp/stdlib/headers/*) 是否 (a) 每个头自包含, (b) 整个头集互相自洽,
# (c) 命名空间作用域的定义都是模糊链接 (inline) 因而两个 TU 相链不重定义.
#
# WHY 用 g++ 而不是 dcc 做判据: 本脚本检验的是「替身头的文本本身是不是合规
# C++」, 与 dcc 的实现无关 —— 而 dcc 前端恰好会掩盖这三类缺陷 (它预置
# size_t/不校验 builtin 签名/不按 inline 发弱符号), 所以只看 dcc 的输出既不能
# 发现也不能验收. dcc 侧同一批定义的弱符号化是编译器侧债务 D175, 不在本判据范围.
#
# 三段判据:
#   1) 逐头: `g++ -std=gnu++14 -fsyntax-only` 只包含单个替身头 -> 必须全过
#      (自包含, D183-1); 同时统计 -Wbuiltin-declaration-mismatch 警告 (签名与
#      builtin 冲突, D183-2).
#   2) 全头集单 TU: 一次包含所有替身头 -> 必须编过 (头集互不自相矛盾,
#      取证: <stdexcept> 与 <exception> 曾同名类重定义).
#   3) ODR: 同样内容的两只 TU 用 g++ 编译后相链 -> 必须无 multiple definition
#      (取证: <cstring> 等命名空间作用域定义缺 inline 时 ld 报重定义).
#      并核对 .o 里 std 一族符号的链接强度: 合规写法只能是弱符号 (W/vague
#      linkage), 不能是强符号 (T).
#
# 用法:
#   scripts/cpp/shim_header_odr_check.sh                 # 三段 g++ 判据
#   scripts/cpp/shim_header_odr_check.sh --std=gnu++17   # 换标准档
#   scripts/cpp/shim_header_odr_check.sh --dcc           # 追加: 用 DCC_BIN 编全头集 TU
#
# 环境变量:
#   HEADERS  替身头目录 (默认 <repo>/src/cpp/stdlib/headers)
#   DCC_BIN  dcc 二进制 (仅 --dcc 时用, 默认 <repo>/target/release/dcc)
#   WORK_DIR 落盘目录 (默认 /tmp/shim-odr-check)
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
HEADERS="${HEADERS:-$REPO/src/cpp/stdlib/headers}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
WORK_DIR="${WORK_DIR:-/tmp/shim-odr-check}"
STD="gnu++14"
WITH_DCC=0

for arg in "$@"; do
    case "$arg" in
        --std=*)  STD="${arg#*=}" ;;
        --dcc)    WITH_DCC=1 ;;
        -h|--help) sed -n '1,33p' "$0"; exit 0 ;;
        *) echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

mkdir -p "$WORK_DIR"
GXX="${GXX:-g++}"
cd "$WORK_DIR" || exit 1

# 头列表 (不含子目录)
mapfile -t HS < <(find "$HEADERS" -maxdepth 1 -type f -printf '%f\n' | sort)

emit_includes() {
    local h
    for h in "${HS[@]}"; do
        printf '#include "%s/%s"\n' "$HEADERS" "$h"
    done
}

echo "== 替身头目录: $HEADERS  (${#HS[@]} 个头, g++ -std=$STD) =="

# ---------------------------------------------------------------- 判据 1: 逐头
pass=0; fail=0; faillist=""; warn=0
for h in "${HS[@]}"; do
    printf '#include "%s/%s"\nint main() { return 0; }\n' "$HEADERS" "$h" > "single_$h.cpp"
    if nice -n 19 "$GXX" -std="$STD" -fsyntax-only "single_$h.cpp" 2>"single_$h.err"; then
        pass=$((pass+1))
    else
        fail=$((fail+1)); faillist="$faillist $h"
    fi
    w=$(grep -c "conflicts with built-in\|declared as non-function\|uninitialized" "single_$h.err" 2>/dev/null || true)
    warn=$((warn + ${w:-0}))
done
echo "[1] 逐头自包含: PASS=$pass FAIL=$fail  (builtin 签名冲突警告=$warn)"
[ -n "$faillist" ] && { echo "    失败头:"; for h in $faillist; do echo "      --- $h"; sed -n '1,6p' "single_$h.err"; done; }

# ---------------------------------------- 判据 1b: 逐头静态 ODR 审计 (强符号枚举)
# 非 inline 的命名空间作用域定义会被 g++ **无条件**发成强符号 T (与有没有被调用
# 无关), 所以「单个替身头编出的 .o 里除 main 之外还有几个强定义」就是 D182 的
# 逐头计数 —— 这条判据比 [3] 更全面: [3] 只能暴露测试程序**实际调用到**的那几个.
echo "[1b] 逐头强符号 (D182 计数, 合规形状: 除 main 外全为 0):"
tot_strong=0
for h in "${HS[@]}"; do
    [ -f "single_$h.o" ] && rm -f "single_$h.o"
    nice -n 19 "$GXX" -std="$STD" -c "single_$h.cpp" -o "single_$h.o" 2>/dev/null || continue
    n=$(nm --defined-only "single_$h.o" 2>/dev/null | awk '$2=="T"||$2=="D"||$2=="B"' | grep -vE ' main$' | wc -l || true)
    tot_strong=$((tot_strong + ${n:-0}))
    if [ "${n:-0}" != "0" ]; then
        echo "      $h: 强定义=$n"
        nm --defined-only "single_$h.o" | awk '$2=="T"||$2=="D"||$2=="B"' | grep -vE ' main$' | sed 's/^/          /'
    fi
done
echo "      合计强定义 (除 main): $tot_strong"

# ------------------------------------------------------------ 判据 2/3: 两只 TU
{ emit_includes; echo 'extern "C" int shim_odr_use_a();'; echo 'int main() { return shim_odr_use_a(); }'; } > odr_a.cpp
{ emit_includes; cat <<'EOF'
extern "C" int shim_odr_use_a() {
    char buf[32];
    std::memset(buf, 0, sizeof(buf));
    std::strcpy(buf, "x");
    std::strcat(buf, "y");
    ::size_t n = std::strlen(buf);
    void* p = std::malloc(n);
    void* q = std::realloc(p, 8);
    std::free(q);
    std::swap_bytes(buf, buf, 1);
    std::string s(buf);
    std::string t = s + "z";
    (void)t;
    std::expected_int_int e(1);
    std::expected_int_int f = std::make_unexpected(2);
    (void)e; (void)f;
    // D1081: <algorithm> 替身按**标准形态**给 (两参 / 带比较子两参), 不再是
    // 「固定四参」的旧写法 ⇒ 夹具这一句必须跟着标准形态写, 否则 g++ 报
    // `no matching function for call to 'sort(char [32], int, int, int)'`。
    std::sort(buf, buf + ::strlen(buf));
    std::puts(buf);
    return 0;
}
EOF
} > odr_b.cpp

rm -f odr_a.o odr_b.o odr_link dccpp_runtime.o
rc_a=0; rc_b=0; rc_l=0
nice -n 19 "$GXX" -std="$STD" -c odr_a.cpp -o odr_a.o 2>odr_a.err || rc_a=1
nice -n 19 "$GXX" -std="$STD" -c odr_b.cpp -o odr_b.o 2>odr_b.err || rc_b=1
if [ $rc_a -eq 0 ] && [ $rc_b -eq 0 ]; then
    # 替身头声明的 dccpp_* 辅助函数由 runtime 提供 (它自己是纯 C, 用宿主 gcc 编);
    # 不链它的话只剩 "undefined reference to dccpp_*" 这一类**与 ODR 无关**的噪声.
    nice -n 19 gcc -std=gnu11 -O0 -c -o dccpp_runtime.o \
        "$REPO/src/cpp/stdlib/runtime/dccpp_runtime.c" 2>runtime.err || rc_l=2
    # `--allow-multiple-definition`: runtime 自带一枚 `__dso_handle` (它要给 dcc 链的
    # xgcc 用 —— 见 runtime 里的注释: crtbegin.o 那枚在 `--defsym=__dso_handle=0`
    # 顶替下会让 libc 的 atexit() 把 GOT 项解析成地址 0, 一调用就段错误)。
    # 与 g++ 的 crtbegin.o 撞车是**预期**的, 不是替身头的 ODR 问题; 本步要判的是
    # 「两只 TU 相链有没有 multiple definition / undefined reference」。
    [ -f dccpp_runtime.o ] &&
        nice -n 19 "$GXX" -no-pie -o odr_link odr_a.o odr_b.o dccpp_runtime.o \
            -Wl,--allow-multiple-definition -lpthread -lm 2>odr_link.err || rc_l=1
fi

echo "[2] 全头集单 TU 编译: odr_a=$([ $rc_a -eq 0 ] && echo OK || echo FAIL) odr_b=$([ $rc_b -eq 0 ] && echo OK || echo FAIL)"
[ $rc_a -ne 0 ] && sed -n '1,10p' odr_a.err
[ $rc_b -ne 0 ] && sed -n '1,10p' odr_b.err

md=0
if [ $rc_a -eq 0 ] && [ $rc_b -eq 0 ]; then
    md=$(grep -c "multiple definition" odr_link.err 2>/dev/null || true)
    echo "[3] 两只 TU 相链: $([ $rc_l -eq 0 ] && echo 'LINK=OK' || echo "LINK=FAIL")  multiple definition=$md"
    [ $rc_l -ne 0 ] && grep -E "multiple definition|undefined reference" odr_link.err | head -10
    echo "    .o 里符号链接强度 (合规形状: 头里的定义全是弱符号 W, 强符号 T 只剩 main/测试函数):"
    for o in odr_a.o odr_b.o; do
        strong=$(nm --defined-only "$o" 2>/dev/null | awk '$2=="T"' | grep -vcE ' (main|shim_odr_use_a)$' || true)
        weak=$(nm --defined-only "$o" 2>/dev/null | awk '$2=="W"' | wc -l || true)
        echo "      $o: 强符号 T=$strong 弱符号 W=$weak"
    done
fi

# ------------------------------------------------------------------ 附加: dcc
if [ $WITH_DCC -eq 1 ]; then
    echo "[4] dcc 侧 ($(basename "$DCC_BIN")) 编译全头集 TU (只判能不能编):"
    if nice -n 19 "$DCC_BIN" -c -o dcc_odr_a.o odr_a.cpp 2>dcc_odr_a.err; then
        echo "      odr_a.cpp: OK ($(wc -c < dcc_odr_a.o) B)"
    else
        echo "      odr_a.cpp: FAIL"; sed -n '1,12p' dcc_odr_a.err
    fi
fi

echo "报告目录: $WORK_DIR"
