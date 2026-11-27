#!/usr/bin/env bash
# scripts/kernel_stack_chain.sh —— 栈链门禁（W04，observed chain + 元数据）。
#
# 标定：报告 §8.7 的 37 函数链峰和 11784 B（口径见 docs/dcc-kernel-build-verify-report.md
# §8.6/§8.7：qemu -d int 取 IP/SP/CR2 + gdb dump 16 KB task 栈，沿 [r13]/[r13+8]
# 走栈并符号化）。本脚本的静态帧口径是 `objdump -d --disassemble=<sym>`，与 11784 B
# 的差值会打印出来；两者不是同一个数，不能互相替代。
# 已实测：清单里 37 个符号的静态帧和 = 8184 B，比 11784 B 少 3600 B
# （静态序言帧 vs 观测峰值含 outgoing argument 区；只作标定记录，不作判据）。
#
# 判据：
#   * 主判据是**未去重总和**（同一函数在链里出现几次就算几次；去重是乐观估计）；
#     出现同名函数时打印函数名并告警（递归/IRQ 重入信号）。
#   * task 栈与 IST 栈分开统计，各自独立预算（清单里的 budget_task/budget_ist）。
#   * 符号语义：源码存在、dcc vmlinux 无此符号 ⇒ INLINED 计 0；
#     清单里有但源码与产物都读不到 ⇒ FAIL。
#
# 用法：
#   bash scripts/kernel_stack_chain.sh --check
#   bash scripts/kernel_stack_chain.sh --check --dcc-tree=/root/build-7.1-all \
#        --gcc-tree=/root/build-gcc-ref --chain=scripts/baselines/pid1_chain.txt
#   bash scripts/kernel_stack_chain.sh --write [--allow-missing]
#
# --allow-missing：清单里有、但源码与产物都读不到的符号降级为 SKIP（默认 FAIL）。
#   降级后总和是不完整的，因此预算/ratchet 判定也打印 SKIP（绝不拿残缺和假 PASS）。
#   STRICT=1 时该降级被禁用（STRICT 语义优先，仍按 FAIL 处理）。
#
# 环境变量：STRICT=1 缺 vmlinux/基线/PLACEHOLDER 状态时 FAIL（默认 SKIP）。
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DCC_REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
# shellcheck source=lib/frame_extract.sh
source "$SCRIPT_DIR/lib/frame_extract.sh"

DCC_TREE="${DCC_TREE:-/root/build-7.1-all}"
GCC_TREE="${GCC_TREE:-/root/build-gcc-ref}"
KERNEL_DIR="${KERNEL_DIR:-${KERNEL_TREE:-/root/linux-7.1}}"
DCC_BIN="${DCC_BIN:-}"
CHAIN="$SCRIPT_DIR/baselines/pid1_chain.txt"
BASELINE="$SCRIPT_DIR/baselines/stack_chain.json"
STRICT="${STRICT:-0}"
ALLOW_MISSING=0
MODE=""

pass=0
fail=0
skip=0
ok()   { echo "PASS: $*"; pass=$((pass + 1)); }
bad()  { echo "FAIL: $*"; fail=$((fail + 1)); }
note_skip() { echo "SKIP: $*"; skip=$((skip + 1)); }

usage() {
    awk 'NR==1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit 2
}
while [[ $# -gt 0 ]]; do
    case "$1" in
        --write|--check) MODE="${1#--}" ;;
        --dcc-tree) DCC_TREE="${2:?--dcc-tree 需要值}"; shift ;;
        --dcc-tree=*) DCC_TREE="${1#*=}" ;;
        --gcc-tree) GCC_TREE="${2:?--gcc-tree 需要值}"; shift ;;
        --gcc-tree=*) GCC_TREE="${1#*=}" ;;
        --chain) CHAIN="${2:?--chain 需要值}"; shift ;;
        --chain=*) CHAIN="${1#*=}" ;;
        --allow-missing) ALLOW_MISSING=1 ;;
        --help|-h) usage ;;
        *) echo "未知参数：$1" >&2; usage ;;
    esac
    shift
done
[[ -n "$MODE" ]] || usage
[[ -f "$CHAIN" ]] || { echo "FATAL: 缺链清单 $CHAIN" >&2; exit 2; }

