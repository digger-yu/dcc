#!/usr/bin/env bash
# dcc-only 编译 GCC 15.3.0 的可复现入口（2026-11-10）。
#
# 约束（与任务口径一致）：
#   * 所有 C/C++ **编译**动作只调用 $DCC，全程不调用 gcc / g++ / cc 编译任何源码；
#   * **链接**只调用 ld（链接器不是编译器），不借 gcc 驱动；
#   * 用 readelf 检查每个成功 .o 的 .comment：出现 "GCC:" 即判为宿主编译产物并失败。
#
# 用法:
#   bash scripts/build_gcc_with_dcc.sh                 # 全量：版本阶段 + xgcc 阶段
#   bash scripts/build_gcc_with_dcc.sh --version-only # 只跑可完整通过的版本阶段
#   OUT=/tmp/xxx JOBS=4 bash scripts/build_gcc_with_dcc.sh
#
# 阶段 A（版本信息，当前可完整跑通）:
#   dcc 编译 gcc/genversion.cc → ld 链接 → 运行生成 version.h（GCC 版本信息的唯一真源）
#   → dcc 编译版本验证器 → 运行打印 `gcc (GCC) <version>`。
#   验证器只是**检查器**，不是 gcc driver；真目标是阶段 C 的 xgcc。
#
# 阶段 B（driver TU）: 用 dcc 逐个编译 xgcc 所需的 27 个 C++ TU，记录 rc 与首错。
#   （2026-11-16 起在原 20 个之上补 errors.cc / memory-block.cc / intl.cc /
#    diagnostic.cc / diagnostic-global-context.cc / pretty-print.cc / input.cc：
#    `xgcc --version` 的运行期路径上分别缺 progname、obstack 的 chunkfun、
#    gcc_init_libintl、global_dc / diagnostic_context::initialize、
#    pretty_printer 与 file_cache 的类外构造实体，缺一个就段错误。）
# 阶段 C: 仅当 27 个 TU 全部成功时用 ld 链接 xgcc 并运行 `xgcc --version`。
#         当前 dcc C++ 前端尚有缺口，阶段 C 可能仍被阻塞；报告会列出阻塞清单。
#
# 退出码: 0 = xgcc 成功编译并输出版本信息；2 = 阶段 A 通过但 xgcc 仍被阻塞；
#         1 = 阶段 A 自身失败。

set -uo pipefail

DCC_ROOT="${DCC_ROOT:-$(cd "$(dirname "$0")/.." && pwd)}"
DCC="${DCC:-$DCC_ROOT/target/release/dcc}"
SRC="${SRC:-/root/gcc-15.3.0}"
BUILD_TREE="${BUILD_TREE:-$SRC/build}"
OUT="${OUT:-$SRC/build-dcc-only}"
JOBS="${JOBS:-2}"
VERSION_ONLY=0
[[ "${1:-}" == "--version-only" ]] && VERSION_ONLY=1

cd "$DCC_ROOT" || exit 1
mkdir -p "$OUT/obj" "$OUT/log"
# --version-only 写独立报告，避免覆盖一次完整构建留下的 report.txt。
if (( VERSION_ONLY )); then
    REPORT="$OUT/report-version-only.txt"
else
    REPORT="$OUT/report.txt"
fi
: > "$REPORT"
log() { printf '%s\n' "$*" | tee -a "$REPORT"; }

# ── 磁盘：不足时只清旧缓存，绝不删 target/（否则 dcc 要整包重编） ──────────
check_disk() {
    local avail
    avail=$(df -Pm / | awk 'NR==2 {print $4}')
    log "[disk] 可用 ${avail} MB"
    if (( avail < 4096 )); then
        log "[disk] 低于 4 GB，调用 cleanup_disk.sh --cache-prune-minutes 90"
        bash "$DCC_ROOT/scripts/cleanup_disk.sh" --cache-prune-minutes 90 || true
        avail=$(df -Pm / | awk 'NR==2 {print $4}')
        log "[disk] 清理后可用 ${avail} MB"
    fi
}

