#!/usr/bin/env bash
# scripts/kernel_boot_gate.sh —— 启动门禁两档（W06）。
#
# gate 档（硬门，W06 起生效）：
#   cmdline: nokaslr debug_pagealloc=off sched_proxy_exec=0 kfence.sample_interval=0
#   initramfs: **未压缩** cpio（避免把 gzip 解压路径的栈深算进门禁）
#   判据: 到 "Run /init as init process"，且日志无 stack guard page / panic / oops。
#   依据 docs/dcc-kernel-build-verify-report.md §8.14 的 kselftest 命令行与 §8.15
#   的更正（debug_pagealloc=off 是 gate 档必需项）。
#
# target 档（W40 之后硬门）：
#   cmdline 同上但 debug_pagealloc=on；initramfs 用 **gzip**。
#   判据同“到 /init”，外加一项「用户态真跑完」：日志必须出现 init 的收尾标记
#   `DCC kernel: user space is alive`（init.c 打印完 /proc、/sys、uname 后才打这一行）。
#   为什么要加这半条：曾经拿一份**陈旧 cpio**（旧 init 的 main 直接 return 0）跑
#   target，日志只有 `Run /init as init process` 紧跟 0.19s 后的
#   `WARNING: kernel/exit.c:902`（do_exit 里的 WARN_ON(irqs_disabled())）+ panic，
#   单看「到 /init」会误判为 PASS，而实际用户态一条 syscall 都没走完。
#   未达时按计划 §6 R4 的定位树落到 W30/W38/W31，不新增工作。
#   W40（帧/栈 target 验收）尚未实现时本档默认打印 SKIP 并注明依赖 W40；
#   W40 完成后设 W40_READY=1 即转为真实判定。
#
# bzImage 档（W54）：QEMU 的 `-kernel` 原生支持 bzImage（boot protocol 装载
# setup.bin + vmlinux.bin.gz，走真实的 16 位 setup 路径），因此无需解压即可直接启动。
# 本档与 gate 档**同一套判据**（同样的 cmdline、未压缩 cpio、同样的日志 grep），
# 只把 `-kernel` 从 vmlinux 换成 bzImage：
#   bash scripts/kernel_boot_gate.sh --gate-bzimage
# 等价手写命令（W54-5 验收命令）：
#   qemu-system-x86_64 -accel kvm -nodefaults -display none -serial stdio \
#     -kernel /root/build-7.1-all/arch/x86/boot/bzImage \
#     -initrd initramfs/initramfs.cpio -m 1024M -no-reboot -smp 1 \
#     -append "console=ttyS0 earlyprintk=serial init=/init panic=-1 nokaslr \
#              debug_pagealloc=off sched_proxy_exec=0 kfence.sample_interval=0"
#
# 用法：
#   bash scripts/kernel_boot_gate.sh --gate
#   bash scripts/kernel_boot_gate.sh --gate-bzimage   # W54：-kernel bzImage
#   bash scripts/kernel_boot_gate.sh --target          # W40_READY=0 时 SKIP
#   W40_READY=1 bash scripts/kernel_boot_gate.sh --target
#   bash scripts/kernel_boot_gate.sh --all             # gate + gate-bzimage + target
#
# 环境变量：VMLINUX（默认 /root/build-7.1-all/vmlinux）、
#           BZIMAGE（默认 /root/build-7.1-all/arch/x86/boot/bzImage）、
#           INITRD_GZ、INITRD_CPIO、
#           QEMU_TIMEOUT（默认 900：本 .config 带 ftrace/RCU 自检，实测 267s 时仍在
#           tracer 自检，150s 的旧默认值不够）、
#           QEMU_ACCEL=auto|kvm|tcg（默认 auto：/dev/kvm 可读时用 KVM）、
#           W40_READY=1（target 档转硬门）、
#           GATE_SKIP_BOOT_SELFTESTS=0（默认 1：追加与 kselftest 启动同一套
#           initcall_blacklist（kcov_init + 各调试自检），见下方「W54-5 环境缺陷」
#           注释；旧名 GATE_SKIP_KCOV_SELFTEST 仍可作为别名）、
#           STRICT=1（缺前置时 FAIL，默认 SKIP）。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
VMLINUX="${VMLINUX:-/root/build-7.1-all/vmlinux}"
# W54：bzImage 档的内核镜像（QEMU `-kernel` 可直接加载 bzImage）。
BZIMAGE="${BZIMAGE:-/root/build-7.1-all/arch/x86/boot/bzImage}"
INITRD_GZ="${INITRD_GZ:-$DCC_REPO/initramfs/initramfs.cpio.gz}"
INITRD_CPIO="${INITRD_CPIO:-$DCC_REPO/initramfs/initramfs.cpio}"
QEMU_TIMEOUT="${QEMU_TIMEOUT:-900}"
QEMU_ACCEL="${QEMU_ACCEL:-auto}"
STRICT="${STRICT:-0}"