meta_get() { awk -F': ' -v k="$1" '$1 == k { print $2; exit }' "$CHAIN"; }
STATUS="$(meta_get status)"
CALIB="$(meta_get calibration_task_sum)"
BUDGET_TASK="$(meta_get budget_task)"
BUDGET_IST="$(meta_get budget_ist)"
VMLINUX_SHA_META="$(meta_get vmlinux_sha256)"
DCC_SHA_META="$(meta_get dcc_sha256)"

TMP="$(mktemp -d /tmp/stack-chain.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

# 解析 [stack <name>] 段，输出 "stack\tsym"。
awk '
    /^\[stack[ \t]+[a-z]+\][ \t]*$/ {
        s = $0; sub(/^\[stack[ \t]+/, "", s); sub(/\][ \t]*$/, "", s)
        stack = s; next
    }
    /^[[:space:]]*#/ || /^[[:space:]]*$/ { next }
    /^[a-zA-Z_][a-zA-Z0-9_.]*[[:space:]]*$/ {
        if (stack == "") next
        printf "%s\t%s\n", stack, $1
    }' "$CHAIN" >"$TMP/chain.tsv"

if [[ ! -s "$TMP/chain.tsv" ]]; then
    note_skip "链清单为空（$CHAIN）；无法测量"
    echo "== summary: $pass passed, $skip skipped, $fail failed"
    [[ "$fail" == 0 ]]
    exit $?
fi

DCC_VMLINUX="$DCC_TREE/vmlinux"
if [[ ! -f "$DCC_VMLINUX" ]]; then
    if [[ "$STRICT" == "1" ]]; then
        bad "缺 dcc vmlinux：$DCC_VMLINUX（STRICT=1）"
    else
        note_skip "缺 dcc vmlinux：$DCC_VMLINUX"
    fi
    echo "== summary: $pass passed, $skip skipped, $fail failed"
    [[ "$fail" == 0 ]]
    exit $?
fi

DCC_VMLINUX_SHA="$(sha256sum "$DCC_VMLINUX" | awk '{print $1}')"
# dcc 二进制：优先 bin/dcc-kernel（构建树实际用的），其次 target/release/dcc。
if [[ -z "$DCC_BIN" ]]; then
    if [[ -x "$DCC_REPO/bin/dcc-kernel" ]]; then
        DCC_BIN="$DCC_REPO/bin/dcc-kernel"
    elif [[ -x "$DCC_REPO/target/release/dcc" ]]; then
        DCC_BIN="$DCC_REPO/target/release/dcc"
    fi
fi
DCC_BIN_SHA=UNMEASURED
if [[ -n "$DCC_BIN" && -f "$DCC_BIN" ]]; then
    DCC_BIN_SHA="$(sha256sum "$DCC_BIN" | awk '{print $1}')"
fi
CONFIG_SHA=UNMEASURED
if [[ -f "$DCC_TREE/.config" ]]; then
    CONFIG_SHA="$(sha256sum "$DCC_TREE/.config" | awk '{print $1}')"
fi

# 清单元数据与当前产物对齐检查：观测链来自另一构建时，预算比较没有意义。
if [[ -n "$VMLINUX_SHA_META" && "$VMLINUX_SHA_META" != "UNMEASURED" && \
      "$VMLINUX_SHA_META" != "$DCC_VMLINUX_SHA" ]]; then
    echo "WARN: 清单 vmlinux_sha256（${VMLINUX_SHA_META:0:12}…）与当前 vmlinux" \
         "（${DCC_VMLINUX_SHA:0:12}…）不一致；观测链可能来自另一构建"
fi
if [[ -n "$DCC_SHA_META" && "$DCC_SHA_META" != "UNMEASURED" && \
      "$DCC_BIN_SHA" != "UNMEASURED" && "$DCC_SHA_META" != "$DCC_BIN_SHA" ]]; then
    echo "WARN: 清单 dcc_sha256（${DCC_SHA_META:0:12}…）与当前 dcc" \
         "（${DCC_BIN_SHA:0:12}…）不一致"
fi

nm "$DCC_VMLINUX" >"$TMP/nm.txt" 2>/dev/null || true
# nm 只用来发现符号名（以及编译器克隆后缀）；帧必须用 objdump --disassemble=<sym>
# 读序言，绝不使用 `nm -S` 的 size —— 那是代码尺寸，不是栈帧。
# 候选：精确名，或以 "<sym>." 开头的编译器克隆（.constprop/.isra/.cold）。
lookup_candidates() {
    local sym="$1"
    awk -v s="$sym" '$NF == s || index($NF, s ".") == 1 { print $NF }' "$TMP/nm.txt" | sort -u
}

