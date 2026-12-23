#!/usr/bin/env bash
# scripts/opt/mir_coverage_scoreboard.sh — P0 MIR acceptance / dynamic coverage scoreboard
#
# Usage:
#   DCC_MIR=1 DCC_MIR_STATS=1 dcc ... 2>mir.log
#   bash scripts/opt/mir_coverage_scoreboard.sh mir.log
#   bash scripts/opt/mir_coverage_scoreboard.sh mir.log --callgrind callgrind.out
#
# The MIRSTAT lines emitted by the compiler are: 
#   MIRSTAT fn=<name> ok=<0|1> reason=<stage> us=<n>
# With --callgrind, functions listed in the callgrind output are intersected
# with accepted MIR functions to estimate dynamic instruction coverage
# (self Ir of accepted functions / total self Ir).

set -euo pipefail

if [[ $# -lt 1 ]]; then
    sed -n '2,14p' "$0"
    exit 2
fi

LOG="$1"; shift
CALLGRIND=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --callgrind)
            CALLGRIND="${2:?--callgrind needs a file}"
            shift 2
            ;;
        *)
            echo "unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ ! -f "$LOG" ]]; then
    echo "mir_coverage_scoreboard: log not found: $LOG" >&2
    exit 1
fi

awk '
/^MIRSTAT / {
    fn = ""; ok = ""; reason = "";
    for (i = 1; i <= NF; i++) {
        if ($i ~ /^fn=/) fn = substr($i, 4);
        else if ($i ~ /^ok=/) ok = substr($i, 4);
        else if ($i ~ /^reason=/) reason = substr($i, 8);
    }
    if (fn == "" || ok == "") next;
    total++;
    if (ok == "1") {
        accepted++;
        acc[fn] = 1;
    } else {
        rejected[reason]++;
    }
}
END {
    printf "MIR scoreboard: accepted=%d rejected=%d total=%d static_accept=%.1f%%\n",
        accepted, total - accepted, total,
        (total ? 100.0 * accepted / total : 0.0);
    for (r in rejected) printf "  reject[%s]=%d\n", r, rejected[r];
}
' "$LOG" | sort

if [[ -n "$CALLGRIND" ]]; then
    if [[ ! -f "$CALLGRIND" ]]; then
        echo "mir_coverage_scoreboard: callgrind file not found: $CALLGRIND" >&2
        exit 1
    fi
    awk -v logfile="$LOG" '
    BEGIN {
        while ((getline line < logfile) > 0) {
            if (line ~ /^MIRSTAT / && line ~ / ok=1 /) {
                n = split(line, a, /[ \t]+/);
                for (i = 1; i <= n; i++)
                    if (a[i] ~ /^fn=/) acc[substr(a[i], 4)] = 1;
            }
        }
    }
    /^fn=/ {
        # fn=(id) name or fn=(id)
        rest = substr($0, 4);
        if (rest ~ /^\([0-9]+\)/) {
            p = index(rest, ")");
            id = substr(rest, 1, p);
            name = substr(rest, p + 1);
            gsub(/^[ \t]+/, "", name);
            if (name != "") fn_name[id] = name;
        } else {
            id = "";
            name = rest;
            gsub(/^[ \t]+/, "", name);
        }
        cur = (id != "") ? fn_name[id] : name;
        skip_next = 0;
        next;
    }
    /^calls=/ { skip_next = 1; next; }
    /^[+\-*]?[0-9]+[ \t]+[0-9]+/ {
        if (skip_next) { skip_next = 0; next; }
        split($0, c, /[ \t]+/);
        # positions line then Ir count
        ir = c[2] + 0;
        if (ir > 0 && cur != "") {
            self_ir[cur] += ir;
            total_ir += ir;
        }
    }
    END {
        for (f in self_ir) if (acc[f]) acc_ir += self_ir[f];
        if (total_ir > 0)
            printf "MIR dynamic scoreboard: accepted_ir=%.0f total_ir=%.0f dynamic_coverage=%.2f%%\n",
                acc_ir, total_ir, 100.0 * acc_ir / total_ir;
        else
            printf "MIR dynamic scoreboard: no Ir records found\n";
    }
    ' "$CALLGRIND"
fi
