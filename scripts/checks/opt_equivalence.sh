#!/bin/bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/checks/opt_equivalence.sh — 优化档位执行等价不变式检查
#
# 判据: 同一份源码用 dcc 自己编 -O0 / -O1 / -O2 / -O3, 四档的 **stdout 与退出码必须
# 完全一致**。为什么以 -O0 为基准而不是 gcc: 部分夹具的绝对期望值本就与 gcc 不同
# (需要特定运行时支持 / 故意 abort / 多 TU 链接), 那些是"运行库覆盖缺口"而不是
# 优化器缺陷; 而优化器的正确性定义恰好就是「不改行为」。
#
# 为什么必须有这一条: `make test` 的 Tier 0 不跑 -O 档位 (`tests/integration/opt.rs`
# 里的 m16_* 「优化测试」全部零参数 = -O0), 因此一批静默误编译 (LICM 把 while 体
# 掏空成死循环、GVN 无 kill 机制、并行发射标号撞名、假 hint 造成 SEGV) 能在测试
# 用例脚本全绿的情况下长期存在。本轮就是靠这个扫描发现并修完了它们。
#
# 输出: OPT-DIFF / COMPILE-FAIL / COMPILE-ONLY / SOURCE-REJECT。
# OPT-DIFF 或 COMPILE-FAIL 非空即 exit 1；无 main / 跨 TU 夹具在 -c 四档验证后
# 记 COMPILE-ONLY（不链接运行），同 flags 下 gcc 也拒绝的源记 SOURCE-REJECT。
# 用法: DCC=... DCC_REPO=... JOBS=2 bash scripts/checks/opt_equivalence.sh
set -o pipefail
DCC=${DCC:-/root/dcc/target/release/dcc}
REPO=${DCC_REPO:-/root/dcc}
OUT=${OUT:-/tmp/opteq2}
jobs=${JOBS:-2}
timeout_s=${TIMEOUT_S:-20}
mkdir -p "$OUT"

# 抹掉 ASLR 决定的地址：夹具里打印指针值的输出每次运行都不同，直接比 stdout 会把
# 「本来就不可比」报成 OPT-DIFF（同一手法已用在 gcc 差分 harness 上）。只抹带 0x 前缀
# 长十六进制串与裸的 8+ 位 hex，不抹普通数值，以免掩盖真的算错的值。
# `attr_target_clones_selected.c` 把「两个符号的相对地址差」打进 stdout（delta=/delta3=）。
# 那是**布局量**：变体函数的代码大小随档位变（实测 `compute.sse4_2` 在 -O0 是 88B、
# -O2 是 96B，故 delta 差 16），不是行为差异。「解析后落在哪个变体」的强判据由
# `tests/integration/c_attr_builtin.rs` 按 -O0 与 -O2 两档核对 ELF 符号表承担；这里
# 把布局量抹平，同一行的 has_*/call* 仍逐字比。
#
# 归一化按夹具名限定，不做全局规则：其他夹具里的 `delta=` 若真是算错的值，必须报。
norm() {
  local tag=$1 f=$2
  case "$tag" in
    *attr_target_clones_selected.c*)
      sed -E 's/0x[0-9a-fA-F]{4,}/0xADDR/g; s/\b[0-9a-fA-F]{8,}\b/HEX/g; s/\bdelta(3?)=-?[0-9]+/delta\1=LAYOUT/g' "$f" ;;
    *) sed -E 's/0x[0-9a-fA-F]{4,}/0xADDR/g; s/\b[0-9a-fA-F]{8,}\b/HEX/g' "$f" ;;
  esac
}
probe() {
  local f=$1
  local tag
  tag=$(echo "$f" | sed "s|$REPO/tests/fixtures/||; s|/|_|g")
  local base_rc=""
  local compile_only=0
  for L in 0 1 2 3; do
    local buildlog="$OUT/${tag}_d$L.build"
    if [ "$compile_only" = 1 ]; then
      if ! "$DCC" -O$L -std=gnu2x -I "$REPO/tests/fixtures/c" -I "$REPO" -c "$f" \
           -o "$OUT/${tag}_d$L.o" >"$buildlog" 2>&1; then
        echo "COMPILE-FAIL $tag -O$L" >> "$OUT/summary.txt"
        return 0
      fi
      continue
    fi
    if ! "$DCC" -O$L -std=gnu2x -I "$REPO/tests/fixtures/c" -I "$REPO" "$f" \
         -o "$OUT/${tag}_d$L" >"$buildlog" 2>&1; then
      # 夹具只做编译期检查（无 main）或依赖另一 TU：链接失败不是编译失败。
      # 先用 -c 验证对象真的能产出；能产出就归 COMPILE-ONLY 并只跑编译检查。
      if grep -qE "undefined reference to|crt1\.o.*_start" "$buildlog"; then
        if "$DCC" -O$L -std=gnu2x -I "$REPO/tests/fixtures/c" -I "$REPO" -c "$f" \
             -o "$OUT/${tag}_d$L.o" >>"$buildlog" 2>&1; then
          compile_only=1
          echo "COMPILE-ONLY $tag -O$L" >> "$OUT/summary.txt"
          continue
        fi
      fi
      # 源本身在这组 flags 下被 gcc 也拒绝：属于语料/flag 搭配（如 trigraph、
      # freestanding、CUDA 限定符），不是编译器债；单独记 SOURCE-REJECT。
      if ! gcc -fsyntax-only -std=gnu2x -w -I "$REPO/tests/fixtures/c" -I "$REPO" "$f" \
           >/dev/null 2>&1; then
        echo "SOURCE-REJECT $tag -O$L" >> "$OUT/summary.txt"
        return 0
      fi
      echo "COMPILE-FAIL $tag -O$L" >> "$OUT/summary.txt"
      return 0
    fi
    # 外层子 shell 也要 `2>/dev/null`：夹具**有意**触发信号时（`builtin_trap.c`
    # 一类），「段错误/非法指令/已中止/追踪或断点陷阱」是 **bash 作业控制自己打的**
    # 消息，不是产物的 stderr——只重定向内层那一条滤不掉它。这些刷屏会让人以为
    # 脚本在报错（它并没有：下面比的正是退出码，gcc 侧同信号同崩才算一致）。
    ( cd "$OUT" && timeout "$timeout_s" "./${tag}_d$L" > "${tag}_d$L.out" 2>/dev/null ) 2>/dev/null
    rc=$?
    if [ "$L" = 0 ]; then
      base_rc=$rc
      mv "$OUT/${tag}_d0.out" "$OUT/${tag}_base.out" 2>/dev/null
    else
      if [ "$rc" -ne "$base_rc" ] || ! cmp -s <(norm "$tag" "$OUT/${tag}_base.out") <(norm "$tag" "$OUT/${tag}_d$L.out"); then
        echo "OPT-DIFF $tag -O$L base_rc=$base_rc opt_rc=$rc" >> "$OUT/summary.txt"
      elif ! cmp -s "$OUT/${tag}_base.out" "$OUT/${tag}_d$L.out"; then
        echo "ADDR-NORM $tag -O$L (仅地址/布局量不同，已归一化)" >> "$OUT/summary.txt"
      fi
    fi
  done
  # 进度：全量要十几分钟，不报进度就无法区分「在跑」与「卡死」。并行下每行是短
  # 写入，`>>` 追加一行是原子的；计数偶差一两个无妨，它只用于显示。
  n=$(( $(wc -l < "$OUT/progress.txt" 2>/dev/null || echo 0) + 1 ))
  printf '%s\n' "$f" >> "$OUT/progress.txt"
  if [ $((n % 25)) -eq 0 ]; then
    echo "… 已完成 $n 个夹具" >&2
  fi
  return 0
}
export -f probe norm; export DCC REPO OUT timeout_s

