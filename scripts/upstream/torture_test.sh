#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/upstream/torture_test.sh — GCC C Torture Suite 测试驱动
#
# 用法:
#   scripts/upstream/torture_test.sh [compile|execute|all]
#
# 环境变量:
#   DCC            — dcc 编译器路径 (默认: target/release/dcc)
#   TORTURE_DIR    — torture suite 根目录 (默认: tests/gcc-torture)
#   JOBS           — 并行度 (默认: nproc)
#   VERBOSE        — 非空时输出每个测试的详细结果
#   LEVELS         — 要覆盖的优化档位（默认 "0 1 2 3"）
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

DCC="${DCC:-$REPO_ROOT/target/release/dcc}"
TORTURE_DIR="${TORTURE_DIR:-$REPO_ROOT/tests/gcc-torture}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
VERBOSE="${VERBOSE:-}"
SKIP_FILE="$REPO_ROOT/tests/skip/torture_skip.txt"

SUB="${1:-all}"
SUITE_DIR="$TORTURE_DIR/gcc/testsuite/gcc.c-torture"

read -r -a LEVELS_ARR <<<"${LEVELS:-0 1 2 3}"
NLEVELS=${#LEVELS_ARR[@]}

# 档位**串行**跑。试过四档并行（每档独立工作目录 + 满并发），实测并不划算：
# 本机 8 核、四档 × 8 并发 = 32 个 fork/exec 互相超订，单档从 261 s 拖到
# 11 分钟以上还没跑完。串行四档 = 4 × 单档 ≈ 17 分钟，且日志可以直接读。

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

case "$SUB" in
    compile|execute|all) : ;;
    *)
        echo "用法: $0 [compile|execute|all]" >&2
        exit 1
        ;;
esac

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

# 用例自己声明的档位跳过：`{ dg-skip-if "…" { pdp11-*-* } "-O0" "" }` 的语义是
# 「**target 条件成立**且当前编译选项匹配 "-O0" 时跳过」。两段判据缺一不可：
#
#   * target 段 —— pdp11/bpf/avr/arm… 这些条件在 x86_64 宿主上根本不成立，GCC
#     自己在 x86_64 上也会真跑这些用例。旧实现只抓选项段的引号 token，于是把
#     `{ pdp11-*-* } { "-O0" }` 读成了「-O0 跳过」，白丢了几条本可 PASS 的覆盖。
#   * 选项段 —— 只认完整档位 token（`-O0`…`-O3`）。`{ "*" }` 不折算成「所有档位」：
#     `*` 必须配合 extra 段（如 `-Os`）才有意义，折算会误伤宿主上的正常档位。
#
# 一条用例可能有多条 dg-skip-if（20000804-1.c 就同时有 ia32 与 pdp11 两条），所以
# 必须逐条配对判定，不能把整个文件的引号 token 混在一起。
#
# 返回值是该用例在**宿主**上被点名的档位（空格分隔），由调用方与当前档位比对。
#
# 逐条拆解 dg-skip-if：输出 `<target 段>\t<选项段>`。说明文字是第一条字符串，
# target 是其后第一个配平的 {...}（pdp11 那几条把它拆成了三行，这里先并成一行），
# 选项段是紧随其后的字符串或 {...}。awk 只做切分，判定留在 bash 里。
read -r -d '' DG_SKIP_AWK <<'AWK' || true
{ buf = buf $0 " " }
END {
    n = length(buf); pos = 1
    while ((p = index(substr(buf, pos), "dg-skip-if")) > 0) {
        i = pos + p - 1 + length("dg-skip-if")
        while (i <= n && substr(buf, i, 1) ~ /[ \t]/) i++
        if (substr(buf, i, 1) == "\"") {
            i++
            while (i <= n && substr(buf, i, 1) != "\"") i++
            i++
        }
        while (i <= n && substr(buf, i, 1) ~ /[ \t]/) i++
        tgt = ""
        if (substr(buf, i, 1) == "{") {
            d = 0; s0 = i
            while (i <= n) {
                c = substr(buf, i, 1)
                if (c == "{") d++
                else if (c == "}") { d--; if (d == 0) { i++; break } }
                i++
            }
            tgt = substr(buf, s0, i - s0)
        }
        while (i <= n && substr(buf, i, 1) ~ /[ \t]/) i++
        opt = ""
        if (substr(buf, i, 1) == "\"") {
            i++; s0 = i
            while (i <= n && substr(buf, i, 1) != "\"") i++
            opt = substr(buf, s0, i - s0); i++
        } else if (substr(buf, i, 1) == "{") {
            d = 0; s0 = i
            while (i <= n) {
                c = substr(buf, i, 1)
                if (c == "{") d++
                else if (c == "}") { d--; if (d == 0) { i++; break } }
                i++
            }
            opt = substr(buf, s0, i - s0)
        }
        printf "%s\t%s\n", tgt, opt
        pos = i
        if (pos > n) break
    }
}
AWK

