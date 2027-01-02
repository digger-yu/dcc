#!/usr/bin/env bash
# scripts/upstream/torture_compile_test.sh — GCC C Torture Suite 编译测试
#
# 用法:
#   scripts/upstream/torture_compile_test.sh
#
# 环境变量:
#   DCC          — dcc 编译器路径 (默认: target/release/dcc)
#   TORTURE_DIR  — torture suite 根目录 (默认: tests/gcc-torture)
#   JOBS         — 并行度 (默认: nproc)
#   VERBOSE      — 非空时输出每个测试的详细结果
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

DCC="${DCC:-$REPO_ROOT/target/release/dcc}"
TORTURE_DIR="${TORTURE_DIR:-$REPO_ROOT/tests/gcc-torture}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
VERBOSE="${VERBOSE:-}"
SKIP_FILE="$REPO_ROOT/tests/skip/torture_skip.txt"

SUITE_DIR="$TORTURE_DIR/gcc/testsuite/gcc.c-torture"

# 前置检查
if [[ ! -x "$DCC" ]]; then
    echo "错误: dcc 不存在或不可执行: $DCC" >&2
    echo "请先运行: cargo build --release" >&2
    exit 1
fi

if [[ ! -d "$SUITE_DIR" ]]; then
    echo "错误: torture suite 未安装: $SUITE_DIR" >&2
    echo "请先运行: bash scripts/upstream/setup_torture.sh" >&2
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

# gcc.c-torture/compile 里 4 条非宿主 target 用例的逐条裁决。判据不是「dcc 有没有
# powerpc/s390x/ia64 后端」，而是「这段 C 在某个 dcc 后端上能否真编过」—— 语料的价值
# 在前端/中端，不在 dcc 按既有口径忽略的调度开关上。格式：<plan>|<附加选项>，
# plan 为空表示本机没有能真编它的后端（记 na）。
dg_target_override() {
    case "${1##*/}" in
        # `__attribute__((mode(SI)))` 的指针 ⇒ 目标必须 32 位指针。s390x/VMS 那一族
        # 是 32 位指针目标；64 位宿主上 gcc 自己报 invalid pointer mode 'SI'，dcc 的
        # arm 交叉后端才是同形目标。
        20111209-1.c) echo "arm-linux-gnueabihf|" ;;
        # 通用 C（GTK 片段），dg-do assemble。C99+ 档下只需关掉 implicit-int /
        # implicit-function-declaration 两问（GCC 14 起默认 error，见 D721/D805）。
        pr29201.c) echo "host|-Wno-implicit-int -Wno-implicit-function-declaration" ;;
        # 通用 C：多候选约束 "nro" 的 n/r/o 三档 x86 也都支持，与 powerpc-aix 无关。
        pr44707.c) echo "host|" ;;
        # 通用 C（switch 用例）：dg-options 全是 powerpc 调度旋钮，dcc 按既有口径
        # 把未知 -f 记 warning 后忽略（不改变产物）；代码本身与 powerpc 无关。
        pr88347.c) echo "host|" ;;
        *) echo "" ;;
    esac
}

