#!/usr/bin/env bash
# 最小运行时闭环 + 模块加载闭环 的编排脚本。
#
# 运行时闭环判据：同一份 initramfs（/t 测试程序）分别在 dcc 内核与
# gcc 内核上启动，日志里所有 RT| / MOD| 行**逐字节相同**（与 SQLite
# 轮「结果行逐字节相同」同一判据）。覆盖 fork/exec/wait、基本系统
# 调用、initramfs + ext4 挂载、setitimer/nanosleep 与 LOC 中断计数。
#
# 模块闭环判据：dcc 编译 → 链接 → modpost → QEMU 内 insmod →
# /proc/hello 功能读出 → rmmod 干净卸载，且全日志无 panic。
#
# 用法：
#   runtime_closure.sh --modules      构建 configs.ko + hello.ko
#   runtime_closure.sh --ext4         生成 8 MiB ext4 镜像
#   runtime_closure.sh --initramfs    打包 runtime.cpio.gz
#   runtime_closure.sh --prepare      = 以上三步
#   runtime_closure.sh --boot KERNEL LOG    QEMU 跑一次并做面板判定
#   runtime_closure.sh --compare A.log B.log  RT|/MOD| 行 cmp
#   runtime_closure.sh --gcc-build    用同一 .config 建 /root/pvh-gcc-rt
#   runtime_closure.sh --audit        dcc 树 .cmd 编译器身份体检
#   runtime_closure.sh --audit-cc1    全树 cc1 生产者体检（.cmd 首 token + 产物 .comment）
#   runtime_closure.sh --audit-artifacts  宿主工具链条件化体检 + .comment 抽样
#   runtime_closure.sh --audit-dtc   drivers/clk 17 个 dtbo 输入逐字节对拍
#   runtime_closure.sh --boot-gate   W06 gate 档启动门禁（未压缩 cpio → /init）
#   runtime_closure.sh --boot-target W06 target 档（gzip；W40_READY=1 前 SKIP）
#   runtime_closure.sh --stress       -smp 4 + virtio-net 两内核同参数对跑
#   runtime_closure.sh --all          dcc boot + gcc build/boot + compare
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
KERNEL_TREE="${KERNEL_TREE:-${KERNEL_DIR:-/root/linux-7.1}}"
# 本机实际的两棵树；历史默认值 /root/pvh-lmc3 与 /root/pvh-gcc-rt 已不存在。
BUILD="${BUILD:-${DCC_TREE:-/root/build-7.1-all}}"
DCC_BIN="${DCC_BIN:-$DCC_REPO/target/release/dcc}"
CC_WRAP="$DCC_REPO/scripts/dcc-kernel-cc.sh"
HOST_WRAP="$DCC_REPO/scripts/dcc-host-wrapper.sh"
JOBS="${JOBS:-4}"
QEMU_TIMEOUT="${QEMU_TIMEOUT:-120}"
OUTPUT_DIR="$DCC_REPO/initramfs"
INITRD="$OUTPUT_DIR/runtime.cpio.gz"
EXT4_IMG="$OUTPUT_DIR/rt-ext4.img"
HELLO_DIR="$DCC_REPO/tests/kmod/hello"
HELLO_KO="$HELLO_DIR/hello.ko"
GCC_BUILD="${GCC_BUILD:-${GCC_TREE:-/root/build-gcc-ref}}"
# STRICT=1 时禁用 SKIP：缺树/缺输入按 FAIL 处理（W05 的 R9 反例）。
STRICT="${STRICT:-0}"

# 编译器身份铁律与两棵树配置一致性统一由 scripts/lib/tree_isolation.sh 提供。
# shellcheck source=lib/tree_isolation.sh
source "$SCRIPT_DIR/lib/tree_isolation.sh"

