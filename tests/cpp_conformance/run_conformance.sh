#!/usr/bin/env bash
# cpp 前端一致性跑法：以 host g++ 为 oracle，逐形比对 dcc 的「可编译 + 退出码」。
#
# 用法：run_conformance.sh [-k]   （-k 保留临时目录，便于单个复现）
#
# 判据（每条都必须双向对上 g++）：
#   * g++ 拒绝的用例不参与语义比对（标 SKIP），只用来证明语料本身合规；
#   * dcc 拒绝 g++ 能编的形 = 假拒，必须归零；
#   * 两侧都编过时退出码必须相同 = 静默错值，必须归零。
# 输出末尾打 `CONFORM-DONE reject=<n> diff=<n> skip=<n> pass=<n> hang=<n>`，全零才算过。
# `hang` 单列一格：一枚不返回的产物既不是「dcc 拒了」也不是「值不同」，混进那两格会把
# 「语料自身不收敛」和「dcc 编不过」读成同一件事（COMPILE_TIMEOUT / RUN_TIMEOUT 可覆盖）。

set -u
DCC=${DCC:-/root/dcc/target/release/dcc}
STD=${STD:-c++14}
# 每一格都必须有上界：一枚不返回的产物会把整份跑法卡成空白读数（台账里 TU_TIMEOUT 的同一判据）。
CT=${COMPILE_TIMEOUT:-180}
RT=${RUN_TIMEOUT:-20}
KEEP=${1:-}
WORK=$(mktemp -d /tmp/dcc-conform.XXXXXX)
GEN=$(dirname "$0")/gen_cases.sh
CASES=$WORK/cases
mkdir -p "$CASES"
bash "$GEN" "$CASES" >/dev/null || { echo "gen_cases.sh 失败"; exit 2; }

rejects=0; diffs=0; skips=0; pass=0; hangs=0; total=0
: >"$WORK/rejects.txt"
: >"$WORK/diffs.txt"
for f in "$CASES"/*.cpp; do
    total=$((total + 1))
    n=$(basename "$f" .cpp)
    timeout -k 5 $CT g++ -std=$STD -no-pie -O0 "$f" -o "$WORK/$n.gxx" 2>"$WORK/$n.gerr"
    gcrc=$?
    if [ "$gcrc" == "124" ]; then
        hangs=$((hangs + 1))
        echo "$n  g++BUILD-HANG" >>"$WORK/rejects.txt"
        continue
    fi
    if [ "$gcrc" != "0" ]; then
        skips=$((skips + 1))
        echo "$n  SKIP  $(grep -m1 'error:' "$WORK/$n.gerr" | sed 's/.*error: //' | cut -c1-64)" >>"$WORK/rejects.txt"
        continue
    fi
    gv=$(nice -n 10 timeout -k 5 $RT "$WORK/$n.gxx" >/dev/null 2>&1; echo $?)
    if [ "$gv" == "124" ]; then
        hangs=$((hangs + 1))
        echo "$n  g++RUN-HANG" >>"$WORK/rejects.txt"
        continue
    fi
    DCC_NO_PARALLEL=1 nice -n 10 timeout -k 5 $CT "$DCC" -std=$STD -c -o "$WORK/$n.o" "$f" 2>"$WORK/$n.derr"
    dcrcreal=$?
    if [ "$dcrcreal" == "124" ]; then
        hangs=$((hangs + 1))
        echo "$n  dccCOMPILE-HANG" >>"$WORK/rejects.txt"
        continue
    fi
    if [ "$dcrcreal" != "0" ]; then
        rejects=$((rejects + 1))
        echo "$n  dccREJ  $(grep -m1 -E 'error\[|error:' "$WORK/$n.derr" | sed 's/.*: //' | cut -c1-72)" >>"$WORK/rejects.txt"
        continue
    fi
    if ! g++ -no-pie "$WORK/$n.o" -o "$WORK/$n.bin" 2>"$WORK/$n.lerr"; then
        rejects=$((rejects + 1))
        echo "$n  LINKGAP  $(grep -m1 -o 'undefined reference to .*' "$WORK/$n.lerr" | cut -c1-64)" >>"$WORK/rejects.txt"
        continue
    fi
    dv=$(nice -n 10 timeout -k 5 $RT "$WORK/$n.bin" >/dev/null 2>&1; echo $?)
    if [ "$dv" == "124" ]; then
        hangs=$((hangs + 1))
        echo "$n  dccRUN-HANG  (g++ exit $gv)" >>"$WORK/rejects.txt"
        continue
    fi
    if [ "$gv" != "$dv" ]; then
        diffs=$((diffs + 1))
        echo "$n  g++=$gv dcc=$dv" >>"$WORK/diffs.txt"
    else
        pass=$((pass + 1))
    fi
done

echo "== 拒绝 / 链接缺件 / 语料不合规 ($(wc -l <"$WORK/rejects.txt") 行) =="
cat "$WORK/rejects.txt"
echo "== 退出码分歧 ($(wc -l <"$WORK/diffs.txt") 行) =="
cat "$WORK/diffs.txt"
echo "CONFORM total=$total pass=$pass skip=$skips reject=$rejects diff=$diffs hang=$hangs"
echo "CONFORM-DONE reject=$rejects diff=$diffs skip=$skips pass=$pass hang=$hangs"
[ "$KEEP" == "-k" ] || rm -rf "$WORK"
[ "$rejects" == "0" ] && [ "$diffs" == "0" ] && [ "$hangs" == "0" ]