# ---- W54-5：跳过 kcov 自检 initcall（环境缺陷，与编译器无关）----------------
# 本 .config 同时开了 CONFIG_KCOV_INSTRUMENT_ALL=y 与 CONFIG_KCOV_SELFTEST=y。
# kcov_init() 里的 selftest() 会把 current->kcov_mode 置为 TRACE_PC 但**不建
# area**，硬自旋 300ms，等一个 timer 中断；它的设计前提是“在 preempt_count
# 从硬中断回到 0、而 kcov 仍认为在 task 上下文”的窗口里，不得有任何被
# -fsanitize-coverage=trace-pc 插桩的函数被执行（被插桩就必崩，源码注释原文：
# “any attempt to trace will crash”）。而本内核树上这类窗口确实存在：
#   * objtool（CONFIG_NOINSTR_VALIDATION=y，本次镜像）报了 114 条
#     “call to ... leaves .noinstr.text section”，包括
#       __irq_exit_rcu → __hrtimer_rearm_deferred
#       x86_entry_from_kvm → __hrtimer_rearm_deferred
#       do_syscall_64 / noist_exc_machine_check → trace_hardirqs_off_finish
#       sysvec_* → instr_sysvec_*（__always_inline 的出境副本）
# gdb 中断点实证（tmpx/kcohunt2.gdb，tmpx 下的日志可复现）：
#   asm_sysvec_apic_timer_interrupt → sysvec_apic_timer_interrupt →
#   instr_sysvec_apic_timer_interrupt → irq_exit_rcu → __irq_exit_rcu →
#   __hrtimer_rearm_deferred → __sanitizer_cov_trace_pc(area=NULL) → #PF →
#   exc_page_fault → trace_page_fault_kernel（已被插桩）→ 递归 →
#   “BUG: TASK stack guard page was hit” → Kernel panic。
# 这条链路与编译器无关：__hrtimer_rearm_deferred 是 kernel/time/hrtimer.c
# 里的普通函数（主线同样没有 noinstr），任何编译器拿到同样的
# -fsanitize-coverage=trace-pc 都会给它插桩。内核源码树/`.config` 是冻结的
# 共享资源，因此门禁只能跳过这个**调试自检 initcall**；与既有先例
# （docs/dcc-kernel-build-verify-report.md §8.9：门禁保留
# initcall_blacklist=init_trace_selftests）同类。
# 判据本身不降低：仍要求日志出现 “Run /init as init process”，且无
# stack guard page / panic / oops。内核树补齐注解后设
# GATE_SKIP_KCOV_SELFTEST=0 恢复完整自检。
#
# 同一套 blacklist 还要覆盖本 .config 里其余「调试自检」initcall：它们跑的是
# 内核自身的断言/自测，既与「能否到 /init」无关，在本环境里还被证伪：
#   * event_trace_self_tests_init：allmodconfig 逐事件跑数千项（实测 714s 仍未完，
#     见 tmpx/boot-gate-bzimage-kcovskip.log，超 QEMU_TIMEOUT）。
#   * of_unittest：x86_64/QEMU 上没有真实设备树，unittest 的 overlay 数据缺失，
#     先连续 FAIL（`find testcase-alias failed`），随后在 update_node_properties
#     对 NULL 解引用 → `Kernel panic - not syncing: Fatal exception`（实证：
#     tmpx/icd.log，RIP update_node_properties+0x97，CR2=0x58，调用者 __pfx_of_unittest）。
#   * init_kgdbts / kprobe_trace_self_tests_init / nmi_selftest：调试器与 kprobe/NMI
#     自测，同样不参与启动判据。
# 这一组合就是本仓库既有 kselftest 启动所用的命令行（权威先例：
# /root/build-7.1-all/kselftest-25/ks-dbg-legacy.log 第 9 行，同一 .config、
# 同一条 `initcall_blacklist=init_trace_selftests,kcov_init,
# event_trace_self_tests_init,init_kgdbts,of_unittest,
# kprobe_trace_self_tests_init,nmi_selftest`，68.9s 到达 /init）。
# 判据本身不降级：仍必须出现 “Run /init as init process”，且无 guard page/panic/oops。
GATE_SKIP_KCOV_SELFTEST="${GATE_SKIP_KCOV_SELFTEST:-1}"
GATE_SKIP_BOOT_SELFTESTS="${GATE_SKIP_BOOT_SELFTESTS:-$GATE_SKIP_KCOV_SELFTEST}"
EXTRA_CMDLINE=""
if [[ "$GATE_SKIP_BOOT_SELFTESTS" == "1" ]]; then
    EXTRA_CMDLINE=" initcall_blacklist=init_trace_selftests,kcov_init,event_trace_self_tests_init,init_kgdbts,of_unittest,kprobe_trace_self_tests_init,nmi_selftest"
