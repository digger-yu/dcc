#!/usr/bin/env bash
# scripts/kernel_full_check.sh —— 内核全树验收编排（W08 起统一走 W01 配方）。
#
# 流程：
#   1) scripts/kernel_build_with_wrappers.sh（CC_KIND=dcc，固定 wrapper/PATH 陷阱/
#      ulimit；不再由本脚本拼 make）；
#   2) vmlinux 产出后跑 W03 帧门禁 --check 与 W04 栈链门禁 --check；
#   3) vmlinux 级 pahole/objtool 回归与（可选）QEMU 启动矩阵。
#
# 缺树/缺 vmlinux 时门禁打印 SKIP（不是假绿）；STRICT_FULL_BUILD=1 时全部 FAIL。
#
# 环境变量：
#   KERNEL_DIR          源码树，默认 /root/linux-7.1
#   BUILD               dcc 构建树，默认 /root/build-7.1-all
#   GCC_BUILD           gcc 对照树，默认 /root/build-gcc-ref
#   JOBS                并发度，默认 nproc
#   TARGET              make 目标，默认 vmlinux（可设 bzImage）
#   STRICT_FULL_BUILD=1 缺前置即失败
#   CHECK_CONFIG_IDENTITY=1  同时校验两棵树 .config/autoconf.h sha256（默认关：
#                       两棵树的编译器身份字段必然不同，见 tree_isolation.sh 注释）
#   SKIP_BUILD=1        只跑 W03/W04 门禁（冒烟用）
#   LEGACY_CHECKS=1     额外跑旧的 modpost_link/prepare0_full（in-tree 路径）
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
KERNEL_DIR="${KERNEL_DIR:-${KERNEL_TREE:-/root/linux-7.1}}"
BUILD="${BUILD:-/root/build-7.1-all}"
GCC_BUILD="${GCC_BUILD:-/root/build-gcc-ref}"
DCC="${DCC:-$DCC_REPO/bin/dcc-kernel}"
[[ -x "$DCC" ]] || DCC="$DCC_REPO/target/release/dcc"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
TARGET="${TARGET:-vmlinux}"
STRICT_FULL_BUILD="${STRICT_FULL_BUILD:-0}"

pass=0
fail=0
skip=0
ok()   { echo "PASS: $*"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $*"; fail=$((fail + 1)); }
note_skip() { echo "SKIP: $*"; skip=$((skip + 1)); }

export DCC_REPO KERNEL_DIR BUILD GCC_BUILD DCC JOBS
echo "== DCC kernel full-tree check =="
echo "kernel: $KERNEL_DIR"
echo "build:  $BUILD"
echo "gcc:    $GCC_BUILD"
echo "dcc:    $DCC"
echo "strict: $STRICT_FULL_BUILD"

if [[ "${LEGACY_CHECKS:-0}" == "1" ]]; then
    bash "$SCRIPT_DIR/modpost_link.sh" || bad "modpost_link.sh"
    bash "$SCRIPT_DIR/prepare0_full.sh" || bad "prepare0_full.sh"
else
    note_skip "modpost_link/prepare0_full（W01 构建已覆盖；需要旧链路时 LEGACY_CHECKS=1）"
fi

if [[ "${SKIP_BUILD:-0}" == "1" ]]; then
    note_skip "构建跳过（SKIP_BUILD=1）"
else
    build_env=(KERNEL_DIR="$KERNEL_DIR" BUILD="$BUILD" CC_KIND=dcc
               DCC_BIN="$DCC" JOBS="$JOBS" TARGET="$TARGET")
    if [[ "${CHECK_CONFIG_IDENTITY:-0}" == "1" ]]; then
        build_env+=(GCC_BUILD="$GCC_BUILD")
    fi
    if env "${build_env[@]}" bash "$SCRIPT_DIR/kernel_build_with_wrappers.sh"; then
        ok "W01 配方构建 $TARGET"
    else
        bad "W01 配方构建失败（$TARGET）"
    fi
fi

VMLINUX="$BUILD/vmlinux"
if [[ -f "$VMLINUX" ]]; then
    echo "-- W03 帧门禁"
    if STRICT="$STRICT_FULL_BUILD" bash "$SCRIPT_DIR/kernel_frame_baseline.sh" \
            --check --dcc-tree="$BUILD" --gcc-tree="$GCC_BUILD" \
            --objs="$SCRIPT_DIR/baselines/frame_objs.txt"; then
        ok "W03 帧门禁"
    else
        bad "W03 帧门禁"
    fi
    echo "-- W04 栈链门禁"
    if STRICT="$STRICT_FULL_BUILD" bash "$SCRIPT_DIR/kernel_stack_chain.sh" \
            --check --dcc-tree="$BUILD" --gcc-tree="$GCC_BUILD"; then
        ok "W04 栈链门禁"
    else
        bad "W04 栈链门禁"
    fi
else
    if [[ "$STRICT_FULL_BUILD" == "1" ]]; then
        bad "缺 $VMLINUX，无法跑 W03/W04（STRICT_FULL_BUILD=1）"
    else
        note_skip "缺 $VMLINUX，跳过 W03/W04"
    fi
fi

# vmlinux 级回归：pahole/objtool 只在 vmlinux 存在时有意义。
if [[ -f "$VMLINUX" ]]; then
    if VMLINUX="$VMLINUX" REQUIRE_VMLINUX="$STRICT_FULL_BUILD" \
            bash "$SCRIPT_DIR/vmlinux_regress.sh"; then
        ok "vmlinux_regress"
    else
        bad "vmlinux_regress"
    fi
fi

# QEMU 启动矩阵：bzImage 存在才跑；缺 bzImage 在 strict 下失败。
BZIMAGE="$BUILD/arch/x86/boot/bzImage"
if [[ -f "$BZIMAGE" ]]; then
    if KERNEL="$BZIMAGE" DCC="$DCC" REQUIRE_QEMU_BOOT="$STRICT_FULL_BUILD" \
            bash "$SCRIPT_DIR/qemu_boot_matrix.sh"; then
        ok "QEMU boot matrix"
    else
        bad "QEMU boot matrix"
    fi
else
    if [[ "$STRICT_FULL_BUILD" == "1" ]]; then
        bad "缺 $BZIMAGE（STRICT_FULL_BUILD=1）"
    else
        note_skip "缺 $BZIMAGE，跳过 QEMU 启动矩阵"
    fi
fi

echo "== summary: $pass passed, $skip skipped, $fail failed"
[[ "$fail" == 0 ]]
