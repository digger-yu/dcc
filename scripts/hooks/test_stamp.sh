#!/usr/bin/env bash
# cargo test 结论复用。
#
# 背景：提交前手动跑一遍全量测试，pre-commit 又跑一遍同一个命令，同一份代码
# 测两次。「内容指纹」把「跑过且全部通过」的结论记在 .git/ 下，工作区内容
# 不变就直接复用。
#
# 用法：
#   scripts/hooks/test_stamp.sh run     跑全量门禁测试，成功后写戳记
#   scripts/hooks/test_stamp.sh check   命中 exit 0（静默），否则 exit 1 并说明原因
#   scripts/hooks/test_stamp.sh key     打印当前指纹（排障用）
#   scripts/hooks/test_stamp.sh clear   删除戳记
#
# 指纹覆盖：工作区全部已跟踪文件的内容 + 未跟踪的非忽略文件 + rustc/cargo
# 版本 + cargo 实际读取的环境覆盖 + 门禁命令本身。环境覆盖取
# RUSTFLAGS、CARGO_ENCODED_RUSTFLAGS、CARGO_TARGET_DIR、CARGO_BUILD_TARGET、
# RUSTC、RUSTC_WRAPPER、RUSTC_WORKSPACE_WRAPPER、RUST_MIN_STACK、
# RUST_TEST_THREADS，以及已导出的 CARGO_PROFILE_* 与
# CARGO_TARGET_<triple>_{RUSTFLAGS,LINKER,RUNNER}。
# 因此「改了代码」「换了工具链/编译器」「换了 profile 或目标」「换了门禁命令」
# 都会让戳记失效。
#
# 环境变量：
#   PRECOMMIT_NO_TEST_CACHE=1  禁用复用，强制真跑
#   DCC_TEST_GATE_CMD=...      换掉门禁命令（仅自测用；指纹里带命令本身，
#                              换命令不会伪造出真实门禁的戳记）
set -uo pipefail

# v2：指纹纳入 cargo 实际读取的编译器/目标/profile 覆盖（RUSTC、
# CARGO_ENCODED_RUSTFLAGS、CARGO_BUILD_TARGET、CARGO_PROFILE_* 等）。
# 组成变了，旧戳记必须作废，所以版本号必须升。
CACHE_VERSION=2

REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
    echo "test_stamp: 不在 git 仓库里" >&2
    exit 2
}
cd "$REPO_ROOT" || exit 2

STAMP="$REPO_ROOT/.git/precommit-cargo-test.stamp"
GATE_CMD="${DCC_TEST_GATE_CMD:-cargo test --release}"

# 工作区内容指纹：逐文件 sha256，缺文件也记一笔（删除同样是变化）。
#
# 路径先统一排序再哈希，让指纹只取决于「有哪些文件、内容是什么」，与文件
# 是否已被 git 跟踪无关。否则 `git add` 一个新增文件就会改变列表顺序，
# 使提交瞬间的戳记失效——首次提交新脚本时正好会撞上这一点。
tree_hash() {
    {
        git ls-files -z
        git ls-files -z --others --exclude-standard
    } | sort -z | while IFS= read -r -d '' f; do
        if [[ -f "$f" ]]; then
            sha256sum -- "$f" 2>/dev/null
        else
            printf 'missing %s\n' "$f"
        fi
    done | sha256sum | awk '{print $1}'
}

