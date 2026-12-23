#!/bin/bash
# 单文件探针: dcc -c + 宿主链接 + 跑值, 并与 g++ 逐行对照。
# 用法: scripts/cpp/probe1.sh <file.cpp|.c> [extra cflags...]
set -u
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
src="$1"; shift || true
DCC=${DCC_BIN:-$ROOT/target/release/dcc}
W=${WORK_DIR:-/tmp/dcc_probe1}
mkdir -p "$W"
name=$(basename "$src"); name="${name%.*}"
STD=${STD:-c++14}
RT="$ROOT/src/cpp/stdlib/runtime/dccpp_runtime.c"
gcc -std=gnu11 -O0 -c -o "$W/rt.o" "$RT" 2>/dev/null
g++ -std="$STD" -O0 -no-pie -o "$W/$name.gxx" "$src" "$@" 2>"$W/$name.gxx.log" || { echo "G++COMPILE-FAIL"; sed 's/^/  /' "$W/$name.gxx.log"|head -20; exit 2; }
"$W/$name.gxx" >"$W/$name.gxx.out" 2>&1; grc=$?
echo "--- g++ rc=$grc"; cat "$W/$name.gxx.out"
if ! "$DCC" -c -std=gnu++14 -O0 -o "$W/$name.dcc.o" "$src" "$@" >"$W/$name.dcc.log" 2>&1; then
  echo "--- DCCCOMPILE-FAIL"; sed 's/^/  /' "$W/$name.dcc.log"|head -20; exit 1
fi
g++ -no-pie -o "$W/$name.dcc" "$W/$name.dcc.o" "$W/rt.o" -lstdc++ 2>>"$W/$name.dcc.log" || { echo "--- DCCLINK-FAIL"; sed 's/^/  /' "$W/$name.dcc.log"|head -20; exit 1; }
"$W/$name.dcc" >"$W/$name.dcc.out" 2>&1; drc=$?
echo "--- dcc rc=$drc"; cat "$W/$name.dcc.out"
if diff -q "$W/$name.gxx.out" "$W/$name.dcc.out" >/dev/null && [ "$grc" = "$drc" ]; then echo "=== SAME"; else echo "=== DIFF"; diff "$W/$name.gxx.out" "$W/$name.dcc.out"|head -20; fi
