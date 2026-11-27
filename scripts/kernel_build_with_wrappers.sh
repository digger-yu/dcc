#!/usr/bin/env bash
# scripts/kernel_build_with_wrappers.sh —— 统一内核构建配方（W01）。
#
# 所有门禁脚本都必须经过本脚本构建，禁止各自拼 `make` 命令：
#   * dcc 侧固定：CC=scripts/dcc-kernel-cc.sh、HOSTCC=scripts/dcc-host-wrapper.sh、
#     HOSTLD=ld、DCC_CODEGEN_THREADS=1、`ulimit -s 262144`，并在 PATH 最前面
#     放 gcc/cc/cc1/g++/c++/clang/ld.bfd 陷阱目录（命中即记日志并 exit 99）。
#   * gcc 侧固定：同一 KERNEL_DIR、独立 BUILD 树、CC=gcc、HOSTCC=gcc、HOSTLD=ld。
#
# 参数（环境变量，与既有内核脚本一致）：
#   KERNEL_DIR   内核源码树（必填；兼容旧的 KERNEL_TREE）
#   BUILD        O= 构建树（必填）
#   CC_KIND      dcc|gcc（必填）
#   JOBS         并发度，默认 nproc
#   TARGET       make 目标，默认 vmlinux
#   GCC_BUILD    可选；提供时先做树隔离与两棵树配置一致性校验。
#                CC_KIND=gcc 时若提供，BUILD 必须等于 GCC_BUILD（独立构建树）。
#   DCC_TREE      dcc 构建树（默认 /root/build-7.1-all）；CC_KIND=gcc 时
#                禁止把 gcc 产物写进这棵树。
#   STRICT=1      两棵树缺文件/缺树时把 SKIP 升级为失败（退出码 3）
#   TRAP_DIR      可选；gcc 陷阱目录，默认 mktemp 临时目录
#   ALLOW_CONFIG_DRIFT=1  两棵树 `.config`/autoconf.h 不同时降级为警告
#   KERNEL_BUILD_NO_TRAP=1 dcc 侧不摆陷阱（只用于排障，默认禁止）
#   MAKE_OPTS     透传给 make 的额外选项（按空白切分），例如 `-o vmlinux`：
#                 复用构建树里已有的 vmlinux，只增量产出 arch/x86/boot 的
#                 setup.elf/setup.bin/bzImage，避免触发全树重编（W53/W54 用）。
#   BOOT_ONLY=1   只走 arch/x86/boot 子目录（bzImage/setup.bin），不回到
#                 vmlinux 依赖链；默认 MAKE_OPTS=-o arch/x86/boot/compressed/vmlinux。
#   KERNEL_KCOV_IRQSOFF_SHIM=0  关闭「kernel/trace/trace_irqsoff.o 不插桩」对齐
#                （默认 1，见下方 W54-5 注释）。内核树补上主线那一行后可关。
#
# 用法：
#   KERNEL_DIR=/root/linux-7.1 BUILD=/root/build-7.1-all CC_KIND=dcc \
#     GCC_BUILD=/root/build-gcc-ref TARGET=vmlinux \
#     bash scripts/kernel_build_with_wrappers.sh
#
# 退出码：0 成功；2 参数/树检查失败；3 配置一致性缺树/缺文件（STRICT=1）；
#        4 两棵树 `.config`/autoconf.h sha256 不一致；make 的退出码原样透传。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
# shellcheck source=lib/tree_isolation.sh
source "$SCRIPT_DIR/lib/tree_isolation.sh"

KERNEL_DIR="${KERNEL_DIR:-${KERNEL_TREE:-}}"
BUILD="${BUILD:-}"
CC_KIND="${CC_KIND:-dcc}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
TARGET="${TARGET:-vmlinux}"
DCC_BIN="${DCC_BIN:-}"
# CC_WRAP / HOST_WRAP 可覆盖：kbuild 把「包装器路径 + 参数」整串作为命令指纹写进
# 每个 .o 的 `.cmd`（savedcmd_*），路径一变 `cmd-check` 就失败 ⇒ 全树重编。
# 构建树是按 /root/dcc/scripts/... 建立的，因此要复用它就必须原样传同一个路径
# （两个仓库里这两个脚本逐字节相同，另用 DCC_BIN 指向本仓库新编的 dcc 即可）。
CC_WRAP="${CC_WRAP:-}"
HOST_WRAP="${HOST_WRAP:-}"

