#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/upstream/bench_lua.sh — Lua 5.5.1 运行时性能对比基准（dcc vs gcc）
#
# 用途: dcc 与 gcc 在 **Lua 运行时**性能上的端到端对照，覆盖构建、功能正确性、
# 计时三条线，四档 -O0/-O1/-O2/-O3 全跑。数据来源：
# `docs/reports/dcc-lua-build-verify-report.md`。
#
#   * 构建: `make posix` 四档（每档先 make clean，见下文）
#   * 功能: 跑 luafull.lua（浮点/协程/模式匹配/递归），四档互比 + 与 gcc -O2 比
#   * 计时: fib(32) best-of-N 墙钟，dcc 与 gcc 各四档（报告里逐档给出比值）
#
# SQLite 侧不在这里：见 `scripts/upstream/bench_sqlite.sh`（上游 speedtest1 负载），
# 对应 `docs/reports/dcc-sqlite-build-verify-report.md`。
#
# 判据（退出码）:
#   * 任一档构建失败                → 记 BUILD-FAIL，exit 1
#   * 参考（gcc）构建失败           → 记 REF-BUILD-FAIL，**不**再做 REF-DIFF
#   * 任一档功能输出与 gcc -O2 参考字节不一致 → 记 DIFF，exit 1（四档间一致
#     + 与 gcc 同档一致，否则就是误编译）
#   * 任一计时样本非 0 退出         → 记 BENCH-FAIL，exit 1（不给崩溃样本计时）
#   * 性能数字本身只**报告**，不判绿（机器噪声大）
#
# 依赖（非工具，是测试数据；缺失即显式报错退出，不做静默 SKIP）:
#   * bash >= 4（关联数组）
#   * 计时源：bash >= 5 的 EPOCHREALTIME（首选，零 fork）或 GNU date +%N
#   * Lua 源码树（含 src/Makefile 与 src/luafull.lua，目标 posix）
#     默认 /root/lua-5.5.1
#   * 参考编译器 gcc，可用 REFCC 覆盖（单条命令名，不带空格）
#
# 用法:
#   DCC=/path/dcc LUA_SRC=/p/lua OUT=/tmp/x ITERATIONS=5 \
#     REFCC=gcc bash scripts/upstream/bench_lua.sh
# 默认: DCC=<repo>/target/release/dcc, REFCC=gcc
#
# 每次运行都会重建 "$OUT.artifacts"，不复用上一次的二进制（否则本次构建失败
# 时会拿旧产物计时）。
set -o pipefail
set -u

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="${DCC_REPO:-$(cd "$HERE/../.." && pwd)}"
DCC="${DCC:-$REPO/target/release/dcc}"
REFCC="${REFCC:-gcc}"
LUA_SRC="${LUA_SRC:-/root/lua-5.5.1}"
OUT="${OUT:-/tmp/bench_lua.txt}"
ITERATIONS="${ITERATIONS:-5}"

source "$HERE/../lib/bench_common.sh"

bench_require_compilers "$DCC" "$REFCC"
if [ ! -f "$LUA_SRC/src/Makefile" ]; then
  echo "Lua source tree missing: $LUA_SRC/src/Makefile" >&2
  exit 1
fi
if [ ! -f "$LUA_SRC/src/luafull.lua" ]; then
  echo "Lua functional script missing: $LUA_SRC/src/luafull.lua" >&2
  exit 1
fi

bench_init

# fib(32) 测试程序（确定性递归，结果应为 2178309）
cat >"$ART/fib.lua" <<'LUA'
local function fib(n) if n<2 then return n end return fib(n-1)+fib(n-2) end
print(fib(32))
LUA
FIB_PROG="$ART/fib.lua"
FIB_EXPECT=2178309