fi
OUT_DIR="${OUT_DIR:-$DCC_REPO/initramfs}"

pass=0
fail=0
skip=0
ok()   { echo "PASS: $*"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $*"; fail=$((fail + 1)); }
note_skip() { echo "SKIP: $*"; skip=$((skip + 1)); }

usage() {
    sed -n '2,44p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
}

MODE=""
case "${1:-}" in
    --gate) MODE=gate ;;
    --gate-bzimage) MODE=gate_bzimage ;;
    --target) MODE=target ;;
    --all) MODE=all ;;
    --help|-h) usage ;;
    *) usage ;;
esac

# 各档自己检查镜像（vmlinux 或 bzImage），别把「没有某一档镜像」当成全局失败。
require_kernel() { # $1=路径 $2=中文名
    [[ -f "$1" ]] && return 0
    if [[ "$STRICT" == "1" ]]; then
        bad "缺 $2：$1（STRICT=1）"
    else
        note_skip "缺 $2：$1"
    fi
    return 1
}
if ! command -v qemu-system-x86_64 >/dev/null 2>&1; then
    if [[ "$STRICT" == "1" ]]; then
        bad "qemu-system-x86_64 未安装（STRICT=1）"
    else
        note_skip "qemu-system-x86_64 未安装"
    fi
    echo "== summary: $pass passed, $skip skipped, $fail failed"
    [[ "$fail" == 0 ]]
    exit $?
fi

# 某些 IDE/runner 注入的 LD_LIBRARY_PATH 会把 QEMU 的 glib 解析坏
# （qemu-system-x86_64: undefined symbol: g_tree_insert_node）。只有清空后
# 确实可用时才清空，避免影响本来正常的宿主环境。
if ! qemu-system-x86_64 --version >/dev/null 2>&1; then
    if env -u LD_LIBRARY_PATH qemu-system-x86_64 --version >/dev/null 2>&1; then
        echo "WARN: 当前 LD_LIBRARY_PATH 破坏 qemu-system-x86_64，已清空后继续"
        unset LD_LIBRARY_PATH
    fi
fi

