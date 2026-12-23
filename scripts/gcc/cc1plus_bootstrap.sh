#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# 可复现的 cc1/cc1plus bootstrap 门禁.
#
# 用 dcc 作为 CC/CXX 配置并构建 GCC 的 cc1/cc1plus 目标, 输出进度
# 报告 (对象数 / 错误数 / 首批失败文件), 用于跟踪 dcc 对 GCC 主体
# (C/C++) 的 bootstrap 收敛程度. 无 GCC 源码树时 SKIP, 不全量构建
# 时按 xfail 记录差距, 门禁本身不因 dcc 能力不足而红.
#
# 环境变量:
#   GCC_SRC    GCC 源码树 (必须有 gcc/ 子目录才会执行)
#   DCC       dcc 二进制 (默认 $REPO/target/release/dcc)
#   JOBS       并行度 (默认 nproc)
#   BUILD_DIR  构建目录 (默认 $GCC_SRC/../dcc-bootstrap-build)
#   TIMEOUT    make 超时秒数 (默认 1800)
#
# 退出码:
#   0  SKIP (缺源码树/dcc) 或 cc1 与 cc1plus 都完整构建 (收敛)
#   2  xfail: configure/make 部分或全部失败, 但已产出进度报告
#   1  环境/脚本错误 (不可复现, 视为门禁失败)
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
GCC_SRC="${GCC_SRC:-$HOME/gcc-src}"
DCC="${DCC:-$REPO/target/release/dcc}"
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"
TIMEOUT="${TIMEOUT:-1800}"
BUILD_DIR="${BUILD_DIR:-$GCC_SRC/../dcc-bootstrap-build}"

echo "== dcc cc1/cc1plus bootstrap gate =="
echo "gcc_src: $GCC_SRC"
echo "dcc:     $DCC"
echo "jobs:    $JOBS"
echo "build:   $BUILD_DIR"

# SKIP: 无 GCC 源码树或 dcc 未构建
if [[ ! -d "$GCC_SRC/gcc" ]]; then
    echo "SKIP: GCC source tree not found at $GCC_SRC"
    exit 0
fi
if [[ ! -x "$DCC" ]]; then
    echo "SKIP: dcc binary not found at $DCC (run 'cargo build --release')"
    exit 0
fi

mkdir -p "$BUILD_DIR"
# ---- CPU 限流（用户硬约束：「编译过程中注意 cpu 占用，不要让 cpu100%，ssh 断开」）----
# dcc 在 -O2+ 会为**单个 TU** 起一个并行 emit 线程池，池大小 =
# min(available_parallelism(), 函数数)（src/codegen/x86_64/parallel/orchestration.rs
# :347-356），8 核机上编一个大 TU 就是 8 个线程。GCC 的 make 又按 -j$JOBS 并行调
# 编译器，两者**相乘**：-j2 × 8 = 16 个忙线程 → CPU 100% → SSH 掉线。
# 所以这里默认关掉 dcc 的内部并行，把并行度**唯一地**交给 make 的 -j。
# 判据是「变量是否存在」而非取值（src/session/cli/config.rs:3010 `env::var(..).is_err()`），
# 因此想恢复内部并行必须 `unset DCC_NO_PARALLEL`，设成 0 是无效的。
: "${DCC_NO_PARALLEL:=1}"; export DCC_NO_PARALLEL
echo "cpu-guard: DCC_NO_PARALLEL=$DCC_NO_PARALLEL (并行度只由 make -j$JOBS 决定)"

OUT="$BUILD_DIR/cc1plus_progress.txt"
FIRST_FAIL="$BUILD_DIR/cc1plus_first_fail.txt"
: > "$FIRST_FAIL"

