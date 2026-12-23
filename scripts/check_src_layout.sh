#!/usr/bin/env bash
# scripts/check_src_layout.sh -- src/ 目录归位与行数门禁。
#
# 规则:
#   1. src/ 根目录只允许 lib.rs 与 main.rs。
#   2. 源码读取型脚本的物理路径必须存在（opt 目录、cli config、debug 白名单）。
#   3. 本次重构涉及的模块目录内单个 .rs 文件不得超过 5000 行。
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$REPO_ROOT"

fail=0
err() { echo "check_src_layout: $*" >&2; fail=1; }

# 1. root flat files
while IFS= read -r f; do
    base="${f#src/}"
    case "$base" in
        lib.rs|main.rs) ;;
        *) err "src/ 根目录出现非入口文件: $f" ;;
    esac
done < <(find src -maxdepth 1 -type f -name '*.rs' | sort)

# 2. known source-reading paths
[ -d src/optimize/opt ] || err "缺少 src/optimize/opt 目录"
[ -f src/session/cli/config.rs ] || err "缺少 src/session/cli/config.rs"
if [ -f scripts/debug_key_allowlist.txt ]; then
    while read -r path _rest; do
        [ -z "$path" ] && continue
        case "$path" in \#*) continue ;; esac
        [ -f "$path" ] || err "debug_key_allowlist 路径不存在: $path"
    done < scripts/debug_key_allowlist.txt
fi

# 3. line cap for refactored module trees
for d in \
    src/frontend/parser src/frontend/preproc src/frontend/const_eval \
    src/frontend/semantics src/frontend/ast \
    src/optimize/opt src/optimize/loop_opt src/optimize/implicit_builtins \
    src/ir src/session/debug src/session/sanitizer src/session/cli src/session/driver; do
    [ -d "$d" ] || { err "缺少重构目录: $d"; continue; }
    while IFS= read -r f; do
        n=$(wc -l < "$f")
        if [ "$n" -gt 5000 ]; then
            err "行数超限 ($n > 5000): $f"
        fi
    done < <(find "$d" -type f -name '*.rs' | sort)
done

if [ "$fail" -ne 0 ]; then
    echo "check_src_layout: FAIL" >&2
    exit 1
fi
echo "check_src_layout: OK"