# 复用既有构建树时，CC 的**完整路径**也是 kbuild 的配置指纹：它既写进每个
# `.o.cmd` 的 savedcmd_*，也写进 include/config/auto.conf.cmd 的
# `ifneq "$(CC)" "<path>"` 守卫。共享构建树是按主仓库 /root/dcc/scripts/...
# 建立的；本仓库是它的副本，默认用自己的路径会让指纹全部不匹配 ⇒ 每个目标都
# FORCE ⇒ 在配置被冻结（chattr +i）的树上 syncconfig 必然失败
# （rename: Operation not permitted）。因此未显式指定时，先沿用构建树记录的
# 历史路径；只有构建树没有指纹文件时才退回本仓库路径。
adopt_historical_cc() {
    [[ -z "$CC_WRAP" ]] || return 0
    local f="$BUILD/include/config/auto.conf.cmd" hist=""
    [[ -f "$f" ]] || return 0
    hist=$(sed -n 's/^ifneq "\$(CC)" "\(.*\)"$/\1/p' "$f" | head -n1)
    if [[ -n "$hist" && -f "$hist" ]]; then
        CC_WRAP="$hist"
        echo "-- 沿用构建树历史 CC 指纹：$CC_WRAP"
    fi
    return 0
}
# HOSTCC 同样是指纹的一部分：每个 hostprog 的 savedcmd_* 首 token 就是它的
# 绝对路径。只对齐 CC 而不对齐 HOSTCC，fixdep/objtool/modpost 会全部被判为
# 需要重建，并连带把一大片 .o 拖下水（实测一次误传 HOSTCC 让 228 个 .o 重编）。
# 提取源按「最少被重写的优先」排列：.conf.cmd 由 syncconfig 用，几乎不动，
# 是历史路径最可靠的载体；其余 hostprog 的 .cmd 只作兜底。
adopt_historical_host_wrap() {
    [[ -z "$HOST_WRAP" ]] || return 0
    local cand v
    for cand in "$BUILD/scripts/kconfig/.conf.cmd" \
                "$BUILD/scripts/basic/.fixdep.cmd" \
                "$BUILD/scripts/mod/.modpost.cmd" \
                "$BUILD/tools/objtool/.objtool.o.cmd"; do
        [[ -f "$cand" ]] || continue
        v=$(sed -n 's/^savedcmd_[^ ]* := \([^ ]*\) .*/\1/p' "$cand" | head -n1)
        if [[ -n "$v" && -x "$v" ]]; then
            HOST_WRAP="$v"
            echo "-- 沿用构建树历史 HOSTCC 指纹：$HOST_WRAP（来自 ${cand#"$BUILD"/}）"
            return 0
        fi
    done
    return 0
}
adopt_historical_cc
adopt_historical_host_wrap
CC_WRAP="${CC_WRAP:-$DCC_REPO/scripts/dcc-kernel-cc.sh}"
HOST_WRAP="${HOST_WRAP:-$DCC_REPO/scripts/dcc-host-wrapper.sh}"

# 同一构建树禁止两个 make 并行：kbuild 的 .cmd/fixdep 流程没有并发保护，两个
# 实例会互相删除对方的 .d/.o（症状是 `fixdep: error opening file: ...o.d` 和
# `make: *** Deleting file ...o`），并且会把「谁该重编」的判断搅乱。
# 锁放在构建树里，跟树同生共死；拿不到锁直接失败，不等待。
mkdir -p "$BUILD"
if command -v flock >/dev/null 2>&1; then
    exec 9>"$BUILD/.dcc-build.lock"
    if ! flock -n 9; then
        echo "FATAL: 另一个构建正在使用 $BUILD（锁：$BUILD/.dcc-build.lock）" >&2
        exit 2
    fi
fi

die() { echo "FATAL: $*" >&2; exit 2; }