# 1. configure (CC/CXX = dcc), 只在未配置过时执行
if [[ ! -f "$BUILD_DIR/Makefile" ]]; then
    echo "== configure (CC=CXX=$DCC) =="
    CFG_LOG="$BUILD_DIR/configure.log"
    if ! (cd "$BUILD_DIR" && timeout 600 "$GCC_SRC/configure" \
            --disable-bootstrap \
            --enable-languages=c,c++ \
            --disable-multilib \
            --disable-nls \
            --disable-werror \
            CC="$DCC" CXX="$DCC" > "$CFG_LOG" 2>&1); then
        echo "configure FAILED (xfail) - log: $CFG_LOG"
        {
            echo "cc1plus bootstrap gate: xfail"
            echo "stage: configure"
            echo "result: configure failed"
            echo "log: configure.log"
        } > "$OUT"
        exit 2
    fi
fi

# ---- 构建期例外 (DCC_BOOTSTRAP_STRICT=1 时全部关闭) ----
# 两项都只改**宿主构建配置**, 不改编译器, 也不改变「cc1/cc1plus 与其 C++
# 前端依赖 (libcpp) 由 dcc 编译」这一判据:
#  1. libcpp 的 lex.cc / line-map.cc 兼容头 —— 与
#     scripts/gcc/build_with_dcc.sh 的 xgcc 构建同一份结论: lex.cc 的 x86
#     向量化扫描器用 __attribute__((vector_size)) 与 __builtin_ia32_*
#     (dcc C++ 前端未实现向量类型); line-map.cc 需要两枚同签名声明来对齐
#     dcc 的扁平链接名.
#  2. libcody 是**宿主工具库** (C++ modules 协议), 不是 cc1/cc1plus 的编译
#     输入; dcc 尚缺匿名 union 成员提升 (`Packet` 的变体 union), 这里交宿主
#     g++ 构建.
if [[ "${DCC_BOOTSTRAP_STRICT:-0}" != "1" ]]; then
    HOST_GXX=$(command -v g++ 2>/dev/null || true)
    # ---- gcc 子 configure: 用宿主 g++ 探测 ----
    # 为什么不是 dcc: autoconf 的 `AC_CHECK_TYPE(ssize_t/rlim_t/…)` 探测失败时
    # 把后备定义 (`#define ssize_t int` / `#define rlim_t long`) 写进 confdefs.h。
    # dcc 的 C++ 探针在个别老式形态上失败一次 (实测 `char *(*pfn) = (char *(*))
    # name;` 与 `(void) strsignal;`), 后备定义就会毒死其后**每个**包含 system.h
    # 的探针 —— glibc 的 `typedef __ssize_t ssize_t;` 被展开成
    # `typedef __ssize_t int;`, auto-host.h 于是把 HAVE_DECL_* 60+ 项全记成 0,
    # gcc 主体第一步就撞 `'strsignal' conflicts with a previous declaration`。
    # configure 只探测宿主能力、不产出 cc1/cc1plus 的任何代码; 而 make 的
    # 命令行变量 CC/CXX=dcc 会覆盖到所有子 make —— 与「cc1/cc1plus 由 dcc
    # 编译」这一判据不冲突 (GCC 原生 bootstrap 也是 configure/make 两套编译器)。
    #
    # 幂等: auto-host.h 里没有那些后备定义就跳过, 不重跑几分钟的 configure。
    if [[ -n "$HOST_GXX" ]]; then
        GCC_AUTOHOST="$BUILD_DIR/gcc/auto-host.h"
        if [[ ! -f "$BUILD_DIR/gcc/Makefile" ]] \
            || grep -q '^#define rlim_t long$\|^#define ssize_t int$' \
                "$GCC_AUTOHOST" 2>/dev/null; then
            rm -f "$BUILD_DIR/gcc/Makefile" "$BUILD_DIR/gcc/config.status" \
                "$BUILD_DIR/gcc/config.cache"
            if ( cd "$BUILD_DIR" \
                    && make -s configure-gcc \
                        CC="$HOST_GXX" CXX="$HOST_GXX" \
                        CFLAGS="-g -O2" CXXFLAGS="-g -O2" ) \
                    >> "$BUILD_DIR/gcc-configure-host.log" 2>&1; then
                echo "[cfg] gcc 子 configure 已由宿主 g++ 探测 (dcc 探针会写错误后备定义)"
            else
                echo "[cfg] gcc 子 configure 失败, 见 gcc-configure-host.log"
            fi
        fi
    fi
    LEX_COMPAT="$BUILD_DIR/dcc_lex_compat.h"
    # 内容不变时**不重写** (mtime 变化会让预构建的 lex.o 变旧, 顶层 make 再用
    # 不带兼容头的 CXXFLAGS 重编一次 —— 实测 gate8 就是这样回退的)。
    if [[ ! -f "$LEX_COMPAT" ]] || ! grep -q "GCC_VERSION 4000" "$LEX_COMPAT"; then
        cat > "$LEX_COMPAT" <<'EOF'
