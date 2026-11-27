#!/usr/bin/env bash
# scripts/x86_16_verify.sh —— `-m16` 轨道 W53/W54 的产物与断言装置。
#
# 为什么不用顶层 `make bzImage`：
#   本机 /root/build-7.1-all 是 allmodconfig 树，`.config` 冻结（immutable），
#   且 `bzImage: vmlinux` 会把整棵树的 built-in + modules 都拉起来（实测
#   `make -n bzImage` 就排出 7 万多条命令；任务明确禁止全量重编，磁盘也只剩
#   十几 G）。因此本脚本只对 arch/x86/boot 子目录执行 **kbuild 自己保存的
#   精确命令行**（`.X.o.cmd` 里的 `savedcmd_...` 与 Makefile 里的 ld/objcopy/
#   dd 配方），compressed/vmlinux 复用树里已有的 x86_64 产物。
#   这样既不改产物口径，也不触发全树重编。
#
# 子命令：
#   --compile  生成 zoffset.h，然后逐个 setup-y 对象按 savedcmd 重编（dcc -m16 -c）
#   --link     链接 setup.elf / setup.bin 并跑全部断言
#   --asm      arch/x86/boot 的 4 个 .S：dcc 与 gcc -m16 逐字节对比
#   --bzimage  由 setup.bin + compressed/vmlinux 产出 vmlinux.bin 与 bzImage
#   --all      依次执行以上四步（默认）
#
# 环境变量：KERNEL_DIR（默认 /root/linux-7.1）、BUILD（默认 /root/build-7.1-all）、
#           DCC_BIN（默认 $DCC_REPO/target/release/dcc）、OUT_DIR（默认
#           $DCC_REPO/tmpx/w53_w54）。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
KERNEL_DIR="${KERNEL_DIR:-/root/linux-7.1}"
BUILD="${BUILD:-/root/build-7.1-all}"
DCC_BIN="${DCC_BIN:-$DCC_REPO/target/release/dcc}"
OUT_DIR="${OUT_DIR:-$DCC_REPO/tmpx/w53_w54}"
BOOT_SRC="$KERNEL_DIR/arch/x86/boot"
BOOT="$BUILD/arch/x86/boot"
CC_WRAP="${CC_WRAP:-/root/dcc/scripts/dcc-kernel-cc.sh}"
export DCC_BIN DCC_CODEGEN_THREADS="${DCC_CODEGEN_THREADS:-1}"

MODE="${1:---all}"
pass=0
fail=0
ok()  { pass=$((pass + 1)); echo "PASS: $*"; }
bad() { fail=$((fail + 1)); echo "FAIL: $*"; }

[[ -x "$DCC_BIN" ]] || { echo "FATAL: dcc 不可执行：$DCC_BIN" >&2; exit 2; }
[[ -d "$BOOT" ]] || { echo "FATAL: 构建树不存在：$BUILD" >&2; exit 2; }
mkdir -p "$OUT_DIR"

# setup-y 的顺序就是链接顺序（Makefile 的 += 顺序，条件项按 .config 追加）。
setup_objects() {
    local objs
    objs=$(sed -n 's/^setup-y[[:space:]]*+=[[:space:]]*//p' "$BOOT_SRC/Makefile" \
        | tr ' ' '\n' | grep -E '\.o$' || true)
    if grep -q '^CONFIG_X86_APM_BOOT=y' "$BUILD/.config"; then
        objs="$objs
apm.o"
    fi
    printf '%s\n' "$objs" | sed '/^$/d'
}

# 从 kbuild 的 .cmd 里取回精确编译命令（wrapper 路径 + 全部 flag）。
savedcmd() {
    local obj="$1" f="$BOOT/.$1.cmd"
    [[ -f "$f" ]] || return 1
    sed -n "s/^savedcmd_arch\/x86\/boot\/${obj} := //p" "$f" | head -1
}

gen_zoffset() {
    local n
    # 与 arch/x86/boot/Makefile 的 cmd_zoffset 完全一致。
    if (cd "$BUILD" && nm arch/x86/boot/compressed/vmlinux \
        | sed -n -e 's/^\([0-9a-fA-F]*\) [a-zA-Z] \(startup_32\|efi.._stub_entry\|efi\(32\)\?_pe_entry\|input_data\|kernel_info\|_end\|_ehead\|_text\|_e\?data\|_e\?sbat\|z_.*\)$/\#define ZO_\2 0x\1/p' \
        > arch/x86/boot/zoffset.h); then
        n=$(grep -c '^#define ZO_' "$BOOT/zoffset.h" || true)
        ok "zoffset.h 生成（$n 个 ZO_ 常量）"
    else
        bad "zoffset.h 生成失败"
    fi
}

