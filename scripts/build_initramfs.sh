#!/usr/bin/env bash
# 构建最小 initramfs：busybox (static) + /init shell 脚本
# 产物：$DCC_REPO/initramfs/initramfs.cpio.gz
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
BUSYBOX="${BUSYBOX:-/usr/bin/busybox}"
DCC_BIN="${DCC_BIN:-$DCC_REPO/target/release/dcc}"
OUTPUT_DIR="$DCC_REPO/initramfs"
ROOTFS="$OUTPUT_DIR/rootfs"
OUTPUT="$OUTPUT_DIR/initramfs.cpio.gz"

# 没有静态 busybox 时的回退：用 dcc 自己编一个静态 /init（initramfs/init.c）。
# 这台验收机就是这种情形：/usr/bin/busybox 不存在，initramfs-tools 那份是动态 PIE。
if [[ ! -x "$BUSYBOX" || ! -x "$DCC_BIN" ]]; then
    USE_DCC_INIT=1
else
    USE_DCC_INIT=0
fi

echo "== DCC initramfs builder =="
echo "busybox: $BUSYBOX"
echo "dcc:     $DCC_BIN"
echo "output:  $OUTPUT"

# --- 前置检查 -----------------------------------------------------------
if [[ "$USE_DCC_INIT" == 1 ]]; then
    if [[ ! -x "$DCC_BIN" ]]; then
        echo "FAIL: neither busybox ($BUSYBOX) nor dcc ($DCC_BIN) available"
        exit 1
    fi
    if [[ ! -f "$OUTPUT_DIR/init.c" ]]; then
        echo "FAIL: $OUTPUT_DIR/init.c missing (dcc-built /init source)"
        exit 1
    fi
elif ! file "$BUSYBOX" | grep -q 'statically linked'; then
    echo "WARN: busybox is not statically linked — init may fail"
fi

for tool in cpio gzip; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "FAIL: $tool not found"
        exit 1
    fi
done

# --- 清理并创建目录结构 --------------------------------------------------
rm -rf "$ROOTFS"
mkdir -p "$ROOTFS"/{bin,dev,proc,sys,etc}

# --- 复制 busybox --------------------------------------------------------
# --- 复制 busybox（或用 dcc 编静态 init） ---------------------------------
if [[ "$USE_DCC_INIT" == 1 ]]; then
    # `-static`：initramfs 里没有动态 loader，必须自包含。
    # 这个旗标本轮才在 dcc 里真正落地（此前被解析但静默忽略，产物仍是动态 ELF）。
    echo "-- compiling $OUTPUT_DIR/init.c with dcc -static"
    "$DCC_BIN" -static -O2 -o "$ROOTFS/init" "$OUTPUT_DIR/init.c"
    chmod 755 "$ROOTFS/init"
    file "$ROOTFS/init" | grep -q 'statically linked' || {
        echo "FAIL: dcc -static did not produce a static binary"
        exit 1
    }
else
    cp "$BUSYBOX" "$ROOTFS/bin/busybox"
    chmod 755 "$ROOTFS/bin/busybox"

    # --- 创建符号链接 --------------------------------------------------------
    ln -sf busybox "$ROOTFS/bin/sh"

    # --- 生成 /init 脚本 -----------------------------------------------------
    cat > "$ROOTFS/init" << 'INITEOF'
#!/bin/sh
# DCC minimal initramfs init — 验证内核成功到达用户空间
mount -t proc proc /proc
mount -t sysfs sysfs /sys
mount -t devtmpfs devtmpfs /dev 2>/dev/null || true

echo "=== DCC kernel: init reached successfully ==="
echo "=== Boot to init complete ==="

# 关闭系统（QEMU -no-reboot 会将 poweroff 转为退出）
poweroff -f
INITEOF
    chmod 755 "$ROOTFS/init"
fi

# --- 打包为 cpio.gz ------------------------------------------------------
cd "$ROOTFS"
find . | cpio -H newc -o --quiet | gzip -9 > "$OUTPUT"

# --- 验证产物 ------------------------------------------------------------
size=$(stat -c%s "$OUTPUT" 2>/dev/null || stat -f%z "$OUTPUT" 2>/dev/null)
echo "PASS: initramfs built ($size bytes): $OUTPUT"

# 列出内容供调试
echo "-- initramfs contents:"
cd "$ROOTFS"
find . -print | sort | sed 's|^|  |'
