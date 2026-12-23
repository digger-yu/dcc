#!/usr/bin/env bash
# 用 dcc 批量编译 GCC 源码树中的 C++ 翻译单元，暴露 dcc C++ 前端缺陷。
#
# 这是"缺陷发现仪器"而不是构建系统：它按组件收集 (源文件, 编译参数) 对，
# 用 dcc -c 逐个编译，把 stderr 落盘，再按错误消息聚合出频次排行，从而决定
# 下一轮该修哪个前端缺口。同一文件列表可以交给 g++ (--compiler=g++) 做真值
# 对照，用来区分"dcc 缺陷"与"该 TU 本身就编不过"。
#
# 组件 (--component):
#   libcpp      GCC 预处理器库 (libcpp/*.cc)，cc1 的硬依赖
#   generator   gcc 主机生成器 (gcc/gen*.cc)
#   gcc-cpp     gcc middle-end 主体 (gcc/*.cc)，规模最大
#   gcc-cp      gcc/cp C++ 前端 (gcc/cp/*.cc)
#   gcc-c       gcc/c C 前端 (gcc/c/*.cc)
#
# 用法:
#   scripts/gcc/tree_cpp_probe.sh --component=libcpp
#   scripts/gcc/tree_cpp_probe.sh --component=generator --filter=genmodes
#   scripts/gcc/tree_cpp_probe.sh --component=gcc-cpp --top=20
#   scripts/gcc/tree_cpp_probe.sh --component=libcpp --compiler=g++
#   scripts/gcc/tree_cpp_probe.sh --component=generator --timeout=120
#
# 环境变量:
#   GCC_SRC   GCC 源码根 (默认 /root/gcc-15.3.0)
#   DCC_BIN   dcc 二进制 (默认 <repo>/target/release/dcc)
#   JOBS      并行度 (默认 nproc)
#   WORK_DIR  日志目录 (默认 <repo>/.work_tmp/gcc-cpp-probe)
#   TU_TIMEOUT / --timeout=  单枚 TU 的时间上界秒 (默认 240); 超时记 `error[TIMEOUT]`
#             并单独计数 —— 不收敛的 TU 会把整份排行卡没, 所以这一格必须有上界
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/gcc-cpp-probe}"
BUILDDIR="$GCC_SRC/build"

COMPONENT=""
FILTER=""
TOP=15
COMPILER="dcc"
LIST_ONLY=0
# 单枚 TU 的时间上界 (秒)。这一枚必须存在, 因为「不收敛」与「报了一条错」是两类缺陷:
# 前者会把整个探测卡死在一件源文件上, 剩下的 TU 一个读数都拿不到 (实测 generator 的
# `generic-match-head.cc` 在一轮里吃了 26 分钟 CPU 仍未结束, 整份排行因此是空的)。
# 超时按 `error[TIMEOUT]` 落进同一份日志, 于是它自动成为首错排行里独立的一格, 不需要
# 在统计端再加一条特例判据。
TU_TIMEOUT="${TU_TIMEOUT:-240}"

for arg in "$@"; do
    case "$arg" in
        --component=*) COMPONENT="${arg#*=}" ;;
        --filter=*)    FILTER="${arg#*=}" ;;
        --top=*)       TOP="${arg#*=}" ;;
        --timeout=*)   TU_TIMEOUT="${arg#*=}" ;;
        --compiler=*)  COMPILER="${arg#*=}" ;;
        --list)        LIST_ONLY=1 ;;
        -h|--help)     sed -n '1,34p' "$0"; exit 0 ;;
        *) echo "未知参数: $arg" >&2; exit 2 ;;
    esac
done