stamp_key() {
    local tree tool env cmd key v
    tree=$(tree_hash) || return 1
    [[ -n "$tree" ]] || return 1
    tool=$(
        {
            rustc -Vv 2>/dev/null | sed -n '1,3p'
            cargo -V 2>/dev/null
        } | sha256sum | awk '{print $1}'
    ) || return 1
    env=$(
        {
            printf 'RUSTFLAGS=%s\n' "${RUSTFLAGS:-}"
            printf 'CARGO_ENCODED_RUSTFLAGS=%s\n' "${CARGO_ENCODED_RUSTFLAGS:-}"
            printf 'CARGO_TARGET_DIR=%s\n' "${CARGO_TARGET_DIR:-}"
            printf 'CARGO_BUILD_TARGET=%s\n' "${CARGO_BUILD_TARGET:-}"
            printf 'RUSTC=%s\n' "${RUSTC:-}"
            printf 'RUSTC_WRAPPER=%s\n' "${RUSTC_WRAPPER:-}"
            printf 'RUSTC_WORKSPACE_WRAPPER=%s\n' "${RUSTC_WORKSPACE_WRAPPER:-}"
            printf 'RUST_MIN_STACK=%s\n' "${RUST_MIN_STACK:-}"
            printf 'RUST_TEST_THREADS=%s\n' "${RUST_TEST_THREADS:-}"
            # 按目标 / 按 profile 的覆盖无法枚举，把已导出的相关项全扫一遍。
            while IFS= read -r v; do
                printf '%s=%s\n' "$v" "${!v}"
            done < <(compgen -e |
                grep -E '^(CARGO_PROFILE_[A-Za-z0-9_]+|CARGO_TARGET_[A-Za-z0-9_]+_(RUSTFLAGS|LINKER|RUNNER))$' |
                sort)
        } | sha256sum | awk '{print $1}'
    ) || return 1
    cmd=$(printf '%s\n' "$GATE_CMD" | sha256sum | awk '{print $1}') || return 1
    key=$(
        printf '%s|%s|%s|%s|%s\n' \
            "$CACHE_VERSION" "$tree" "$tool" "$env" "$cmd" \
            | sha256sum | awk '{print $1}'
    ) || return 1
    # 空 key 会与空戳记互相「匹配」，必须挡在写/读之前。
    [[ -n "$key" ]] || return 1
    printf '%s\n' "$key"
}

cmd_check() {
    if [[ -n "${PRECOMMIT_NO_TEST_CACHE:-}" ]]; then
        echo "test_stamp: 缓存被 PRECOMMIT_NO_TEST_CACHE 禁用" >&2
        return 1
    fi
    if [[ ! -f "$STAMP" ]]; then
        echo "test_stamp: 没有戳记，需要真跑一次" >&2
        return 1
    fi
    local key have
    key=$(stamp_key) || {
        echo "test_stamp: 算不出指纹" >&2
        return 1
    }
    have=$(sed -n '1p' "$STAMP" 2>/dev/null)
    if [[ -z "$have" ]]; then
        echo "test_stamp: 戳记没有指纹行" >&2
        return 1
    fi
    if [[ "$have" != "$key" ]]; then
        echo "test_stamp: 工作区、工具链、环境或门禁命令已变化，戳记失效" >&2
        return 1
    fi
    return 0
}

cmd_record() {
    local key
    key=$(stamp_key) || {
        echo "test_stamp: 算不出指纹，不写戳记" >&2
        return 1
    }
    {
        printf '%s\n' "$key"
        printf 'gate=%s\n' "$GATE_CMD"
        printf 'tree=%s\n' "$(tree_hash)"
        printf '%s\n' "$(date -Is)"
    } >"$STAMP.tmp" && mv "$STAMP.tmp" "$STAMP"
}

cmd_run() {
    echo "test_stamp: 运行全量测试（$GATE_CMD）" >&2
    if ! $GATE_CMD; then
        echo "test_stamp: 测试未通过，不写戳记" >&2
        return 1
    fi
    cmd_record || return 1
    echo "test_stamp: 已记录戳记，同内容的后续提交可直接复用" >&2
    return 0
}

case "${1:-}" in
    run) cmd_run ;;
    check) cmd_check ;;
    key) stamp_key ;;
    clear) rm -f "$STAMP"; echo "test_stamp: 戳记已删除" >&2 ;;
    *)
        echo "用法: $0 {run|check|key|clear}" >&2
        exit 2
        ;;
esac
