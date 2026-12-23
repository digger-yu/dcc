#!/usr/bin/env bash
# scripts/opt/mir_fixture_acceptance.sh
# MIR fixture acceptance gate across -O0/-O1/-O2/-O3.
# Permanent exceptions: nested functions, alias/ifunc/target_clones, no-body,
# runtime VLA/VM types, user register-asm, C++ invoke/EH landing pads.
# Excluding those, acceptance must be >=95%; otherwise exit 1.
set -euo pipefail

ROOT="${DCC_REPO:-$(cd "$(dirname "$0")/../.." && pwd)}"
DCC="${DCC:-$ROOT/target/release/dcc}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
LEVELS="${MIR_ACCEPT_LEVELS:--O0 -O1 -O2 -O3}"
THRESHOLD="${MIR_ACCEPT_THRESHOLD:-95}"

if [ ! -x "$DCC" ]; then
  echo "mir_fixture_acceptance: missing dcc binary: $DCC" >&2
  exit 1
fi

TMP="$(mktemp -d "${TMPDIR:-/tmp}/mir-accept.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
LOG="$TMP/mirstat.log"
: > "$LOG"

FILES=()
while IFS= read -r -d '' f; do
  FILES+=("$f")
done < <(find "$ROOT/tests/fixtures/c" "$ROOT/tests/fixtures/opt" -type f -name '*.c' -print0 | sort -z)

if [ "${#FILES[@]}" -eq 0 ]; then
  echo "mir_fixture_acceptance: no fixture sources found" >&2
  exit 1
fi

export DCC TMP LOG
for opt in $LEVELS; do
  export OPT="$opt"
  printf '%s\0' "${FILES[@]}" |
    xargs -0 -n1 -P "$JOBS" bash -c '
      f="$1"
      out="$TMP/out.$$.$RANDOM.s"
      DCC_MIR=1 DCC_MIR_FALLBACK=1 DCC_MIR_STATS=1 "$DCC" -S "$OPT" "$f" -o "$out" \
        2>&1 >/dev/null | grep "^MIRSTAT " >> "$LOG" || true
      rm -f "$out"
    ' _
done

awk -v threshold="$THRESHOLD" '
  BEGIN {
    n_exc = split("nested-func alias ifunc-resolver target-clones no-body vla register-asm invoke eh-landing-pad", exc, " ");
    for (i = 1; i <= n_exc; i++) is_exc[exc[i]] = 1;
  }
  /^MIRSTAT / {
    total++;
    reason="";
    ok="";
    for (i = 1; i <= NF; i++) {
      if ($i ~ /^ok=/) ok = substr($i, 4);
      if ($i ~ /^reason=/) reason = substr($i, 8);
    }
    if (ok == "1") {
      accepted++;
    } else {
      rejected++;
      reasons[reason]++;
      if (is_exc[reason]) {
        excluded++;
      } else {
        bad++;
        bad_reasons[reason]++;
      }
    }
  }
  END {
    denom = total - excluded;
    if (denom <= 0) {
      print "mir_fixture_acceptance: no functions classified" > "/dev/stderr";
      exit 1;
    }
    rate = accepted * 100.0 / denom;
    printf "MIR fixture acceptance: accepted=%d rejected=%d excluded=%d total=%d\n",
           accepted, rejected, excluded, total;
    printf "Effective acceptance (excl. permanent exceptions): %.2f%% (%d/%d), threshold=%s%%\n",
           rate, accepted, denom, threshold;
    for (r in reasons) printf "  all reject reason[%s]=%d\n", r, reasons[r];
    for (r in bad_reasons) printf "  non-exception reject[%s]=%d\n", r, bad_reasons[r];
    if (rate + 1e-9 < threshold) {
      printf "mir_fixture_acceptance: FAIL (below %s%%)\n", threshold > "/dev/stderr";
      exit 1;
    }
    print "mir_fixture_acceptance: OK";
  }
' "$LOG"