# 该用例这次该怎么跑（与 torture_test.sh 同一判据），输出 "<plan>|<extra>"：
#   "host|…"   —— 在 x86_64 上编（extra 是这段语料需要的附加开关）；
#   "<triple>|…" —— 用 `--target <triple>` 的交叉后端真编；
#   "|"        —— 本机没有能真编它的后端，记 na。
#
# GCC testsuite 只跑 target 条件成立的用例；dcc 有 mips/aarch64/arm/riscv 后端，
# 所以「目标专属」不等于「跑不了」——这一类交给对应后端真编。认不出的条件仍按
# 「适用」（在宿主编译）处理，保持原有覆盖。
dg_target_plan() {
    local expr ov
    ov=$(dg_target_override "$1")
    [[ -n "$ov" ]] && { echo "$ov"; return; }
    expr=$(dg_target_expr "$1")
    [[ -n "$expr" ]] || { echo "host|"; return; }
    # 1) 宿主自身/宿主成立的目标特性（int128、int32plus、lp64 这些在 x86_64 上也成立）。
    case "$expr" in
        *x86_64*|*i\?86*|*ia32*|*int128*|*int32plus*|*ptr32plus*|*llp64*|*asm_goto_with_outputs*)
            echo "host|"; return ;;
    esac
    # 2) dcc 有后端的交叉目标。mips64 必须先于 mips 判，aarch64 必须先于 arm 判。
    case "$expr" in
        *mips64*)  echo "mips64-linux-gnuabi64|"; return ;;
        *mips*)    echo "mips-linux-gnu|"; return ;;
        *aarch64*) echo "aarch64-linux-gnu|"; return ;;
        *arm*)     echo "arm-linux-gnueabihf|"; return ;;
        *riscv64*) echo "riscv64-linux-gnu|"; return ;;
        *riscv32*) echo "riscv32-linux-gnu|"; return ;;
        *riscv*)   echo "riscv64-linux-gnu|"; return ;;
    esac
    # 3) 点名了 dcc 没有后端、且没有逐条例外的目标族（s390x/ia64/powerpc/avr/sparc/
    #    alpha/hppa/loongarch/m68k/sh…）：本机没有能真编它的后端。
    case "$expr" in
        *s390*|*ia64*|*powerpc*|*avr*|*sparc*|*alpha*|*hppa*|*loongarch*|*m68k*|*sh*-*-*)
            echo "|"; return ;;
    esac
    # 4) 其余（lp64、gnu_retain、indirect_jumps 等目标特性名）按宿主成立处理。
    echo "host|"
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
TMPDIR_TORTURE=$(mktemp -d /tmp/dcc-torture-compile.XXXXXX)
trap 'rm -rf "$TMPDIR_TORTURE"' EXIT

# 交叉目标的头文件桩：32 位 glibc 的 <gnu/stubs.h> 会 `#include <gnu/stubs-32.h>`，
# 只有装了对应多架构 libc 才有这个文件；本机没装交叉 sysroot 时这一条 include
# guard 会把整例打成 E0206。桩里是空文件（真实 stubs-32.h 也只是 __stub_* 宏，
# 不声明任何东西），不代替任何 libc 声明 —— <stdio.h> 等仍来自系统搜索路径。
#
# <bits/floatn.h> 桩：交叉轮吃的是**宿主** x86_64 glibc 头，而 dcc 同时定义
# __GNUC__=13 与 __clang__=1 ⇒ glibc 的 clang 档 `__glibc_clang_prereq(3,9)` 成立，
# `typedef __float128 _Float128` 无条件进入 —— 但 __float128 在 dcc 的目标支持表里
# 只在 x86_64 在位（D981 实测口径），mips/arm 交叉轮于是全部 E0009。桩里关掉
# __HAVE_FLOAT128 再 include_next 真头：非 f128 接口原样保留，_Float128 面只剩
# 交叉目标本就不支持的位（gcc 交叉的 sysroot 头同样按目标关这一格，语义一致）。
CROSS_SHIM="$TMPDIR_TORTURE/cross-shim"
mkdir -p "$CROSS_SHIM/gnu" "$CROSS_SHIM/bits"
: > "$CROSS_SHIM/gnu/stubs-32.h"
cat > "$CROSS_SHIM/bits/floatn.h" <<'SHIM'
#ifndef _BITS_FLOATN_H
#define _BITS_FLOATN_H
#define __HAVE_FLOAT128 0
#include_next <bits/floatn.h>
#endif
SHIM