# 各组件的编译参数取自 build/ 下 Makefile 的实际展开（去掉 -W* 噪声与 -g）。
gcc_host_flags() {
    # -I 顺序说明 (只为补齐构建期头, 不改判据):
    #   probe-gen-include 是 build 目录里一个只含 config.h 的替身目录, 必须排在
    #   $BUILDDIR/gcc 之前才会被优先命中。它按 GCC 自身的约定把
    #   -DGENERATOR_FILE 情况下的 config.h 转发到 bconfig.h, 用来消除
    #   "config.h is for the host, not build, machine." 这条 #error —— 该 #error
    #   是 GCC 对 host 源码被当成构建机程序编译时的正确告警 (g++ 同样会报),
    #   不是 dcc 的缺陷。其余情况该文件与 build/gcc/config.h 逐行等价, 所以对
    #   gcc-cpp / gcc-cp / gcc-c 这几组没有任何行为变化。
    #   libcody 头路径 (-I$GCC_SRC/libcody) 对应 gcc/Makefile.in:453
    #   `CODYINC = -I$(srcdir)/../libcody`（进 ALL_HOST_CFLAGS）。缺了它
    #   `gcc/cp/module.cc`/`gcc/cp/mapper-client.cc`/`gcc/cp/mapper-resolver.cc`
    #   会在 `gcc/system.h` 之后报 `include file not found: cody.hh`（实测
    #   2026-10-15 gcc-cp 首轮 4 条），那是**探测参数缺口**而不是 dcc 缺陷,
    #   会把优先级排序带偏, 故按 Makefile 原样补齐。
    # 仍知的**未建模**参数缺口（不改判据, 但会影响个别 TU 的可比性）:
    #   gcc/Makefile.in:2566-2610 对个别 TU 有 per-file CFLAGS, 例如
    #   `-DTARGET_MACHINE=\"$(target_noncanonical)\"` / `-DHOST_MACHINE=\"$(host)\"`
    #   (module.cc、collect2.cc、c-family/c-pch.cc 等)。本探针按组件统一发一套
    #   flags, 所以 g++ 真值跑 `--component=gcc-cp` 时 `module.cc` 也会报
    #   `TARGET_MACHINE was not declared`（实测 2026-10-15 16:23 oracle: 40/41 过,
    #   唯一失败就是它）。这不是 dcc 缺陷, 排行时应剔除; 若要对账到 41/41,
    #   需要给脚本加 per-TU CFLAGS 表, 而不是把这两个宏全局发出去
    #   （全局发会改动其它 TU 的 `#ifdef` 分支, 反而失真）。
    printf '%s\0' \
        -DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H \
        -I"$BUILDDIR/gcc/probe-gen-include" \
        -I"$BUILDDIR/gcc" -I"$GCC_SRC/gcc" -I"$GCC_SRC/include" \
        -I"$GCC_SRC/libcpp/include" -I"$GCC_SRC/libcody"
}
component_flags() {
    case "$COMPONENT" in
        libcpp)
            printf '%s\0' -DHAVE_CONFIG_H \
                -I"$BUILDDIR/libcpp" -I"$GCC_SRC/libcpp" -I"$GCC_SRC/include" \
                -I"$GCC_SRC/libcpp/include" ;;
        generator)
            gcc_host_flags
            # -DGENERATOR_FILE 之外还要补版本宏: genversion.cc 的 BASEVER/DATESTAMP/...
            # 由 GCC Makefile 的 per-TU CFLAGS 注入 (`CFLAGS-genversion.o +=
            #  -DBASEVER="\"$(BASEVER)\""...`, 见 gcc/Makefile.in:3424-3426)。
            # 缺了它们 `BASEVER` 就是未声明标识符, 整条声明降级 Opaque —— 那是探测
            # 参数缺口而不是 dcc 前端缺陷, 会污染优先级排序。
            printf '%s\0' -DGENERATOR_FILE \
                -DBASEVER="\"15.3.0\"" -DDATESTAMP="\"\"" -DREVISION="\"\"" \
                -DDEVPHASE="\"\"" -DPKGVERSION="\"(GCC) \"" -DBUGURL="\"\"" ;;
        gcc-cpp|gcc-cp|gcc-c) gcc_host_flags ;;
        *) echo "未知组件: $COMPONENT" >&2; exit 2 ;;
    esac
}