[[ -n "$KERNEL_DIR" ]] || die "KERNEL_DIR/KERNEL_TREE 未设置"
[[ -d "$KERNEL_DIR" ]] || die "内核源码树不存在：$KERNEL_DIR"
[[ -n "$BUILD" ]] || die "BUILD 未设置"
[[ -f "$KERNEL_DIR/Makefile" ]] || die "$KERNEL_DIR 不是内核源码树（缺 Makefile）"
case "$CC_KIND" in
    dcc|gcc) ;;
    *) die "CC_KIND 必须是 dcc 或 gcc（当前：$CC_KIND）" ;;
esac

# 陷阱目录：gcc/cc/cc1 等一旦被调用就留痕并退出 99。cc1 必须单独列：gcc 驱动
# 可能绕过 PATH 上的 gcc 直接 exec cc1，只拦 gcc 会漏掉这条通道。
make_trap_dir() {
    local trap_dir="$1"
    mkdir -p "$trap_dir"
    : >"$trap_dir/log"
    local n
    for n in gcc cc cc1 g++ c++ clang ld.bfd; do
        cat >"$trap_dir/$n" <<EOF
#!/bin/sh
echo "$n \$*" >> "$trap_dir/log"
exit 99
EOF
        chmod +x "$trap_dir/$n"
    done
    echo "$trap_dir"
}

CLEANUP_TRAP=""
cleanup() {
    if [[ -n "$CLEANUP_TRAP" ]]; then rm -rf "$CLEANUP_TRAP"; fi
    return 0
}
trap cleanup EXIT

env_args=()
# CC/HOSTCC/HOSTLD 必须作为 **make 命令行变量** 传递：内核 Makefile 里有
# `CC = $(CROSS_COMPILE)gcc` 这类普通赋值，会覆盖环境变量；只有 `make CC=...`
# 这种命令行赋值才压得住。DCC_BIN / DCC_CODEGEN_THREADS 则只由 wrapper 读环境。
# ARCH 必须显式钉成 x86_64：Kbuild 的 SUBARCH 会把 `uname -m` 的 x86_64 归一成
# `x86`，而两棵树的 `include/config/auto.conf.cmd` 指纹守卫记录的是 `ARCH` ==
# "x86_64"；不传这一项，每次 make 都会触发 syncconfig（配置被冻结时直接报
# "Error during writing of the configuration"）。
# BOOT_ONLY=1：只构建 arch/x86/boot（W53/W54 用）。顶层 `make bzImage` 会顺着
# vmlinux 依赖链回到全树（allmodconfig 树里 vmlinux 早已存在，重走一遍等于
# 全量重编）。这里改成注入 scripts/boot_only.mk：它定义 zzboot 目标，内部调用
#   $(MAKE) $(build)=arch/x86/boot arch/x86/boot/bzImage
# 与 vmlinux 的构建方式完全一致（同一 KBUILD_CPPFLAGS/KBUILD_CFLAGS/$(build)），
# 但只增量重编 boot 目录与它的压缩器。
if [[ "${BOOT_ONLY:-0}" == "1" ]]; then
    export MAKEFILES="$SCRIPT_DIR/boot_only.mk"
    TARGET=zzboot
    MAKE_OPTS="${MAKE_OPTS:--o arch/x86/boot/compressed/vmlinux}"
    echo "-- BOOT_ONLY=1：MAKEFILES=$MAKEFILES TARGET=zzboot MAKE_OPTS=$MAKE_OPTS"
fi
extra_make_args=()
if [[ -n "${MAKE_OPTS:-}" ]]; then
    # shellcheck disable=SC2206
    extra_make_args=(${MAKE_OPTS})
