#!/usr/bin/env bash
# scripts/upstream/torture_stamp.sh — gcc.c-torture 全绿结论的戳记（读/写/校验）
#
# 用法:
#   scripts/upstream/torture_stamp.sh check          命中 exit 0，否则 exit 1 并说明原因
#   scripts/upstream/torture_stamp.sh key            打印当前指纹（排障用）
#   scripts/upstream/torture_stamp.sh write pass fail skip
#
# 为什么单独成一个脚本：戳记原先只由 .git/hooks/pre-commit 在「自己跑完一轮且
# 全绿」时写，于是同一套判据、同样的 LEVELS，手动跑 `scripts/upstream/torture_test.sh`
# 却写不出戳记 —— 提交时又白跑一遍 5 分钟。判据只有一份，写在同一个地方，
# 谁跑出来的绿都算数。
#
# 指纹覆盖：dcc 二进制、torture 套件工作树、harness 本体、跳过清单、汇编器/gcc
# 版本，以及 LEVELS。任何一项变了，旧结论作废。
#
# 环境变量:
#   DCC     — dcc 路径（默认 <repo>/target/release/dcc）
#   LEVELS  — 这次跑的档位（默认 "0 1 2 3"）
#   TORTURE_STAMP — 戳记路径（默认 <git-dir>/torture-pre-commit.stamp）
set -uo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DCC="${DCC:-$REPO_ROOT/target/release/dcc}"
LEVELS="${LEVELS:-0 1 2 3}"
GIT_DIR="$(git -C "$REPO_ROOT" rev-parse --git-dir 2>/dev/null || true)"
STAMP="${TORTURE_STAMP:-${GIT_DIR:-$REPO_ROOT/.git}/torture-pre-commit.stamp}"

# v3：指纹从钩子挪到这里（判据未变），戳记格式与 v2 相同。
# 版本号升一是为了让任何旧戳记作废 —— 生成它的代码路径已经换了。
CACHE_VERSION=3

stamp_key() {
    local dcc_hash suite_head suite_dirty harness_hash skip_hash tool_hash
    dcc_hash=$(sha256sum "$DCC" 2>/dev/null | awk '{print $1}')
    [[ -n "$dcc_hash" ]] || return 1
    suite_head=$(git -C "$REPO_ROOT/tests/gcc-torture" rev-parse HEAD 2>/dev/null) || return 1
    suite_dirty=$(git -C "$REPO_ROOT/tests/gcc-torture" status --porcelain 2>/dev/null \
        | sha256sum | awk '{print $1}')
    harness_hash=$(sha256sum "$REPO_ROOT/scripts/upstream/torture_test.sh" 2>/dev/null | awk '{print $1}')
    [[ -n "$harness_hash" ]] || return 1
    skip_hash=$(sha256sum "$REPO_ROOT/tests/skip/torture_skip.txt" 2>/dev/null | awk '{print $1}')
    tool_hash=$( { as --version 2>/dev/null | head -1
                   gcc --version 2>/dev/null | head -1; } | sha256sum | awk '{print $1}')
    printf '%s|%s|%s|%s|%s|%s|%s|%s\n' \
        "$CACHE_VERSION" "$dcc_hash" "$suite_head" "$suite_dirty" \
        "$harness_hash" "$skip_hash" "$tool_hash" "$LEVELS" | sha256sum | awk '{print $1}'
}

case "${1:-check}" in
    key)
        stamp_key
        ;;
    write)
        # 只在整轮全绿后调用：写一份「这套输入 + 这个 LEVELS = 零失败」的结论。
        key=$(stamp_key) || { echo "torture_stamp: 算不出指纹" >&2; exit 2; }
        {
            printf '%s\n' "$key"
            printf 'pass=%s fail=%s skip=%s\n' "${2:-0}" "${3:-0}" "${4:-0}"
            printf '%s\n' "$(date -Is)"
        } > "$STAMP.tmp" && mv "$STAMP.tmp" "$STAMP"
        ;;
    check)
        key=$(stamp_key) || { echo "torture_stamp: 算不出指纹"; exit 1; }
        if [[ ! -f "$STAMP" ]]; then
            echo "torture_stamp: 没有戳记（$STAMP）"; exit 1
        fi
        if [[ "$(sed -n '1p' "$STAMP")" != "$key" ]]; then
            echo "torture_stamp: 输入变了（dcc/套件/harness/跳过清单/LEVELS）"; exit 1
        fi
        exit 0
        ;;
    *)
        echo "用法: $0 [check|key|write pass fail skip]" >&2
        exit 2
        ;;
esac
