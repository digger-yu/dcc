#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# 构建 dcc 自带的 MemorySanitizer 运行时。
#
# dcc 的 `-fsanitize=memory` 发射的是自有 ABI（__msan_check_load_N /
# __msan_poison / …），宿主 cc 找不到可链接的库（gcc 不实现 MSan，clang 的
# libclang_rt.msan 用的是另一套符号）。所以运行时由仓库自带，driver 在链接时
# 按以下顺序查找 `dcc_msan_runtime.o`：
#   $DCC_MSAN_RUNTIME → <dcc 同级>/lib/ → <dcc 上级>/lib/ → $CARGO_MANIFEST_DIR/lib/
# 本脚本默认产出到 `<repo>/lib/dcc_msan_runtime.o`。
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SRC="$REPO/src/runtime/dcc_msan_runtime.c"
OUT="${1:-$REPO/lib/dcc_msan_runtime.o}"
CC="${HOST_CC:-gcc}"

mkdir -p "$(dirname "$OUT")"
"$CC" -O2 -Wall -Wextra -Werror -c -o "$OUT" "$SRC"
echo "built $OUT"