audit_dcc_tree() { # 只看 .cmd 命令行首个 token；include 路径里的 /usr/lib/gcc 不算污染
    local f first n=0 bads=0
    if [[ ! -d "$BUILD" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "dcc 树不存在：$BUILD（STRICT=1）"
            return 1
        fi
        echo "SKIP: dcc 树不存在：$BUILD（--audit 不做空通过）"
        return 0
    fi
    # 用 -print0 收集：目录不存在/权限错误不会被 `wc -l` 吞成 0。
    local -a cmds=()
    while IFS= read -r -d '' f; do cmds+=("$f"); done \
        < <(find "$BUILD" -name '*.cmd' -print0 2>/dev/null)
    n=${#cmds[@]}
    if [[ "$n" -eq 0 ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "$BUILD 下没有 .cmd（STRICT=1，禁止 PASS 0 个）"
            return 1
        fi
        echo "SKIP: $BUILD 下没有 .cmd；未构建或树为空，禁止打印 PASS 0 个"
        return 0
    fi
    # 一次 grep + 一个 awk 完成解析，避免 6 万次进程启动。
    local parsed
    parsed="$(find "$BUILD" -name '*.cmd' -print0 2>/dev/null \
        | xargs -0 -r grep -m1 -HE '^(savedcmd_|cmd_).*:=' 2>/dev/null \
        | awk '
            {
                line = $0
                file = line; sub(/:.*/, "", file)
                rest = line; sub(/^[^:]*:/, "", rest); sub(/.*:= */, "", rest)
                split(rest, a, " "); first = a[1]; gsub(/.*\//, "", first)
                if (first ~ /^(gcc|gcc-[0-9]+|cc1|cc1plus)$/) {
                    bad++
                    if (bad <= 5) printf "BAD %s -> %s\n", file, first
                }
            }
            END { printf "BADCOUNT %d\n", bad + 0 }' || true)"
    bads="$(printf '%s\n' "$parsed" | awk '/^BADCOUNT / {print $2}')"
    printf '%s\n' "$parsed" | grep '^BAD ' | sed 's/^BAD //' | \
        while IFS= read -r rec; do echo "  污染: ${rec#"$BUILD"/}"; done || true
    if [[ $bads -gt 0 ]]; then
        bad "dcc 树有 $bads/$n 个 .cmd 由 gcc 编译"
        return 1
    fi
    ok "dcc 树编译器身份干净：$n 个 .cmd 全部是 dcc 包装器"
}

# 宿主工具链体检（W05 --audit-artifacts）。
# 工具表按 `.config` + `.<tool>.cmd` 存在性条件化；每个工具断言 .cmd 首 token
# 是 dcc 包装器，并做一次不崩的 smoke；产物侧抽样 `.o`/`vmlinux` 的 .comment
# 不含 `GCC:`（覆盖 DCC_LINK_VIA=cc 这条静态 grep 看不见的通道）。
audit_artifacts() {
    if [[ ! -d "$BUILD" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "dcc 树不存在：$BUILD（STRICT=1）"
        else
            echo "SKIP: dcc 树不存在：$BUILD"
        fi
        return 0
    fi
    local -a specs=(
        "dtc:scripts/dtc/.dtc.cmd"
        "conf:scripts/kconfig/.conf.cmd"
        "fixdep:scripts/basic/.fixdep.cmd"
        "modpost:scripts/mod/.modpost.cmd"
        "fdtoverlay:scripts/dtc/.fdtoverlay.cmd"
        "mk_elfconfig:scripts/mod/.mk_elfconfig.cmd"
        "objtool:tools/objtool/.objtool.cmd"
        "genksyms:scripts/genksyms/.genksyms.cmd"
    )
    local cfg="$BUILD/.config"
    local mv=""
    [[ -f "$cfg" ]] && mv="$(awk -F= '$1=="CONFIG_MODVERSIONS" {print $2}' "$cfg")"
    local spec tool cmdfile found=0
    for spec in "${specs[@]}"; do
        tool="${spec%%:*}"
        cmdfile="$BUILD/${spec#*:}"
        if [[ "$tool" == "genksyms" ]]; then
            if [[ "$mv" != "y" ]]; then
                echo "SKIP: genksyms（CONFIG_MODVERSIONS 未开启；本 allmodconfig 树无该工具）"
                continue
            fi
            if [[ ! -f "$cmdfile" ]]; then
                bad "CONFIG_MODVERSIONS=y 但缺 $cmdfile"
                continue
            fi
        fi
        if [[ ! -f "$cmdfile" ]]; then
            echo "SKIP: $tool（缺 ${cmdfile#$BUILD/}；该树未构建此工具）"
            continue
        fi
        found=$((found + 1))
        local target first rc
        target="$(sed -n 's/^savedcmd_\([^ ]*\) :=.*/\1/p' "$cmdfile" | head -1)"
        first="$(grep -m1 -E '^(savedcmd_|cmd_).*:=' "$cmdfile" \
            | sed 's/.*:= *//' | awk '{print $1}')"
        local base
        base="$(basename "$first")"
        if [[ "$first" == "$HOST_WRAP" || "$first" == "$CC_WRAP" || \
              "$base" == "dcc-host-wrapper.sh" || "$base" == "dcc-kernel-cc.sh" ]]; then
            ok "$tool .cmd 首 token 是 dcc 包装器（$base）"
        else
            bad "$tool .cmd 首 token 不是 dcc 包装器：$first"
        fi
        if [[ -z "$target" ]]; then
            note_artifact_skip "$tool（.cmd 无 savedcmd_<target>，无法定位二进制）"
            continue
        fi
        if [[ ! -x "$BUILD/$target" ]]; then
            echo "SKIP: $tool（$target 不是可执行文件）"
            continue
        fi
        rc=0
        timeout 10 "$BUILD/$target" --version >/dev/null 2>&1 </dev/null || rc=$?
        if [[ "$rc" == "124" ]]; then
            bad "$tool smoke 超时（10 s）"
        elif [[ "$rc" == "134" || "$rc" == "139" ]]; then
            bad "$tool smoke 崩溃（rc=$rc）"
        else
            ok "$tool smoke 未崩溃（rc=$rc，非 0 是 usage 退出）"
        fi
    done
    if [[ "$found" == 0 ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "宿主工具表为空（STRICT=1）"
        else
            echo "SKIP: 宿主工具表为空（没有任何 .cmd 命中）"
        fi
    fi

    # 产物 .comment：抽 5 个 .o + vmlinux。
    local -a objs=()
    while IFS= read -r f; do objs+=("$f"); [[ ${#objs[@]} -ge 5 ]] && break; done \
        < <(find "$BUILD/kernel" "$BUILD/mm" "$BUILD/fs" -name '*.o' 2>/dev/null | head -5)
    local f out
    for f in "${objs[@]}" "$BUILD/vmlinux"; do
        if [[ ! -f "$f" ]]; then
            echo "SKIP: .comment 抽样（缺 $f）"
            continue
        fi
        out="$(readelf -p .comment "$f" 2>&1 || true)"
        if grep -q 'GCC:' <<<"$out"; then
            bad ".comment 含 GCC：${f#$BUILD/}"
        else
            ok ".comment 不含 GCC：${f#$BUILD/}"
        fi
    done
}

note_artifact_skip() { echo "SKIP: $*"; }

# cc1 生产者体检（W05 --audit-cc1）。
# 两条判据，都是「产物里不能有 cc1 的痕迹」，不是抽样：
#   1) .cmd 的生产者身份：没有任何编译/链接命令由 cc1/cc1plus/gcc 发起
#      （含 host 工具；kernel 的 CC/HOSTCC 都走 dcc 包装器）；
#   2) 产物的 cc1 注释：没有真的 `.comment` 段含 `GCC: (`，也没有
#      `-frecord-gcc-switches` 留下的 `.GCC.command.line` 段。
# 与 --audit-artifacts 的分工：那条抽 5 个 .o + vmlinux 做工具链条件化体检，
# 这条是**全树**：几万个 .o/.ko 一个不漏，代价是一次 grep + 候选的 readelf 复核。
# 注意 `.GCC.command.line` 字符串会作为**数据**出现在 modpost.o 一类程序里
# （它自己就是分析 ELF 段的），所以候选必须用 `readelf -S` 复核段头，不能只见字串就判死。
audit_cc1() {
    if [[ ! -d "$BUILD" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "dcc 树不存在：$BUILD（STRICT=1）"
            return 1
        fi
        echo "SKIP: dcc 树不存在：$BUILD（--audit-cc1 不做空通过）"
        return 0
    fi
    local -a cmds=()
    while IFS= read -r -d '' f; do cmds+=("$f"); done \
        < <(find "$BUILD" -name '*.cmd' -print0 2>/dev/null)
    if [[ ${#cmds[@]} -eq 0 ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "$BUILD 下没有 .cmd（STRICT=1）"
        else
            echo "SKIP: $BUILD 下没有 .cmd（未构建）"
        fi
        return 0
    fi
    # 首 token 的 basename 命中 cc1/gcc 家族即污染（dcc 包装器叫 dcc-kernel-cc.sh）。
    local parsed bads
    parsed="$(printf '%s\0' "${cmds[@]}" \
        | xargs -0 -r grep -m1 -HE '^(savedcmd_|cmd_).*:=' 2>/dev/null \
        | awk '
            {
                line = $0
                file = line; sub(/:.*/, "", file)
                rest = line; sub(/^[^:]*:/, "", rest); sub(/.*:= */, "", rest)
                split(rest, a, " "); first = a[1]; gsub(/.*\//, "", first)
                if (first ~ /^(cc1|cc1plus|gcc|gcc-[0-9]+|.*-gcc(-[0-9]+)?)$/) {
                    bad++
                    if (bad <= 5) printf "BAD %s -> %s\n", file, first
                }
            }
            END { printf "BADCOUNT %d\n", bad + 0 }' || true)"
    bads="$(printf '%s\n' "$parsed" | awk '/^BADCOUNT / {print $2}')"
    printf '%s\n' "$parsed" | grep '^BAD ' | sed 's/^BAD //' | \
        while IFS= read -r rec; do echo "  cc1 生产者: ${rec#"$BUILD"/}"; done || true
    if [[ ${bads:-0} -gt 0 ]]; then
        bad ".cmd 里有 $bads/${#cmds[@]} 个由 cc1/gcc 生产"
    else
        ok ".cmd 生产者干净：${#cmds[@]} 个全部不是 cc1/gcc"
    fi

    # 产物：先一次 grep 抓候选（GCC 注释或 GCC 命令行段的名字），再用 readelf 复核。
    local cands
    cands="$(find "$BUILD" \( -name '*.o' -o -name '*.ko' -o -name 'vmlinux' \) -print0 2>/dev/null \
        | xargs -0 -r grep -l -a -m1 -E 'GCC: \(|\.GCC\.command\.line' 2>/dev/null || true)"
    local n=0 cc=0
    local f secs
    while IFS= read -r f; do
        [[ -n "$f" ]] || continue
        n=$((n + 1))
        secs="$(readelf -S "$f" 2>/dev/null || true)"
        if grep -q '\.GCC\.command\.line' <<<"$secs"; then
            bad "产物带 -frecord-gcc-switches 段：${f#"$BUILD"/}"
            cc=$((cc + 1))
            continue
        fi
        if grep -q '\.comment' <<<"$secs"; then
            if readelf -p .comment "$f" 2>/dev/null | grep -q 'GCC:'; then
                bad "产物 .comment 含 GCC：${f#"$BUILD"/}"
                cc=$((cc + 1))
                continue
            fi
        fi
    done <<<"$cands"
    if [[ $cc -eq 0 ]]; then
        ok "产物无 cc1 注释：$n 个候选复核后全部干净（命中字串只是数据）"
    fi
    if [[ $n -eq 0 ]]; then
        ok '产物无 cc1 注释：全树 .o/.ko/vmlinux 无 GCC: ( 与 .GCC.command.line 字串'
    fi
}

# dtc 重放（W05 --audit-dtc）。
# 输入是隐藏文件 drivers/clk/.<name>.dtbo.dts.tmp；参数必须重放
# drivers/clk/.<name>.dtbo.cmd 里 `; ./scripts/dtc/dtc …` 那一段，只替换二进制。
# 两侧使用同一份 .tmp，输出分别重定向到临时文件后逐字节比较。
audit_dtc() {
    local dcc_dtc="${DCC_DTC_BIN:-$BUILD/scripts/dtc/dtc}"
    local ref_dtc="${REF_DTC_BIN:-$GCC_BUILD/scripts/dtc/dtc}"
    if [[ ! -x "$dcc_dtc" || ! -x "$ref_dtc" ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "dtc 对拍缺二进制（dcc=$dcc_dtc ref=$ref_dtc，STRICT=1）"
        else
            echo "SKIP: dtc 对拍缺二进制（dcc=$dcc_dtc ref=$ref_dtc）"
        fi
        return 0
    fi
    local clk="$BUILD/drivers/clk"
    local -a tmps=()
    while IFS= read -r -d '' f; do tmps+=("$f"); done \
        < <(find "$clk" -maxdepth 1 -name '*.dtbo.dts.tmp' -print0 2>/dev/null)
    if [[ ${#tmps[@]} -eq 0 ]]; then
        if [[ "$STRICT" == "1" ]]; then
            bad "drivers/clk 下没有 *.dtbo.dts.tmp（STRICT=1）"
        else
            echo "SKIP: $clk 下没有 *.dtbo.dts.tmp（未构建 dtbs）"
        fi
        return 0
    fi
    local tmp name cmd line args a i n=0 same=0
    for tmp in "${tmps[@]}"; do
        name="$(basename "$tmp")"
        name="${name%.dts.tmp}"          # .kunit_x.dtbo
        cmd="$clk/$name.cmd"
        if [[ ! -f "$cmd" ]]; then
            bad "缺 $cmd（无法重放 dtc 参数）"
            continue
        fi
        line="$(grep -m1 -E '^savedcmd_.*\.dtbo :=' "$cmd" || true)"
        if [[ "$line" != *"; ./scripts/dtc/dtc "* ]]; then
            bad "$name.cmd 里没有 dtc 重放段（; ./scripts/dtc/dtc …）"
            continue
        fi
        args="${line#*; ./scripts/dtc/dtc }"
        args="${args%%;*}"                 # 丢掉 dtc 段之后的 `; cat …` 合并依赖
        args="${args%"${args##*[![:space:]]}"}"  # 去尾部空白
        read -r -a argv <<<"$args"
        local out_dcc out_ref dep_dcc dep_ref
        local -a argv_dcc=() argv_ref=()
        local prev=""
        out_dcc="$(mktemp)"; out_ref="$(mktemp)"
        dep_dcc="$(mktemp)"; dep_ref="$(mktemp)"
        for a in "${argv[@]}"; do
            if [[ "$prev" == "-o" ]]; then
                argv_dcc+=("$out_dcc"); argv_ref+=("$out_ref")
                prev=""; continue
            fi
            if [[ "$prev" == "-d" ]]; then
                argv_dcc+=("$dep_dcc"); argv_ref+=("$dep_ref")
                prev=""; continue
            fi
            case "$a" in
                -o|-d) prev="$a"; argv_dcc+=("$a"); argv_ref+=("$a") ;;
                *) argv_dcc+=("$a"); argv_ref+=("$a") ;;
            esac
        done
        local rc1=0 rc2=0
        ( cd "$BUILD" && "$dcc_dtc" "${argv_dcc[@]}" ) >/tmp/dtc-dcc.$$.log 2>&1 || rc1=$?
        ( cd "$BUILD" && "$ref_dtc" "${argv_ref[@]}" ) >/tmp/dtc-ref.$$.log 2>&1 || rc2=$?
        if [[ "$rc1" != 0 || "$rc2" != 0 ]]; then
            bad "$name dtc rc（dcc=$rc1 ref=$rc2；日志 /tmp/dtc-{dcc,ref}.$$.log）"
        elif cmp -s "$out_dcc" "$out_ref"; then
            same=$((same + 1))
            ok "$name 两侧 dtc 输出逐字节相同（$(stat -c%s "$out_dcc") B）"
        else
            local off
            off="$(cmp -l "$out_dcc" "$out_ref" 2>/dev/null | head -1 | awk '{print $1}')"
            bad "$name 两侧 dtc 输出不同（首个差异偏移 ${off:-?} 字节）"
        fi
        rm -f "$out_dcc" "$out_ref" "$dep_dcc" "$dep_ref"
        n=$((n + 1))
    done
    echo "-- dtc 输入 $n 个，逐字节相同 $same 个"
}

pass=0
fail=0
ok()  { echo "PASS: $*"; pass=$((pass + 1)); }
bad() { echo "FAIL: $*"; fail=$((fail + 1)); }

kbuild() { # 追加 CC/HOSTCC/HOSTLD 的 make 调用
    env DCC_BIN="$DCC_BIN" make -C "$KERNEL_TREE" O="$BUILD" -j"$JOBS" \
        CC="$CC_WRAP" HOSTCC="$HOST_WRAP" HOSTLD=ld "$@"
}

modules() {
    echo "-- 树内模块（CONFIG_IKCONFIG=m → kernel/configs.ko）"
    kbuild modules
    [[ -f "$BUILD/kernel/configs.ko" ]] \
        && ok "configs.ko: $(ls -lh "$BUILD/kernel/configs.ko" | awk '{print $5}')" \
        || bad "configs.ko 未产出"
    echo "-- out-of-tree 模块 hello（dcc 编译 + 链接 + modpost）"
    env DCC_BIN="$DCC_BIN" make -C "$KERNEL_TREE" O="$BUILD" -j"$JOBS" \
        M="$HELLO_DIR" CC="$CC_WRAP" HOSTCC="$HOST_WRAP" HOSTLD=ld modules
    if [[ -f "$HELLO_KO" ]]; then
        ok "hello.ko: $(ls -lh "$HELLO_KO" | awk '{print $5}')"
        # vermagic 与内核一致是 insmod 成功的前提，先静态核对一遍。
        local kv mv
        kv=$(strings "$BUILD/vmlinux" | grep -m1 -E '^[0-9]+\.[0-9]+\.[0-9]+.*SMP' || true)
        mv=$(modinfo -F vermagic "$HELLO_KO" 2>/dev/null || true)
        echo "  kernel:   ${kv:-<n/a>}"
        echo "  vermagic: ${mv:-<n/a>}"
    else
        bad "hello.ko 未产出"
    fi
}

ext4_image() {
    mkdir -p "$OUTPUT_DIR"
    dd if=/dev/zero of="$EXT4_IMG" bs=1M count=8 status=none
    mke2fs -q -t ext4 -F "$EXT4_IMG"
    ok "ext4 镜像: $(ls -lh "$EXT4_IMG" | awk '{print $5}')"
}

initramfs() {
    bash "$DCC_REPO/scripts/build_runtime_initramfs.sh"
    [[ -f "$INITRD" ]] && ok "initramfs: $INITRD" || bad "initramfs 未产出"
}

boot_one() { # $1=vmlinux  $2=log；环境变量 QEMU_SMP / QEMU_NET / QEMU_MINIMAL 控制核数与设备集
    local vmlinux="$1" log="$2"
    local smp="${QEMU_SMP:-1}"
    local net_args=() display_args=(-nographic)
    [[ -f "$vmlinux" ]] || { bad "缺少 $vmlinux"; return; }
    [[ -f "$INITRD" ]] || initramfs
    if [[ "${QEMU_NET:-0}" == 1 ]]; then
        net_args=(-netdev user,id=n0 -device virtio-net-pci,netdev=n0)
    fi
    # 最小设备集：不要 QEMU 默认的 ATAPI CD-ROM（sr_probe 那条深链会把
    # 16 KiB 内核栈打穿，见报告 §5.59）；串口单独接 stdio。
    if [[ "${QEMU_MINIMAL:-0}" == 1 ]]; then
        display_args=(-nodefaults -display none -serial stdio)
    fi
    echo "-- QEMU: $vmlinux → $log (smp=$smp net=${QEMU_NET:-0} minimal=${QEMU_MINIMAL:-0})"
    timeout "$QEMU_TIMEOUT" qemu-system-x86_64 \
        -kernel "$vmlinux" \
        -initrd "$INITRD" \
        -drive file="$EXT4_IMG",format=raw,if=virtio \
        "${net_args[@]}" \
        -append "console=ttyS0 earlyprintk=serial init=/init panic=-1" \
        -m 1024M -no-reboot "${display_args[@]}" -smp "$smp" >"$log" 2>&1 || true

    echo "  $(grep -a -m1 'smp: Brought up' "$log" | sed 's/^.*\] //')"
    grep -q "MOD|done" "$log" && ok "模块闭环跑完（MOD|done）" \
        || bad "模块闭环没跑完（尾部：$(tail -3 "$log" | tr '\n' ' ')）"
    grep -q "^RT|exit|0$" <(sed 's/\r$//' "$log") && ok "运行时测试全过（RT|exit|0）" \
        || bad "运行时测试有失败（$(sed 's/\r$//' "$log" | grep -a '^RT|' | tr '\n' ' ')）"
    if grep -qE "Kernel panic|general protection fault|BUG: unable to handle|soft lockup|rcu_sched detected stall|self-detected stall" "$log"; then
        bad "日志出现 panic/oops/lockup（$(grep -m1 -E 'Kernel panic|general protection fault|BUG: unable|soft lockup|self-detected stall' "$log")）"
    else
        ok "无 panic / oops / lockup"
    fi
    echo "  RT|/MOD| 行:"
    sed 's/\r$//' "$log" | grep -aE '^(RT|MOD)\|' | sed 's/^/    /'
}

compare() { # $1=dcc.log  $2=gcc.log
    local a="$1" b="$2" la="$OUTPUT_DIR/rt-dcc.lines" lb="$OUTPUT_DIR/rt-gcc.lines"
    sed 's/\r$//' "$a" | grep -aE '^(RT|MOD)\|' >"$la"
    sed 's/\r$//' "$b" | grep -aE '^(RT|MOD)\|' >"$lb"
    echo "-- dcc 行数: $(wc -l <"$la") / gcc 行数: $(wc -l <"$lb")"
    if diff -u "$la" "$lb" >"$OUTPUT_DIR/rt-compare.diff"; then
        ok "dcc 内核与 gcc 内核输出逐字节相同（$(wc -l <"$la") 行）"
    else
        bad "输出不一致：$(head -20 "$OUTPUT_DIR/rt-compare.diff")"
    fi
}

gcc_build() {
    assert_tree_isolation
    echo "-- gcc 基线内核：$GCC_BUILD（同一 .config，O= 独立）"
    mkdir -p "$GCC_BUILD"
    cp "$BUILD/.config" "$GCC_BUILD/.config"
    make -C "$KERNEL_TREE" O="$GCC_BUILD" olddefconfig >/dev/null
    local log="$GCC_BUILD/gcc-build.log"
    make -C "$KERNEL_TREE" O="$GCC_BUILD" -j"$JOBS" \
        CC=gcc HOSTCC=gcc HOSTLD=ld vmlinux >"$log" 2>&1 \
        && ok "gcc vmlinux: $(ls -lh "$GCC_BUILD/vmlinux" | awk '{print $5}')" \
        || bad "gcc 构建失败（尾部：$(tail -3 "$log" | tr '\n' ' ')）"
}

stress() { # 压力/并发层：-smp 4 + virtio-net，最小设备集，两内核同参数对跑
    [[ -f "$INITRD" ]] || initramfs
    QEMU_SMP=4 QEMU_NET=1 QEMU_MINIMAL=1 boot_one "$BUILD/vmlinux" "$OUTPUT_DIR/rt-dcc-smp4.log"
    [[ -f "$GCC_BUILD/vmlinux" ]] || gcc_build
    QEMU_SMP=4 QEMU_NET=1 QEMU_MINIMAL=1 boot_one "$GCC_BUILD/vmlinux" "$OUTPUT_DIR/rt-gcc-smp4.log"
    compare "$OUTPUT_DIR/rt-dcc-smp4.log" "$OUTPUT_DIR/rt-gcc-smp4.log"
}

case "${1:-}" in
    --modules)   modules ;;
    --ext4)      ext4_image ;;
    --initramfs) initramfs ;;
    --prepare)   modules; ext4_image; initramfs ;;
    --boot)      boot_one "${2:?vmlinux}" "${3:?log}" ;;
    --compare)   compare "${2:?a.log}" "${3:?b.log}" ;;
    --gcc-build) gcc_build ;;
    --audit)     audit_dcc_tree ;;
    --audit-artifacts) audit_artifacts ;;
    --audit-cc1) audit_cc1 ;;
    --audit-dtc) audit_dtc ;;
    # W06 启动门禁两档：委托 scripts/kernel_boot_gate.sh（同一判据，独立入口）。
    --boot-gate)
        [[ -n "${VMLINUX:-}" ]] || export VMLINUX="$BUILD/vmlinux"
        exec bash "$SCRIPT_DIR/kernel_boot_gate.sh" --gate ;;
    --boot-target)
        [[ -n "${VMLINUX:-}" ]] || export VMLINUX="$BUILD/vmlinux"
        exec bash "$SCRIPT_DIR/kernel_boot_gate.sh" --target ;;
    --stress)    stress ;;
    --all)
        modules; ext4_image; initramfs
        boot_one "$BUILD/vmlinux" "$OUTPUT_DIR/rt-dcc.log"
        if [[ ! -f "$GCC_BUILD/vmlinux" ]]; then
            gcc_build
        fi
        boot_one "$GCC_BUILD/vmlinux" "$OUTPUT_DIR/rt-gcc.log"
        compare "$OUTPUT_DIR/rt-dcc.log" "$OUTPUT_DIR/rt-gcc.log"
        ;;
    *) echo "usage: $0 [--modules|--ext4|--initramfs|--prepare|--boot KERNEL LOG|--compare A B|--gcc-build|--audit|--audit-artifacts|--audit-cc1|--audit-dtc|--boot-gate|--boot-target|--stress|--all]"; exit 2 ;;
esac

echo "== summary: $pass passed, $fail failed"
[[ "$fail" == 0 ]]
