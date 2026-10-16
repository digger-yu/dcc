#!/usr/bin/env bash
# Probe: compile GCC 15.3.0 C++ (.cc) source files with dcc, collect failures.
# Usage: bash scripts/gcc_cpp_probe.sh [--component=NAME] [--top=N]
#   NAME: libcpp | gcc | all
#   N: max failures to show (default: 30)

set -u

DCC=/root/dcc/target/release/dcc
GCC_SRC=/root/gcc-15.3.0
OUT_DIR=/root/dcc/.work_tmp/gcc_cpp_probe
RESULT_FILE="$OUT_DIR/results.tsv"
ERR_DIR="$OUT_DIR/errs"

COMPONENT="all"
TOP=30
TIMEOUT=120

for arg in "$@"; do
  case "$arg" in
    --component=*) COMPONENT="${arg#--component=}" ;;
    --top=*)       TOP="${arg#--top=}" ;;
  esac
done

mkdir -p "$OUT_DIR" "$ERR_DIR"
: > "$RESULT_FILE"

# --- flags per component ------------------------------------------------------

# libcpp flags: no config.h needed since we pass it via build/libcpp
cpp_flags_libcpp() {
  echo "-DHAVE_CONFIG_H -fno-exceptions -fno-rtti \
    -I $GCC_SRC/build/libcpp \
    -I $GCC_SRC/libcpp \
    -I $GCC_SRC/libcpp/include \
    -I $GCC_SRC/include"
}

# gcc/ compiler: many include dirs
cpp_flags_gcc() {
  echo "-DHAVE_CONFIG_H -DIN_GCC -DIN_GCC_FRONTEND \
    -fno-exceptions -fno-rtti \
    -I $GCC_SRC/build/gcc \
    -I $GCC_SRC/gcc \
    -I $GCC_SRC/include \
    -I $GCC_SRC/libcpp/include \
    -I $GCC_SRC/libcody \
    -I $GCC_SRC/libdecnumber \
    -I $GCC_SRC/libdecnumber/bid \
    -I $GCC_SRC/libbacktrace"
}

# c-family: same as gcc but no frontend define
cpp_flags_cfamily() {
  echo "-DHAVE_CONFIG_H -DIN_GCC -DIN_GCC_FRONTEND \
    -fno-exceptions -fno-rtti \
    -I $GCC_SRC/build/gcc \
    -I $GCC_SRC/gcc \
    -I $GCC_SRC/gcc/c-family \
    -I $GCC_SRC/include \
    -I $GCC_SRC/libcpp/include \
    -I $GCC_SRC/libcody \
    -I $GCC_SRC/libdecnumber \
    -I $GCC_SRC/libdecnumber/bid \
    -I $GCC_SRC/libbacktrace"
}

# --- probe one file -----------------------------------------------------------

probe_file() {
  local src="$1" flags="$2" tag="$3"
  local rel="${src#$GCC_SRC/}"
  local logfile="$ERR_DIR/${tag}_$(echo "$rel" | tr '/' '_').log"
  local objfile="/tmp/probe_cpp_$$.o"

  local out
  local ret=0
  out=$(timeout ${TIMEOUT}s bash -c \
    "ulimit -v 4000000; exec $DCC -c -x c++ -std=gnu++17 -o $objfile $flags '$src'" 2>&1) || ret=$?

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

# --- file collectors ----------------------------------------------------------

collect_libcpp() {
  find "$GCC_SRC/libcpp" -maxdepth 1 -name '*.cc' | sort
}

collect_gcc() {
  # top-level gcc/ *.cc only (not subdirs - those need per-subdir flags)
  find "$GCC_SRC/gcc" -maxdepth 1 -name '*.cc' | sort
}

collect_cfamily() {
  find "$GCC_SRC/gcc/c-family" -maxdepth 1 -name '*.cc' | sort
}

# --- main ---------------------------------------------------------------------

run_component() {
  local tag="$1" files_func="$2" flags_func="$3"
  echo "=== probing: $tag ===" >&2
  local flags
  flags=$($flags_func)
  local ok=0 fail=0 timeout=0

  while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    probe_file "$f" "$flags" "$tag"
    local status
    status=$(tail -1 "$RESULT_FILE" | cut -f1)
    case "$status" in
      OK)      ok=$((ok+1)) ;;
      TIMEOUT) timeout=$((timeout+1)) ;;
      FAIL)    fail=$((fail+1)) ;;
    esac
  done < <($files_func)

  echo "  $tag: OK=$ok FAIL=$fail TIMEOUT=$timeout" >&2
}

case "$COMPONENT" in
  libcpp)   run_component libcpp   collect_libcpp   cpp_flags_libcpp ;;
  gcc)      run_component gcc      collect_gcc      cpp_flags_gcc ;;
  cfamily)  run_component cfamily  collect_cfamily  cpp_flags_cfamily ;;
  all|*)
    run_component libcpp   collect_libcpp   cpp_flags_libcpp
    run_component gcc      collect_gcc      cpp_flags_gcc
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
  echo "=== Failure categories ==="
  # Group by first error message
  for f in $(grep -l '^error' "$ERR_DIR"/*.log 2>/dev/null | head -100); do
    first_err=$(grep -m1 '^error' "$f" | sed 's/[0-9]\+/N/g' | cut -c1-80)
    echo "$first_err"
  done | sort | uniq -c | sort -rn | head -20

  echo ""
  echo "=== First $TOP individual failures ==="
  grep -P '^FAIL' "$RESULT_FILE" | head -n "$TOP" | while IFS=$'\t' read -r st tag rel; do
    logfile="$ERR_DIR/${tag}_$(echo "$rel" | tr '/' '_').log"
    echo ""
    echo "--- FAIL [$tag] $rel ---"
    head -3 "$logfile" 2>/dev/null || echo "(no log)"
  done
fi
