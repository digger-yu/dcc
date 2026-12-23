#!/usr/bin/env bash
# 把某个函数的帧访存按来源分桶：变量家 / 表达式临时槽 / 其它帧带。
#
# 背景：`docs/design/arch-perf-refactor-plan.md` §10.1 记了 `move` 有 37 次帧访存，但「37」本身不说明
# 是变量家没分配到寄存器，还是表达式求值在反复落栈。本脚本把两个真源对起来：
#   1) 编译器 `DCC_TEMP_BUCKET_DUMP=1` / `DCC_VAR_DUMP=1` / `DCC_FRAME_DUMP=<fn>`
#      打印的 TEMPSLOT / VAR 精确偏移；
#   2) `objdump -d` 里该函数所有 `[r13+off]` 形式的操作数。
#
# 用法: bash scripts/probes/temp_access_buckets.sh <source.c> <function> [dcc flags...]
# 输出: TSV —— func / total / varslot / tempslot / other / var_slots / temp_slots
# 只读诊断：不改产物、不参与门禁。
set -euo pipefail

src=${1:?usage: temp_access_buckets.sh <source.c> <function> [flags...]}
fn=${2:?function name}
shift 2

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

DCC_FRAME_DUMP="$fn" DCC_VAR_DUMP=1 DCC_TEMP_BUCKET_DUMP=1 \
    "${DCC:-dcc}" "$@" -c -o "$work/out.o" "$src" 2>"$work/dump.txt"

objdump -d "$work/out.o" >"$work/dis.txt"

awk -v fn="$fn" '
    /^TEMPSLOT / && $2 == fn {
        for (i = 1; i <= NF; i++) if ($i ~ /^off=/) {
            split($i, a, "="); temp[sprintf("-0x%x", substr(a[2], 2) + 0)] = 1
        }
        next
    }
    /^VAR / && $2 == fn {
        for (i = 1; i <= NF; i++) if ($i ~ /^off=/) {
            split($i, a, "="); var[sprintf("-0x%x", substr(a[2], 2) + 0)] = 1
        }
        next
    }
    FNR == NR { next }
    {
        # 函数体：从 "<fn>:" 到下一个空行（objdump 的函数边界）
        if ($0 ~ "<" fn ">:") { inside = 1; next }
        if (inside && $0 ~ /^$/) { inside = 0 }
        if (!inside) next
        line = $0
        while (match(line, /-0x[0-9a-f]+\(%r13\)/)) {
            key = substr(line, RSTART, RLENGTH)
            sub(/\(%r13\)$/, "", key)
            total++
            if (key in var) varslot++
            else if (key in temp) tempslot++
            else other++
            line = substr(line, RSTART + RLENGTH)
        }
    }
    END {
        for (o in var) nv++
        for (o in temp) nt++
        printf "func\ttotal\tvarslot\ttempslot\tother\tvar_slots\ttemp_slots\n"
        printf "%s\t%d\t%d\t%d\t%d\t%d\t%d\n", fn, total+0, varslot+0, tempslot+0, other+0, nv+0, nt+0
    }
' "$work/dump.txt" "$work/dis.txt"