say "=== Lua functional output (dcc, each level) ==="
declare -A lua_out=([0]="" [1]="" [2]="" [3]="")
declare -A LUA_RC=([0]=0 [1]=0 [2]=0 [3]=0)
for o in 0 1 2 3; do
  # 必须 make clean: make 只比时间戳, 不跟踪 CFLAGS, 只 `rm -f lua` 会复用上一档
  # .o, 于是四档测到的其实是同一份目标代码 (实测 dcc -O0..-O3 计时全部相同).
  #
  # 为什么这里用 `make posix`，而验证线用 `make linux`：两者只差 SYSCFLAGS
  # (`-DLUA_USE_POSIX` vs `-DLUA_USE_LINUX`，`luaconf.h:70` 里 LINUX 本身就内含那一套
  # POSIX 开关) 与 SYSLIBS (`-Wl,-E -ldl`，供动态模块与 `-Wl,-E` 导表)。被计时的热点
  # TU 在两组宏下是**同一份代码**（实测：`dcc -O2` 单编 lvm.c / ldo.c / lgc.c，两种
  # 宏下 .o 逐字节相同），而 fib(32) 与 luafull.lua 不碰 dlopen/命令行编辑；本机没有
  # `libreadline.so` 这个 dev 软链，走 linux 会把无关的链接依赖带进计时链路。
  # 所以：本脚本走 posix，套件对拍走 linux；两者不矛盾，也不能互换。
  if (cd "$LUA_SRC/src" && make clean >/dev/null 2>&1 &&
    make posix CC="$DCC" MYCFLAGS="-std=gnu99 -O$o" AR="ar rcu" \
      RANLIB=ranlib) >"$ART/lua_build_O$o.log" 2>&1 &&
    [ -x "$LUA_SRC/src/lua" ]; then
    cp "$LUA_SRC/src/lua" "$ART/lua_dcc_O$o"
    lua_out[$o]="$(cd "$LUA_SRC/src" && "$ART/lua_dcc_O$o" luafull.lua 2>&1)"
    LUA_RC[$o]=$?
    say "--- dcc -O$o (rc=${LUA_RC[$o]}) ---"
    echo "${lua_out[$o]}" | tee -a "$OUT"
  else
    say "--- dcc -O$o BUILD FAIL ---"
    tail -3 "$ART/lua_build_O$o.log" | tee -a "$OUT"
    failures=$((failures + 1))
  fi
done

# 参考: -O2 既做功能基准又做计时基准; 其余三档只为计时表补齐 gcc 一侧,
# 否则报告里只有 dcc 四档 vs gcc 一档, 看不出 dcc 与 gcc 在各档的差距.
lua_ref=""
for o in 0 1 2 3; do
  if (cd "$LUA_SRC/src" && make clean >/dev/null 2>&1 &&
    make posix CC="$REFCC" MYCFLAGS="-std=gnu99 -O$o" AR="ar rcu" \
      RANLIB=ranlib) >"$ART/lua_build_ref_O$o.log" 2>&1 &&
    [ -x "$LUA_SRC/src/lua" ]; then
    cp "$LUA_SRC/src/lua" "$ART/lua_ref_O$o"
    if [ "$o" -eq 2 ]; then
      lua_ref="$(cd "$LUA_SRC/src" && "$ART/lua_ref_O2" luafull.lua 2>&1)"
      say "=== Lua functional output ($REFCC -O2 reference) ==="
      echo "$lua_ref" | tee -a "$OUT"
    fi
  else
    say "=== REF-BUILD-FAIL $REFCC -O$o (see $ART/lua_build_ref_O$o.log) ==="
    tail -3 "$ART/lua_build_ref_O$o.log" | tee -a "$OUT"
    failures=$((failures + 1))
  fi
done

# 判据: 四档 dcc 间一致 + dcc -O2 与参考一致
if [ -z "${lua_out[2]}" ]; then
  say "LUA-LEVEL/REF-DIFF skipped: -O2 baseline missing"
else
  for o in 0 1 2 3; do
    [ -n "${lua_out[$o]}" ] || continue
    if [ "${lua_out[$o]}" != "${lua_out[2]}" ]; then
      say "LUA-LEVEL-DIFF -O$o vs -O2"
      failures=$((failures + 1))
    fi
    if [ "${LUA_RC[$o]}" -ne "${LUA_RC[2]}" ]; then
      say "LUA-RC-DIFF -O$o (${LUA_RC[$o]}) vs -O2 (${LUA_RC[2]})"
      failures=$((failures + 1))
    fi
  done
  if [ -n "$lua_ref" ] && [ "${lua_out[2]}" != "$lua_ref" ]; then
    say "LUA-REF-DIFF dcc -O2 vs $REFCC -O2"
    failures=$((failures + 1))
  fi
fi

say ""
say "=== Lua fib(32) best-of-$ITERATIONS wall (clock: $CLOCK) ==="
# fib(32) 的输出是确定的；参考跑不对时，后面的毫秒数没有意义
if [ -x "$ART/lua_ref_O2" ]; then
  fib_got=$("$ART/lua_ref_O2" "$FIB_PROG" 2>&1)
  if [ "$fib_got" != "$FIB_EXPECT" ]; then
    say "FIB-SANITY-FAIL reference printed '$fib_got', expected $FIB_EXPECT"
    failures=$((failures + 1))
  fi
fi
for b in lua_ref_O0 lua_ref_O1 lua_ref_O2 lua_ref_O3 \
  lua_dcc_O0 lua_dcc_O1 lua_dcc_O2 lua_dcc_O3; do
  if [ ! -x "$ART/$b" ]; then
    say "$b: SKIP (binary missing)"
    continue
  fi
  say "$b: $(bench_best_of "$ART/$b" "$FIB_PROG" 0)"
done

bench_finish bench_lua
