#!/usr/bin/env bash
# scripts/check_debug_key_census.sh —— Debug-key 静态普查门（W09）。
#
# 扫描范围：src/**/*.rs 里的 `format!("{:?}"` / `format!("{:#?}"`。
# 目的不是消灭 Debug 格式化，而是强制「新增一处就解释一处」：任何不在豁免范围内
# 的命中必须在 scripts/debug_key_allowlist.txt 登记「键 + 理由 + 到期条件」。
#
# 默认豁免（写死在脚本里，不进 allowlist）：
#   * 同一行内出现 debug_assert! / panic! / Diagnostic（诊断文本展示）；
#   * C++ 解析器的诊断文本（src/cpp/parser.rs：token/类型展示，非优化热路径）；
#   * 注释行（`//`、`/*`、`*` 开头）；
#   * 测试文件（*tests.rs、*_test.rs、路径含 /tests/）；
#   * `#[cfg(test)] mod ...` 模块内部。
#
# 键设计（**不用行号**，允许行号漂移）：
#   key = `sha256:<16 位十六进制>` —— 匹配行内容（去掉首尾空白）的 sha256 前 16 位；
#   或 key = `pattern:<无空白字面量>` —— 该字面量出现在匹配行内即算登记。
# 理由：行号在插入/删除一行后立刻失效，会产生大量假失败（门禁被绕过）；
# 内容哈希只在**真的改了这句话**时才要求重新登记，正好等于「新增/改动一处解释一处」。
# 同一文件内两份内容完全相同的命中共享一个 key，这是可接受的（解释一样）。
#
# 登记格式（见 scripts/debug_key_allowlist.txt）：
#   <相对路径>  <sha256:...|pattern:...>  <理由>  || <到期条件>
#
# 已登记但本轮不再命中的 key 打印 `WARN: 登记已过期`（内容改了或代码删了），
# 不计失败；它只是提醒复核。真正未登记的命中才失败。
#
# 用法：
#   bash scripts/check_debug_key_census.sh          # 门禁
#   bash scripts/check_debug_key_census.sh --list   # 只打印未登记命中
#   STRICT_DEBUG_KEY=1 .../check_debug_key_census.sh  # 过期登记也算失败
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="${DCC_REPO:-$(cd "$SCRIPT_DIR/.." && pwd)}"
ALLOWLIST="${DEBUG_KEY_ALLOWLIST:-$SCRIPT_DIR/debug_key_allowlist.txt}"
SRC="$REPO/src"
STRICT="${STRICT_DEBUG_KEY:-0}"
TMP="$(mktemp -d /tmp/debug-key.XXXXXX)"
trap 'rm -rf "$TMP"' EXIT

LIST_ONLY=0
for a in "$@"; do
    case "$a" in
        --list) LIST_ONLY=1 ;;
        --help|-h) sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "未知参数：$a" >&2; exit 2 ;;
    esac
done

[[ -d "$SRC" ]] || { echo "FATAL: 缺 $SRC" >&2; exit 2; }

# 测试文件判定。
is_test_file() {
    case "$1" in
        */tests.rs|*/tests/*|*_test.rs|*/tests_*.rs) return 0 ;;
        *) return 1 ;;
    esac
}

