#!/usr/bin/env bash
# blockers_gate.sh —— 「dcc 编译 GCC 自身」这条工程线的**总门禁**。
#
# 它把四道判据串成一次运行, 每道都给出**可读数**, 不是只给退出码:
#
#   [1] cargo build --release          —— 编译得过
#   [2] cargo test --release           —— 失败清单与**基线**逐条比对
#                                          (基线 = scripts/baselines/test_failures.txt)
#   [3] scripts/cpp/shim_header_odr_check.sh —— 替身头 ODR / 自包含 / 链接三段
#   [4] scripts/gcc/build_with_dcc.sh  —— 54 个 driver TU 的批量编译 + xgcc 链接
#
# WHY 用「基线比对」而不是「零失败」: 这条工程线在一堆**已知**缺口上继续往前推
# (每一轮修好一个, 首错就往下一层挪)。若把既有失败也算成新失败, 就没法看出
# 「这一轮有没有把别的搞坏」; 所以判据是「**不许新增**」+ 「总量不许变大」。
# 基线清单随每次合入更新 (新增的既有失败必须显式写进基线文件, 不许静默放过)。
#
# 用法:
#   bash scripts/gcc/blockers_gate.sh              # 全跑
#   bash scripts/gcc/blockers_gate.sh --no-gcc     # 只跑 [1][2][3] (不跑 54 TU 全量, 快)
#   JOBS=8 bash scripts/gcc/blockers_gate.sh       # 透传并行度给 [4]
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$REPO"

BASELINE="scripts/baselines/test_failures.txt"
OUT="${OUT:-/root/gcc-15.3.0/build-dcc-only}"
JOBS="${JOBS:-8}"
WITH_GCC=1
[[ "${1:-}" == "--no-gcc" ]] && WITH_GCC=0

rc_total=0
say() { printf '\n=== %s ===\n' "$*"; }
fail() { printf '[FAIL] %s\n' "$*"; rc_total=1; }
ok()   { printf '[OK]   %s\n' "$*"; }

# ---------------------------------------------------------------- [1] build
say "[1] cargo build --release"
if cargo build --release 2>&1 | tail -5; then
    ok "编译通过"
else
    fail "编译失败"
    exit 1
fi

# ------------------------------------------------------------------ [2] test
say "[2] cargo test --release (与基线逐条比对)"
tlog="$(mktemp)"
# `--no-fail-fast`: 缺了它, cargo 在**第一个**失败的测试二进制后就停 ⇒ 基线只覆盖
# 排在它前面的那些二进制 (实测漏掉了整个 tests/targets/cpp_abi_gcc_cross_check.rs 组:
# 3 个 group 测试失败)。基线不完整 ⇒ 门禁会漏报。
cargo test --release --no-fail-fast 2>&1 | tee "$tlog" | grep -E '^test result:' | tail -5
# 测试目标**编译不过**时一行 `test result` 都没有, 旧解析只能得到空清单, 于是
# 「无新增失败」是一句空话 (实测 `d466cb99` 之后三个 `#[cfg(test)]` 编译错误
# 被这样吞掉, 直到 `babeea7f` 才恢复)。只要日志里出现 "could not compile"
# 就当场判失败, 不再让「跑不起来」冒充「跑过了」。
if grep -q 'could not compile' "$tlog"; then
    fail "测试目标编译失败, 见 $tlog"
fi
# 失败清单: rust libtest 的 "failures:" 段**第一块**是测试名 (4 空格 + 不含空白的
# 名字), 后面跟一个空行; 再往后的 `---- name stdout ----` 与断言输出不是名字。
# 旧解析一直收到下一个 `test result` 才停, 会把断言输出里的缩进行也当成测试名
# (实测一份失败日志能收出 2 万条假名字)。
awk '/^failures:$/{f=1;next} f&&/^$/{f=0;next} f&&/^    [^ ]+$/{sub(/^ +/,"");print}' "$tlog" \
    | LC_ALL=C sort -u > /tmp/gate_failures.txt
