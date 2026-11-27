#!/usr/bin/env bash
# QEMU 启动矩阵：
#   0) gate-bzimage — W54 门禁档：`-kernel bzImage` + **未压缩** cpio + 指定 cmdline，
#      判据与 scripts/kernel_boot_gate.sh --gate 完全一致（到 "Run /init as init process"，
#      且无 panic/oops/stack guard page），日志落盘（默认 $OUT_DIR/boot-gate-bzimage.log）。
#      设置 GATE_MODE=1 只跑这一档（验收用）：
#        GATE_MODE=1 KERNEL=/root/build-7.1-all/arch/x86/boot/bzImage \
#          bash scripts/qemu_boot_matrix.sh
#   1) boot-smoke  — 无 initrd，检测 boot log + VFS panic（向后兼容）
#   2) init-test   — 有 initrd，检测 "Run /init as init process"
# 注意：本脚本的 `-kernel` 一直是直接传镜像路径，因此本来就能直接启动 bzImage
# （QEMU 原生识别 boot protocol 的 bzImage），无需先解压成 vmlinux。
set -euo pipefail

KERNEL="${KERNEL:-$HOME/linux-7.1/arch/x86/boot/bzImage}"
DCC_REPO="${DCC_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
DCC="${DCC:-$DCC_REPO/target/release/dcc}"
INITRD="${INITRD:-$DCC_REPO/initramfs/initramfs.cpio.gz}"
# W54 门禁档用未压缩 cpio（避免把 gzip 解压路径的栈深算进门禁）。
INITRD_CPIO="${INITRD_CPIO:-$DCC_REPO/initramfs/initramfs.cpio}"
OUT_DIR="${OUT_DIR:-$DCC_REPO/tmpx}"
GATE_MODE="${GATE_MODE:-0}"
TIMEOUT_SEC="${QEMU_TIMEOUT:-15}"
SKIP_INIT_TEST="${SKIP_INIT_TEST:-0}"

echo "== DCC QEMU boot matrix =="
echo "compiler: $DCC"
echo "kernel:   $KERNEL"
echo "initrd:   $INITRD"

if [[ ! -f "$KERNEL" ]]; then
    if [[ "${REQUIRE_BZIMAGE:-0}" == "1" || "${REQUIRE_QEMU_BOOT:-0}" == "1" ]]; then
        echo "FAIL: bzImage not found"
        exit 1
    fi
    echo "SKIP: bzImage not found — run:"
    echo "  BUILD_BZIMAGE=1 bash scripts/kernel_build_smoke.sh"
    exit 0
fi

# Once a bootable artifact exists, QEMU becomes a hard gate by default.
REQUIRE_QEMU_BOOT="${REQUIRE_QEMU_BOOT:-1}"

if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    if [[ "$REQUIRE_QEMU_BOOT" == "1" ]]; then
        echo "FAIL: qemu-system-x86_64 not installed"
        exit 1
    fi
    echo "SKIP: qemu-system-x86_64 not installed"
    exit 0
fi

pass=0
fail=0

# --- gate-bzimage: W54 门禁（指定 cmdline + 未压缩 cpio，日志落盘）--------
# 与 scripts/kernel_boot_gate.sh --gate 同一套判据，只是这里明确记录成脚本内注释。
run_gate_bzimage() {
    local log="$OUT_DIR/boot-gate-bzimage.log"
    mkdir -p "$OUT_DIR"
    if [[ ! -f "$INITRD_CPIO" ]]; then
        echo "FAIL: gate-bzimage — 缺未压缩 initramfs：$INITRD_CPIO"
        fail=$((fail + 1)); return
    fi
    # 本 .config（allmodconfig + 内核树缺 KCOV_INSTRUMENT_trace_irqsoff.o=n）下，
    # kcov/ftrace/of_unittest 等调试自检 initcall 会在 x86_64 QEMU 上自行崩溃
    # （先例见 /root/build-7.1-all/kselftest-25/ks-dbg-legacy.log 第 9 行）。
    # 这与编译器质量无关，但会让任何合法内核在开机自检阶段 panic，因此门禁
    # 只跳过这些**自检项**（与 scripts/kernel_boot_gate.sh 同一套 blacklist）。
    local blacklist="${BOOT_SELFTEST_BLACKLIST:-initcall_blacklist=init_trace_selftests,kcov_init,event_trace_self_tests_init,init_kgdbts,of_unittest,kprobe_trace_self_tests_init,nmi_selftest}"
    local cmdline="console=ttyS0 earlyprintk=serial init=/init panic=-1 nokaslr debug_pagealloc=off sched_proxy_exec=0 kfence.sample_interval=0 $blacklist"
    echo "-- gate-bzimage: kernel=$KERNEL"
    echo "   initrd: $INITRD_CPIO"
    echo "   cmdline: $cmdline"
    local rc=0
    set +e
    timeout "${GATE_TIMEOUT:-900}" qemu-system-x86_64 \
        -accel "${QEMU_ACCEL_ARGS:-kvm}" \
        -nodefaults -display none -serial stdio \
        -kernel "$KERNEL" -initrd "$INITRD_CPIO" \
        -m 1024M -no-reboot -smp 1 \
        -append "$cmdline" >"$log" 2>&1 </dev/null
    rc=$?
    set -e
    echo "   log: $log (rc=$rc)"
    if grep -q 'stack guard page was hit' "$log"; then
        echo "FAIL: gate-bzimage — 命中 stack guard page"
        grep -m1 'stack guard page was hit' "$log"; fail=$((fail + 1))
    elif grep -qiE 'Kernel panic|Oops:|BUG: unable to handle' "$log"; then
        echo "FAIL: gate-bzimage — panic/oops"
        grep -m1 -iE 'Kernel panic|Oops:|BUG: unable to handle' "$log"; fail=$((fail + 1))
    elif grep -q 'Run /init as init process' "$log"; then
        echo "PASS: gate-bzimage — kernel reached /init"
        pass=$((pass + 1))
    else
        echo "FAIL: gate-bzimage — 未到 /init（rc=$rc）"
        tail -10 "$log"; fail=$((fail + 1))
    fi
}