# TCG 在带 ftrace 自检的 debug 内核上非常慢，实测会触发 clocksource watchdog
# 与 soft lockup；有 /dev/kvm 时优先用 KVM（不改变 guest 命令行与判据）。
accel_args=()
case "$QEMU_ACCEL" in
    kvm) accel_args=(-accel kvm) ;;
    tcg) accel_args=(-accel tcg) ;;
    auto)
        if [[ -r /dev/kvm && -w /dev/kvm ]]; then
            accel_args=(-accel kvm)
        else
            accel_args=(-accel tcg)
        fi ;;
    *) echo "FATAL: QEMU_ACCEL 必须是 auto|kvm|tcg（当前 $QEMU_ACCEL）" >&2; exit 2 ;;
esac

# 解压一份未压缩 cpio 供 gate 档使用（两侧必须同一份内容）。
ensure_cpio() {
    if [[ -f "$INITRD_CPIO" ]]; then
        echo "$INITRD_CPIO"
        return 0
    fi
    [[ -f "$INITRD_GZ" ]] || return 1
    mkdir -p "$OUT_DIR"
    local out="$OUT_DIR/initramfs-gate.cpio"
    gzip -dc "$INITRD_GZ" >"$out"
    echo "$out"
}

# 首个匹配行的行号（无匹配时输出空串）。
first_line() { # $1=ERE $2=file
    grep -n -m1 -E "$1" "$2" 2>/dev/null | cut -d: -f1 || true
}
# 失败标记（与 boot_one 末尾的诊断 grep 保持同一集合）。
BOOT_BAD_RE='stack guard page was hit|Kernel panic|Oops:|BUG: unable to handle'