base_n=$(wc -l < "$BASELINE")
now_n=$(wc -l < /tmp/gate_failures.txt)
echo "    基线失败 $base_n 条 / 本次失败 $now_n 条"
if [[ -f "$BASELINE" ]]; then
    newf="$(LC_ALL=C comm -23 /tmp/gate_failures.txt <(LC_ALL=C sort "$BASELINE"))"
    gonef="$(LC_ALL=C comm -13 /tmp/gate_failures.txt <(LC_ALL=C sort "$BASELINE"))"
    if [[ -n "$newf" ]]; then
        fail "新增失败 $(printf '%s\n' "$newf" | grep -c . ) 条:"
        printf '%s\n' "$newf" | sed 's/^/      + /'
    else
        ok "无新增失败"
    fi
    [[ -n "$gonef" ]] && printf '    已修好: %s\n' "$(printf '%s ' $gonef)"
    # 基线里若有已经变绿的, 提醒把它从基线文件里删掉 (基线只该越短)
    if [[ -n "$gonef" ]]; then
        printf '    [提示] 基线文件可去掉: %s\n' "$(printf '%s\n' "$gonef" | tr '\n' ' ')"
    fi
else
    fail "找不到基线文件 $BASELINE"
fi

# ------------------------------------------------------------------ [3] odr
say "[3] scripts/cpp/shim_header_odr_check.sh"
odrlog="$(mktemp)"
bash scripts/cpp/shim_header_odr_check.sh 2>&1 | tee "$odrlog" \
    | grep -E '^\[[0-9]\]|multiple definition|error:' | head -20
if grep -q 'FAIL=[1-9]' "$odrlog"; then
    fail "替身头逐头自包含有失败"
elif grep -q 'odr_a=FAIL\|odr_b=FAIL' "$odrlog"; then
    fail "替身头全头集单 TU 编译失败"
elif grep -q 'LINK=FAIL' "$odrlog"; then
    fail "两只 TU 相链失败"
else
    ok "替身头三段全过 (自包含 / 全头集 / 相链)"
fi

# ------------------------------------------------------------------ [4] gcc
if (( WITH_GCC == 1 )); then
    say "[4] scripts/gcc/build_with_dcc.sh (54 个 driver TU)"
    gcclog="$(mktemp)"
    JOBS="$JOBS" OUT="$OUT" bash scripts/gcc/build_with_dcc.sh 2>&1 | tee "$gcclog" \
        | grep -E '^\[FAIL\]|^\[汇总\]|^\[OK\] xgcc|^\[链接\]|未解析符号' | head -40
    summary="$(grep -o 'dcc 编译成功 [0-9]* / [0-9]*' "$gcclog" | tail -1)"
    [[ -n "$summary" ]] && echo "    $summary"
    if grep -q '未解析符号 0 条' "$gcclog"; then
        ok "xgcc 链接零未解析符号"
    else
        n="$(grep -o '未解析符号 [0-9]* 条' "$gcclog" | tail -1)"
        # 未解析符号是这条工程线的核心债务：`--warn-unresolved-symbols` 会让
        # 它们以 0 地址进产物（调用即段错误），所以「链接成功」不等于「闭合」。
        # 目标口径是 0 条；当前未达 0 时只报读数（台账 docs/ 里逐条登记根因），
        # 达 0 之后把这里改成 fail 即成为硬判据。
        printf '    [读数] %s (目标 0 条)\n' "${n:-未解析符号数未知}"
    fi
    # 成功口径是「`xgcc --version` 退出码 0」。build_with_dcc.sh 对**全齐**
    # 与**部分 TU 缺但仍能运行**两种结局分别打印 `[DONE] … 达成` 与
    # `[PARTIAL] xgcc --version 已正常输出 …`; 旧检查只认后者, 于是在 54/54 全绿
    # 的那一轮反而判失败。
    if grep -qE '\[DONE\] 完整 dcc-only gcc 构建达成|\[PARTIAL\] xgcc --version 已正常输出' "$gcclog"; then
        ok "xgcc --version 正常输出"
    else
        fail "xgcc --version 仍不通"
    fi
else
    say "[4] 跳过 (--no-gcc)"
fi

say "总判据"
if (( rc_total == 0 )); then
    ok "全部通过"
else
    fail "有门禁未过"
fi
exit $rc_total