# 去掉括号/引号/空白，只看条件本身。
dg_skip_cond() {
    local c="$1"
    c="${c//\{/}"
    c="${c//\}/}"
    c="${c//\"/}"
    printf '%s' "${c//[[:space:]]/}"
}

# dg-skip-if 的 target 段是否落在本机（x86_64 宿主）上。认不出的条件按「成立」
# 处理 —— 保守方向是多跳过、不会多跑出假红。
dg_skip_target_hits_host() {
    local c
    c=$(dg_skip_cond "$1")
    [[ -n "$c" ]] || return 0
    case "$c" in
        # 取反的宿主特性：dcc 在 x86_64 上都支持，条件不成立。
        '!untyped_assembly'|'!size20plus'|'!int128'|'!int32plus'|'!ptr32plus')
            return 1 ;;
    esac
    case "$c" in
        # 点名了别的架构（含 dcc 的 mips/arm/riscv 交叉后端）：那是另一套汇编
        # 产物，与宿主这一轮的档位无关。
        *bpf*|*pdp11*|*avr*|*msp430*|*m68k*|*vax*|*epiphany*|*rl78*|*nvptx*|*hppa*|\
        *powerpc*|*s390*|*ia64*|*sparc*|*alpha*|*loongarch*|*sh-*|*csky*|*h8300*|\
        *arm*|*aarch64*|*mips*|*riscv*|*freestanding*)
            return 1 ;;
    esac
    # `{ ia32 … }`：宿主是 x86_64，不是 ia32（`! ia32` 才成立）。
    case "$c" in
        *'!ia32'*) : ;;
        *ia32*)    return 1 ;;
    esac
    # `{ ! { i?86-*-* x86_64-*-* } }`：取反的宿主条件。
    case "$c" in
        '!i?86'*|'!x86_64'*) return 1 ;;
    esac
    return 0
}

# dcc 已经追上、而 GCC 的 dg-skip-if 仍按保守判据点名的档位。这类条目不是 target
# 条件，而是「GCC 在那个档位达不到用例要求」；dcc 实测达到了，所以该档照常跑，
# 而不是记 skip。加条目必须附实测依据，不能只为把 skip 数字变小：
#   - asmgoto-5.c  "no O0"：GCC -O0 编不出 asm goto 的输出重载；dcc -O0 编过
#     （与 tests/integration/c_asm.rs 的 register-asm 用例同源）。
#   - 20030216-1.c "requires higher optimization"：GCC 自 -O2 起才保证常量传播；
#     dcc -O1 定义了 __OPTIMIZE__，且已把 `(int)one != 1` 折成假（否则 link_error
#     未定义会链接失败），运行退出码 0。
dg_skip_is_stale() {
    case "$1" in
        asmgoto-5.c|20030216-1.c) return 0 ;;
        *) return 1 ;;
    esac
}