# ── 反作弊：dcc 产物不带 "GCC:" 编译器标记 ────────────────────────────────
verify_object() {
    local obj=$1
    if readelf -p .comment "$obj" 2>/dev/null | grep -qi 'GCC:'; then
        log "[FAIL] $obj 的 .comment 含 GCC: —— 不是 dcc 产物"
        return 1
    fi
    return 0
}

# ── ld 链接（不用 gcc 驱动） ──────────────────────────────────────────────
# --warn-unresolved-symbols（**不是** --unresolved-symbols=ignore-all）:
# ignore-all 会让 ld **根本不去静态归档里找符号** —— 实测 libiberty.a 里的
# xmalloc / xcalloc / xrealloc / xstrdup / unlock_std_streams 一枚都没进链接产物,
# 于是 driver_global_initializations() 第一句 unlock_std_streams() 就 call 0 段错误。
# warn-unresolved-symbols 仍允许「留空未解析符号」, 但 ld 会正常从归档里提取成员。
# 代价: 未解析符号会打大量 warning(当前 xgcc 约 3200 条), 但链接能成, 且能看出还缺什么。
# -z muldefs (D175): dcc 尚未给常量符号定链接强度，多 TU 里同一枚 `const`
#   全局变量/枚举量在每个 TU 各发一份强符号 ⇒ multiple definition。这些是值
#   相同的编译期常量，链接器取第一份是正确语义（实测 20 个 driver TU 链接时
#   几十处重定义，全部由此消解）。
# __dso_handle 由 dccpp_runtime.c 以真实数据符号提供 (替代 crtbegin.o)：不能用
#   --defsym=__dso_handle=0 —— 那会把 libc atexit() 的 GOT 项钉到地址 0,
#   `atexit (delete_temp_files)` 一调用就段错误。
# -l:libgcc_s.so.1: dcc 的 C++ 替身运行时引用 _Unwind_Resume（libgcc_s 提供）。
#   注意不能用 -lgcc_s: 它会连带去找不存在的 libgcc.a 静态库而失败。
LD_CRT=(/usr/lib/x86_64-linux-gnu/crt1.o /usr/lib/x86_64-linux-gnu/crti.o)
LD_TAIL=(-dynamic-linker /lib64/ld-linux-x86-64.so.2
         -L/usr/lib/x86_64-linux-gnu -lc
         /usr/lib/x86_64-linux-gnu/crtn.o)
# libiberty: GCC 的 driver 用到 `xcalloc` / `xmalloc` / `xrealloc` / `xstrdup` 等
# libiberty 例程（`gcc/hash-table.h` 的 `xcallocator<Type>::data_alloc` 直接调
# `xcalloc`）。这些符号在本 TU 集合里**没有定义**，而 `--unresolved-symbols=
# ignore-all` 会把它们留成 0 ⇒ 运行期「call 0」段错误（实测崩溃点：
# `__dcc_global_init_vec_mem_desc` → `hash_table<…>::ctor_complete` →
# `alloc_entries` → `xcallocator<…>::data_alloc` → call 0）。
# libiberty 是 GCC 构建树里已有的产物（与已链的 `-lstdc++` / `-lgmp` 同一性质：
# 宿主库，不参与本项目「只用 dcc 编译」那条口径 —— 那条口径约束的是**编译**动作）。
# 树里没有这一格时静默跳过（链接仍能成，只是运行期会停在 call 0）。
LD_LIBERTY=()
if [[ -f "$BUILD_TREE/libiberty/libiberty.a" ]]; then
    LD_LIBERTY=(-L"$BUILD_TREE/libiberty" -liberty)
fi
# libgcc_s: dcc 的 C++ 替身运行时引用 _Unwind_Resume。用 -l: 直接点名 .so.1，
# 避免 -lgcc_s 连带去找并不存在的 libgcc.a。
LD_GCC_S=()
if [[ -f /usr/lib/x86_64-linux-gnu/libgcc_s.so.1 ]]; then
    LD_GCC_S=(-l:libgcc_s.so.1)
fi
link_dcc_objects() {
    local out=$1; shift
    ld -o "$out" -z muldefs \
        --warn-unresolved-symbols "${LD_CRT[@]}" "$@" "${LD_LIBERTY[@]}" \
        "${LD_GCC_S[@]}" "${LD_TAIL[@]}"
}

