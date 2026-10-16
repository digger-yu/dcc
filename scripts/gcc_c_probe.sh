#!/usr/bin/env bash
# Probe: compile GCC 15.3.0 C source files with dcc, collect failures.
# Usage: bash scripts/gcc_c_probe.sh [--component=NAME] [--top=N] [--JOBS=1]
#   NAME: all | libiberty | fixincludes | libatomic | libbacktrace | tools
#   N: max failures to show (default: 20)

set -u

DCC=/root/dcc/target/release/dcc
GCC_SRC=/root/gcc-15.3.0
OUT_DIR=/root/dcc/.work_tmp/gcc_c_probe
RESULT_FILE="$OUT_DIR/results.tsv"
ERR_DIR="$OUT_DIR/errs"

COMPONENT="all"
TOP=20
JOBS=1
TIMEOUT=90

for arg in "$@"; do
  case "$arg" in
    --component=*) COMPONENT="${arg#--component=}" ;;
    --top=*)       TOP="${arg#--top=}" ;;
    --JOBS=*)      JOBS="${arg#--JOBS=}" ;;
  esac
done

mkdir -p "$OUT_DIR" "$ERR_DIR"
: > "$RESULT_FILE"

# --- per-component include/define setup ---------------------------------------

make_flags_libiberty() {
  echo "-DHAVE_CONFIG_H -I $GCC_SRC/build/libiberty -I $GCC_SRC/include -I $GCC_SRC/libiberty"
}

make_flags_fixincludes() {
  echo "-DHAVE_CONFIG_H -I $GCC_SRC/build/fixincludes -I $GCC_SRC/include -I $GCC_SRC/fixincludes"
}

make_flags_libatomic() {
  echo "-DHAVE_CONFIG_H -I $GCC_SRC/build/x86_64-pc-linux-gnu/libatomic/include -I $GCC_SRC/libatomic -I $GCC_SRC/include"
}

make_flags_libbacktrace() {
  echo "-DHAVE_CONFIG_H -I $GCC_SRC/build/libbacktrace -I $GCC_SRC/libbacktrace -I $GCC_SRC/include"
}

make_flags_tools() {
  # libcody and other misc tools
  echo "-I $GCC_SRC/include -I /usr/include"
}

# --- probe one file -----------------------------------------------------------

probe_file() {
  local src="$1" flags="$2" tag="$3"
  local rel="${src#$GCC_SRC/}"
  local logfile="$ERR_DIR/${tag}_$(echo "$rel" | tr '/' '_').log"
  local objfile="/tmp/probe_$$.o"

  local out
  local ret=0
  out=$(timeout ${TIMEOUT}s bash -c \
    "ulimit -v 4000000; exec $DCC -c -o $objfile $flags '$src'" 2>&1) || ret=$?

  if [[ $ret -eq 124 ]]; then
    echo -e "TIMEOUT\t$tag\t$rel" >> "$RESULT_FILE"
    echo "TIMEOUT" > "$logfile"
  elif [[ $ret -ne 0 ]]; then
    echo -e "FAIL\t$tag\t$rel" >> "$RESULT_FILE"
    echo "$out" > "$logfile"
  else
    echo -e "OK\t$tag\t$rel" >> "$RESULT_FILE"
  fi
  rm -f "$objfile"
}

# --- collect file lists -------------------------------------------------------

collect_libiberty() {
  find "$GCC_SRC/libiberty" -maxdepth 1 -name '*.c' \
    ! -name '*test*' ! -name '*instrumented*' | sort
}

collect_fixincludes() {
  find "$GCC_SRC/fixincludes" -maxdepth 1 -name '*.c' | sort
}

collect_libatomic() {
  find "$GCC_SRC/libatomic" -name '*.c' \
    -path '*/config/x86/*' -o -path '*/config/posix/*' \
    -o -name 'fence.c' -o -name 'init.c' -o -name 'g*.c' \
    -o -name 'cas_n.c' -o -name 'exch_n.c' \
    | grep -v '/fetch-update/' | grep -v '/free.c' | sort -u
}

collect_libbacktrace() {
  find "$GCC_SRC/libbacktrace" -maxdepth 1 -name '*.c' \
    ! -name '*test*' | sort
}

collect_tools() {
  find "$GCC_SRC/gcc" -maxdepth 2 -name '*.c' \
    -not -path '*/testsuite/*' -not -path '*/config/*' \
    -not -path '*/ada/*' -not -path '*/m2/*' \
    | sort
}

# --- main loop -----------------------------------------------------------------

run_component() {
  local tag="$1"
  local files_func="$2"
  local flags_func="$3"

  echo "=== probing component: $tag ===" >&2
  local flags
  flags=$($flags_func)
  local ok=0 fail=0 timeout=0

  while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    probe_file "$f" "$flags" "$tag"
    local rel="${f#$GCC_SRC/}"
    local status
    status=$(tail -1 "$RESULT_FILE" | cut -f1)
    case "$status" in
      OK)     ok=$((ok+1)) ;;
      TIMEOUT) timeout=$((timeout+1)) ;;
      FAIL)   fail=$((fail+1)) ;;
    esac
  done < <($files_func)

  echo "  $tag: OK=$ok FAIL=$fail TIMEOUT=$timeout" >&2
}

case "$COMPONENT" in
  libiberty)    run_component libiberty    collect_libiberty    make_flags_libiberty ;;
  fixincludes)  run_component fixincludes  collect_fixincludes  make_flags_fixincludes ;;
  libatomic)    run_component libatomic    collect_libatomic    make_flags_libatomic ;;
  libbacktrace) run_component libbacktrace collect_libbacktrace make_flags_libbacktrace ;;
  tools)        run_component tools        collect_tools        make_flags_tools ;;
  all|*)
    run_component libiberty    collect_libiberty    make_flags_libiberty
    run_component fixincludes  collect_fixincludes  make_flags_fixincludes
    run_component libbacktrace collect_libbacktrace make_flags_libbacktrace
    ;;
esac

# --- report -------------------------------------------------------------------

echo ""
echo "=== Summary ==="
total=$(wc -l < "$RESULT_FILE")
oks=$(grep -cP '^OK' "$RESULT_FILE" || true)
fails=$(grep -cP '^FAIL' "$RESULT_FILE" || true)
tos=$(grep -cP '^TIMEOUT' "$RESULT_FILE" || true)
echo "Total=$total OK=$oks FAIL=$fails TIMEOUT=$tos"

if [[ $fails -gt 0 ]]; then
  echo ""
  echo "=== First $TOP failures (by component) ==="
  grep -P '^FAIL' "$RESULT_FILE" | head -n "$TOP" | while IFS=$'\t' read -r st tag rel; do
    logfile="$ERR_DIR/${tag}_$(echo "$rel" | tr '/' '_').log"
    echo ""
    echo "--- FAIL [$tag] $rel ---"
    head -5 "$logfile" 2>/dev/null || echo "(no log)"
  done
fi