if [[ "$GATE_MODE" == "1" ]]; then
    run_gate_bzimage
    if [[ $fail -gt 0 ]]; then
        echo "FAIL: QEMU gate-bzimage ($pass pass, $fail fail)"; exit 1
    fi
    echo "PASS: QEMU gate-bzimage ($pass configurations)"
    exit 0
fi

# --- boot-smoke: 无 initrd，检测基本启动 + VFS panic --------------------
run_matrix() {
    local name="$1"
    shift
    local log
    log="$(mktemp)"
    echo "-- matrix: $name"
    set +e
    timeout "$TIMEOUT_SEC" qemu-system-x86_64 \
        -kernel "$KERNEL" -m 512M -no-reboot -display none \
        "$@" 2>"$log" | tee -a "$log"
    local rc=${PIPESTATUS[0]}
    set -e

    if grep -qiE 'Kernel panic|Oops:|BUG:' "$log"; then
        # 无 initramfs 时 VFS 无法挂载根文件系统是预期行为，仍算 boot smoke 通过
        if grep -qi 'Unable to mount root fs' "$log" \
            && grep -qiE 'Linux version|Booting Linux|swapper/0|Hardware name: QEMU' "$log"; then
            echo "PASS: $name — boot smoke OK (no rootfs, VFS panic expected)"
            pass=$((pass + 1))
        else
            echo "FAIL: $name — panic/oops in log"
            grep -iE 'Kernel panic|Oops:|BUG:' "$log" | head -5
            fail=$((fail + 1))
        fi
    elif grep -qiE 'Linux version|Booting Linux|Freeing unused' "$log"; then
        echo "PASS: $name — boot log seen"
        pass=$((pass + 1))
    elif [[ $rc -eq 124 ]]; then
        echo "FAIL: $name — timed out without required boot log string"
        fail=$((fail + 1))
    else
        echo "FAIL: $name — no required boot log string (rc=$rc); check $log"
        tail -10 "$log"
        fail=$((fail + 1))
    fi
    rm -f "$log"
}

# --- init-test: 有 initrd，检测内核到达 init ------------------------------
run_init_test() {
    local name="$1"
    shift
    local log
    log="$(mktemp)"
    echo "-- init: $name"
    set +e
    timeout "$TIMEOUT_SEC" qemu-system-x86_64 \
        -kernel "$KERNEL" -initrd "$INITRD" \
        -m 512M -no-reboot -display none \
        "$@" 2>"$log" | tee -a "$log"
    local rc=${PIPESTATUS[0]}
    set -e

    # 主要验证：内核尝试执行 /init
    if grep -q 'Run /init as init process' "$log"; then
        echo "PASS: $name — kernel reached init (/init)"
        # 如果 init 脚本也成功执行，额外确认
        if grep -q 'DCC kernel: init reached successfully' "$log"; then
            echo "  (+ init script executed successfully)"
        fi
        pass=$((pass + 1))
    elif grep -q 'No working init found' "$log"; then
        echo "FAIL: $name — kernel could not find/init init"
        fail=$((fail + 1))
    elif grep -qiE 'Kernel panic|Oops:|BUG:' "$log"; then
        echo "FAIL: $name — panic/oops before reaching init"
        grep -iE 'Kernel panic|Oops:|BUG:' "$log" | head -5
        fail=$((fail + 1))
    elif [[ $rc -eq 124 ]]; then
        echo "FAIL: $name — timed out before init (rc=$rc)"
        tail -10 "$log"
        fail=$((fail + 1))
    else
        echo "FAIL: $name — no init log found (rc=$rc); check $log"
        tail -10 "$log"
        fail=$((fail + 1))
    fi
    rm -f "$log"
}

# --- 执行 boot-smoke 矩阵（无 initrd）------------------------------------
run_matrix "nographic-serial" \
    -nographic -append "console=ttyS0 panic=-1"

run_matrix "serial-stdio" \
    -serial mon:stdio -append "console=ttyS0 panic=-1"

# --- 执行 init 测试（有 initrd）------------------------------------------
if [[ "$SKIP_INIT_TEST" == "0" ]]; then
    if [[ -f "$INITRD" ]]; then
        run_init_test "initramfs-nographic" \
            -nographic -append "console=ttyS0 panic=-1"
    else
        echo "-- SKIP: init-test (initramfs not found; run: bash scripts/build_initramfs.sh)"
    fi
fi

if [[ $fail -gt 0 ]]; then
    echo "FAIL: QEMU matrix ($pass pass, $fail fail)"
    exit 1
fi

echo "PASS: QEMU matrix ($pass configurations)"