dg_skip_levels() {
    local src="$1"
    local tgt opt lv out=""
    [[ -f "$src" ]] || return 0
    dg_skip_is_stale "${src##*/}" && return 0

    while IFS=$'\t' read -r tgt opt; do
        [[ -n "$opt" ]] || continue
        dg_skip_target_hits_host "$tgt" || continue
        opt="${opt//\{/}"
        opt="${opt//\}/}"
        opt="${opt//\"/}"
        for lv in "${LEVELS_ARR[@]}"; do
            # 只认完整 token，避免 -O2 被 -O20 之类误命中。
            if [[ " $opt " == *" -O$lv "* ]]; then
                out="$out $lv"
            fi
        done
    done < <(awk "$DG_SKIP_AWK" "$src" 2>/dev/null)
    echo "${out# }"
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

# 该用例这次该怎么跑（与 torture_compile_test.sh 同一判据），输出 "<plan>|<extra>"：
#   "host|…"   —— 在 x86_64 上编（extra 是这段语料需要的附加开关）；
#   "<triple>|…" —— 用 `--target <triple>` 的交叉后端真编；
#   "|"        —— 本机没有能真编它的后端，记 na。
#
# GCC testsuite 只运行 target 条件成立的用例：`{ target mips*-*-* }` 在 x86_64
# 上根本不参与，而 `{ target { { i?86-*-* x86_64-*-* } && { ! ia32 } } }` 参与。
# dcc 有 mips/aarch64/arm/riscv 后端，所以「目标专属」不等于「跑不了」：这一类
# 交给对应后端真编。认不出的条件仍按「适用」（宿主编译）处理，保持原有覆盖。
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
TMPDIR_TORTURE=$(mktemp -d /tmp/dcc-torture.XXXXXX)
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

PREP_DIR="$TMPDIR_TORTURE/prep"
mkdir -p "$PREP_DIR"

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
    # 显式附加本轮档位：dg-options 白名单过去会吞掉 `-O*`，导致 torture 永远只跑 -O0。
    # 直接调用本函数的下游（`torture_gate.sh` / CI）不经过本脚本的档位循环，
    # 因此 `TORTURE_LEVEL` 为空时按 -O0 走 —— 不能让空串拼成裸 `-O`（那是 O1），
    # 否则门禁口径会跟着环境变量悄悄漂移。
    echo "$filtered -O${TORTURE_LEVEL:-0}"
}
export -f extract_dg_options

