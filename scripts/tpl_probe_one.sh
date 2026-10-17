#!/bin/bash
# 用探针记录的真实 flags 复现单个 generator TU, 并把模板调试输出留在文件里。
set -u
SRC="${1:?src}"
LOG="${2:-/tmp/ga_trace.txt}"
cd /root/dcc
readarray -t F < .work_tmp/gcc-cpp-probe/generator/flags.txt
echo "flags: ${#F[@]} entries"
if [ -n "${EXTRA_ALL:-}" ]; then export DCC_TPL_DEBUG_ALL=1; fi
DCC_TPL_DEBUG=1 nice -n 19 ./target/release/dcc -c "${F[@]}" -o /tmp/genattr_trace.o "$SRC" 2>"$LOG"
echo "rc=$? trace_lines=$(wc -l < "$LOG")"