# dcc 自己的 C++ 替身运行时（dccpp_make_shared / std_shared_ptr_* …）。
# 文档早期那一版用宿主 gcc 编它 —— 在本脚本「只用 dcc 编译」的口径下不允许。
# 它是 C11 源码，dcc 可以直接编（2026-11-13 修掉 void* 赋值兼容后已验证）。
build_cpp_runtime() {
    local rt="$DCC_ROOT/src/cpp/stdlib/runtime/dccpp_runtime.c"
    local obj="$OUT/obj/dccpp_runtime.o"
    [[ -f "$rt" ]] || { log "[WARN] 找不到 C++ 替身运行时 $rt"; return 1; }
    if ! "$DCC" -std=gnu11 -O0 -c -o "$obj" "$rt" \
            > "$OUT/log/dccpp-runtime.log" 2>&1; then
        log "[WARN] dcc 编译 C++ 替身运行时失败，见 $OUT/log/dccpp-runtime.log"
        tail -3 "$OUT/log/dccpp-runtime.log"
        return 1
    fi
    verify_object "$obj" || return 1
    log "[OK] C++ 替身运行时由 dcc 编译 → $obj"
    return 0
}

[[ -x "$DCC" ]] || { log "[FATAL] 找不到 dcc: $DCC"; exit 1; }
[[ -f "$SRC/gcc/genversion.cc" ]] || { log "[FATAL] 找不到 GCC 源码: $SRC"; exit 1; }
check_disk
log "[env] dcc=$DCC"
log "[env] src=$SRC out=$OUT"

# ── 阶段 A: GCC 版本信息（dcc 编译 genversion.cc） ────────────────────────
BASEVER=$(tr -d '\r\n' < "$SRC/gcc/BASE-VER")
DATESTAMP=$(tr -d '\r\n' < "$SRC/gcc/DATESTAMP" 2>/dev/null || true)
GEN_FLAGS=(
    -std=gnu++14 -Ulikely -Uunlikely -c
    "-DBASEVER=\"$BASEVER\"" "-DDATESTAMP=\"\"" "-DREVISION=\"\""
    "-DDEVPHASE=\"\"" "-DPKGVERSION=\"(GCC) \"" "-DBUGURL=\"<https://gcc.gnu.org/bugs/>\""
    -I"$BUILD_TREE/gcc" -I"$SRC/gcc" -I"$SRC/include"
)
log ""
log "=== 阶段 A: dcc 编译 genversion.cc (BASEVER=$BASEVER) ==="
if ! "$DCC" "${GEN_FLAGS[@]}" -o "$OUT/obj/genversion.o" "$SRC/gcc/genversion.cc" \
        > "$OUT/log/genversion.log" 2>&1; then
    log "[FATAL] genversion.cc 编译失败，见 $OUT/log/genversion.log"
    tail -5 "$OUT/log/genversion.log" | tee -a "$REPORT"
    exit 1
fi
verify_object "$OUT/obj/genversion.o" || exit 1
log "[OK] genversion.o 由 dcc 编译（.comment 无 GCC:）"

if ! link_dcc_objects "$OUT/genversion_dcc" "$OUT/obj/genversion.o" \
        > "$OUT/log/genversion-link.log" 2>&1; then
    log "[FATAL] genversion 链接失败，见 $OUT/log/genversion-link.log"
    exit 1
fi
"$OUT/genversion_dcc" > "$OUT/version.h" 2> "$OUT/log/genversion-run.log" || {
    log "[FATAL] genversion 运行失败"; exit 1; }
log "[OK] genversion_dcc 运行成功 → $OUT/version.h"
grep -E '#define (version_string|pkgversion_string|GCC_major_version)' "$OUT/version.h" \
    | tee -a "$REPORT"

# 版本验证器：读 dcc 生成的 version.h，打印与 `gcc --version` 首行同形的字符串。
# 它只是检查器，不是 gcc driver。
cat > "$OUT/version_probe.c" <<'EOF'
#include <stdio.h>
#include "version.h"
int main(void) {
    printf("gcc %s%s\n", pkgversion_string, version_string);
    return 0;
}
EOF
if ! "$DCC" -std=gnu11 -c -I"$OUT" -o "$OUT/obj/version_probe.o" \
        "$OUT/version_probe.c" > "$OUT/log/version-probe.log" 2>&1; then
    log "[FATAL] 版本验证器编译失败"; exit 1;