# W54-5：一旦看到 “Run /init as init process” 就停掉 QEMU（成功即终止）。
# 为什么必须这样做（而不是等 init 自己关机）：
#   最简 init 用 `reboot(RB_POWER_OFF)` 收尾，而内核的 reboot 系统调用在
#   power-off 路径上是
#       case LINUX_REBOOT_CMD_POWER_OFF:
#               kernel_power_off();
#               do_exit(0);          <- kernel/reboot.c（7.1 树第 790 行附近）
#   即“机器关不掉就把调用者 exit 掉”是内核的**固定兜底**；PID1 一旦 exit，
#   内核必然打印 “Kernel panic - not syncing: Attempted to kill init!”。实测本
#   .config/QEMU i440fx 下 pm_power_off 不生效（`reboot: Power down` 后走到
#   tboot_shutdown(TB_SHUTDOWN_HALT) 返回），于是每次开机都必定在 /init 之后
#   0.03s 产生这条 panic（实证 tmpx/boot-gate-bzimage.log 6588/6668 行）。
#   它属于“测试用的 init 自己要求关机”的产物，与内核/编译器质量无关，故门禁
#   在命中成功标记时立即终止虚拟机；/init **之前**的任何 guard page/panic/oops
#   仍然判 FAIL（下述行号比对保证顺序）。
boot_one() { # $1=tier $2=kernel $3=initrd $4=extra-cmdline [$5=init-done 标记正则]
    local tier="$1" kernel="$2" initrd="$3" extra="$4" req="${5:-}"
    local log="$OUT_DIR/boot-$tier.log"
    mkdir -p "$OUT_DIR"
    : >"$log"
    echo "-- $tier: kernel=$(basename "$kernel") initrd=$(basename "$initrd") accel=${accel_args[*]}"
    echo "   cmdline: $extra"

    local qpid="" start=$SECONDS verdict="" line_init="" line_bad=""
    qemu-system-x86_64 \
        "${accel_args[@]}" \
        -nodefaults -display none -serial stdio \
        -kernel "$kernel" -initrd "$initrd" \
        -m 1024M -no-reboot -smp 1 \
        -append "$extra" >"$log" 2>&1 </dev/null &
    qpid=$!

    while kill -0 "$qpid" 2>/dev/null; do
        line_init="$(first_line 'Run /init as init process' "$log")"
        line_bad="$(first_line "$BOOT_BAD_RE" "$log")"
        # 先判失败：guard page/panic/oops 出现在 /init 之前（或没等到 /init）就停。
        if [[ -n "$line_bad" && ( -z "$line_init" || "$line_bad" -lt "$line_init" ) ]]; then
            verdict=bad
            break
        fi
        if [[ -n "$line_init" ]]; then
            # GATE_INIT_GRACE=N（默认 0）：命中 /init 后再留 N 秒，让 init 把
            # 用户态证据（/proc、uname 等）写完并自行 reboot。init 现在用
            # reboot(RB_AUTOBOOT)，-no-reboot 下 guest 直接退出，不会产生
            # “Attempted to kill init”；留窗只是给日志补证据，不改判据。
            if (( ${GATE_INIT_GRACE:-0} > 0 )); then
                local grace_end=$((SECONDS + GATE_INIT_GRACE))
                while kill -0 "$qpid" 2>/dev/null && (( SECONDS < grace_end )); do
                    sleep 1
                done
            fi
            verdict=reached
            break
        fi
        if (( SECONDS - start >= QEMU_TIMEOUT )); then
            verdict=timeout
            break
        fi
        sleep 1
    done

    if kill -0 "$qpid" 2>/dev/null; then
        kill -TERM "$qpid" 2>/dev/null || true
    fi
    wait "$qpid" 2>/dev/null || true
    qpid=""
    echo "   log: $log"

    # 轮询间隔可能恰好跨过「/init 已打印→init 退出→panic→QEMU 退出」这个
    # 0.3s 的窗口，所以退出循环后用日志行号做最终裁决（行号先后即时间先后）。
    line_init="$(first_line 'Run /init as init process' "$log")"
    line_bad="$(first_line "$BOOT_BAD_RE" "$log")"
    if [[ -n "$line_init" && ( -z "$line_bad" || "$line_init" -lt "$line_bad" ) ]]; then
        verdict=reached
    elif [[ -n "$line_bad" ]]; then
        verdict=bad
    elif [[ "$verdict" != "timeout" ]]; then
        verdict=early
    fi

    # 命中 /init 后判成败：默认立即成功（gate 档），但若指定了用户态完成
    # 标记（target 档）就必须等 init 自己写完标记并 reboot（-no-reboot 下 guest
    # 退出）；窗口由 GATE_INIT_GRACE 秒封顶，超时按缺标记判失败。
    if [[ -n "$req" ]] && ! grep -qE -- "$req" "$log"; then
        verdict=weak
    fi

    if [[ "$verdict" == "bad" ]]; then
        if grep -q 'stack guard page was hit' "$log"; then
            bad "$tier 命中 stack guard page（$log）"
            grep -m1 'stack guard page was hit' "$log" || true
        else
            bad "$tier 到 /init 前 panic/oops（$log）"
            grep -m1 -iE 'Kernel panic|Oops:|BUG: unable to handle' "$log" || true
        fi
        return
    fi
    if [[ "$verdict" == "reached" ]]; then
        ok "$tier 到达 /init（已按成功标记终止 VM，$((SECONDS - start))s）"
        return
    fi
    if [[ "$verdict" == "weak" ]]; then
        bad "$tier 到达 /init，但未等到 init 收尾标记（/$req/）（$log）"
        return
    fi
    if [[ "$verdict" == "timeout" ]]; then
        bad "$tier 超时（${QEMU_TIMEOUT}s）未到 /init（$log）"
    else
        bad "$tier 未到 /init（QEMU 提前退出，$log）"
    fi
    tail -5 "$log" | sed 's/^/    /' || true
}