compile_objects() {
    local objs obj cmd rc=0 n=0
    objs=$(setup_objects)
    printf '%s\n' "$objs" >"$OUT_DIR/setup-objects.txt"
    echo "-- setup-y：$(printf '%s\n' "$objs" | wc -l) 个对象"
    gen_zoffset
    for obj in $objs; do
        cmd=$(savedcmd "$obj") || { bad "$obj：缺 .$obj.cmd（无法取得 kbuild 命令行）"; rc=1; continue; }
        n=$((n + 1))
        if (cd "$BUILD" && bash -c "$cmd") >"$OUT_DIR/cc-$obj.log" 2>&1; then
            ok "dcc -m16 -c $obj"
        else
            bad "dcc -m16 -c $obj（见 $OUT_DIR/cc-$obj.log）"
            tail -5 "$OUT_DIR/cc-$obj.log" | sed 's/^/    /'
            rc=1
        fi
    done
    echo "-- 编译完成：$n 个对象，失败 $fail"
    return "$rc"
}

sym() { nm "$1" 2>/dev/null | awk -v s="$2" '$3==s {print $1; exit}'; }

link_setup() {
    local objs=() obj hdr _end end_init sects bin
    while read -r obj; do objs+=("$BOOT/$obj"); done < <(setup_objects)

    if ld -m elf_i386 -z noexecstack -T "$BOOT_SRC/setup.ld" \
        -o "$BOOT/setup.elf" "${objs[@]}" >"$OUT_DIR/ld-setup.log" 2>&1; then
        ok "ld -m elf_i386 -z noexecstack -T setup.ld → setup.elf"
    else
        bad "setup.elf 链接失败（见 $OUT_DIR/ld-setup.log）"
        tail -10 "$OUT_DIR/ld-setup.log" | sed 's/^/    /'
        return 1
    fi

    if objcopy -O binary "$BOOT/setup.elf" "$BOOT/setup.bin" 2>"$OUT_DIR/objcopy-setup.log"; then
        bin=$(stat -c%s "$BOOT/setup.bin")
        [[ "$bin" -gt 0 ]] && ok "objcopy -O binary → setup.bin（$bin 字节）" \
            || bad "setup.bin 为空"
    else
        bad "objcopy setup.bin 失败"
    fi

    # readelf 形状
    readelf -h "$BOOT/setup.elf" >"$OUT_DIR/readelf-setup.log"
    grep -q 'Class:.*ELF32' "$OUT_DIR/readelf-setup.log" \
        && ok "setup.elf Class=ELF32" || bad "setup.elf 不是 ELF32"
    grep -q 'Machine:.*Intel 80386' "$OUT_DIR/readelf-setup.log" \
        && ok "setup.elf Machine=Intel 80386" || bad "setup.elf Machine 不是 80386"
    grep -q 'Type:.*EXEC' "$OUT_DIR/readelf-setup.log" \
        && ok "setup.elf Type=EXEC" || bad "setup.elf 不是 EXEC"

    nm "$BOOT/setup.elf" >"$OUT_DIR/nm-setup.log"
    hdr=$(sym "$BOOT/setup.elf" hdr)
    _end=$(sym "$BOOT/setup.elf" _end)
    end_init=$(sym "$BOOT/setup.elf" __end_init)
    sects=$(sym "$BOOT/setup.elf" setup_sects)
    echo "-- nm：hdr=$hdr _end=$_end __end_init=$end_init setup_sects=$sects"

    [[ -n "$hdr" ]] && [[ $((16#$hdr)) -eq $((0x1f1)) ]] \
        && ok "hdr == 0x1f1" || bad "hdr != 0x1f1（$hdr）"

    if [[ -n "$_end" ]] && [[ $((16#$_end)) -le $((0x8000)) ]]; then
        ok "_end($((16#$_end))) <= 0x8000"
    else
        bad "_end 超限（$ _end）"
    fi

    if [[ -n "$end_init" ]] && [[ $((16#$end_init)) -le 2560 ]]; then
        ok "__end_init($((16#$end_init))) <= 2560"
    else
        bad "__end_init 超限（$end_init）"
    fi

    if [[ -n "$sects" ]] && [[ $((16#$sects)) -ge 5 ]] && [[ $((16#$sects)) -le 64 ]]; then
        ok "setup_sects($((16#$sects))) ∈ [5,64]"
    else
        bad "setup_sects 越界（$sects）"
    fi

    # setup.bin 里 0x202 处必须是 "HdrS"：`hdr` 符号是 setup_header 的**起点**
    # （0x1f1 = setup_sects 字节），boot protocol 的魔数在 hdr+0x11；两者之间是
    # 0x1fe 的 `55 aa` 与 0x200 的短跳转。`nm hdr == 0x1f1` 与这里查的是两个
    # 不同的东西，别把偏移混用（0x1f1 的头 4 字节是 37 01 00 00，带 NUL）。
    if [[ "$(dd if="$BOOT/setup.bin" bs=1 skip=$((0x202)) count=4 status=none)" == "HdrS" ]]; then
        ok "setup.bin@0x202 == HdrS"
    else
        bad "setup.bin@0x202 不是 HdrS"
    fi
}

asm_oracle() {
    local f src tmp="$OUT_DIR/asm"
    mkdir -p "$tmp"
    # 与 kbuild 的 REALMODE_CFLAGS 等价（去掉 clang 专属项与 -g，-g 只影响调试节）。
    local cflags=(
        -nostdinc
        -I"$KERNEL_DIR/arch/x86/include" -I"$BUILD/arch/x86/include/generated"
        -I"$KERNEL_DIR/include" -I"$BUILD/include"
        -I"$KERNEL_DIR/arch/x86/include/uapi" -I"$BUILD/arch/x86/include/generated/uapi"
        -I"$KERNEL_DIR/include/uapi" -I"$BUILD/include/generated/uapi"
        -include "$KERNEL_DIR/include/linux/compiler-version.h"
        -include "$KERNEL_DIR/include/linux/kconfig.h"
        -D__KERNEL__ -D__ASSEMBLY__ -D_SETUP
        -I"$BOOT_SRC" -Iarch/x86/boot
        # `header.S` 要 `#include "voffset.h"/"zoffset.h"`，这两个是**构建树**里
        # 生成的（kbuild 的 savedcmd 用相对 `-I./arch/x86/boot`，cwd 是 $BUILD）。
        # 本脚本从 repo 根目录直接调 dcc，相对路径落在错误的树上，必须显式给绝对路径。
        -I"$BUILD/arch/x86/boot"
        -m16 -Os -DDISABLE_BRANCH_PROFILING -D__DISABLE_EXPORTS
        -march=i386 -mregparm=3 -fno-strict-aliasing -fomit-frame-pointer
        -fno-pic -mno-mmx -mno-sse -fcf-protection=none -ffreestanding
        -fno-stack-protector -Wno-address-of-packed-member
    )
    if ! command -v gcc >/dev/null 2>&1; then
        bad "缺 gcc，无法做 -m16 对拍"
        return 1
    fi
    for f in bioscall copy header pmjump; do
        src="$BOOT_SRC/$f.S"
        [[ -f "$src" ]] || { bad "缺 $src"; continue; }
        if ! "$DCC_BIN" "${cflags[@]}" -DKBUILD_MODNAME="\"$f\"" \
            -c -o "$tmp/$f.dcc.o" "$src" >"$tmp/$f.dcc.log" 2>&1; then
            bad "dcc -m16 -c $f.S"
            continue
        fi
        if ! gcc "${cflags[@]}" -DKBUILD_MODNAME="\"$f\"" \
            -c -o "$tmp/$f.gcc.o" "$src" >"$tmp/$f.gcc.log" 2>&1; then
            bad "gcc -m16 -c $f.S（基线侧）"
            continue
        fi
        if cmp -s "$tmp/$f.dcc.o" "$tmp/$f.gcc.o"; then
            ok "-m16 .S $f.o 与 gcc -m16 产物逐字节相同"
        else
            bad "$f.o 与 gcc 不一致"
        fi
    done
}

make_bzimage() {
    local bin="$BOOT/setup.bin" vmlin="$BOOT/compressed/vmlinux"
    [[ -f "$bin" ]] || { bad "缺 setup.bin，先跑 --link"; return 1; }
    [[ -f "$vmlin" ]] || { bad "缺 compressed/vmlinux"; return 1; }

    # arch/x86/boot/Makefile: $(obj)/vmlinux.bin: $(obj)/compressed/vmlinux
    if (cd "$BUILD" && objcopy -O binary -R .note -R .comment -S \
        arch/x86/boot/compressed/vmlinux arch/x86/boot/vmlinux.bin); then
        ok "objcopy compressed/vmlinux → vmlinux.bin（$(stat -c%s "$BOOT/vmlinux.bin") 字节）"
    else
        bad "vmlinux.bin 生成失败"
        return 1
    fi

    # cmd_image = (dd if=$< bs=4k conv=sync; cat $(filter-out $<,$(real-prereqs))) >$@
    if (cd "$BUILD" && { dd if=arch/x86/boot/setup.bin bs=4k conv=sync status=none; \
        cat arch/x86/boot/vmlinux.bin; } >arch/x86/boot/bzImage); then
        ok "bzImage 产出（$(stat -c%s "$BOOT/bzImage") 字节）"
    else
        bad "bzImage 组装失败"
        return 1
    fi

    # 与 kbuild 一致：arch/x86_64/boot/bzImage 软链
    mkdir -p "$BUILD/arch/x86_64/boot"
    ln -fsn ../../x86/boot/bzImage "$BUILD/arch/x86_64/boot/bzImage"
    echo "-- bzImage: $BOOT/bzImage"
}

case "$MODE" in
    --compile) compile_objects ;;
    --link)    link_setup ;;
    --asm)     asm_oracle ;;
    --bzimage) make_bzimage ;;
    --all)
        compile_objects || true
        link_setup || true
        asm_oracle || true
        make_bzimage || true
        ;;
    *) echo "用法：$0 [--compile|--link|--asm|--bzimage|--all]" >&2; exit 2 ;;
esac

echo "== summary: $pass passed, $fail failed"
[[ "$fail" -eq 0 ]]