frame_of_symbol() { # $1=vmlinux $2=symbol -> "<frame>\t<vla>"
    local out
    out="$(objdump -d -Mintel --no-show-raw-insn --disassemble="$2" "$1" 2>/dev/null \
        | frame_scan_objdump | head -1 || true)"
    if [[ -z "$out" ]]; then
        echo "MISSING"
        return
    fi
    local frame vla
    frame="$(echo "$out" | cut -f2)"
    vla="$(echo "$out" | cut -f3)"
    echo "$frame"$'\t'"$vla"
}

# 先算每帧，缺失的符号统一做一次源码存在性检查。
: >"$TMP/rows.tsv"
: >"$TMP/missing.txt"
declare -A DUP_COUNT=()
while IFS=$'\t' read -r stack sym; do
    DUP_COUNT["$sym"]=$(( ${DUP_COUNT["$sym"]:-0} + 1 ))
    mapfile -t cands < <(lookup_candidates "$sym")
    if [[ ${#cands[@]} -eq 0 ]]; then
        printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$stack" "$sym" 0 0 0 MISSING >>"$TMP/rows.tsv"
        echo "$sym" >>"$TMP/missing.txt"
        continue
    fi
    total=0
    vla=0
    usable=0
    for c in "${cands[@]}"; do
        r="$(frame_of_symbol "$DCC_VMLINUX" "$c")"
        if [[ "$r" == "MISSING" ]]; then
            continue
        fi
        f="${r%%$'\t'*}"
        v="${r##*$'\t'}"
        [[ "$v" == "1" ]] && vla=1
        total=$((total + f))
        usable=$((usable + 1))
    done
    if [[ "$usable" -eq 0 ]]; then
        printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$stack" "$sym" "${#cands[@]}" 0 0 MISSING >>"$TMP/rows.tsv"
        echo "$sym" >>"$TMP/missing.txt"
        continue
    fi
    if [[ ${#cands[@]} -gt 1 ]]; then
        echo "WARN: $sym 有 ${#cands[@]} 个同名/克隆候选（${cands[*]}），按未去重总和计"
    fi
    if [[ "$vla" == "1" ]]; then
        echo "WARN: $sym 是 VLA/动态栈函数，静态帧口径单列"
    fi
    printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$stack" "$sym" "${#cands[@]}" "$total" "$vla" OK >>"$TMP/rows.tsv"
done <"$TMP/chain.tsv"

# 同名函数告警：链里同一符号出现多次就是递归/IRQ 重入信号。
for s in "${!DUP_COUNT[@]}"; do
    if [[ "${DUP_COUNT[$s]}" -gt 1 ]]; then
        echo "WARN: 链中出现同名函数 $s × ${DUP_COUNT[$s]}（递归/IRQ 重入信号；未去重照计）"
    fi
done

# 源码存在性：一次 grep 建文件索引，再逐个符号确认。
MISSING_UNRESOLVED=0
if [[ -s "$TMP/missing.txt" ]]; then
    if [[ ! -d "$KERNEL_DIR" ]]; then
        if [[ "$ALLOW_MISSING" == "1" && "$STRICT" != "1" ]]; then
            while read -r s; do
                note_skip "$s（产物与源码都读不到；--allow-missing 降级）"
            done <"$TMP/missing.txt"
            MISSING_UNRESOLVED=$((MISSING_UNRESOLVED + $(sort -u "$TMP/missing.txt" | wc -l)))
        else
            bad "缺 dcc 产物中的符号，且源码树不存在，无法区分 INLINED/FAIL：$KERNEL_DIR"
            while read -r s; do echo "FAIL: $s（产物与源码都读不到）"; done <"$TMP/missing.txt"
            MISSING_UNRESOLVED=$((MISSING_UNRESOLVED + $(sort -u "$TMP/missing.txt" | wc -l)))
        fi
    else
        mapfile -t missing_syms < <(sort -u "$TMP/missing.txt")
        re=""
        for s in "${missing_syms[@]}"; do
            esc="$(printf '%s' "$s" | sed 's/\./\\./g')"
            [[ -z "$re" ]] && re="$esc" || re="$re|$esc"
        done
        grep -rIlE "\\b($re)[[:space:]]*\\(" \
            --include='*.c' --include='*.h' --include='*.S' "$KERNEL_DIR" \
            >"$TMP/srcfiles.txt" 2>/dev/null || true
        for s in "${missing_syms[@]}"; do
            src_hit=""
            if [[ -s "$TMP/srcfiles.txt" ]]; then
                src_hit="$(xargs -r -d '\n' grep -lE \
                    "\\b$(printf '%s' "$s" | sed 's/\./\\./g')[[:space:]]*\\(" \
                    <"$TMP/srcfiles.txt" 2>/dev/null | head -1 || true)"
            fi
            if [[ -n "$src_hit" ]]; then
                echo "INLINED: $s（源码存在，dcc 产物无此符号，计 0）"
                # 把该符号的 MISSING 行改写为 INLINED，帧记 0；其余行原样保留。
                awk -F'\t' -v OFS='\t' -v s="$s" '$2 == s { $6 = "INLINED" } { print }' \
                    "$TMP/rows.tsv" >"$TMP/rows.new" && mv "$TMP/rows.new" "$TMP/rows.tsv"
            else
                if [[ "$ALLOW_MISSING" == "1" && "$STRICT" != "1" ]]; then
                    note_skip "$s（源码与 dcc 产物都读不到；--allow-missing 降级）"
                else
                    bad "符号 $s 源码与 dcc 产物都读不到（FAIL）"
                fi
                MISSING_UNRESOLVED=$((MISSING_UNRESOLVED + 1))
            fi
        done
    fi
fi

# 逐栈汇总（未去重）。
: >"$TMP/sums.tsv"
awk -F'\t' '
    $6 == "OK" || $6 == "INLINED" { sum[$1] += $4; n[$1]++; if ($5 == 1) vla[$1]++ }
    $6 == "MISSING" { missing[$1]++ }
    END {
        for (s in sum) printf "%s\t%d\t%d\t%d\n", s, sum[s], n[s], vla[s] + 0
        for (s in missing) printf "%s\tMISSING\t0\t0\n", s
    }' "$TMP/rows.tsv" | sort >"$TMP/sums.tsv"

echo "-- 静态帧和（未去重，objdump 口径）"
while IFS=$'\t' read -r stack sum n vla; do
    if [[ ! "$sum" =~ ^[0-9]+$ ]]; then
        echo "  $stack: 未解析（该栈有符号既不在源码也不在产物中）"
        continue
    fi
    echo "  $stack: ${sum} B（$n 帧，VLA $vla）"
    if [[ "$stack" == "task" && "$CALIB" =~ ^[0-9]+$ ]]; then
        echo "    与报告标定 ${CALIB} B 的差：$((sum - CALIB)) B（口径不同，仅记录）"
    fi
done <"$TMP/sums.tsv"

# 预算判定只在清单状态为 MEASURED 且没有 GAP 时生效。
HAS_GAP=0
grep -q '^# GAP:' "$CHAIN" && HAS_GAP=1
if [[ "$STATUS" != "MEASURED" ]]; then
    if [[ "$STRICT" == "1" ]]; then
        bad "链清单状态为 ${STATUS:-UNKNOWN}（不是 MEASURED），STRICT=1"
    else
        note_skip "链清单状态为 ${STATUS:-UNKNOWN}；未在真实 vmlinux 上采集，预算判定跳过"
    fi
elif [[ "$HAS_GAP" == "1" ]]; then
    if [[ "$STRICT" == "1" ]]; then
        bad "链清单仍有 GAP（报告省略段未补齐），STRICT=1"
    else
        note_skip "链清单仍有 GAP（报告 §8.6 省略段未补齐），预算判定跳过"
    fi
elif [[ "$MISSING_UNRESOLVED" -gt 0 ]]; then
    if [[ "$ALLOW_MISSING" == "1" ]]; then
        note_skip "--allow-missing 有 $MISSING_UNRESOLVED 个未解析符号，总和残缺，预算判定跳过"
    else
        note_skip "有 $MISSING_UNRESOLVED 个未解析符号，总和残缺，预算判定跳过（已 FAIL）"
    fi
else
    while IFS=$'\t' read -r stack sum n vla; do
        [[ "$sum" =~ ^[0-9]+$ ]] || continue
        case "$stack" in
            task)
                if [[ -n "$BUDGET_TASK" && "$sum" -gt "$BUDGET_TASK" ]]; then
                    bad "task 栈未去重总和 ${sum} B > 预算 ${BUDGET_TASK} B"
                else
                    ok "task 栈未去重总和 ${sum} B ≤ 预算 ${BUDGET_TASK:-?} B"
                fi ;;
            ist)
                if [[ -n "$BUDGET_IST" && "$sum" -gt "$BUDGET_IST" ]]; then
                    bad "IST 栈未去重总和 ${sum} B > 预算 ${BUDGET_IST} B"
                else
                    ok "IST 栈未去重总和 ${sum} B ≤ 预算 ${BUDGET_IST:-?} B"
                fi ;;
        esac
    done <"$TMP/sums.tsv"
    # 冻结基线（stack_chain.json）只在它自己也是 MEASURED 时参与 ratchet。
    if [[ -f "$BASELINE" ]]; then
        base_status="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("status",""))' "$BASELINE" 2>/dev/null || true)"
        if [[ "$base_status" == "MEASURED" ]]; then
            cur_task="$(awk -F'\t' '$1 == "task" { print $2 }' "$TMP/sums.tsv")"
            base_task="$(python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print((d.get("sums") or {}).get("task",{}).get("sum",0))' "$BASELINE" 2>/dev/null || echo 0)"
            if [[ "$cur_task" =~ ^[0-9]+$ && "$base_task" =~ ^[0-9]+$ && "$base_task" -gt 0 ]]; then
                if (( cur_task * 100 > base_task * 101 )); then
                    bad "task 栈总和 ${cur_task} B > 冻结基线 ${base_task} B × 1.01"
                else
                    ok "task 栈总和 ${cur_task} B ≤ 冻结基线 ${base_task} B × 1.01"
                fi
            fi
        else
            note_skip "栈链基线状态为 ${base_status:-UNKNOWN}，不参与 ratchet"
        fi
    fi
fi

if [[ "$MODE" == "write" ]]; then
    python3 - "$TMP/rows.tsv" "$TMP/sums.tsv" "$BASELINE" "$STATUS" "$CALIB" \
        "$DCC_VMLINUX_SHA" "$DCC_BIN_SHA" "$DCC_TREE" "$GCC_TREE" "$CHAIN" "$CONFIG_SHA" \
        "$DCC_BIN" "$ALLOW_MISSING" <<'PY'
import json, os, sys
(rows, sums, out, status, calib, vsha, dsha, dcc_tree, gcc_tree, chain, csha,
 dcc_bin, allow_missing) = sys.argv[1:]
detail = {}
with open(rows) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) != 6:
            continue
        stack, sym, cands, frame, vla, st = p
        detail.setdefault(stack, []).append({
            "symbol": sym, "candidates": int(cands), "frame": int(frame),
            "vla": int(vla), "status": st,
        })
measured = {}
with open(sums) as f:
    for line in f:
        p = line.rstrip("\n").split("\t")
        if len(p) != 4:
            continue
        measured[p[0]] = {"sum": int(p[1]), "frames": int(p[2]), "vla": int(p[3])}
is_meas = status == "MEASURED"
data = {
    "schema": 1,
    "status": status,
    "generated_at": os.popen("date -Is").read().strip(),
    "chain_file": chain,
    "dcc_tree": dcc_tree,
    "gcc_tree": gcc_tree,
    "vmlinux_sha256": vsha,
    "dcc_sha256": dsha,
    "dcc_bin": dcc_bin,
    "allow_missing": allow_missing == "1",
    "config_sha256": csha,
    "calibration_task_sum": int(calib) if calib.isdigit() else None,
    "calibration_source": "docs/dcc-kernel-build-verify-report.md §8.6/§8.7",
    "metric": "undeduplicated static frames via objdump -d --disassemble=<sym>",
    "sums": measured if is_meas else None,
    "diagnostic_partial_sums": measured,
    "frames": detail,
    "note": None if is_meas else "PLACEHOLDER：未在真实 vmlinux 上采集，sums 不作为基线",
}
with open(out, "w") as f:
    json.dump(data, f, indent=2, sort_keys=True)
    f.write("\n")
print("wrote", out)
PY
    if [[ "$fail" -gt 0 ]]; then
        bad "栈链基线未完整写入（见上面的 FAIL）"
    elif [[ "$STATUS" == "MEASURED" ]]; then
        ok "栈链基线写入 $BASELINE"
    else
        note_skip "已写 PLACEHOLDER $BASELINE（无可用测量值，禁止当基线用）"
    fi
fi

echo "== summary: $pass passed, $skip skipped, $fail failed"
[[ "$fail" == 0 ]]
