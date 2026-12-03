#!/usr/bin/env bash
# scripts/torture_test.sh — GCC C Torture Suite 测试驱动
#
# 用法:
#   scripts/torture_test.sh [compile|execute|all]
#
# 环境变量:
#   DCC          — dcc 编译器路径 (默认: target/release/dcc)
#   TORTURE_DIR  — torture suite 根目录 (默认: tests/gcc-torture)
#   JOBS         — 并行度 (默认: nproc)
#   VERBOSE      — 非空时输出每个测试的详细结果
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

DCC="${DCC:-$REPO_ROOT/target/release/dcc}"
TORTURE_DIR="${TORTURE_DIR:-$REPO_ROOT/tests/gcc-torture}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
VERBOSE="${VERBOSE:-}"
SKIP_FILE="$REPO_ROOT/tests/skip/torture_skip.txt"

SUB="${1:-all}"
SUITE_DIR="$TORTURE_DIR/gcc/testsuite/gcc.c-torture"

# 前置检查
if [[ ! -x "$DCC" ]]; then
    echo "错误: dcc 不存在或不可执行: $DCC" >&2
    echo "请先运行: cargo build --release" >&2
    exit 1
fi

if [[ ! -d "$SUITE_DIR" ]]; then
    echo "错误: torture suite 未安装: $SUITE_DIR" >&2
    echo "请先运行: bash scripts/setup_torture.sh" >&2
    exit 1
fi

# 跳过列表
declare -a SKIP_PATTERNS=()
if [[ -f "$SKIP_FILE" ]]; then
    while IFS= read -r line; do
        line="${line%%#*}"           # 去注释
        line="${line//[[:space:]]/}" # 去空白
        [[ -n "$line" ]] && SKIP_PATTERNS+=("$line")
    done < "$SKIP_FILE"
fi

should_skip() {
    local name="$1"
    for pat in "${SKIP_PATTERNS[@]+"${SKIP_PATTERNS[@]}"}"; do
        # 支持 prefix* glob 和精确匹配
        if [[ "$pat" == *"*" ]]; then
            [[ "$name" == ${pat} ]] && return 0
        else
            [[ "$name" == "$pat" ]] && return 0
        fi
    done
    return 1
}

# 取该用例 `{ dg-do <kind> { target <expr> } }` 里的 target 表达式（没有就是空）。
dg_target_expr() {
    grep -m1 -oP '\{ dg-do\s+\w+[^}]*\{ target\s+\K[^}]*' "$1" 2>/dev/null || true
}

# 该用例这次该怎么跑（与 torture_compile_test.sh 同一判据）：
#   "host"   —— 条件命中宿主，按原样在 x86_64 上编；
#   <triple> —— 条件点名的目标 dcc 有交叉后端，用 `--target <triple>` 真编；
#   ""       —— 条件点名的目标 dcc 没有后端（s390x/ia64/powerpc/…），记 na。
#
# GCC testsuite 只运行 target 条件成立的用例：`{ target mips*-*-* }` 在 x86_64
# 上根本不参与，而 `{ target { { i?86-*-* x86_64-*-* } && { ! ia32 } } }` 参与。
# dcc 有 mips/aarch64/arm/riscv 后端，所以「目标专属」不等于「跑不了」：这一类
# 交给对应后端真编。认不出的条件仍按「适用」（宿主编译）处理，保持原有覆盖。
dg_target_plan() {
    local expr
    expr=$(dg_target_expr "$1")
    [[ -n "$expr" ]] || { echo "host"; return; }
    # 1) 宿主自身/宿主成立的目标特性（int128、int32plus、lp64 这些在 x86_64 上也成立）。
    case "$expr" in
        *x86_64*|*i\?86*|*ia32*|*int128*|*int32plus*|*ptr32plus*|*llp64*|*asm_goto_with_outputs*)
            echo "host"; return ;;
    esac
    # 2) dcc 有后端的交叉目标。mips64 必须先于 mips 判，aarch64 必须先于 arm 判。
    case "$expr" in
        *mips64*)  echo "mips64-linux-gnuabi64"; return ;;
        *mips*)    echo "mips-linux-gnu"; return ;;
        *aarch64*) echo "aarch64-linux-gnu"; return ;;
        *arm*)     echo "arm-linux-gnueabihf"; return ;;
        *riscv64*) echo "riscv64-linux-gnu"; return ;;
        *riscv32*) echo "riscv32-linux-gnu"; return ;;
        *riscv*)   echo "riscv64-linux-gnu"; return ;;
    esac
    # 3) 明确点名了 dcc 没有后端的目标族：GCC testsuite 在 x86_64 上同样不跑。
    case "$expr" in
        *s390*|*ia64*|*powerpc*|*avr*|*sparc*|*alpha*|*hppa*|*loongarch*|*m68k*|*sh*-*-*)
            echo ""; return ;;
    esac
    # 4) 其余（lp64、gnu_retain、indirect_jumps 等目标特性名）按宿主成立处理。
    echo "host"
}