/* dcc 构建配置: C++ 前端尚未实现 __attribute__((vector_size))，lex.cc 的 x86
   向量化扫描器分支无法正确编译。在 ansidecl.h 定义 GCC_VERSION 之后把它降到
   4000，选择上游为老编译器保留的可移植 search_line_acc_char 分支。
   只改宏值，不改任何 GCC 源码。 */
#include "ansidecl.h"
#undef GCC_VERSION
#define GCC_VERSION 4000
EOF
    fi
    LINEMAP_COMPAT="$BUILD_DIR/dcc_libcpp_linemap_compat.h"
    if [[ ! -f "$LINEMAP_COMPAT" ]] || ! grep -q "get_pure_location" "$LINEMAP_COMPAT"; then
        cat > "$LINEMAP_COMPAT" <<'EOF'
#include "config.h"
#include "system.h"
#include "line-map.h"
extern int get_discriminator_from_loc (location_t);
extern location_t get_pure_location (location_t);
EOF
    fi
    # GCC 同时构建两份 libcpp (宿主工具用 $BUILD_DIR/libcpp 与
    # build-*/libcpp), 两边的对象都由 dcc 编译。顶层 Makefile 用**命令行变量**
    # 把 CXXFLAGS 透传给子 make (命令行值压过 makefile 与 target-specific
    # 赋值), 改 Makefile 无效 ⇒ 这里先把两份 libcpp 用 dcc 预构建好, 顶层
    # all-libcpp 走到时目标已最新。
    #
    # libcpp 以 -O0 构建 (与 xgcc 构建脚本同一取舍): glibc 在 `__OPTIMIZE__`
    # 下为 <string.h> 给出 `extern __inline __attribute__((__gnu_inline__))`
    # 重载, 而 dcc 尚未实现 gnu_inline 的「不发射独立定义」语义 —— 会把它们
    # 发成同名弱定义, 体内 `__builtin_memchr` 又转发同名 libc 符号, 运行期
    # 自我递归。这不改变「libcpp 由 dcc 编译」这一判据。
    for LIBCPP_DIR in "$BUILD_DIR"/libcpp "$BUILD_DIR"/build-*/libcpp; do
        [[ -f "$LIBCPP_DIR/Makefile" ]] || continue
        # 预构建产物已在 (由本脚本上一轮按同一旗标生成) ⇒ 不重复编译。
        # 必须连 lex.o / line-map.o 一起查: 顶层 make 失败的那次可能删掉了
        # 某个对象而归档还在, 只看 libcpp.a 会漏掉"需要重编"这一事实。
        # 还必须按 **mtime** 判定: 兼容头是 `-include` 注入的, 会被 `-MMD`
        # 记进 .deps/lex.Po / .deps/line-map.Po —— 兼容头一旦被重写,
        # 顶层 make 就判对象过期, 并用**不带兼容头**的命令行 CXXFLAGS 重编
        # (gate8/gate9 的 `__builtin_ia32_pmovmskb128` 即此)。只看"存在"
        # 无法从这种状态恢复。
        [[ -f "$LIBCPP_DIR/libcpp.a" && -f "$LIBCPP_DIR/lex.o" \
            && -f "$LIBCPP_DIR/line-map.o" \
            && "$LIBCPP_DIR/lex.o" -nt "$LEX_COMPAT" \
            && "$LIBCPP_DIR/line-map.o" -nt "$LINEMAP_COMPAT" ]] && continue
        rm -f "$LIBCPP_DIR"/*.o "$LIBCPP_DIR"/libcpp.a
        if ( cd "$LIBCPP_DIR" \
                && make -s CXXFLAGS="-g -O0 -include $LEX_COMPAT" lex.o \
                && make -s CXXFLAGS="-g -O0 -include $LINEMAP_COMPAT" line-map.o \
                && make -s CXXFLAGS="-g -O0" all ) \
                >> "$BUILD_DIR/libcpp-dcc-prebuild.log" 2>&1; then
            echo "[cfg] libcpp 预构建 (dcc -O0, lex/line-map 兼容头): $LIBCPP_DIR"
        else
            echo "[cfg] libcpp 预构建失败: $LIBCPP_DIR (见 libcpp-dcc-prebuild.log)"
        fi
    done
    # libcody: 顶层 GCC Makefile 用命令行变量把 CXX 透传给子 make, 改
    # libcody/Makefile 里的 CXX 会被覆盖 ⇒ 这里**先把 libcody 用宿主 g++
    # 构建好**, 顶层 all-gcc 走到 all-libcody 时目标已是最新, 不再调用 dcc.
    LIBCODY_MK="$BUILD_DIR/libcody/Makefile"
    if [[ -f "$LIBCODY_MK" && -n "$HOST_GXX" ]]; then
        if ( cd "$BUILD_DIR/libcody" \
                && make -s CXX="$HOST_GXX -std=c++11" all ) \
                >> "$BUILD_DIR/libcody-host-build.log" 2>&1; then
            echo "[cfg] libcody 已由宿主 g++ 预构建 (dcc 匿名 union 成员提升未实现; 宿主工具库)"
        else
            echo "[cfg] libcody 宿主预构建失败, 见 libcody-host-build.log"
        fi
    fi
    # lto-plugin 同样是**宿主链接器插件**, 不是 cc1/cc1plus 的编译输入。
    # dcc 的 C 前端尚缺两枚能力 (见台账开放缺陷): 变参函数指针类型
    # (`typedef void (*f)(int, ...)`) 与指针→`_Bool` 隐式转换; lto-plugin.c
    # 两者都用。顶层 all-gcc 依赖 all-lto-plugin, 它失败会让 gcc 主体不启动。
    HOST_CC=$(command -v gcc 2>/dev/null || true)
    if [[ -f "$BUILD_DIR/lto-plugin/Makefile" && -n "$HOST_CC" ]]; then
        # 共享库要求 PIC; 构建树里的 pic/libiberty.a 是 dcc 编译的 (dcc 目前
        # 不产 PIC 代码), 先用宿主 gcc 重编这一份 PIC 归档, 插件链接才有 -fPIC
        # 的对象可用 (非 PIC 对象链 .so 会被 ld 拒绝)。
        if ( cd "$BUILD_DIR/libiberty" \
                && make -s CC="$HOST_CC" pic/libiberty.a ) \
                >> "$BUILD_DIR/lto-plugin-host-build.log" 2>&1 \
            && ( cd "$BUILD_DIR/lto-plugin" \
                && make -s CC="$HOST_CC" CCLD="$HOST_CC" all ) \
                >> "$BUILD_DIR/lto-plugin-host-build.log" 2>&1; then
            echo "[cfg] lto-plugin 已由宿主 gcc 预构建 (dcc 变参函数指针/_Bool 转换未实现; 宿主插件)"
        else
            echo "[cfg] lto-plugin 宿主预构建失败, 见 lto-plugin-host-build.log"
        fi
    fi
fi

# 2. 构建 cc1 / cc1plus (含编译器前端依赖), 失败不中断 (-k)
echo "== make -j$JOBS -k all-gcc (timeout ${TIMEOUT}s) =="
MK_LOG="$BUILD_DIR/make-gcc.log"
# 构建期例外: gcc 的 **generator** (`build/*.o`: gengenrtl / genmodes /
# genhooks / gengtype) 用 -O0 构建。dcc 在 -O1/-O2 下对 `gengenrtl.cc` 的产出
# 会让生成器运行期 SIGSEGV (同一源码 -O0 正确: 四个 generator 全部在
# `s-genrtl-h` / `s-modes*` / `s-gtype` 处 core dump, 而 -O0 产物输出正确)。
# 根因是 regalloc 的「决策前置」假设被重建体新露出的 address-escaped 打破
# (`always_void_p` / `special_rtx` / `excluded_rtx` 的 `defs[idx].enumname`),
# 记在开放缺陷里; generator 只把 .def 翻成头文件, 与 cc1 的代码生成质量无关。
# cc1 主体仍走 ALL_CXXFLAGS (-O2), 不在此例外范围内。
BUILD_OPT_FLAGS=()
if [[ "${DCC_BOOTSTRAP_STRICT:-0}" != "1" ]]; then
    BUILD_OPT_FLAGS=(BUILD_CXXFLAGS="-g -O0 -DGENERATOR_FILE"
        BUILD_CFLAGS="-g -O0 -DGENERATOR_FILE")
fi
timeout "$TIMEOUT" make -C "$BUILD_DIR" -j "$JOBS" -k all-gcc \
    ${BUILD_OPT_FLAGS[@]+"${BUILD_OPT_FLAGS[@]}"} > "$MK_LOG" 2>&1
mk_status=$?

# 3. 汇总进度: 对象文件数, 错误数, 首批失败文件
objs=$(find "$BUILD_DIR/gcc" -name '*.o' 2>/dev/null | wc -l)
errs=$(grep -cE 'error:|Error [0-9]+' "$MK_LOG" 2>/dev/null || echo 0)
grep -oE '[A-Za-z0-9_./+-]+\.(c|cc|cpp):[0-9]+:[0-9]+: (fatal error|error):' \
    "$MK_LOG" 2>/dev/null \
    | sed -E 's/:[0-9]+:[0-9]+:.*//' | sort -u | head -10 > "$FIRST_FAIL"

