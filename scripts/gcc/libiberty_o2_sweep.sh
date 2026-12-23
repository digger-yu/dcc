#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# ===========================================================================
# scripts/gcc/libiberty_o2_sweep.sh — 逐枚 `dcc -c -O2` 编 libiberty 的 C 源
#
# 为什么要单独一个脚本（`scripts/gcc/c_probe.sh` 不算）：那枚探针的 dcc 命令行是
# `-c -o … $flags`，`$flags` 只有 include/define，**没有 -O2**。而台账里
# 「libiberty C 编译」那条判据要的是 `-O2` 那一档 —— 寄存器分配（家、延伸池、
# 溅出）只在 `-O2` 开启，`E1135`（右操作数暂存取不到号，D319）这类缺陷在 `-O0`
# 根本不进那条路径。两个口径差 2 枚文件，混起来读就会把「口径漂移」当成「进步」。
#
# 语料口径：`libiberty/*.c` **全集**（本机 gcc-15.3.0 实测 129 枚，其中没有自带 main 的
# 测试源，所以分母不需要再扣谁）。已知失败全是平台文件（djgpp / msdos / win32 的 pex
# 后端），它们同样不进本机构的构建名单 —— 台账把那一行写成「126 / 129（✗ 3 枚平台文件）」。
#
# 限流：一次只跑一枚 dcc，`nice -n 19`，且 `DCC_NO_PARALLEL=1` 写在 `nice` **之前**
# （这台盒子只有 7 GB，一次 `JOBS=2` 的并发探测 OOM 杀掉过进程并重启过机器）。
#
# 用法: GCC_SRC=/root/gcc-15.3.0 DCC=/root/dcc/target/release/dcc bash scripts/gcc/libiberty_o2_sweep.sh
# ===========================================================================
set -o pipefail
GCC_SRC=${GCC_SRC:-/root/gcc-15.3.0}
DCC=${DCC:-/root/dcc/target/release/dcc}
OUT=${OUT:-/tmp/libiberty-o2}
mkdir -p "$OUT"
: > "$OUT/failures.txt"

if [ ! -d "$GCC_SRC/libiberty" ]; then
  echo "找不到 $GCC_SRC/libiberty —— 用 GCC_SRC=… 指过去"
  exit 2
fi

FLAGS="-O2 -DHAVE_CONFIG_H -I $GCC_SRC/build/libiberty -I $GCC_SRC/include -I $GCC_SRC/libiberty"
pass=0
fail=0
total=0
for f in "$GCC_SRC"/libiberty/*.c; do
  b=$(basename "$f")
  total=$((total + 1))
  if DCC_NO_PARALLEL=1 timeout 180 nice -n 19 "$DCC" -c $FLAGS -o "$OUT/o.o" "$f" > "$OUT/build.log" 2>&1 \
     && [ -s "$OUT/o.o" ]; then
    pass=$((pass + 1))
  else
    fail=$((fail + 1))
    printf '%s\t%s\n' "$b" \
      "$(grep -m1 -oE 'error\[[A-Z0-9]+\]' "$OUT/build.log" 2>/dev/null || head -c 60 "$OUT/build.log" | tr '\n' ' ')" \
      >> "$OUT/failures.txt"
  fi
  rm -f "$OUT/o.o"
done

echo "libiberty -O2 逐枚编译: pass=$pass fail=$fail total=$total"
if [ "$fail" -ne 0 ]; then
  echo "--- 失败清单（第一错码）---"
  cat "$OUT/failures.txt"
fi