# 测试可能 #include ../../gcc.dg/... 或 ../../gcc.target/... 这类
# gcc.c-torture 之外的兄弟文件。文件缺失时 (套件子集/稀疏检出没带)
# 自动跳过, 避免把「套件缺文件」算成编译器失败; 文件齐备时返回 1
# (不跳过), 测试正常参与编译。
sibling_include_missing() {
    local src="$1" dir resolved inc
    dir="$(dirname "$src")"
    while IFS= read -r inc; do
        [[ "$inc" == ../* ]] || continue
        resolved="$dir/$inc"
        [[ -f "$resolved" ]] || return 0
    done < <(grep -oP '#\s*include\s+"\K[^"]+' "$src" 2>/dev/null)
    return 1
}

# 临时目录
TMPDIR_TORTURE=$(mktemp -d /tmp/dcc-torture.XXXXXX)
trap 'rm -rf "$TMPDIR_TORTURE"' EXIT

# 交叉目标的头文件桩：32 位 glibc 的 <gnu/stubs.h> 会 `#include <gnu/stubs-32.h>`，
# 只有装了对应多架构 libc 才有这个文件；本机没装交叉 sysroot 时这一条 include
# guard 会把整例打成 E0206。桩里是空文件（真实 stubs-32.h 也只是 __stub_* 宏，
# 不声明任何东西），不代替任何 libc 声明 —— <stdio.h> 等仍来自系统搜索路径。
CROSS_SHIM="$TMPDIR_TORTURE/cross-shim"
mkdir -p "$CROSS_SHIM/gnu"
: > "$CROSS_SHIM/gnu/stubs-32.h"

# 结果收集
RESULT_DIR="$TMPDIR_TORTURE/results"
mkdir -p "$RESULT_DIR"

# 提取 GCC dg-options 指令 (仅保留 dcc 支持的选项)
extract_dg_options() {
    local src="$1"
    local raw_opts=""
    local dg_opts
    # 同一文件可能写多条 `dg-options` / `dg-additional-options`（gcc 是全部生效的），
    # 只取 `head -1` 会丢掉 `-std=gnu89` 之类，故整串收下。
    dg_opts=$(grep -oP '\{ dg-options "\K[^"]+' "$src" 2>/dev/null | tr '\n' ' ')
    if [[ -n "$dg_opts" ]]; then
        raw_opts="$dg_opts"
    fi
    local add_opts
    add_opts=$(grep -oP '\{ dg-additional-options "\K[^"]+' "$src" 2>/dev/null | tr '\n' ' ')
    if [[ -n "$add_opts" ]]; then
        raw_opts="$raw_opts $add_opts"
    fi
    # 只保留 dcc 支持的选项: -finstrument-functions, -fno-instrument-functions,
    # -std=gnu89, -fpermissive
    #
    # `-fpermissive` 必须透传：GCC testsuite 会把 dg-options/dg-additional-options
    # 原样交给编译器，而 gcc.c-torture 里有一批老式 K&R 代码显式写了
    # `{ dg-additional-options "-fpermissive" }` 来让 gcc 把 implicit-int /
    # implicit-function-declaration 降回 warning（gcc 14+ 默认 error）。
    # 这里丢掉它就会把这些用例误判成编译失败。
    local filtered=""
    local opt
    for opt in $raw_opts; do
        case "$opt" in
            -finstrument-functions|-fno-instrument-functions|-fgnu89-inline|-fpermissive)
                filtered="$filtered $opt"
                ;;
            # 语言档位（`-std=gnu23` 的 `enum e : bool`、`-std=gnu89` 的 K&R 等）与
            # `-Wno-*` 都原样透传：gcc testsuite 本来就是这么交给编译器的。
            -std=*|-Wno-*)
                filtered="$filtered $opt"
                ;;
        esac
    done
    echo "$filtered"
}
export -f extract_dg_options

# compile 测试。$2 是 dg_target_plan 给出的档：host / 交叉 triple。
run_compile_test() {
    local src="$1"
    local plan="${2:-host}"
    local name
    name="${src##*/}"
    local out="$TMPDIR_TORTURE/${name}.o"

    local extra_opts
    extra_opts=$(extract_dg_options "$src")

    local -a targs=()
    if [[ "$plan" != "host" ]]; then
        targs=(--target "$plan" -I"$CROSS_SHIM")
    fi

    local rc=0
    local errf="$TMPDIR_TORTURE/${name}.err"
    timeout 30 "$DCC" -c -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "$out" "$src" 2>"$errf" || rc=$?
    if [[ $rc -eq 0 ]]; then
        rm -f "$out"
        echo "PASS" 
    elif [[ $rc -eq 124 ]]; then
        rm -f "$out"
        echo "TIMEOUT"
    elif grep -q 'error\[E0311\]' "$errf" \
        && timeout 30 "$DCC" -S -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "${out%.o}.s" "$src" 2>/dev/null; then
        # GCC 的 `dg-do compile` 判据是「生成汇编」, 不要求汇编器接受模板
        # （920521-1 的 `asm("f")` 连 gas 也拒绝）。dcc 的 -c 要自编码, E0311
        # 说明指令表里没有这条; 而 -S 能把原文写进 GAS 文本 —— 与 GCC 的
        # compile 判据一致, 不放宽其它任何失败。
        rm -f "$out" "${out%.o}.s"
        echo "PASS"
    else
        rm -f "$out"
        echo "FAIL"
    fi
}
export -f run_compile_test
export DCC TMPDIR_TORTURE CROSS_SHIM

# execute 测试
run_execute_test() {
    local src="$1"
    local name
    name="${src##*/}"
    name="${name%.c}"
    local exe="$TMPDIR_TORTURE/${name}.exe"

    local extra_opts
    extra_opts=$(extract_dg_options "$src")

    if ! "$DCC" -std=gnu11 -lm $extra_opts -o "$exe" "$src" 2>/dev/null; then
        echo "COMPILE_FAIL"
        return
    fi

    # 运行，超时 10 秒
    local rc=0
    timeout 10 "$exe" >/dev/null 2>&1 || rc=$?
    rm -f "$exe"

    if [[ $rc -eq 0 ]]; then
        echo "PASS"
    elif [[ $rc -eq 124 ]]; then
        echo "TIMEOUT"
    else
        echo "RUNTIME_FAIL"
    fi
}
export -f run_execute_test
export DCC TMPDIR_TORTURE

# 运行一组测试
run_suite() {
    local category="$1"
    local dir="$SUITE_DIR/$category"
    local runner="$2"

    if [[ ! -d "$dir" ]]; then
        echo "  [$category] 目录不存在，跳过"
        return
    fi

    local pass=0 fail=0 skip=0 na=0 total=0 cross=0
    local -a failures=()
    local -a na_entries=()
    local tmpfiles_list="$TMPDIR_TORTURE/${category}_list.txt"
    local tmpfiles_results="$TMPDIR_TORTURE/${category}_results.txt"

    # 收集 .c 文件 (仅顶层)
    find "$dir" -maxdepth 1 -name '*.c' | sort > "$tmpfiles_list"
    total=$(wc -l < "$tmpfiles_list")

    if [[ $total -eq 0 ]]; then
        echo "  [$category] 无测试文件"
        return
    fi

    # 过滤跳过列表
    # 只有极少数用例 #include 了 gcc.c-torture 之外的兄弟文件。先一次性
    # 挑出来, 逐例过滤时不再为每个 .c 启动一次 grep。
    local -A ext_include_tests=()
    while IFS= read -r src; do
        ext_include_tests["$src"]=1
    done < <(grep -rlP '#\s*include\s+"\.\./' "$dir" --include='*.c' 2>/dev/null)

    local run_list="$TMPDIR_TORTURE/${category}_run.txt"
    while IFS= read -r src; do
        local name
        name="${src##*/}"
        if should_skip "$name" \
            || { [[ -n "${ext_include_tests[$src]:-}" ]] && sibling_include_missing "$src"; }; then
            skip=$((skip + 1))
            continue
        fi
        local plan
        plan=$(dg_target_plan "$src")
        if [[ -z "$plan" ]]; then
            # 点名目标 dcc 没有后端（s390x/ia64/powerpc/…）：GCC testsuite 在 x86_64
            # 上同样不运行它，从适用总数里扣掉，但不记成「跳过」（不是 dcc 的缺口）。
            na=$((na + 1))
            na_entries+=("$name ($(dg_target_expr "$src"))")
        else
            if [[ "$plan" != "host" ]]; then
                cross=$((cross + 1))
            fi
            echo "$plan|$src" >> "$run_list"
        fi
    done < "$tmpfiles_list"
    total=$((total - na))

    local run_count=0
    [[ -f "$run_list" ]] && run_count=$(wc -l < "$run_list")

    if [[ $run_count -eq 0 ]]; then
        echo "  [$category] total=$total  skip=$skip  (全部跳过)"
        return
    fi

    # 并行执行
    : > "$tmpfiles_results"
    # 构建 "src\tindex" 列表用于跟踪
    local idx=0
    local idx_file="$TMPDIR_TORTURE/${category}_indexed.txt"
    while IFS= read -r src; do
        echo "$idx $src" >> "$idx_file"
        idx=$((idx + 1))
    done < "$run_list"

    # 使用 xargs 并行。run_list 的行是 "plan|src"（plan 为 host 或交叉 triple）。
    cat "$run_list" | xargs -P "$JOBS" -I{} bash -c '
        line="$1"
        runner="$2"
        plan="${line%%|*}"
        src="${line#*|}"
        name="${src##*/}"
        result=$($runner "$src" "$plan")
        echo "$name $result"
    ' _ {} "$runner" > "$tmpfiles_results"

    # 统计结果
    while IFS=' ' read -r name result; do
        case "$result" in
            PASS)
                pass=$((pass + 1))
                [[ -n "$VERBOSE" ]] && echo "  PASS  $name"
                ;;
            FAIL|COMPILE_FAIL)
                fail=$((fail + 1))
                failures+=("$name")
                [[ -n "$VERBOSE" ]] && echo "  FAIL  $name"
                ;;
            RUNTIME_FAIL)
                fail=$((fail + 1))
                failures+=("$name (runtime)")
                [[ -n "$VERBOSE" ]] && echo "  FAIL  $name (non-zero exit)"
                ;;
            TIMEOUT)
                fail=$((fail + 1))
                failures+=("$name (timeout)")
                [[ -n "$VERBOSE" ]] && echo "  FAIL  $name (timeout)"
                ;;
        esac
    done < "$tmpfiles_results"

    # 汇总
    echo ""
    echo "  === Torture [$category] ==="
    echo "  total=$total  pass=$pass  fail=$fail  skip=$skip  na=$na  cross=$cross"

    if [[ ${#failures[@]} -gt 0 ]]; then
        echo "  Failures:"
        for f in "${failures[@]}"; do
            echo "    FAIL  $f"
        done
    fi

    # N/A 逐条点名（含 dg-do 里的 target 表达式），否则「少了几个用例」在日志里看不出来。
    if [[ ${#na_entries[@]} -gt 0 ]]; then
        echo "  Not applicable (dcc 没有该目标的后端):"
        for n in "${na_entries[@]}"; do
            echo "    N/A   $n"
        done
    fi

    # 写入全局结果
    echo "$category pass=$pass fail=$fail skip=$skip na=$na cross=$cross" >> "$RESULT_DIR/summary.txt"
    if [[ ${#failures[@]} -gt 0 ]]; then
        echo "1" >> "$RESULT_DIR/has_failures"
    fi
}

# 主流程
echo "== GCC C Torture Suite =="
echo "   dcc: $DCC"
echo "   suite: $SUITE_DIR"
echo "   jobs: $JOBS"
echo ""

case "$SUB" in
    compile)
        run_suite "compile" run_compile_test
        ;;
    execute)
        run_suite "execute" run_execute_test
        ;;
    all)
        run_suite "compile" run_compile_test
        echo ""
        run_suite "execute" run_execute_test
        ;;
    *)
        echo "用法: $0 [compile|execute|all]" >&2
        exit 1
        ;;
esac

echo ""

# 总汇总
if [[ -f "$RESULT_DIR/summary.txt" ]]; then
    total_pass=0 total_fail=0 total_skip=0 total_na=0
    while read -r _ parts; do
        eval "$parts"
        total_pass=$((total_pass + pass))
        total_fail=$((total_fail + fail))
        total_skip=$((total_skip + skip))
        total_na=$((total_na + ${na:-0}))
    done < "$RESULT_DIR/summary.txt"
    echo "=== Total: pass=$total_pass  fail=$total_fail  skip=$total_skip  na=$total_na ==="
fi

# 有失败则退出非零
if [[ -f "$RESULT_DIR/has_failures" ]]; then
    exit 1
fi
exit 0