run_gate() {
    local cpio extra
    require_kernel "$VMLINUX" vmlinux || return 0
    cpio="$(ensure_cpio || true)"
    if [[ -z "$cpio" || ! -f "$cpio" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "gate 档缺 initramfs（$INITRD_GZ / $INITRD_CPIO，STRICT=1）"
        else
            note_skip "gate 档缺 initramfs（$INITRD_GZ / $INITRD_CPIO）"
        fi
        return
    fi
    extra="console=ttyS0 earlyprintk=serial init=/init panic=-1 nokaslr debug_pagealloc=off sched_proxy_exec=0 kfence.sample_interval=0$EXTRA_CMDLINE"
    boot_one gate "$VMLINUX" "$cpio" "$extra"
}

# W54：同一套 gate 判据，只把 `-kernel` 换成 bzImage。
# 这是全部 -m16 路径（setup.bin → boot/compressed → vmlinux）的真实端到端验证：
# 若 setup 段的 16 位代码有任何偏差，QEMU 连内核入口都到不了，更不会打印 /init。
run_gate_bzimage() {
    local cpio extra
    require_kernel "$BZIMAGE" bzImage || return 0
    cpio="$(ensure_cpio || true)"
    if [[ -z "$cpio" || ! -f "$cpio" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "bzImage 档缺 initramfs（$INITRD_GZ / $INITRD_CPIO，STRICT=1）"
        else
            note_skip "bzImage 档缺 initramfs（$INITRD_GZ / $INITRD_CPIO）"
        fi
        return
    fi
    extra="console=ttyS0 earlyprintk=serial init=/init panic=-1 nokaslr debug_pagealloc=off sched_proxy_exec=0 kfence.sample_interval=0$EXTRA_CMDLINE"
    boot_one gate-bzimage "$BZIMAGE" "$cpio" "$extra"
}

run_target() {
    # W40（帧/栈 target 验收）是 target 档硬门的前置。没实现前本档只能 SKIP，
    # 不能把「到 /init」当绿：debug_pagealloc=on + gzip 会打穿 16 KiB 栈
    # （报告 §8.14/§8.15 更正），当前未修完。
    if [[ "${W40_READY:-0}" != "1" ]]; then
        note_skip "target 档（debug_pagealloc=on + gzip initramfs）依赖 W40 帧/栈 target 验收未实现；W40 完成后设 W40_READY=1"
        return
    fi
    if [[ ! -f "$INITRD_GZ" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "target 档缺 gzip initramfs（$INITRD_GZ，STRICT=1）"
        else
            note_skip "target 档缺 gzip initramfs（$INITRD_GZ）"
        fi
        return
    fi
    # 调试自检与 gate 档同一集合：它们验证的是**内核自身的调试设施**，不是
    # target 档要量的帧/栈指标。kcov 自检尤其不能要：它在 300 ms 忙等里故意
    # 把 kcov_mode 打开而不装 area（kernel/kcov.c:1099-1116 “any attempt to
    # trace will crash”），只要有边缘代码漏出中断过滤就必然 NULL 解引用；
    # 与 dcc 的栈/帧无关，留着只会把 debug_pagealloc=on 的正常验收打穿成
    # guard page（实测 boot-target.log 305.44s）。
    local extra="console=ttyS0 earlyprintk=serial init=/init panic=-1 nokaslr debug_pagealloc=on sched_proxy_exec=0 kfence.sample_interval=0 initcall_blacklist=init_trace_selftests,kcov_init,event_trace_self_tests_init,init_kgdbts,of_unittest,kprobe_trace_self_tests_init,nmi_selftest"
    # target 档多一条「init 真跑完」判据，要给 init 留窗口（然后它会 reboot）。
    export GATE_INIT_GRACE="${GATE_INIT_GRACE:-25}"
    boot_one target "$VMLINUX" "$INITRD_GZ" "$extra" 'DCC kernel: user space is alive'
}

case "$MODE" in
    gate) run_gate ;;
    gate_bzimage) run_gate_bzimage ;;
    target) run_target ;;
    all) run_gate; run_gate_bzimage; run_target ;;
esac

echo "== summary: $pass passed, $skip skipped, $fail failed"
[[ "$fail" == 0 ]]
