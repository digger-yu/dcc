#!/usr/bin/env bash
# scripts/lib/bench_common.sh —— Lua / SQLite 运行时基准共用的脚手架。
#
# 从 `bench_lua_sqlite.sh` 抽出。那个脚本已按语言拆成 `bench_lua.sh` 与
# `bench_sqlite.sh`（SQLite 侧后来又把重复的第二种驱动并回同一脚本），分别喂两份独立的
# 验证报告（`docs/reports/dcc-lua-build-verify-report.md` / `docs/reports/dcc-sqlite-build-verify-report.md`）。
# 这里只放**与负载无关、且两边必须逐字一致**的部分，避免两地各自演化：
#
#   * bash >= 4 与 ITERATIONS 的前置校验
#   * 计时源选择：优先 bash>=5 的 EPOCHREALTIME（零 fork），退化到 GNU date +%N
#   * $OUT / $ART 的建立：每次运行重建 $ART，不复用上一次的产物
#   * `say()`：同时写屏与 $OUT
#   * `bench_best_of()`：best-of-N 墙钟，非 0 退出样本跳过且不计入 best
#   * `bench_finish()`：统一汇总计时样本失败、打印裁决行并 exit
#
# 用法（source 之后调用；调用方须先给 OUT/ITERATIONS 赋值）：
#   source "$HERE/../lib/bench_common.sh"
#   bench_require_compilers "$DCC" "$REFCC"   # DCC/参考编译器可执行性
#   bench_init                                # 建 OUT/ART、选时钟、failures=0
#   say "..."
#   bench_best_of /path/exe /path/fib.lua 0   # 0 = 非 SQL 输入
#   bench_finish bench_lua                    # 打印 OK/FAIL 并带退出码
#
# 调用方保证：OUT、ITERATIONS 在 bench_init 之前已赋值；$ART 下的产物由
# 调用方自己命名（本文件不碰具体二进制名）。

bench_require_bash4() {
  if [ -z "${BASH_VERSINFO:-}" ] || [ "${BASH_VERSINFO[0]}" -lt 4 ]; then
    echo "bash >= 4 required (associative arrays); got: ${BASH_VERSION:-not bash}" >&2
    exit 1
  fi
}

bench_require_compilers() { # $1=dcc $2=refcc
  local dcc=$1 refcc=$2
  if [ ! -x "$dcc" ]; then
    echo "DCC not found or not executable: $dcc" >&2
    exit 1
  fi
  if ! command -v "$refcc" >/dev/null 2>&1; then
    echo "reference compiler not found: $refcc" >&2
    exit 1
  fi
}

# 计时源：优先零 fork。
# `date` 两次调用约 2 ms，会系统性抬高每个样本；EPOCHREALTIME 是 bash 内置
# 变量，微秒精度且无 fork。
bench_init_clock() {
  NOW_US=0
  if [ -n "${EPOCHREALTIME:-}" ]; then
    CLOCK="bash EPOCHREALTIME (us)"
    now_us() {
      local t=${EPOCHREALTIME/./}
      NOW_US=$((10#$t))
    }
  elif [ "$(date +%N 2>/dev/null)" != "N" ] && [ -n "$(date +%N 2>/dev/null)" ]; then
    CLOCK="date +%s%N (+~2ms per sample)"
    now_us() { NOW_US=$(($(date +%s%N) / 1000)); }
  else
    echo "no usable clock: need bash>=5 EPOCHREALTIME or GNU date +%N" >&2
    exit 1
  fi
}

bench_init() {
  bench_require_bash4
  case "$ITERATIONS" in
    '' | *[!0-9]*)
      echo "ITERATIONS must be a positive integer: '$ITERATIONS'" >&2
      exit 1
      ;;
  esac
  if [ "$ITERATIONS" -lt 1 ]; then
    echo "ITERATIONS must be >= 1: $ITERATIONS" >&2
    exit 1
  fi

  local out_dir
  out_dir="$(dirname "$OUT")"
  [ -d "$out_dir" ] || mkdir -p "$out_dir" 2>/dev/null
  : >"$OUT" || {
    echo "cannot write output file: $OUT" >&2
    exit 1
  }

  ART="$OUT.artifacts"
  rm -rf "$ART" 2>/dev/null
  mkdir -p "$ART" || {
    echo "cannot create artifact dir: $ART" >&2
    exit 1
  }
  failures=0
  # 计时样本的失败记录：bench_best_of 在 $( ) 子 shell 里跑，改不到外面的
  # failures，只能落文件，收尾时由 bench_finish 汇总。
  : >"$ART/bench.fail"
  bench_init_clock
}

say() { echo "$@" | tee -a "$OUT"; }

# best-of-N 墙钟（ms）
# 非 0 退出的样本跳过且不计入 best（崩溃往往是最快的一次）。
bench_best_of() { # $1=exe $2=arg-or-sql-file $3=is_sql(1/0)
  local best=-1 res="" out="" rc ms i s e
  for ((i = 1; i <= ITERATIONS; i++)); do
    now_us
    s=$NOW_US
    if [ "${3:-0}" = 1 ]; then
      out=$("$1" :memory: <"$2" 2>"$ART/bench.err" | tr '\n' ' ')
    else
      out=$("$1" "$2" 2>"$ART/bench.err")
    fi
    rc=$?
    now_us
    e=$NOW_US
    if [ "$rc" -ne 0 ]; then
      echo "$(basename "$1") rc=$rc $(head -1 "$ART/bench.err" 2>/dev/null)" \
        >>"$ART/bench.fail"
      continue
    fi
    ms=$(((e - s) / 1000))
    res=$out
    if [ "$best" -lt 0 ] || [ "$ms" -lt "$best" ]; then
      best=$ms
    fi
  done
  if [ "$best" -lt 0 ]; then
    echo "FAILED (no successful run)"
  else
    echo "${best}ms  result=$res"
  fi
}

bench_finish() { # $1=裁决行前缀（脚本名）
  local label=$1
  if [ -s "$ART/bench.fail" ]; then
    say "BENCH-FAIL: $(wc -l <"$ART/bench.fail") sample(s) exited nonzero"
    sed 's/^/  /' "$ART/bench.fail" | tee -a "$OUT"
    failures=$((failures + 1))
  fi
  say ""
  if [ "$failures" -eq 0 ]; then
    say "$label: OK (0 build-fail, 0 output-diff)"
    exit 0
  else
    say "$label: FAIL ($failures issue(s))"
    exit 1
  fi
}