fi
verify_object "$OUT/obj/version_probe.o" || exit 1
link_dcc_objects "$OUT/version_probe" "$OUT/obj/version_probe.o" \
    > "$OUT/log/version-probe-link.log" 2>&1 || { log "[FATAL] 版本验证器链接失败"; exit 1; }
VERSION_LINE=$("$OUT/version_probe")
log "[OK] dcc-only 版本信息: $VERSION_LINE"

if (( VERSION_ONLY )); then
    log ""
    log "=== --version-only: 阶段 A 完成，跳过 xgcc ==="
    exit 2
fi

# ── 阶段 B: xgcc driver TU（全部用 dcc 编译） ─────────────────────────────
HOST_FLAGS=(
    -std=gnu++14 -Ulikely -Uunlikely -DIN_GCC -fno-exceptions -fno-rtti
    -DHAVE_CONFIG_H
)
INCS=(-I"$BUILD_TREE/gcc/probe-gen-include" -I"$BUILD_TREE/gcc" -I"$SRC/gcc"
      -I"$SRC/include" -I"$SRC/libcpp/include" -I"$SRC/libcody"
      -I"$SRC/libdecnumber" -I"$SRC/libdecnumber/bid"
      -I"$BUILD_TREE/libdecnumber" -I"$SRC/libbacktrace")
[[ -d "$BUILD_TREE/gcc/probe-gen-include" ]] || INCS=("${INCS[@]:1}")

# diagnostic.cc 的 make_unique 需要 pretty_printer 的类外构造实体 (pretty-print.cc);
# initialize 里的 new file_cache() 需要 file_cache 的类外构造实体 (input.cc)。
mapfile -t SRCS <<EOF
$SRC/gcc/gcc.cc
$SRC/gcc/gcc-main.cc
$SRC/gcc/ggc-none.cc
$SRC/gcc/gcc-urlifier.cc
$BUILD_TREE/gcc/options-urls.cc
$SRC/gcc/c/gccspec.cc
$SRC/gcc/prefix.cc
$SRC/gcc/opts.cc
$SRC/gcc/opts-common.cc
$SRC/gcc/opts-diagnostic.cc
$BUILD_TREE/gcc/options.cc
$SRC/gcc/vec.cc
$SRC/gcc/hooks.cc
$SRC/gcc/common/common-targhooks.cc
$SRC/gcc/common/config/i386/i386-common.cc
$SRC/gcc/hash-table.cc
$SRC/gcc/file-find.cc
$SRC/gcc/spellcheck.cc
$SRC/gcc/selftest.cc
$SRC/gcc/opt-suggestions.cc
$SRC/gcc/errors.cc
$SRC/gcc/memory-block.cc
$SRC/gcc/intl.cc
$SRC/gcc/diagnostic-global-context.cc
$SRC/gcc/diagnostic.cc
$SRC/gcc/pretty-print.cc
$SRC/gcc/input.cc
EOF