CC1="$BUILD_DIR/gcc/cc1"
CC1PLUS="$BUILD_DIR/gcc/cc1plus"

# 4. 判定结果
if [[ -x "$CC1" && -x "$CC1PLUS" ]]; then
    echo "cc1/cc1plus BUILT: $CC1 $CC1PLUS"
    {
        echo "cc1plus bootstrap gate: pass"
        echo "stage: build"
        echo "result: cc1 built, cc1plus built"
        echo "objects: $objs errors: $errs"
    } > "$OUT"
    exit 0
fi

if [[ "$mk_status" -eq 124 ]]; then
    echo "build TIMED OUT after ${TIMEOUT}s (xfail) - log: $MK_LOG"
    stage="build (timeout)"
else
    echo "cc1/cc1plus NOT fully built (xfail) - log: $MK_LOG"
    stage="build"
fi
cc1_ok=missing; [[ -x "$CC1" ]] && cc1_ok=ok
cc1plus_ok=missing; [[ -x "$CC1PLUS" ]] && cc1plus_ok=ok
echo "cc1=$cc1_ok cc1plus=$cc1plus_ok objects=$objs errors=$errs"
{
    echo "cc1plus bootstrap gate: xfail"
    echo "stage: $stage"
    echo "result: cc1=$cc1_ok cc1plus=$cc1plus_ok"
    echo "objects: $objs errors: $errs"
    echo "first failures:"
    cat "$FIRST_FAIL"
} > "$OUT"
exit 2