# compile 测试。$2 是 dg_target_plan 给出的档（host / 交叉 triple），
# $3 是该语料的附加开关（dg_target_plan 的 extra 段，可为空）。
run_compile_test() {
    local src="$1"
    local plan="${2:-host}"
    local forced="${3:-}"
    local name
    name="${src##*/}"
    local out="$WORK_DIR/${name}.o"

    local extra_opts
    extra_opts=$(extract_dg_options "$src")
    extra_opts="$extra_opts $forced"

    local -a targs=()
    if [[ "$plan" != "host" ]]; then
        targs=(--target "$plan" -I"$CROSS_SHIM")
    fi

    local rc=0
    local errf="$WORK_DIR/${name}.err"
    # stdout 也收进 /dev/null：pre-commit 把本脚本日志重定向到文件，任何漏到
    # stdout 的子进程输出都会与结果行交错（dcc 的 "wrote …" 实际走 stderr）。
    timeout 30 "$DCC" -c -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "$out" "$src" >/dev/null 2>"$errf" || rc=$?
    if [[ $rc -eq 0 ]]; then
        rm -f "$out"
        echo "PASS" 
    elif [[ $rc -eq 124 ]]; then
        rm -f "$out"
        echo "TIMEOUT"
    elif grep -q 'error\[E0311\]' "$errf" \
        && timeout 30 "$DCC" -S -std=gnu11 ${targs[@]+"${targs[@]}"} $extra_opts -o "${out%.o}.s" "$src" >/dev/null 2>/dev/null; then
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
    local exe="$WORK_DIR/${name}.exe"

    local extra_opts
    extra_opts=$(extract_dg_options "$src")

    if ! "$DCC" -std=gnu11 -lm $extra_opts -o "$exe" "$src" >/dev/null 2>/dev/null; then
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

# ---------------------------------------------------------------------------
# 准备阶段：与档位无关的判定只算一次
#
# 旧实现是脚本自我 re-exec，每个档位各跑一遍完整流程，于是「列文件 / 扫兄弟 include /
# 逐例 grep dg-do target / 逐例 grep dg-skip-if」这些**与档位无关**的准备工作被做了
# 4 遍（2016 个用例 × 每例若干次 grep 子进程）。实测单档 wall 5 分钟而 user CPU 只有
# 2 分钟，差额几乎全在这些子进程上 —— 四档串起来就是提交门禁里那 29 分钟的大头。
#
# 现在把「这例怎么跑」落成一张表（`<plan>|<extra>|<跳过档位>|<源文件>`），档位阶段只做
# 一次内存过滤。判据与旧实现逐条对齐：base skip（跳过清单、缺兄弟 include）与 na
# （本机没有能真编的后端）都与档位无关；只有 dg-skip-if 逐档不同，编码进第三段。
# ---------------------------------------------------------------------------
prep_suite() {
    local category="$1"
    local dir="$SUITE_DIR/$category"
    local table="$PREP_DIR/$category.txt"
    local meta="$PREP_DIR/$category.meta"
    : > "$table"

    if [[ ! -d "$dir" ]]; then
        # 不在这里打日志：run_suite 每个档位都会报一次，这里再报就是重复。
        return 0
    fi

    local list="$PREP_DIR/$category.files.txt"
    find "$dir" -maxdepth 1 -name '*.c' | sort > "$list"
    local files
    files=$(wc -l < "$list")
    printf 'files=%s\n' "$files" > "$meta"

    # 只有极少数用例 #include 了 gcc.c-torture 之外的兄弟文件。先一次性
    # 挑出来, 逐例过滤时不再为每个 .c 启动一次 grep。
    local -A ext_include_tests=()
    while IFS= read -r src; do
        ext_include_tests["$src"]=1
    done < <(grep -rlP '#\s*include\s+"\.\./' "$dir" --include='*.c' 2>/dev/null)

    local base_skip=0
    local src name plan_line plan plan_extra mask
    while IFS= read -r src; do
        name="${src##*/}"
        if should_skip "$name" \
            || { [[ -n "${ext_include_tests[$src]:-}" ]] && sibling_include_missing "$src"; }; then
            base_skip=$((base_skip + 1))
            continue
        fi
        mask=$(dg_skip_levels "$src")
        plan_line=$(dg_target_plan "$src")
        plan="${plan_line%%|*}"
        plan_extra="${plan_line#*|}"
        printf '%s|%s|%s|%s\n' "$plan" "$plan_extra" "$mask" "$src" >> "$table"
    done < "$list"
    printf 'base_skip=%s\n' "$base_skip" >> "$meta"
}

# 跑一个档位的全部类别。$WORK_DIR 每档独立：并行的四档会编同名源文件，
# 共用输出目录就是互相覆盖（-O0 的 foo.o 被 -O2 的覆盖掉，产物与结果都不可信）。
run_level() {
    local L="$1"
    export TORTURE_LEVEL="$L"
    WORK_DIR="$TMPDIR_TORTURE/L$L"
    mkdir -p "$WORK_DIR"
    export WORK_DIR
    RESULT_DIR="$WORK_DIR/results"
    mkdir -p "$RESULT_DIR"
    : > "$RESULT_DIR/summary.txt"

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
    esac

    echo ""
    local total_pass=0 total_fail=0 total_skip=0 total_na=0
    while read -r _ parts; do
        eval "$parts"
        total_pass=$((total_pass + pass))
        total_fail=$((total_fail + fail))
        total_skip=$((total_skip + skip))
        total_na=$((total_na + ${na:-0}))
    done < "$RESULT_DIR/summary.txt"
    echo "=== Total: pass=$total_pass  fail=$total_fail  skip=$total_skip  na=$total_na ==="

    [[ ! -f "$RESULT_DIR/has_failures" ]]
}

# 运行一个类别：从准备表过滤出本档要跑的用例，再并行执行。
run_suite() {
    local category="$1"
    local runner="$2"
    local dir="$SUITE_DIR/$category"
    local table="$PREP_DIR/$category.txt"
    local meta="$PREP_DIR/$category.meta"

    if [[ ! -d "$dir" ]]; then
        echo "  [$category] 目录不存在，跳过"
        return 0
    fi
    if [[ ! -f "$meta" || ! -f "$table" ]]; then
        echo "  [$category] 无测试文件"
        return 0
    fi

    local files base_skip
    files=$(sed -n 's/^files=//p' "$meta")
    base_skip=$(sed -n 's/^base_skip=//p' "$meta")

    local pass=0 fail=0 skip=0 na=0 total=0 cross=0
    local -a failures=()
    local -a na_entries=()
    local run_list="$WORK_DIR/${category}_run.txt"
    local tmpfiles_results="$WORK_DIR/${category}_results.txt"
    : > "$run_list"

    # 逐档判定：先看 dg-skip-if（旧实现里 skip 也是优先于 na 统计的），再看待删的 na。
    local plan plan_extra mask src
    while IFS='|' read -r plan plan_extra mask src; do
        if [[ " $mask " == *" $TORTURE_LEVEL "* ]]; then
            skip=$((skip + 1))
            continue
        fi
        if [[ -z "$plan" ]]; then
            # 本机没有能真编它的后端（s390x/ia64/…，且没有逐条例外）：从适用总数里
            # 扣掉，但不记成「跳过」（不是 dcc 的缺口）。
            na=$((na + 1))
            na_entries+=("${src##*/} ($(dg_target_expr "$src"))")
            continue
        fi
        if [[ "$plan" != "host" ]]; then
            cross=$((cross + 1))
        fi
        printf '%s|%s|%s\n' "$plan" "$plan_extra" "$src" >> "$run_list"
    done < "$table"

    skip=$((skip + base_skip))
    total=$((files - na))

    local run_count=0
    run_count=$(wc -l < "$run_list")

    if [[ $run_count -eq 0 ]]; then
        echo "  [$category] total=$total  skip=$skip  (全部跳过)"
        echo "$category pass=0 fail=0 skip=$skip na=$na cross=0" >> "$RESULT_DIR/summary.txt"
        return 0
    fi

    # 并行执行。run_list 的行是 "plan|extra|src"（plan 为 host 或交叉 triple，
    # extra 是该语料的附加开关，可为空）。
    : > "$tmpfiles_results"
    cat "$run_list" | xargs -P "$JOBS" -I{} bash -c '
        line="$1"
        runner="$2"
        plan="${line%%|*}"
        rest="${line#*|}"
        extra="${rest%%|*}"
        src="${rest#*|}"
        name="${src##*/}"
        result=$($runner "$src" "$plan" "$extra")
        echo "$name $result"
    ' _ {} "$runner" > "$tmpfiles_results"

    # 统计结果
    local name result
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
        local f
        for f in "${failures[@]}"; do
            echo "    FAIL  $f"
        done
    fi

    # N/A 逐条点名（含 dg-do 里的 target 表达式），否则「少了几个用例」在日志里看不出来。
    if [[ ${#na_entries[@]} -gt 0 ]]; then
        echo "  Not applicable (本机没有能真编它的后端):"
        local n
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

# 主流程：准备一次，然后按档位跑。
if [[ "$SUB" == "all" ]]; then
    prep_suite compile
    prep_suite execute
else
    prep_suite "$SUB"
fi

rc=0
# 某档失败**不中断**后面的档位（实测代价：O2 有已知失败时若 `|| exit`，O3 根本不会跑，
# 而「四档都测」的判据却看起来已经执行过）。最终退出码汇总：任一档红即非零。
for L in "${LEVELS_ARR[@]}"; do
    echo "===== torture -O$L ====="
    run_level "$L" || rc=1
done

# 跨档位总汇总。多档时它是日志里最后一个 `=== Total:` 行，门禁按 `tail -1` 取，
# 于是「四档都跑过且都没失败」才是绿；单档时各档自身的汇总就是最后一行，这里省掉。
if (( NLEVELS > 1 )); then
    total_pass=0 total_fail=0 total_skip=0 total_na=0
    for L in "${LEVELS_ARR[@]}"; do
        summary="$TMPDIR_TORTURE/L$L/results/summary.txt"
        [[ -f "$summary" ]] || continue
        while read -r _ parts; do
            eval "$parts"
            total_pass=$((total_pass + pass))
            total_fail=$((total_fail + fail))
            total_skip=$((total_skip + skip))
            total_na=$((total_na + ${na:-0}))
        done < "$summary"
    done
    echo ""
    echo "=== Total: pass=$total_pass  fail=$total_fail  skip=$total_skip  na=$total_na ==="
    (( total_fail == 0 )) || rc=1
else
    total_pass=0 total_fail=0 total_skip=0
    summary="$TMPDIR_TORTURE/L${LEVELS_ARR[0]}/results/summary.txt"
    if [[ -f "$summary" ]]; then
        while read -r _ parts; do
            eval "$parts"
            total_pass=$((total_pass + pass))
            total_fail=$((total_fail + fail))
            total_skip=$((total_skip + skip))
        done < "$summary"
    fi
    (( total_fail == 0 )) || rc=1
fi

# 全绿就把结论写成戳记 —— 提交钩子读同一份，不再重跑一遍。
# 只认 `all`（compile+execute 都跑过）且 rc=0：只跑 `compile` 的半轮不能代表
# 「这套输入零失败」。判据本身在 torture_stamp.sh，钩子与这里共用一份。
if (( rc == 0 )) && [[ "$SUB" == "all" ]] && [[ -n "${total_pass:-}" ]] \
    && (( total_pass > 0 )); then
    if DCC="$DCC" LEVELS="${LEVELS_ARR[*]}" bash "$SCRIPT_DIR/torture_stamp.sh" \
        write "$total_pass" "$total_fail" "$total_skip"; then
        echo "已记录全绿戳记（LEVELS=${LEVELS_ARR[*]}）：后续 pre-commit 会直接复用"
    fi
fi

exit "$rc"