log ""
log "=== 阶段 B: ${#SRCS[@]} 个 xgcc driver TU（dcc only） ==="
# EXTRA_FLAGS: 可选的额外编译开关 (单个 flag, 例如 -D__cpp_inline_variables=201606L),
# 用于验证「让 GCC 源码走某条 dcc 已支持的语言特性分支」这类假设, 不影响默认口径。
printf '%s\0' "${HOST_FLAGS[@]}" "${INCS[@]}" ${EXTRA_FLAGS:+"$EXTRA_FLAGS"} > "$OUT/flags.nul"
[[ -n "${EXTRA_FLAGS:-}" ]] && log "[env] EXTRA_FLAGS=$EXTRA_FLAGS"
# 每 TU 专属额外开关。GCC 各 TU 由 Makefile 各自传入不同的 -D（如 prefix.cc 必须有
# -DPREFIX=…），dcc 复现需补齐这一最小集。键为去掉 .cc 的 basename。
declare -A EXTRA=(
    [prefix]='-DPREFIX=""'
    # intl.cc 由 GCC Makefile 的 CFLAGS-intl.o 注入 -DLOCALEDIR=\"$(localedir)\"；
    # 不补这一格，gcc/intl.cc 里的 LOCALEDIR 会是未声明标识符。
    [intl]='-DLOCALEDIR="/usr/share/locale"'
    # gcc.cc 由 GCC Makefile 的 DRIVER_DEFINES 注入下列 -D；dcc 复现构建必须补齐，
    # 否则 spec_version / spec_host_machine / CONFIGURE_SPECS 等会沦为未声明标识符。
    [gcc]='-DDEFAULT_TARGET_VERSION="15.3.0" -DDEFAULT_TARGET_MACHINE="x86_64-pc-linux-gnu" -DDEFAULT_REAL_TARGET_MACHINE="x86_64-pc-linux-gnu" -DCONFIGURE_SPECS="" -DSTANDARD_STARTFILE_PREFIX="/lib/" -DSTANDARD_EXEC_PREFIX="/usr/lib/gcc/" -DSTANDARD_LIBEXEC_PREFIX="/usr/libexec/gcc/" -DSTANDARD_BINDIR_PREFIX="/usr/bin/" -DTOOLDIR_BASE_PREFIX="/usr/" -DACCEL_DIR_SUFFIX="/accel" -DTOOL_INCLUDE_DIR="/usr/include" -DNATIVE_SYSTEM_HEADER_DIR="/usr/include" -DBASEVER="15.3.0"'
)
mkdir -p "$OUT/extra"
for s in "${SRCS[@]}"; do
    n=$(basename "$s" .cc)
    : > "$OUT/extra/$n.nul"
    if [[ -n "${EXTRA[$n]:-}" ]]; then
        printf '%s\0' ${EXTRA[$n]} > "$OUT/extra/$n.nul"
    fi