component_dir_glob() {
    case "$COMPONENT" in
        libcpp)    printf '%s\n%s\n' "$GCC_SRC/libcpp" '*.cc' ;;
        generator) printf '%s\n%s\n' "$GCC_SRC/gcc" 'gen*.cc' ;;
        gcc-cpp)   printf '%s\n%s\n' "$GCC_SRC/gcc" '*.cc' ;;
        gcc-cp)    printf '%s\n%s\n' "$GCC_SRC/gcc/cp" '*.cc' ;;
        gcc-c)     printf '%s\n%s\n' "$GCC_SRC/gcc/c" '*.cc' ;;
    esac
}

BIN="$DCC_BIN"
if [[ "$COMPILER" == "g++" ]]; then
    BIN="g++"
elif [[ ! -x "$DCC_BIN" ]]; then
    echo "找不到 dcc: $DCC_BIN (先 cargo build --release)" >&2
    exit 2
fi

mapfile -t _dirglob < <(component_dir_glob)
SRC_DIR="${_dirglob[0]}"
SRC_GLOB="${_dirglob[1]}"

SOURCES=()
while IFS= read -r f; do
    [[ -n "$FILTER" && "$f" != *"$FILTER"* ]] && continue
    SOURCES+=("$f")
done < <(find "$SRC_DIR" -maxdepth 1 -name "$SRC_GLOB" | sort)