: > "$OUT/summary.txt"
: > "$OUT/progress.txt"

# `ONLY=<子串>` 只跑匹配的夹具：全量要 611 个 × 4 档的「编译+链接+跑」，实测单夹具
# 就要十几秒，整体十几分钟；日常改一处时不需要等全量，全量是 `make test-all` 的活。
# 不开 ONLY 时行为与以前完全一致。
only=${ONLY:-}
list_file="$OUT/corpus.txt"
find "$REPO/tests/fixtures/c" "$REPO/tests/fixtures/opt" -name '*.c' | sort > "$list_file"
if [ -n "$only" ]; then
  grep -F -- "$only" "$list_file" > "$list_file.f" && mv "$list_file.f" "$list_file"
  echo "ONLY=$only → 命中 $(wc -l < "$list_file") 个夹具（不设 ONLY 则跑全量）"
fi
total=$(wc -l < "$list_file")
export total
xargs -a "$list_file" -P "$jobs" -I{} bash -c 'probe "$@"' _ {}
diffs=$(grep -c '^OPT-DIFF' "$OUT/summary.txt" || true)
fails=$(grep -c '^COMPILE-FAIL' "$OUT/summary.txt" || true)
compile_only=$(grep -c '^COMPILE-ONLY' "$OUT/summary.txt" || true)
src_reject=$(grep -c '^SOURCE-REJECT' "$OUT/summary.txt" || true)
norms=$(grep -c '^ADDR-NORM' "$OUT/summary.txt" || true)
echo "=== OPT-DIFF: $diffs   COMPILE-FAIL: $fails   COMPILE-ONLY: $compile_only   SOURCE-REJECT: $src_reject   ADDR-NORM(已归一化): $norms"
if [ "$compile_only" -gt 0 ] || [ "$src_reject" -gt 0 ]; then
  echo "=== 非运行夹具（已从 COMPILE-FAIL 分离）:"
  echo "    COMPILE-ONLY  $compile_only  无 main / 依赖另一 TU：已用 -c 验证四档对象可产出，不链接运行"
  echo "    SOURCE-REJECT $src_reject  该组 flags 下 gcc 同样语法拒绝（语料/flags 搭配，非编译器债）"
fi
if [ "$diffs" -gt 0 ]; then
  files=$(grep '^OPT-DIFF' "$OUT/summary.txt" | awk '{print $2}' | sort -u | wc -l)
  echo "=== TOTAL OPT-DIFF=$diffs 条 / $files 个文件（以下为全部条目，未截断；原始汇总: $OUT/summary.txt）"
  grep '^OPT-DIFF' "$OUT/summary.txt" | sort
  echo "OPT-DIFF 非空 → FAIL (优化器改变了程序行为)"
  exit 1
fi
if [ "$fails" -gt 0 ]; then
  echo "=== COMPILE-FAIL 明细:"
  grep '^COMPILE-FAIL' "$OUT/summary.txt" | sort
  echo "COMPILE-FAIL 非空 → FAIL (前端/后端编译失败)"
  exit 1
fi
echo "check_opt_equivalence: OK (0 OPT-DIFF, 0 COMPILE-FAIL; compile-only=$compile_only source-reject=$src_reject)"
exit 0