done
mkdir -p "$OUT/results"
rm -f "$OUT/results"/*.tsv   # 清掉上一轮的结果, 避免残留文件混进本轮汇总
# 每个 TU 的结果单独写一个文件，避免并行 printf 行交错。
cat > "$OUT/worker.sh" <<'EOS'
#!/usr/bin/env bash
set -u
out=$1; src=$2; dcc=$3
mapfile -d '' -t f < "$out/flags.nul"
name=$(basename "$src" .cc)
if [[ -s "$out/extra/$name.nul" ]]; then
    mapfile -d '' -t e < "$out/extra/$name.nul"
    f+=("${e[@]}")
fi
# opts.cc 是本批最大的 TU, dcc 单遍编译实测需要 4~6 分钟; 240s 会把一个能编过的
# TU 误判成失败 (rc=124)。用 TU_TIMEOUT 可调, 默认 900s, 并记录每个 TU 的实际耗时
# 便于确认「慢」与「死循环」的区别。
tu_timeout=${TU_TIMEOUT:-900}
start=$(date +%s)
timeout -k 5 "$tu_timeout" "$dcc" "${f[@]}" -c -o "$out/obj/$name.o" "$src" \
    > "$out/log/$name.log" 2>&1
rc=$?
elapsed=$(( $(date +%s) - start ))
first=$(grep -m1 -E '^error|panic' "$out/log/$name.log" 2>/dev/null || true)
printf '%s\trc=%s\t%ss\t%s\n' "$name" "$rc" "$elapsed" "${first:-<none>}" > "$out/results/$name.tsv"
EOS
chmod +x "$OUT/worker.sh"
printf '%s\n' "${SRCS[@]}" | xargs -P "$JOBS" -I{} "$OUT/worker.sh" "$OUT" '{}' "$DCC"
cat "$OUT"/results/*.tsv > "$OUT/tu_results.tsv"

OK=0; FAIL=0
while IFS=$'\t' read -r name rc elapsed first; do
    [[ -z "$name" ]] && continue
    if [[ "$rc" == "rc=0" ]]; then
        OK=$((OK+1))
        verify_object "$OUT/obj/$name.o" || FAIL=$((FAIL+1))
        log "[OK]   $name  ($elapsed)"
    else
        FAIL=$((FAIL+1))
        log "[FAIL] $name  ($elapsed)  $first"
    fi
done < "$OUT/tu_results.tsv"
log "[汇总] dcc 编译成功 $OK / ${#SRCS[@]}，失败 $FAIL"
check_disk

# ── 阶段 C: 链接 xgcc 并查看版本 ──────────────────────────────────────────
# PROBE_LINK=0 可关掉「部分 TU 成功时的探测性链接」。探测链接**不计入成功口径**，
# 只把「已编出的 .o 能链成什么、--version 走到哪一步」如实写进报告，避免把
# 阶段 A 的版本检查器误当成 gcc driver 来宣称成功。
PROBE_LINK="${PROBE_LINK:-1}"
RT_OBJ=""
if (( FAIL == 0 )) || (( PROBE_LINK == 1 )); then
    build_cpp_runtime && RT_OBJ="$OUT/obj/dccpp_runtime.o"
fi

link_xgcc() {
    local out=$1; shift
    local -a rt=()
    [[ -n "$RT_OBJ" ]] && rt+=("$RT_OBJ")
    link_dcc_objects "$out" "$@" "${rt[@]}" -lstdc++ -lgmp
}

if (( FAIL == 0 )); then
    log ""
    log "=== 阶段 C: ld 链接 xgcc ==="
    OBJS=()
    for src in "${SRCS[@]}"; do OBJS+=("$OUT/obj/$(basename "$src" .cc).o"); done
    if link_xgcc "$OUT/xgcc" "${OBJS[@]}" > "$OUT/log/xgcc-link.log" 2>&1; then
        log "[OK] xgcc 链接成功"
        "$OUT/xgcc" --version > "$OUT/log/xgcc-version.log" 2>&1
        xrc=$?
        tee -a "$REPORT" < "$OUT/log/xgcc-version.log"
        if (( xrc == 0 )); then
            log "[DONE] 完整 dcc-only gcc 构建达成"
            exit 0
        fi
        log "[FAIL] xgcc --version 退出码=$xrc（链接产物已生成，运行仍被 dcc 缺口阻塞）"
        exit 2
    else
        log "[FAIL] xgcc 链接失败，见 $OUT/log/xgcc-link.log"
        tail -5 "$OUT/log/xgcc-link.log" | tee -a "$REPORT"
        exit 2
    fi
fi

if (( PROBE_LINK == 1 )); then
    log ""
    log "=== 阶段 C' (探测，非成功口径): 用本轮已成功的 $OK 个 .o 试链 ==="
    PROBE_OBJS=()
    while IFS=$'\t' read -r name rc elapsed first; do
        [[ "$rc" == "rc=0" && -f "$OUT/obj/$name.o" ]] && PROBE_OBJS+=("$OUT/obj/$name.o")
    done < "$OUT/tu_results.tsv"
    if (( ${#PROBE_OBJS[@]} > 0 )); then
        if link_xgcc "$OUT/xgcc-probe" "${PROBE_OBJS[@]}" \
                > "$OUT/log/xgcc-probe-link.log" 2>&1; then
            log "[OK] 探测性链接成功 ($OK / ${#SRCS[@]} 个 TU) → $OUT/xgcc-probe"
            timeout 10 "$OUT/xgcc-probe" --version > "$OUT/log/xgcc-probe-version.log" 2>&1
            log "[探测] xgcc-probe --version 退出码=$? （0 才算可用；非 0 属已知限制）"
            head -5 "$OUT/log/xgcc-probe-version.log" | tee -a "$REPORT"
        else
            log "[探测] 探测性链接失败，见 $OUT/log/xgcc-probe-link.log"
            tail -5 "$OUT/log/xgcc-probe-link.log" | tee -a "$REPORT"
        fi
    fi
fi

log ""
log "=== 结论: xgcc 尚未能由 dcc 完整编译 ==="
log "阶段 A 的 genversion / 版本信息已全部由 dcc 编译并运行通过；"
log "阶段 B 的阻塞清单见 $OUT/tu_results.tsv 与 $OUT/log/*.log。"
log "本轮已修的 dcc 缺口与剩余限制见 docs/gcc_build_guide.md 的 2026-11-13 章节。"
exit 2