fi
# ---- W54-5：内核树侧 KCOV 排除缺失的对齐 -----------------------------------
# 主线 kernel/trace/Makefile 用同一组注释排除两个对象：
#   # Functions in these files can run from IRQ entry before hardirq context
#   # is visible to KCOV, and produce coverage unrelated to syscall inputs.
#   KCOV_INSTRUMENT_trace_preemptirq.o := n
#   KCOV_INSTRUMENT_trace_irqsoff.o := n
# 本环境 /root/linux-7.1 只有 trace_preemptirq 那一行（注释也还是改动前的旧
# 文本），于是 CONFIG_KCOV_SELFTEST=y 的自检窗口里：timer 中断 →
# irqentry_enter() → trace_hardirqs_off_finish() → tracer_hardirqs_off() 在
# preempt_count 尚未 bump 的窗口内执行；trace_irqsoff.o 被
# -fsanitize-coverage=trace-pc 插桩时，__sanitizer_cov_trace_pc() 的
# check_kcov_mode() 只按 in_task() 过滤（此时为真），随即读 t->kcov_area[0]
# （area==NULL）触发 #PF；exc_page_fault 同样不 bump preempt_count，
# trace_page_fault_kernel（fault.o 被插桩）再触发回调 ⇒ 递归 ⇒ 打穿 16 KiB
# 栈守卫页（日志：`BUG: TASK stack guard page was hit` + `Kernel panic`）。
# 这一行无法由编译器自行推断（gcc/clang 同样会插桩这个对象），只能由构建
# 配置给出；内核源码树是共享的冻结资源，故在此用 make 变量补上主线语义。
# 内核树补上该行后设 KERNEL_KCOV_IRQSOFF_SHIM=0 关闭。
if [[ "${KERNEL_KCOV_IRQSOFF_SHIM:-1}" == "1" ]]; then
    if [[ " ${MAKE_OPTS:-} " != *"KCOV_INSTRUMENT_trace_irqsoff.o="* ]]; then
        extra_make_args+=(KCOV_INSTRUMENT_trace_irqsoff.o=n)
    fi
fi
make_args=(-C "$KERNEL_DIR" "O=$BUILD" ARCH=x86_64 -j"$JOBS" "${extra_make_args[@]}" "$TARGET")

if [[ "$CC_KIND" == "dcc" ]]; then
    if [[ -z "$DCC_BIN" ]]; then
        if [[ -x "$DCC_REPO/bin/dcc-kernel" ]]; then
            DCC_BIN="$DCC_REPO/bin/dcc-kernel"
        else
            DCC_BIN="$DCC_REPO/target/release/dcc"
        fi
    fi
    [[ -x "$DCC_BIN" ]] || die "dcc 不可执行：$DCC_BIN"
    if [[ "${KERNEL_BUILD_NO_TRAP:-0}" != "1" ]]; then
        if [[ -n "${TRAP_DIR:-}" ]]; then
            trap_dir=$(make_trap_dir "$TRAP_DIR")
        else
            CLEANUP_TRAP=$(mktemp -d /tmp/dcc-kernel-trap.XXXXXX)
            trap_dir=$(make_trap_dir "$CLEANUP_TRAP")
        fi
        export PATH="$trap_dir:$PATH"
        echo "-- gcc 陷阱目录：$trap_dir（gcc/cc/cc1/g++/c++/clang/ld.bfd → exit 99）"
    fi
    # 两棵树配置一致性只在显式给了 GCC_BUILD 时检查；构建本身允许只建一棵树。
    if [[ -n "${GCC_BUILD:-}" ]]; then
        assert_tree_isolation "$KERNEL_DIR" "$BUILD" "$GCC_BUILD" || exit 2
        assert_config_identity "$BUILD" "$GCC_BUILD" || exit $?
    else
        echo "SKIP: 未提供 GCC_BUILD，跳过两棵树 .config/autoconf.h sha256 一致性校验"
    fi
    env_args+=(DCC_BIN="$DCC_BIN" DCC_CODEGEN_THREADS=1)
    make_args+=("CC=$CC_WRAP" "HOSTCC=$HOST_WRAP" "HOSTLD=ld")
else
    # gcc 侧必须落在独立的 GCC_BUILD 树上：把 gcc 产物写进 dcc 树会破坏
    # 「dcc 树里每个 .o 都由 dcc 编」的铁律，之后所有门禁读数都不可信。
    local_dcc_tree="${DCC_TREE:-/root/build-7.1-all}"
    if [[ -n "${GCC_BUILD:-}" ]]; then
        [[ "$(realpath -m "$BUILD")" == "$(realpath -m "$GCC_BUILD")" ]] \
            || die "CC_KIND=gcc 时 BUILD 必须等于 GCC_BUILD（$BUILD / $GCC_BUILD）"
    fi
    [[ "$(realpath -m "$BUILD")" != "$(realpath -m "$local_dcc_tree")" ]] \
        || die "CC_KIND=gcc 的 BUILD 指向 dcc 树（$BUILD）；请用独立 GCC_BUILD"
    assert_tree_isolation "$KERNEL_DIR" "$local_dcc_tree" "$BUILD" || exit 2
    assert_config_identity "$local_dcc_tree" "$BUILD" || exit $?
    make_args+=(CC=gcc HOSTCC=gcc HOSTLD=ld)
