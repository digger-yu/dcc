#!/usr/bin/env bash
# scripts/checks/repo_layout.sh -- 仓库目录归位与行数门禁。
#
# 规则:
#   1. src/ 根目录只允许 lib.rs 与 main.rs。
#   2. 源码读取型脚本的物理路径必须存在（opt 目录、cli config、debug 白名单）。
#   3. 本次重构涉及的模块目录内单个 .rs 文件不得超过 5000 行。
#   4. tests/ 顶层只允许 README.md 与目录；7 个独立 cargo target 位于
#      tests/targets/*.rs（Cargo.toml [[test]]），integration 壳位于
#      tests/integration/main.rs，共 8 个白名单 target。
#   5. scripts/ 顶层只允许 README.md 与约定领域目录。
#   6. scripts/README.md 必须索引 scripts/ 下全部文件（baselines 原始数据除外）。
#   7. docs/ 顶层只允许 README.md 与约定领域目录；docs/README.md 必须索引全部
#      文档；docs 内相对 .md 链接与仓库内 docs/ 引用必须指向存在的文件。
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
cd "$REPO_ROOT"

fail=0
err() { echo "repo_layout: $*" >&2; fail=1; }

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
if [ -f scripts/checks/debug_key_allowlist.txt ]; then
    while read -r path _rest; do
        [ -z "$path" ] && continue
        case "$path" in \#*) continue ;; esac
        [ -f "$path" ] || err "debug_key_allowlist 路径不存在: $path"
    done < scripts/checks/debug_key_allowlist.txt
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

# 4. tests/ target layout whitelist (tests/<name>/main.rs)
for t in \
    cpp_abi_gcc_cross_check disasm_snapshot errors g10_snapshot_baseline \
    perf_regression profile reproducibility; do
    [ -f "tests/targets/$t.rs" ] || err "缺少 tests target: tests/targets/$t.rs"
done
[ -f tests/integration/main.rs ] || err "缺少 integration 壳: tests/integration/main.rs"
while IFS= read -r f; do
    [ "${f##*/}" = README.md ] || err "tests/ 顶层出现未归位文件: $f"
done < <(find tests -maxdepth 1 -type f | sort)
while IFS= read -r f; do
    case "${f#tests/}" in
        integration/main.rs) ;;
        *) err "tests/ 出现白名单外 main.rs target: $f" ;;
    esac
done < <(find tests -mindepth 2 -maxdepth 2 -type f -name 'main.rs' | sort)
while IFS= read -r f; do
    case "${f#tests/}" in
        targets/cpp_abi_gcc_cross_check.rs|targets/disasm_snapshot.rs|targets/errors.rs|targets/g10_snapshot_baseline.rs|targets/perf_regression.rs|targets/profile.rs|targets/reproducibility.rs) ;;
        *) err "tests/targets/ 出现白名单外文件: $f" ;;
    esac
done < <(find tests/targets -maxdepth 1 -type f 2>/dev/null | sort)

# 5. scripts/ top-level whitelist
while IFS= read -r f; do
    case "${f#scripts/}" in
        README.md|baselines|build|checks|ci|cpp|fixtures|gcc|hooks|kernel|lib|opt|perf|probes|upstream) ;;
        *) err "scripts/ 顶层出现未归位条目: $f" ;;
    esac
done < <(find scripts -mindepth 1 -maxdepth 1 | sort)

# 6. scripts/README.md covers every delivered file (raw baselines data exempt)
if [ -f scripts/README.md ]; then
    while IFS= read -r f; do
        grep -qF -- "$f" scripts/README.md || err "scripts/README.md 未索引: $f"
    done < <(find scripts -type f ! -path 'scripts/baselines/*' ! -path 'scripts/README.md' ! -path '*/__pycache__/*' ! -name '*.pyc' | sort)
else
    err "缺少 scripts/README.md"
fi

# 7. docs/ layout, index, and link integrity
while IFS= read -r f; do
    case "${f#docs/}" in
        README.md|architecture|guides|reference|design|reports) ;;
        *) err "docs/ 顶层出现未归位条目: $f" ;;
    esac
done < <(find docs -mindepth 1 -maxdepth 1 | sort)

if [ -f docs/README.md ]; then
    while IFS= read -r f; do
        grep -qF -- "$f" docs/README.md || err "docs/README.md 未索引: $f"
    done < <(find docs -type f -name '*.md' ! -path 'docs/README.md' | sort)
else
    err "缺少 docs/README.md"
fi

while IFS= read -r f; do
    while IFS= read -r link; do
        case "$link" in
            http://*|https://*|mailto:*|\#*) continue ;;
            *.md) ;;
            *) continue ;;
        esac
        target="${link%%#*}"
        [ -z "$target" ] && continue
        case "$target" in
            /*) resolved="$target" ;;
            *) resolved="$(dirname "$f")/$target" ;;
        esac
        [ -f "$resolved" ] || err "docs 内链接失效: $f -> $link"
    done < <(grep -oE '\]\([^)]+\)' "$f" | sed -E 's/^\]\(//; s/\)$//' | sort -u)
done < <(find docs -type f -name '*.md' | sort)

while IFS= read -r ref; do
    [ -z "$ref" ] && continue
    # 已下线的历史文档在说明文字中被提及，不要求存在。
    case "$ref" in
        docs/cpp_test_naming_unification_plan.md) continue ;;
    esac
    [ -f "$ref" ] || err "引用了不存在的文档路径: $ref"
done < <(git grep -h -o -E 'docs/[A-Za-z0-9_./-]+\.md' -- . ':!docs/**' 2>/dev/null | sort -u)

if [ "$fail" -ne 0 ]; then
    echo "repo_layout: FAIL" >&2
    exit 1
fi
echo "repo_layout: OK"