total=${#SOURCES[@]}
if (( total == 0 )); then
    echo "没有匹配到源文件 (component=$COMPONENT filter=${FILTER:-<none>})"
    exit 1
fi
if [[ "$LIST_ONLY" == 1 ]]; then
    printf '%s\n' "${SOURCES[@]}"
    exit 0
fi

# 输出目录必须按编译器分桶: `--compiler=g++` 的真值对照跑与 dcc 跑原本写进同一个
# `$WORK_DIR/$COMPONENT`, 于是对照跑会**覆盖掉 dcc 的 pass.txt/fail.txt** —— 之后任何人
# 读那个目录都会把「g++ 16/16」当成 dcc 的成绩 (实测踩过)。dcc 腿保持原路径不变,
# 以兼容既有文档与脚本引用。
OUT="$WORK_DIR/$COMPONENT${FILTER:+_$FILTER}$([[ "$COMPILER" == dcc ]] || echo "_$COMPILER")"
rm -rf "$OUT"; mkdir -p "$OUT"

FLAGS=()
while IFS= read -r -d '' a; do FLAGS+=("$a"); done < <(component_flags)
printf '%s\n' "${FLAGS[@]}" > "$OUT/flags.txt"
: > "$OUT/pass.txt"; : > "$OUT/fail.txt"; : > "$OUT/timeout.txt"; : > "$OUT/linkgap.txt"

run_one() {
    local src="$1" obj log rc
    obj="$(basename "$src" .cc)"
    log="$OUT/$obj.log"
    local flags=()
    mapfile -d '' -t flags < "$OUT/flags.nul"
    timeout -k 5 "$TU_TIMEOUT" "$BIN" -c "${flags[@]}" -o "$OUT/$obj.o" "$src" > "$log" 2>&1
    rc=$?
    if (( rc == 124 || rc == 137 )); then
        # 137 = 被 SIGKILL (timeout -k 到点后的兜底), 同一类: 没时间上界就永远拿不到读数
        echo "$obj" >> "$OUT/timeout.txt"
        echo "error[TIMEOUT]: 编译未在 ${TU_TIMEOUT}s 内结束 (不收敛, 非诊断)" >> "$log"
    fi
    if (( rc == 0 )) && [[ -s "$OUT/$obj.o" ]]; then
        # 链接完备性 (D454 教的): `-c` rc==0 不等于产物可用。dcc 自己铸的名字
        # (`__dcc_template_*` / `__dcc_tplfn_*`) 只可能由**本 TU 的后端链**发射 —— 这类名字
        # 没有「别的 TU 会供给」一说 (按 GCC 的 vague-linkage 模型, 引用它的 TU 各自发一份),
        # 所以未定义 = 发射侧漏了一格, 拿到真实链接器前一直静默。
        # 用户书写的名字**不在筛选里**: `md_reader_dtor_complete` 之类是外部链接, 定义在另一个
        # TU (read-md.cc) 是完全正确的 C++。首版宽筛 (`__dcc_|_dtor_|_ctor_`) 实测在 3 枚
        # 通过 TU 上报 10 条, 其中 4 条正是这种「本该由别的 TU 供给」的 —— 会把读数淹掉。
        # pass/fail 的分类**不变** (既有读数仍可比), 这一族单独记 linkgap.txt 并在总结行报数。
        if command -v nm >/dev/null 2>&1; then
            # `nm -u` 每行是「  U <名>」, 先把类型列剥掉再按前缀锚定, 否则筛选与列宽耦合。
            gaps=$(nm -u "$OUT/$obj.o" 2>/dev/null | sed -E 's/^[[:space:]]*U[[:space:]]+//' | grep -E '^__dcc_(template|tplfn)_' | sort -u)
            if [[ -n "$gaps" ]]; then
                { echo "error[LINKGAP]: 产物引用了未发射的自生成符号:"; echo "$gaps"; } >> "$log"
                echo "$obj" >> "$OUT/linkgap.txt"
            fi
        fi
        echo "$obj" >> "$OUT/pass.txt"
    else
        echo "$obj" >> "$OUT/fail.txt"
    fi
    rm -f "$OUT/$obj.o"
}
export -f run_one
# FLAGS 是数组, bash 不能把它直接导出给 xargs 起的子 bash。之前用 `printf %q`
# 编码 + 子进程里不加引号展开做词法还原, 但 `%q` 对**含空格的单个实参**
# (`-DPKGVERSION="(GCC) "`) 只能写成 `\ ` 转义, 而词法分割不认反斜杠 ——
# 于是一个实参裂成两半, 尾巴 `\` 被 dcc 当成输入文件, 全部 generator TU 一起
# 报 `mixed input types`。改成 NUL 分隔的旁路文件, 一个实参一字节不差。
export BIN OUT TU_TIMEOUT
printf '%s\0' "${FLAGS[@]}" > "$OUT/flags.nul"

printf '%s\n' "${SOURCES[@]}" | xargs -P "$JOBS" -I{} \
    bash -c 'run_one "$@"' _ {}

pass_count=$(wc -l < "$OUT/pass.txt")
fail_count=$(wc -l < "$OUT/fail.txt")
timeout_count=$(wc -l < "$OUT/timeout.txt")
linkgap_count=$(wc -l < "$OUT/linkgap.txt")

echo "== gcc_tree_cpp_probe: component=$COMPONENT compiler=$BIN =="
echo "总数: $total  通过: $pass_count  失败: $fail_count  其中不收敛(>${TU_TIMEOUT}s 超时): $timeout_count"
echo "链接完备性: $linkgap_count 枚通过的 TU 产物引用了未发射的实例符号 (__dcc_template_*/__dcc_tplfn_*, 与 pass/fail 独立计数)"
echo "日志: $OUT"

if (( linkgap_count > 0 )); then
    echo "--- 链接缺口逐枚 (首条未定义符号) ---"
    while IFS= read -r f; do
        first=$(grep -m1 -A1 'LINKGAP' "$OUT/$f.log" 2>/dev/null | tail -1)
        echo "$f: ${first:-<见日志>}"
    done < <(sort -u "$OUT/linkgap.txt")
fi

if (( fail_count > 0 )); then
    echo "--- 失败文件 ---"
    sort -u "$OUT/fail.txt" | tr '\n' ' '; echo
    echo "--- 每个失败 TU 的首条错误 ---"
    : > "$OUT/first-errors.txt"
    while IFS= read -r f; do
        msg=$(grep -m1 -E '^error|^warning: .*not supported|panic' "$OUT/$f.log" 2>/dev/null)
        echo "$f: ${msg:-<无 error 行, 见日志>}" >> "$OUT/first-errors.txt"
    done < <(sort -u "$OUT/fail.txt")
    cat "$OUT/first-errors.txt"
    echo "--- 错误消息排行 (top $TOP) ---"
    sed -E 's/^[^:]+: //' "$OUT/first-errors.txt" | sort | uniq -c | sort -rn | head -"$TOP"
fi
exit 0