# 提取 GCC dg-options 指令 (仅保留 dcc 支持的选项)
extract_dg_options() {
    local src="$1"
    local raw_opts=""
    local dg_opts
    dg_opts=$(grep -oP '\{ dg-options "\K[^"]+' "$src" 2>/dev/null | head -1)
    if [[ -n "$dg_opts" ]]; then
        raw_opts="$dg_opts"
    fi
    # 一个测试可以有多行 `dg-additional-options`（`930513-1.c` 第一行是
    # `-Wl,-u,_printf_float { target newlib_nano_io }`、第二行才是 `-std=gnu89`），
    # 只取第一行会把真正的旗子漏掉 ⇒ 全部取出，由下面的白名单逐枚筛。
    local add_opts
    add_opts=$(grep -oP '\{ dg-additional-options "\K[^"]+' "$src" 2>/dev/null | tr '\n' ' ')
    if [[ -n "$add_opts" ]]; then
        raw_opts="$raw_opts $add_opts"
    fi
    local filtered=""
    local opt
    for opt in $raw_opts; do
        case "$opt" in
            -finstrument-functions|-fno-instrument-functions|-std=*|-fpermissive|-fgnu89-inline)
                filtered="$filtered $opt"
                ;;
        esac
    done
    echo "$filtered"
}
export -f extract_dg_options

# compile 测试函数。$2 是 dg_target_plan 给出的档（host / 交叉 triple），
# $3 是该语料的附加开关（dg_target_plan 的 extra 段，可为空）。
run_compile_test() {
    local src="$1"
    local plan="${2:-host}"
    local forced="${3:-}"
    local name
    name="${src##*/}"
    local out="$TMPDIR_TORTURE/${name}.o"

    local extra_opts
    extra_opts=$(extract_dg_options "$src")
    extra_opts="$extra_opts $forced"

    local -a targs=()
    if [[ "$plan" != "host" ]]; then
        targs=(--target "$plan" -I"$CROSS_SHIM")
    fi

    local rc=0
    local errf="$TMPDIR_TORTURE/${name}.err"
    # stdout 也收进 /dev/null：dcc 的 "wrote …" 走 stdout，若漏到调用方的 stdout
    # （pre-commit 把 torture 日志重定向到文件时尤其明显）会与结果行交错。
    timeout 30 "$DCC" -c -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "$out" "$src" >/dev/null 2>"$errf" || rc=$?
    if [[ $rc -eq 0 ]]; then
        rm -f "$out"
        echo "PASS" 
    elif [[ $rc -eq 124 ]]; then
        rm -f "$out"
        echo "TIMEOUT"
    elif grep -q 'error\[E0311\]' "$errf" \
        && timeout 30 "$DCC" -S -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "${out%.o}.s" "$src" >/dev/null 2>/dev/null; then
        # GCC 的 `{ dg-do compile }` 判据是「生成汇编」而不是「gas 接受每条指令」：
        # 虚构助记符（920521-1 的 `asm("f")`）在 gcc -c 那边也被 gas 拒。
        rm -f "$out" "${out%.o}.s"
        echo "PASS"
    else
        rm -f "$out"
        echo "FAIL"
    fi
}
export -f run_compile_test
export DCC TMPDIR_TORTURE CROSS_SHIM

# 主流程
echo "== GCC C Torture Suite - Compile Tests =="
echo "   dcc: $DCC"
echo "   suite: $SUITE_DIR/compile"
echo "   jobs: $JOBS"
echo ""

category="compile"
dir="$SUITE_DIR/$category"

if [[ ! -d "$dir" ]]; then
    echo "错误: 编译测试目录不存在: $dir" >&2
    exit 1
fi

pass=0 fail=0 skip=0 na=0 total=0 cross=0
declare -a failures=()

# 收集 .c 文件 (仅顶层)
find "$dir" -maxdepth 1 -name '*.c' | sort > "$TMPDIR_TORTURE/file_list.txt"
total=$(wc -l < "$TMPDIR_TORTURE/file_list.txt")

if [[ $total -eq 0 ]]; then
    echo "无测试文件"
    exit 0
fi

# 过滤跳过列表
# 只有极少数用例 #include 了 gcc.c-torture 之外的兄弟文件。先一次性
# 挑出来, 逐例过滤时不再为每个 .c 启动一次 grep。
declare -A ext_include_tests=()
while IFS= read -r src; do
    ext_include_tests["$src"]=1
