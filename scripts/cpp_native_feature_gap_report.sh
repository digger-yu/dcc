#!/usr/bin/env bash
# Step 0 — 把"现状"变成可重跑的事实 (原 C++ native 收敛方案 §3 Step 0；
# 该方案文档已退役, 结论见 docs/cpp_native_gcc_ledger_local.md)。
#
# 这个脚本做三件事, 顺序固定:
#   1. 先构建再探测: 默认 `nice -n 10 cargo build --release -j2`, 并校验 target/release/dcc
#      的 mtime 不早于 src/**/*.rs 中最新者; 陈旧又没构建 → 直接报错退出。
#      原因见方案 §0.1 说明二: 曾用 20:41 的旧二进制去验 20:57 已改的源码, 得出过
#      "bswap 仍阻塞"的错误结论, 而 gcc_tree_cpp_probe.sh 自己不会重编 dcc。
#   2. 能力矩阵: 遍历 CppFeature::ALL_FEATURES, 打印每项 native/e2e/level。
#      真源是 src/cpp/feature_matrix.rs::report_lines(), 脚本只搬运不重复统计。
#   3. 探测: 对每个 probe 组件在 **强制限流** (JOBS=2 + nice -n 10) 下调用
#      scripts/gcc_tree_cpp_probe.sh, 汇总"通过数"与"错误频次 top-N"。
#
# 输出: 一页纯文本报告 → .work_tmp/cpp_native_gap_report.txt (不进仓库)。
# 报告里「通过数」列与「错误频次 top-N」两段的口径与方案 §0.1 表格一致, 便于人工核对。
#
# 能力矩阵出口为什么是 `cargo test --lib` 而不是 CLI 子命令 / example:
#   - 零 CLI 侵入: 不碰 driver.rs / cli.rs / main.rs (其他人正在改), 也不新增
#     examples/ 文件 (超出本次交付的文件面);
#   - `--lib` 只编译库的单元测试目标, 不编译 tests/ 下的集成测试, 是成本最低的
#     "让 Rust 自己吐出矩阵"的出口; 测试把行写到 .work_tmp/feature_matrix_report.txt,
#     脚本读该文件 (--nocapture 同时打到终端, 便于人工核对);
#   - 默认用 dev profile: 报告要的是源码里的常量矩阵, 与优化档位无关, 而本 crate
#     有 300+ 个 .rs, dev 编译远快于 opt-level=3 的 release, 能明显缩短与并行构建
#     的 cargo 锁竞争窗口。要 release 就设 MATRIX_PROFILE=release。
#   - 不传 `--features gcc_src`: 该出口不依赖任何 feature, 传了只会让 cargo 多编译
#     一份不同 fingerprint 的库, 纯粹加剧锁竞争。
#
# 用法:
#   scripts/cpp_native_feature_gap_report.sh                    # 完整跑 (构建 + 矩阵 + 探测)
#   scripts/cpp_native_feature_gap_report.sh --dry-run          # 只打印将要执行的命令
#   scripts/cpp_native_feature_gap_report.sh --components=libcpp --top=20
#
# 环境变量 (覆盖后仍默认限流):
#   GCC_SRC         GCC 源码根 (默认 /root/gcc-15.3.0, 透传给 probe)
#   DCC_BIN         dcc 二进制 (默认 <repo>/target/release/dcc)
#   PROBE           probe 脚本路径 (默认 <repo>/scripts/gcc_tree_cpp_probe.sh)
#   COMPONENTS      逗号分隔组件清单 (默认 libcpp,generator,gcc-cpp,gcc-cp,gcc-c)
#   JOBS            probe 并行度 (默认 2; probe 自己默认 nproc, 这里必须强制限流)
#   NICE            构建/探测的 nice 值 (默认 10)
#   TOP_N           每组件错误频次排行条数 (默认 5)
#   REPORT_OUT      报告路径 (默认 <repo>/.work_tmp/cpp_native_gap_report.txt)
#   MATRIX_OUT      矩阵文本路径 (默认 <repo>/.work_tmp/feature_matrix_report.txt)
#   WORK_DIR        probe 日志目录 (默认 <repo>/.work_tmp/gcc-cpp-probe, 须与 probe 一致)
#   SKIP_BUILD      =1 跳过构建 (此时二进制陈旧会硬错退出, 防止陈旧结论)
#   SKIP_MATRIX     =1 不跑 cargo test, 直接复用 MATRIX_OUT
#   MATRIX_TIMEOUT  矩阵出口墙钟上限秒 (默认 900, 防止 cargo 锁把报告无限挂住)
#   MATRIX_PROFILE  dev (默认) 或 release
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/.." && pwd)"
MATRIX_SRC="$REPO/src/cpp/feature_matrix.rs"

GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
PROBE="${PROBE:-$SCRIPT_DIR/gcc_tree_cpp_probe.sh}"
JOBS="${JOBS:-2}"
NICE="${NICE:-10}"
TOP_N="${TOP_N:-5}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/gcc-cpp-probe}"
REPORT_OUT="${REPORT_OUT:-$REPO/.work_tmp/cpp_native_gap_report.txt}"
MATRIX_OUT="${MATRIX_OUT:-$REPO/.work_tmp/feature_matrix_report.txt}"
MATRIX_TIMEOUT="${MATRIX_TIMEOUT:-900}"
SKIP_BUILD="${SKIP_BUILD:-0}"
SKIP_MATRIX="${SKIP_MATRIX:-0}"
DRY_RUN=0

IFS=',' read -r -a COMPONENTS <<< "${COMPONENTS:-libcpp,generator,gcc-cpp,gcc-cp,gcc-c}"

for arg in "$@"; do
    case "$arg" in
        --dry-run)       DRY_RUN=1 ;;
        --components=*)  IFS=',' read -r -a COMPONENTS <<< "${arg#*=}" ;;
        --top=*)         TOP_N="${arg#*=}" ;;
        -h|--help)       sed -n '1,48p' "$0"; exit 0 ;;
        *) echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

# cargo 常装在 ~/.cargo/bin, 而非交互 shell 的默认 PATH (CI / 裸 bash 里找不到)。
if ! command -v cargo >/dev/null 2>&1 && [[ -x "$HOME/.cargo/bin/cargo" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

mkdir -p "$(dirname "$REPORT_OUT")" || { echo "无法创建报告目录" >&2; exit 2; }
REPORT_BUF="$REPORT_OUT.tmp.$$"
BUILD_LOG="$REPORT_OUT.build.log"
MATRIX_LOG="$REPORT_OUT.matrix.log"
: > "$REPORT_BUF"
trap 'rm -f "$REPORT_BUF"' EXIT

# say: 同一行既打到终端也进报告 —— 报告必须能独立复现数字, 不能只留在终端历史里。
say() { printf '%s\n' "$*" | tee -a "$REPORT_BUF" >/dev/null; printf '%s\n' "$*"; }
cmd() { say "+ $*"; }
mtime_of() { [[ -e "$1" ]] && date -r "$1" '+%Y-%m-%d %H:%M:%S' || echo '<不存在>'; }
count_lines() { [[ -f "$1" ]] && wc -l < "$1" | tr -d ' [:space:]' || echo 0; }

# src/ 下比 $DCC_BIN 更新的第一个 .rs; 空串表示二进制不比源码旧。
# 只看 src/ 不看 tests/: 探测消费的是 dcc 二进制, 集成测试改动不影响后端行为。
newer_src_than_bin() {
    find "$REPO/src" -name '*.rs' -type f -newer "$DCC_BIN" -print -quit 2>/dev/null || true
}

STALE_HINT=""
check_freshness() {
    STALE_HINT=""
    if [[ ! -e "$DCC_BIN" ]]; then
        STALE_HINT="二进制不存在: $DCC_BIN"
        return 0
    fi
    local f
    f="$(newer_src_than_bin)"
    [[ -n "$f" ]] && STALE_HINT="$DCC_BIN ($(mtime_of "$DCC_BIN")) 比源码 $f ($(mtime_of "$f")) 旧"
    return 0
}

finish() {  # 无论成功还是硬错, 都把已写出的部分落成报告文件 (数字要能被事后检查)。
    mv -f "$REPORT_BUF" "$REPORT_OUT"
    trap - EXIT
    exit "${1:-0}"
}

# 矩阵出口命令 (dev profile 默认; 见脚本头部注释的取舍)。
MATRIX_PROFILE="${MATRIX_PROFILE:-dev}"
MATRIX_CMD=(nice -n "$NICE" cargo test -j2 --lib --
    cpp::feature_matrix::tests::dump_feature_matrix_report --exact --nocapture)
[[ "$MATRIX_PROFILE" == "release" ]] && MATRIX_CMD=(nice -n "$NICE" cargo test --release -j2 --lib --
    cpp::feature_matrix::tests::dump_feature_matrix_report --exact --nocapture)

say "== C++ native 能力缺口报告 (方案 §3 Step 0) =="
say "生成时间: $(date '+%Y-%m-%d %H:%M:%S')   主机: $(uname -sr)"
say "仓库: $REPO"
say "GCC_SRC: $GCC_SRC   模式: $([[ $DRY_RUN == 1 ]] && echo dry-run || echo run)   限流: JOBS=$JOBS nice=$NICE -j2"
say "git: $(git -C "$REPO" rev-parse --short HEAD 2>/dev/null || echo '<无 git>')"
# 报告落在 .work_tmp/, 方案要求"不进仓库"; 这里只核对不修改 .gitignore。
if git -C "$REPO" check-ignore -q .work_tmp/ 2>/dev/null; then
    say ".gitignore 已忽略 .work_tmp/: 是"
else
    say ".gitignore 已忽略 .work_tmp/: 否 (本脚本不修改 .gitignore, 请人工确认)"
fi
say ""

# ------------------------------------------------------------------ 1. 先构建再探测
say "-- [1] 构建与新鲜度校验 --"
check_freshness
if [[ "$SKIP_BUILD" == 1 ]]; then
    if [[ -n "$STALE_HINT" ]]; then
        say "结果: 硬错退出 — SKIP_BUILD=1 但二进制陈旧 → $STALE_HINT"
        say "原因: 用陈旧二进制得到的错误队列会误导优先级排序 (方案 §0.1 说明二)。"
        say "处理: 去掉 SKIP_BUILD, 或先执行 nice -n $NICE cargo build --release -j2。"
        finish 3
    fi
    say "SKIP_BUILD=1: 跳过构建; 新鲜度校验通过"
else
    [[ -n "$STALE_HINT" ]] && say "触发重编: $STALE_HINT"
    cmd "nice -n $NICE cargo build --release -j2"
    if [[ $DRY_RUN == 1 ]]; then
        say "(dry-run: 未构建)"
    else
        if ! command -v cargo >/dev/null 2>&1; then
            say "结果: 硬错退出 — 找不到 cargo (期望在 \$HOME/.cargo/bin)"
            finish 4
        fi
        (cd "$REPO" && nice -n "$NICE" cargo build --release -j2) > "$BUILD_LOG" 2>&1
        rc=$?
        say "cargo build --release -j2 退出码: $rc   日志: $BUILD_LOG"
        if [[ $rc -ne 0 ]]; then
            say "结果: 硬错退出 — 构建失败, 绝不使用旧二进制出数字"
            finish 4
        fi
        check_freshness
        if [[ -n "$STALE_HINT" ]]; then
            say "结果: 硬错退出 — 构建后二进制仍陈旧 → $STALE_HINT (构建期间源码又变了, 请重跑)"
            finish 4
        fi
        say "结果: 校验通过, 后续探测使用刚构建的二进制"
    fi
fi
say "二进制: $DCC_BIN   mtime: $(mtime_of "$DCC_BIN")"
say ""

# ------------------------------------------------------------------ 2. 能力矩阵
say "-- [2] 能力矩阵 (真源 src/cpp/feature_matrix.rs::report_lines) --"
if [[ $DRY_RUN == 1 ]]; then
    cmd "${MATRIX_CMD[*]}"
    if [[ -s "$MATRIX_OUT" ]]; then
        say "(dry-run: 未执行 cargo test; 以下复用已存在的 $MATRIX_OUT)"
        while IFS= read -r line; do say "$line"; done < "$MATRIX_OUT"
    else
        say "(dry-run: $MATRIX_OUT 不存在, 矩阵段为空)"
    fi
else
    need_matrix=1
    if [[ "$SKIP_MATRIX" == 1 ]]; then
        need_matrix=0
        say "SKIP_MATRIX=1: 不重跑 cargo test"
        # 缓存可能比矩阵真源旧, 必须显式标注, 否则报告里的数字会被当成当前事实。
        [[ -s "$MATRIX_OUT" && "$MATRIX_SRC" -nt "$MATRIX_OUT" ]] && \
            say "警告: $MATRIX_OUT 比 feature_matrix.rs 旧, 矩阵数字可能已过期"
    elif [[ -s "$MATRIX_OUT" && ! "$MATRIX_SRC" -nt "$MATRIX_OUT" ]]; then
        need_matrix=0
        say "复用 $MATRIX_OUT (不比 feature_matrix.rs 陈旧, 跳过 cargo test 以免抢 cargo 锁)"
    else
        cmd "${MATRIX_CMD[*]}"
        if ! command -v cargo >/dev/null 2>&1; then
            say "警告: 找不到 cargo, 矩阵出口不可用"
        else
            # timeout 兜底: 别人占着 cargo 锁时宁可降级到缓存, 不能让整份报告无限挂住。
            (cd "$REPO" && timeout -k 10 "$MATRIX_TIMEOUT" "${MATRIX_CMD[@]}") > "$MATRIX_LOG" 2>&1
            mrc=$?
            say "矩阵出口 (profile=$MATRIX_PROFILE) 退出码: $mrc   日志: $MATRIX_LOG"
            [[ $mrc -ne 0 ]] && say "警告: cargo test 未成功, 下面尽量降级为已有缓存"
        fi
    fi
    if [[ -s "$MATRIX_OUT" ]]; then
        say "来源: $MATRIX_OUT   mtime: $(mtime_of "$MATRIX_OUT")"
        while IFS= read -r line; do say "$line"; done < "$MATRIX_OUT"
        matrix_total=$(grep -c . "$MATRIX_OUT" || true)
        matrix_native=$(printf '%s\n' "$(grep -c "$(printf '\t')native=1$(printf '\t')" "$MATRIX_OUT" || true)")
        matrix_e2e=$(printf '%s\n' "$(grep -c "$(printf '\t')e2e=1$(printf '\t')" "$MATRIX_OUT" || true)")
        matrix_gap=$(grep -v "$(printf '\t')e2e=1" "$MATRIX_OUT" | cut -f1 | tr '\n' ',' | sed 's/,$//' || true)
        say ""
        say "汇总: 特性总数=${matrix_total:-0}  native_supported=${matrix_native:-0}  end_to_end_supported=${matrix_e2e:-0}"
        say "端到端缺口清单 (方案 §1 结论 2 要求的权威差集, 不在文档里写死数字): ${matrix_gap:-<无>}"
    else
        say "来源: 无 — 矩阵数字缺失, 本报告仅含探测部分 (先跑通 cargo test, 或 SKIP_MATRIX=1 前准备好 $MATRIX_OUT)"
    fi
fi
say ""

# ------------------------------------------------------------------ 3. probe 探测
# ------------------------------------------------- 2b. 按 ISA 拆的内置函数支持度
# 为什么必须单独有这一段: 能力矩阵是**按语言特性**组织的, 它回答不了
# "同一个 __builtin_* 在三套后端是否真被拦截"。方案 §0.3 的 D7 就是靠这个
# 拆法才暴露出来的 —— 102 条内置函数表 + 4 条 va 内建只有 x86_64 拦截,
# aarch64/riscv64 一条都没有, 而矩阵对此完全无感。
say "-- [2b] 按 ISA 拆的内置函数拦截面 (真源: 三后端 special/builtins.rs) --"
for arch_pair in "x86_64:X86_64" "aarch64:AArch64" "riscv64:RiscV64"; do
    dir="${arch_pair%%:*}"
    name="${arch_pair##*:}"
    src="src/codegen/$dir/special/builtins.rs"
    if [ ! -f "$REPO/$src" ]; then
        say "  $name: 后端源码不存在 ($src)"
        continue
    fi
    lit=$(grep -oE '"__builtin_[a-z0-9_]+"' "$REPO/$src" 2>/dev/null | sort -u | wc -l | tr -d ' ')
    pref=$(grep -oE 'starts_with\("__builtin_[a-z]+"\)' "$REPO/$src" 2>/dev/null | sort -u | wc -l | tr -d ' ')
    say "  $name: 字面量拦截 $lit 条, 前缀拦截 $pref 条"
    # 表里有、该后端没有的名字 = 该 ISA 上的真实缺口。只报数量与前 8 个名字,
    # 免得整页清单淹掉报告; 全量清单由 builtin_symbols.rs 的双向断言测试把守。
    if [ "$lit" = "0" ]; then
        miss=$(grep -oE '"__builtin_[a-z0-9_]+"' "$REPO/src/cpp/builtin_symbols.rs" 2>/dev/null \
            | tr -d '"' | sort -u)
        cnt=$(printf '%s\n' "$miss" | grep -c . | tr -d ' ')
        say "    ✗ 表里的 $cnt 个 __builtin_ 名字在该后端**零**拦截 (方案 D7)"
        say "    样例: $(printf '%s\n' "$miss" | head -8 | tr '\n' ' ')"
    fi
done

say "-- [3] probe 探测 (强制限流 JOBS=$JOBS nice=$NICE, 每组件 top $TOP_N) --"
say "判定口径: gcc_tree_cpp_probe.sh 结尾永远 exit 0, 所以通过/失败只按 pass.txt/fail.txt 行数统计。"
SUM_FILE="$WORK_DIR/.gap-summary.$$.txt"
if [[ $DRY_RUN != 1 ]]; then
    mkdir -p "$WORK_DIR" || true
    : > "$SUM_FILE"
fi
for comp in "${COMPONENTS[@]}"; do
    [[ -z "$comp" ]] && continue
    out="$WORK_DIR/$comp"
    if [[ $DRY_RUN == 1 ]]; then
        cmd "env GCC_SRC=\"$GCC_SRC\" DCC_BIN=\"$DCC_BIN\" WORK_DIR=\"$WORK_DIR\" JOBS=\"$JOBS\" nice -n \"$NICE\" bash \"$PROBE\" --component=$comp --top=$TOP_N"
        say "  (dry-run: 未探测 $comp)"
        continue
    fi
    say "[$comp] 探测中 (日志 $out) ..."
    env GCC_SRC="$GCC_SRC" DCC_BIN="$DCC_BIN" WORK_DIR="$WORK_DIR" JOBS="$JOBS" \
        nice -n "$NICE" bash "$PROBE" --component="$comp" --top="$TOP_N" > "$out.gap.log" 2>&1
    pass=$(count_lines "$out/pass.txt")
    fail=$(count_lines "$out/fail.txt")
    done_n=$((pass + fail))
    # 期望总数取自 probe 自己的 --list, 避免在报告里另写一套 find 规则造成口径分叉。
    expect=$(bash "$PROBE" --component="$comp" --list 2>/dev/null | grep -c '\.cc$' || true)
    [[ "$expect" =~ ^[0-9]+$ ]] || expect=0
    integrity="OK"
    if (( expect > 0 && expect != done_n )); then
        integrity="队列不完整 (probe 列出 $expect 个 TU, 只落 $done_n 条结果)"
    fi
    (( expect > 0 )) || expect=$done_n
    say "[$comp] 通过数: $pass / $expect    失败: $fail    完整性: $integrity"
    printf '%s\t%s\t%s\t%s\n' "$comp" "$pass" "$expect" "$fail" >> "$SUM_FILE"
    if [[ -s "$out/first-errors.txt" ]]; then
        say "[$comp] 错误频次 top $TOP_N (与 probe 同一 sed|sort|uniq -c 口径):"
        while IFS= read -r line; do say "    $line"; done < <(
            sed -E 's/^[^:]+: //' "$out/first-errors.txt" | sort | uniq -c | sort -rn | head -n "$TOP_N"
        )
    else
        say "[$comp] 无失败首条错误 (全部通过, 或日志目录缺失: $out)"
    fi
done
if [[ $DRY_RUN != 1 && -s "$SUM_FILE" ]]; then
    say ""
    say "-- 汇总表 (对应方案 §0.1 表格「通过数」列) --"
    say "组件<TAB>通过<TAB>总数<TAB>失败"
    while IFS= read -r line; do say "$line"; done < "$SUM_FILE"
    rm -f "$SUM_FILE"
fi
say ""
say "== 报告结束: $REPORT_OUT =="
finish 0