# 生成文件的 #[cfg(test)] 模块行区间：<start>\t<end>。
ranges_for() {
    local file="$1" out="$2"
    awk '
        function brace_delta(s,   i, c, d) {
            d = 0
            for (i = 1; i <= length(s); i++) {
                c = substr(s, i, 1)
                if (c == "{") d++
                else if (c == "}") d--
            }
            return d
        }
        {
            line = $0
            if (pending && line ~ /(^|[^A-Za-z0-9_])mod[ \t]+[A-Za-z0-9_]+.*\{/) {
                in_test = 1
                test_depth = depth
                pending = 0
                start = NR
            }
            if (line ~ /#\[cfg\(test\)\]/) {
                pending = 1
                if (line ~ /(^|[^A-Za-z0-9_])mod[ \t]+[A-Za-z0-9_]+.*\{/) {
                    in_test = 1; test_depth = depth; start = NR; pending = 0
                }
            }
            depth += brace_delta(line)
            if (in_test && depth <= test_depth) {
                printf "%d\t%d\n", start, NR
                in_test = 0
            }
        }
        END { if (in_test) printf "%d\t%d\n", start, NR }
    ' "$file" >"$out"
}

in_test_module() { # $1=rel path $2=line
    local ranges="$TMP/ranges/$(echo "$1" | tr '/' '_')"
    [[ -f "$ranges" ]] || return 1
    awk -F'\t' -v l="$2" '$1 <= l && l <= $2 { found = 1 } END { exit !found }' "$ranges"
}

trim() { # echo stdin 去掉首尾空白
    local s
    read -r s || true
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s' "$s"
}

# ---- allowlist 解析：path|key -> 1，pattern 列表 path<TAB>literal -------------
declare -A ALLOW=()
declare -A SEEN=()
declare -a ALLOW_KEYS=()
declare -a PATTERNS=()
if [[ -f "$ALLOWLIST" ]]; then
    while IFS= read -r raw; do
        line="${raw%%||*}"                       # 丢掉到期条件（它可能带空格）
        [[ "$line" =~ ^[[:space:]]*# ]] && continue
        [[ "$line" =~ ^[[:space:]]*$ ]] && continue
        read -r path key rest <<<"$line"
        if [[ -z "${path:-}" || -z "${key:-}" || -z "${rest:-}" ]]; then
            echo "WARN: 无法解析的 allowlist 行（需要 路径 键 理由 || 到期条件）：$raw" >&2
            continue
        fi
        case "$key" in
            sha256:[0-9a-f][0-9a-f]*) ALLOW["$path|$key"]=1; ALLOW_KEYS+=("$path|$key") ;;
            pattern:?*) PATTERNS+=("$path"$'\t'"${key#pattern:}") ;;
            *) echo "WARN: allowlist 键必须以 sha256: 或 pattern: 开头：$raw" >&2 ;;
        esac
    done <"$ALLOWLIST"
fi

# ---- 收集候选 ---------------------------------------------------------------
mapfile -t hits < <(grep -rnE --include='*.rs' 'format!\("\{:(#)?\?\}"' "$SRC" || true)
mkdir -p "$TMP/ranges"
while IFS= read -r f; do
    [[ -n "$f" ]] || continue
    rel="${f#$REPO/}"
    ranges_for "$f" "$TMP/ranges/$(echo "$rel" | tr '/' '_')"
done < <(printf '%s\n' "${hits[@]}" | cut -d: -f1 | sort -u)

total=${#hits[@]}
exempt=0
allowed=0
unlisted=0
: >"$TMP/unlisted.txt"
for h in "${hits[@]}"; do
    path="${h%%:*}"; rest="${h#*:}"
    line="${rest%%:*}"; text="${rest#*:}"
    rel="${path#$REPO/}"
    if is_test_file "$rel"; then exempt=$((exempt + 1)); continue; fi
    # C++ 解析器的 format! 全部用于语法/类型诊断文本（Diagnostic 展示）。
    if [[ "$rel" == "src/cpp/parser.rs" ]]; then exempt=$((exempt + 1)); continue; fi
    if [[ "$text" == *"debug_assert!"* || "$text" == *"panic!"* || "$text" == *"Diagnostic"* ]]; then
        exempt=$((exempt + 1)); continue
    fi
    trimmed="$(printf '%s\n' "$text" | trim)"
    case "$trimmed" in
        //*|\**|/\**) exempt=$((exempt + 1)); continue ;;   # 注释行
    esac
    if in_test_module "$rel" "$line"; then exempt=$((exempt + 1)); continue; fi

    sha="$(printf '%s' "$trimmed" | sha256sum | cut -c1-16)"
    key_sha="$rel|sha256:$sha"
    matched=0
    if [[ -n "${ALLOW[$key_sha]:-}" ]]; then
        SEEN["$key_sha"]=1; matched=1
    else
        for p in "${PATTERNS[@]}"; do
            ppath="${p%%$'\t'*}"; plit="${p#*$'\t'}"
            if [[ "$ppath" == "$rel" && "$trimmed" == *"$plit"* ]]; then
                SEEN["$ppath|pattern:$plit"]=1; matched=1; break
            fi
        done
    fi
    if [[ "$matched" == "1" ]]; then
        allowed=$((allowed + 1))
        continue
    fi
    unlisted=$((unlisted + 1))
    echo "$rel:$line: $trimmed  [key sha256:$sha]" >>"$TMP/unlisted.txt"
done

# 已登记但本轮未命中的键：内容改了/代码删了。默认只告警，STRICT 下算失败。
stale=0
for k in "${ALLOW_KEYS[@]}"; do
    [[ -n "${SEEN[$k]:-}" ]] && continue
    stale=$((stale + 1))
    echo "WARN: 登记已过期（本轮无内容匹配）：$k"
done

echo "== debug-key census: total=$total exempt=$exempt allowlisted=$allowed unlisted=$unlisted stale=$stale"
if [[ "$unlisted" -gt 0 ]]; then
    echo "未登记的 Debug 格式化命中："
    sed 's/^/  /' "$TMP/unlisted.txt"
    echo
    echo "在 $ALLOWLIST 里按下面格式登记（路径 键 理由 || 到期条件）："
    echo "  例: src/foo.rs  sha256:<16hex>  存量 debug 格式化，随 W12 原地化移除  || W12 合入后复核；最迟 C9 收官"
    exit 1
fi
if [[ "$stale" -gt 0 && "$STRICT" == "1" ]]; then
    echo "FAIL: 有 $stale 条过期登记（STRICT_DEBUG_KEY=1）"
    exit 1
fi
[[ "$LIST_ONLY" == "1" ]] || echo "PASS: 所有 Debug 格式化命中都在豁免范围或 allowlist 中"
