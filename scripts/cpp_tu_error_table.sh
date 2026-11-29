#!/usr/bin/env bash
# cpp_tu_error_table.sh —— **全局读数**: 把一批 C++ TU 的**首错**归成「错误族」表。
#
# WHY 要这张表: 「gcc/text-art 一族有 7 个 TU 编不过」这种说法**掩盖机制** ——
# 15 个失败 TU 背后往往只有 5~6 个**机制族**。修一族, 表上就少一族;
# 修坏一族, 表上就多一族。判据因此可以是「**族数**下降 / 不上升」,
# 而不是逐个 TU 的成败 (后者受族内 TU 数量影响, 会把「一族修好但暴露下一族」
# 误读成「没进展」)。
#
# 用法:
#   bash scripts/cpp_tu_error_table.sh                 # **只读**既有 OUT 的日志 (瞬时)
#   bash scripts/cpp_tu_error_table.sh --compile       # 先用同一套参数重编 54 TU 再出表
#   OUT=/root/dcc/target/gccdcc_1102 JOBS=8 bash scripts/cpp_tu_error_table.sh --compile
#
# 「同一套参数」= OUT/flags.nul + OUT/extra/*.nul, 由 scripts/build_gcc_with_dcc.sh 产出;
# 编译走那个脚本自己生成的 OUT/worker.sh ⇒ 参数与全量构建**逐字一致**。
#
# 输出:
#   [表] 每个 TU 一行: TU 名 / rc / 首错 (原文)
#   [族] 按「族键」聚合: 族键 / 命中 TU 数 / 涉及 TU
#   [汇总] 成功 N / 失败 M / 错误族 K
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO"

SRC="${SRC:-/root/gcc-15.3.0}"
BUILD_TREE="${BUILD_TREE:-$SRC/build}"
OUT="${OUT:-/root/dcc/target/gccdcc_1102}"
JOBS="${JOBS:-8}"
DO_COMPILE=0
[[ "${1:-}" == "--compile" ]] && DO_COMPILE=1

if [[ ! -f "$OUT/flags.nul" ]]; then
  echo "缺少 $OUT/flags.nul —— 先跑一次 scripts/build_gcc_with_dcc.sh 产出参数集" >&2
  exit 2
fi

# ── 语料清单: 54 TU (与 build_gcc_with_dcc.sh 的 SRCS 同源) ──────────────────
mapfile -t TUS < <(
  sed -n '/^mapfile -t SRCS <<EOF/,/^EOF$/p' scripts/build_gcc_with_dcc.sh \
    | sed -e '/^mapfile -t SRCS/d' -e '/^EOF$/d' \
    | while IFS= read -r line; do eval "printf '%s\\n' \"$line\""; done
)
if [[ "${#TUS[@]}" -eq 0 ]]; then
  echo "TU 清单抽取失败 (build_gcc_with_dcc.sh 的 SRCS 写法变了?)" >&2
  exit 2
fi

if [[ "$DO_COMPILE" == "1" ]]; then
  if [[ ! -x "$OUT/worker.sh" ]]; then
    echo "缺少 $OUT/worker.sh —— 先跑一次 scripts/build_gcc_with_dcc.sh" >&2
    exit 2
  fi
  printf '重编 %s 个 TU (JOBS=%s) ...\n' "${#TUS[@]}" "$JOBS"
  printf '%s\n' "${TUS[@]}" | xargs -P "$JOBS" -I{} "$OUT/worker.sh" "$OUT" '{}' "$REPO/target/release/dcc"
fi

# ── 族键: 把首错里的**具体名字**抹掉, 只留机制形状 ─────────────────────────
family_of() {
  printf '%s' "$1" \
    | sed -e 's/^error\[[^]]*\]: *//' \
          -e 's/C++ native backend: native backend unsupported: *//' \
          -e "s/'[^']*'/<T>/g" \
          -e 's/__dcc_[A-Za-z0-9_]*/<INST>/g' \
          -e 's/[0-9][0-9]*/<N>/g' \
    | cut -c1-110
}

{
  printf 'TU\trc\t首错\n'
  for f in "$OUT"/results/*.tsv; do
    [[ -e "$f" ]] || continue
    awk -F'\t' '{rc=$2; sub(/^rc=/,"",rc); print $1"\t"rc"\t"$4}' "$f"
  done | sort
} > "$OUT/table.tsv"

{
  printf '族键\tTU数\tTU\n'
  for f in "$OUT"/results/*.tsv; do
    [[ -e "$f" ]] || continue
    rc="$(cut -f2 "$f")"
    [[ "$rc" == "rc=0" ]] && continue          # 只聚失败 TU 的族
    name="$(cut -f1 "$f")"
    err="$(cut -f4 "$f")"
    printf '%s\t%s\n' "$(family_of "$err")" "$name"
  done | sort | awk -F'\t' '
    { key=$1; n[key]++; list[key]=list[key]" "$2 }
    END { for (k in n) printf "%s\t%d\t%s\n", k, n[k], list[k] }' | sort -t$'\t' -k2,2nr
} > "$OUT/families.tsv"

okc=0; badc=0
while IFS=$'\t' read -r tu rc rest; do
  [[ "$tu" == "TU" ]] && continue
  if [[ "$rc" == "0" ]]; then okc=$((okc+1)); else badc=$((badc+1)); fi
done < "$OUT/table.tsv"

{
  echo "=== [表] 每个 TU 的首错 ==="
  column -t -s$'\t' "$OUT/table.tsv" 2>/dev/null || cat "$OUT/table.tsv"
  echo
  echo "=== [族] 错误族 (按命中 TU 数) ==="
  column -t -s$'\t' "$OUT/families.tsv" 2>/dev/null || cat "$OUT/families.tsv"
  echo
  echo "=== [汇总] 成功 $okc / 失败 $badc / 错误族 $(($(wc -l < "$OUT/families.tsv") - 1)) ==="
} | tee "$OUT/error_table.txt"
