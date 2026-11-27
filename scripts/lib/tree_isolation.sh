#!/usr/bin/env bash
# scripts/lib/tree_isolation.sh —— 编译器身份铁律与两棵树配置一致性校验。
#
# 从 `runtime_closure.sh` 抽出（W01）：所有内核构建/门禁脚本共用同一份判据，
# 不允许各自拼 `make` 命令或各自解释「哪棵树能用 gcc」。
#
# 两个检查：
#   assert_tree_isolation   BUILD（dcc 树）与 GCC_BUILD（gcc 对照树）不得是同一目录，
#                           且两棵树都不得指向源码树。
#   assert_config_identity  两棵树的 `.config` 与 `include/generated/autoconf.h`
#                           sha256 必须相同（W01 新增）。
#
# 退出码（两个函数一致，调用方必须原样透传，不要 `|| true` 吞掉）：
#   0  ok，或「缺树/缺文件」且 STRICT!=1 时的 SKIP
#   3  缺树/缺文件且 STRICT=1（SKIP 升级为 FAIL）
#   4  同名文件 sha256 不一致（ALLOW_CONFIG_DRIFT=1 时降级为 0 + WARN）
#
# 用法（source 之后调用）：
#   source scripts/lib/tree_isolation.sh
#   assert_tree_isolation            # 读 $KERNEL_TREE/$KERNEL_DIR、$BUILD、$GCC_BUILD
#   assert_config_identity           # 同上，只比较 $BUILD 与 $GCC_BUILD
#
# 直接执行本文件时自检：两棵树都存在则跑一遍检查，否则打印 SKIP。
# STRICT=1 会把「缺树/缺文件」变成非零退出。
#
# 注意：Kconfig 会把编译器能力探测结果（CONFIG_CC_HAS_*、CONFIG_AS_* 等）写进
# `.config`，所以用 gcc 重新 `olddefconfig` 过的对照树通常**无法**与 dcc 树逐字节
# 相同。需要这类对照时用 ALLOW_CONFIG_DRIFT=1 降级为警告，并在报告里说明差异项。

# realpath -m 允许目标不存在（门禁需要在树尚未创建时也先判路径）。
assert_tree_isolation() {
    local src="${1:-${KERNEL_TREE:-${KERNEL_DIR:-}}}"
    local b="${2:-${BUILD:-}}"
    local g="${3:-${GCC_BUILD:-}}"
    [[ -n "$b" ]] || { echo "FATAL: BUILD 未设置" >&2; return 2; }
    local br gr
    br="$(realpath -m "$b")"
    if [[ -z "$g" ]]; then
        echo "SKIP: assert_tree_isolation（未提供 GCC_BUILD，只构建单棵树）"
        return 0
    fi
    gr="$(realpath -m "$g")"
    [[ "$br" != "$gr" ]] \
        || { echo "FATAL: GCC_BUILD 与 BUILD 是同一棵树（$br）" >&2; return 3; }
    if [[ -n "$src" ]]; then
        [[ "$gr" != "$(realpath -m "$src")" ]] \
            || { echo "FATAL: GCC_BUILD 指向源码树（$gr）" >&2; return 3; }
    fi
    # dcc 树也不能反指源码树：kbuild 的 in-tree 构建会把源码树当产物树。
    if [[ -n "$src" ]]; then
        [[ "$br" != "$(realpath -m "$src")" ]] \
            || { echo "FATAL: BUILD 指向源码树（$br）；请用 O= 独立构建树" >&2; return 3; }
    fi
    return 0
}

# sha256 一行；文件缺失输出空串。
_sha256_of() {
    [[ -f "$1" ]] && sha256sum "$1" | awk '{print $1}' || true
}

# 两棵树配置一致性：`.config` 与 `include/generated/autoconf.h`。
# 缺树/缺文件：STRICT=1 返回 3，否则打印 SKIP 并返回 0（不是假绿）。
# 内容不一致：返回 4；ALLOW_CONFIG_DRIFT=1 时降级为 WARN + 0。
assert_config_identity() {
    local b="${1:-${BUILD:-}}"
    local g="${2:-${GCC_BUILD:-}}"
    local strict="${STRICT:-0}"
    [[ -n "$b" && -n "$g" ]] \
        || { echo "SKIP: assert_config_identity（缺少 BUILD 或 GCC_BUILD）"; return 0; }

    local missing=0
    [[ -d "$b" ]] || { echo "SKIP: assert_config_identity（dcc 树不存在：$b）"; missing=1; }
    [[ -d "$g" ]] || { echo "SKIP: assert_config_identity（gcc 树不存在：$g）"; missing=1; }
    if [[ "$missing" == 1 ]]; then
        if [[ "$strict" == "1" ]]; then
            echo "FAIL: 两棵树配置一致性无法校验（缺树，STRICT=1）"
            return 3
        fi
        return 0
    fi

    local rel bc gc drift=0 okc=1
    for rel in .config include/generated/autoconf.h; do
        if [[ ! -f "$b/$rel" || ! -f "$g/$rel" ]]; then
            echo "SKIP: assert_config_identity $rel（一侧不存在：$b/$rel / $g/$rel）"
            drift=1
            continue
        fi
        bc="$(_sha256_of "$b/$rel")"
        gc="$(_sha256_of "$g/$rel")"
        if [[ "$bc" == "$gc" ]]; then
            echo "PASS: 两棵树 $rel sha256 相同（$bc）"
        else
            echo "FAIL: 两棵树 $rel sha256 不同（dcc=$bc gcc=$gc）"
            okc=0
        fi
    done

    if [[ "$drift" == 1 ]]; then
        if [[ "$strict" == "1" ]]; then
            echo "FAIL: 两棵树配置一致性无法校验（缺文件，STRICT=1）"
            return 3
        fi
        # 缺文件已被记为 SKIP；若另一侧仍有真实不一致，继续按不一致处理。
    fi
    if [[ "$okc" == 1 ]]; then
        return 0
    fi
    if [[ "${ALLOW_CONFIG_DRIFT:-0}" == "1" ]]; then
        echo "WARN: ALLOW_CONFIG_DRIFT=1，两棵树配置差异降级为警告"
        return 0
    fi
    return 4
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
    set -euo pipefail
    rc=0
    assert_tree_isolation || rc=$?
    assert_config_identity || rc=$?
    exit "$rc"
fi