fi

mkdir -p "$BUILD"
# 长构建的递归 make 需要大栈（内核 Kconfig/脚本会递归）；ulimit 不是 make 变量，
# 必须在当前 shell 生效。
ulimit -s 262144 || echo "WARN: ulimit -s 262144 失败（继续）" >&2

echo "== kernel build (W01 recipe) =="
echo "  kernel:  $KERNEL_DIR"
echo "  build:   $BUILD"
echo "  cc_kind: $CC_KIND"
echo "  target:  $TARGET"
echo "  jobs:    $JOBS"

# ---- 增量性前置体检（只在复用构建树时才有意义） ----------------------------
# kbuild 把 `tools/objtool/objtool` 列进**每个** .o 的前置依赖（见
# scripts/Makefile.build 的 $(obj)/%.o 规则），所以只要那个二进制的 mtime 比
# 内核 .o 新，整棵树就会被判「全部需要重编」—— 哪怕编译器与命令行一字未变。
# 同一个坑还有两层：
#   1. 只对齐 CC 不对齐 HOSTCC ⇒ fixdep/objtool/modpost 重编 ⇒ 同上；
#   2. 宿主工具的 .o/.a 比工具新 ⇒ 工具被重链 ⇒ 又变新 ⇒ 依旧全树。
# 这里只做**可观测**（不自动改时间戳，时间戳归位是显式的运维动作），把「将要
# 重编多少」在 make 开跑前就报出来，避免看着日志几十个 CC 才发现不对。
STAMP="$BUILD/.dcc-build-stamp"
total_o=0
if [[ "$CC_KIND" == "dcc" ]]; then
    : >"$STAMP"
    total_o=$(find "$BUILD" -name '*.o' 2>/dev/null | wc -l)
    objtool_bin="$BUILD/tools/objtool/objtool"
    if [[ -f "$objtool_bin" && "$total_o" -gt 0 ]]; then
        older=$(find "$BUILD" -name '*.o' ! -newer "$objtool_bin" 2>/dev/null | wc -l)
        echo "  增量体检：$older/$total_o 个 .o 旧于 tools/objtool/objtool"
        if [[ "$older" -gt 500 ]]; then
            echo "WARN: objtool 比 $older 个 .o 新，kbuild 会把它们全判重编（非增量）。" >&2
            echo "WARN: 只想要增量时，先把构建辅助件（objtool/fixdep/modpost 及其 .o/.a、" >&2
            echo "WARN: 各目录 generated/ 生成头）的 mtime 归到旧于基线 .o 的时刻。" >&2
        fi
    fi
fi

make_rc=0
echo "  make:    make ${make_args[*]}"
env "${env_args[@]}" make "${make_args[@]}" || make_rc=$?

# 构建后读数：本次到底重编了多少个 .o（复用的证据，也是 C9 报告的口径）。
if [[ "$CC_KIND" == "dcc" && -f "$STAMP" ]]; then
    recompiled=$(find "$BUILD" -name '*.o' -newer "$STAMP" 2>/dev/null | wc -l)
    echo "  本次重编：$recompiled/$total_o 个 .o"
fi

# 陷阱命中就是构建身份被破坏：即使 make 返回 0 也不能算通过。
if [[ "$CC_KIND" == "dcc" && "${KERNEL_BUILD_NO_TRAP:-0}" != "1" ]]; then
    if [[ -s "${trap_dir:-}/log" ]]; then
        echo "FAIL: 构建期间起了 gcc/cc/cc1（$trap_dir/log）：" >&2
        head -5 "$trap_dir/log" >&2
        exit 1
    fi
    echo "PASS: gcc 陷阱 0 次命中"
fi
if [[ "$make_rc" != "0" ]]; then
    echo "FAIL: make 返回 $make_rc" >&2
    exit "$make_rc"
fi