done < <(grep -rlP '#\s*include\s+"\.\./' "$dir" --include='*.c' 2>/dev/null)

declare -a skipped_names=()
declare -a na_entries=()
while IFS= read -r src; do
    name="${src##*/}"
    if should_skip "$name" \
        || { [[ -n "${ext_include_tests[$src]:-}" ]] && sibling_include_missing "$src"; }; then
        skip=$((skip + 1))
        skipped_names+=("$name")
        continue
    fi
    plan_line=$(dg_target_plan "$src")
    plan="${plan_line%%|*}"
    plan_extra="${plan_line#*|}"
    if [[ -z "$plan" ]]; then
        # 本机没有能真编它的后端（s390x/ia64/…，且没有逐条例外）：从适用总数里扣掉，
        # 但不记成「跳过」（不是 dcc 的缺口）。
        na=$((na + 1))
        na_entries+=("$name ($(dg_target_expr "$src"))")
    else
        if [[ "$plan" != "host" ]]; then
            cross=$((cross + 1))
        fi
        printf '%s|%s|%s\n' "$plan" "$plan_extra" "$src" >> "$TMPDIR_TORTURE/run_list.txt"
    fi
done < "$TMPDIR_TORTURE/file_list.txt"
# `total` 是原始文件数；N/A 不属于本宿主上「应跑」的范围。
total=$((total - na))

run_count=0
[[ -f "$TMPDIR_TORTURE/run_list.txt" ]] && run_count=$(wc -l < "$TMPDIR_TORTURE/run_list.txt")

if [[ $run_count -eq 0 ]]; then
    echo "total=$total  skip=$skip  (全部跳过)"
    exit 0
fi

# 并行执行测试
: > "$TMPDIR_TORTURE/results.txt"
cat "$TMPDIR_TORTURE/run_list.txt" | xargs -P "$JOBS" -I{} bash -c '
    line="$1"
    plan="${line%%|*}"
    rest="${line#*|}"
    extra="${rest%%|*}"
    src="${rest#*|}"
    name="${src##*/}"
    result=$(run_compile_test "$src" "$plan" "$extra")
    echo "$name $result"
' _ {} > "$TMPDIR_TORTURE/results.txt"

# 统计结果
while IFS=' ' read -r name result; do
    case "$result" in
        PASS)
            pass=$((pass + 1))
            [[ -n "$VERBOSE" ]] && echo "  PASS  $name"
            ;;
        FAIL)
            fail=$((fail + 1))
            failures+=("$name")
            [[ -n "$VERBOSE" ]] && echo "  FAIL  $name"
            ;;
        TIMEOUT)
            fail=$((fail + 1))
            failures+=("$name (timeout)")
            [[ -n "$VERBOSE" ]] && echo "  FAIL  $name (timeout)"
            ;;
    esac
done < "$TMPDIR_TORTURE/results.txt"

# 汇总
echo ""
echo "=== Torture [compile] ==="
echo "total=$total  pass=$pass  fail=$fail  skip=$skip  na=$na  cross=$cross"

if [[ ${#failures[@]} -gt 0 ]]; then
    echo "Failures:"
    for f in "${failures[@]}"; do
        echo "  FAIL  $f"
    done
fi

if [[ ${#skipped_names[@]} -gt 0 ]]; then
    echo "Skipped:"
    for s in "${skipped_names[@]}"; do
        echo "  SKIP  $s"
    done
fi

# N/A 逐条点名（含 dg-do 里的 target 表达式），否则「少了几个用例」在日志里看不出来。
if [[ ${#na_entries[@]} -gt 0 ]]; then
    echo "Not applicable (本机没有能真编它的后端):"
    for n in "${na_entries[@]}"; do
        echo "  N/A   $n"
    done
fi

echo ""
echo "=== Total: pass=$pass  fail=$fail  skip=$skip  na=$na  cross=$cross ==="

# 有失败则退出非零
if [[ ${#failures[@]} -gt 0 ]]; then
    exit 1
fi
exit 0
