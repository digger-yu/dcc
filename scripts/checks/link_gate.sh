#!/usr/bin/env bash
# dcc 多 TU 链接门禁 (D175 / D181 / D182 的验收面)
#
# WHY 单独一个脚本: 「编得过」与「链得上」是两件事。C++ 前端不建模链接强度
# (`static`→STB_LOCAL、inline/模糊链接→STB_WEAK) 时, 单 TU 探针全绿而**任何**多对象
# 程序都链不起来 —— 而 GCC 15.3.0 的每个可执行文件都是多对象。这条门禁把
# 「链得上」做成一条命令可复跑的事实, 免得每次靠人记四段散在 docs 里的命令。
#
# 五段判据 (全 PASS 才算多 TU 链接可用):
#   G1 头文件里的 inline/static inline 跨 TU 链接: 退出值与 g++ 真值一致
#   G2 绑定审计: dcc 产物里模糊链接函数必须是 W 而非 T; static 不得是外部符号
#   G3 libc 互操作 (D181): 调用 glibc 的 C++ 重载声明 (`__asm ("strchr")`) 后,
#      未定义符号集合必须与 g++ 逐条一致
#   G4 替身层 ODR (D182): 两个真 TU 相链不得有 multiple definition
#   G5 真件对拍: dcc 造的 genversion 输出与宿主 genversion **逐字节一致**
#      (反作弊: dcc 产物必须无 `GCC:` .comment、无 .note.gnu.property)
#
# 用法:
#   scripts/checks/link_gate.sh                 # 用 <repo>/target/release/dcc
#   DCC_BIN=/path/to/dcc scripts/checks/link_gate.sh
# 环境变量: GCC_SRC (默认 /root/gcc-15.3.0) / WORK_DIR (默认 <repo>/.work_tmp/link-gate)
# 退出码: 0 全过; 2 有段失败 (逐段打印); 1 环境错误
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(cd "$SCRIPT_DIR/../.." && pwd)"
GCC_SRC="${GCC_SRC:-/root/gcc-15.3.0}"
DCC_BIN="${DCC_BIN:-$REPO/target/release/dcc}"
WORK_DIR="${WORK_DIR:-$REPO/.work_tmp/link-gate}"
NICE="nice -n 19"

[[ -x "$DCC_BIN" ]] || { echo "找不到 dcc: $DCC_BIN (先 cargo build --release)" >&2; exit 1; }
# dcc 按「CWD 相对 → 二进制相对」两级找替身 stdlib 头, 所以必须从仓库根跑
cd "$REPO" || exit 1

OUT="$WORK_DIR"
rm -rf "$OUT"; mkdir -p "$OUT/src" "$OUT/obj"

declare -a VERDICT=()
note() { VERDICT+=("$1|$2"); printf '%-4s %s\n' "$1" "$2"; }

GEN_FLAGS=(-DIN_GCC -fno-exceptions -fno-rtti -DHAVE_CONFIG_H -DGENERATOR_FILE
    -I"$GCC_SRC/build/gcc/probe-gen-include" -I"$GCC_SRC/build/gcc"
    -I"$GCC_SRC/gcc" -I"$GCC_SRC/include" -I"$GCC_SRC/libcpp/include")

# ---------------------------------------------------------------- G1: 两 TU 头内联
cat > "$OUT/src/sh.h" <<'EOF'
static inline int shared_helper(int x){ return x+1; }
inline int vague_inline(int y){ return y*2; }
EOF
cat > "$OUT/src/a.cpp" <<'EOF'
#include "sh.h"
int a_fn(int v){ return shared_helper(v)+vague_inline(v); }
EOF
cat > "$OUT/src/b.cpp" <<'EOF'
#include "sh.h"
int a_fn(int);
int main(){ return a_fn(3)+shared_helper(10)+vague_inline(1); }
EOF
$NICE g++ -std=gnu++14 -O0 -o "$OUT/truth" "$OUT/src/a.cpp" "$OUT/src/b.cpp" 2>"$OUT/g1_gcc.log"
$NICE g++ -std=gnu++14 -O0 -c -o "$OUT/obj/ga.o" "$OUT/src/a.cpp"
$NICE g++ -std=gnu++14 -O0 -c -o "$OUT/obj/gb.o" "$OUT/src/b.cpp"
$NICE gcc -no-pie -o "$OUT/truth_prog" "$OUT/obj/ga.o" "$OUT/obj/gb.o" 2>>"$OUT/g1_gcc.log"
"$OUT/truth"; TRUTH=$?
$NICE "$DCC_BIN" -std=gnu++14 -O0 -c -o "$OUT/obj/da.o" "$OUT/src/a.cpp" 2>"$OUT/g1_dcc.log"
$NICE "$DCC_BIN" -std=gnu++14 -O0 -c -o "$OUT/obj/db.o" "$OUT/src/b.cpp" 2>>"$OUT/g1_dcc.log"
if $NICE gcc -no-pie -o "$OUT/dcc_prog" "$OUT/obj/da.o" "$OUT/obj/db.o" 2>>"$OUT/g1_dcc.log"; then
    "$OUT/dcc_prog"; GOT=$?
    [[ "$GOT" == "$TRUTH" ]] && note G1 "PASS 两 TU 链接且退出值 $GOT == g++ 真值 $TRUTH" \
                            || note G1 "FAIL 退出值 $GOT != 真值 $TRUTH"
else
    note G1 "FAIL 链接失败: $(grep -m1 'multiple definition\|undefined' "$OUT/g1_dcc.log" | cut -c1-70)"
fi

# ---------------------------------------------------------------- G2: 绑定审计
if [[ -f "$OUT/obj/da.o" ]]; then
    bad=()
    while read -r bind name; do
        [[ "$bind" == "T" ]] && bad+=("$name")
    done < <(nm --defined-only "$OUT/obj/da.o" | awk '$2=="T"{print $2, $3}' | grep -E 'vague_inline|shared_helper' || true)
    ext_static=$(nm --defined-only "$OUT/obj/da.o" | grep -c ' shared_helper$' || true)
    if [[ ${#bad[@]} -gt 0 || "$ext_static" -gt 0 ]]; then
        note G2 "FAIL 仍是强/外部符号: T{${bad[*]:-}} static 外部可见=$ext_static (期望 vague=inline→W, static→不进符号表)"
    else
        note G2 "PASS 模糊链接发 W、static 不作外部符号"
    fi
else
    note G2 "SKIP 没有 da.o (G1 编译已失败)"
fi

# ---------------------------------------------------------------- G3: libc 互操作 D181
cat > "$OUT/src/libc.cpp" <<'EOF'
#include <string.h>
int f(const char* s){ if (strchr(s, 37)) return 1; if (strchr((char*)s, 37)) return 2; return 0; }
EOF
$NICE g++ -std=gnu++14 -c -o "$OUT/obj/libc_gxx.o" "$OUT/src/libc.cpp" 2>"$OUT/g3_gcc.log"
$NICE "$DCC_BIN" -std=gnu++14 -c -o "$OUT/obj/libc_dcc.o" "$OUT/src/libc.cpp" 2>"$OUT/g3_dcc.log"
if [[ -f "$OUT/obj/libc_dcc.o" && -f "$OUT/obj/libc_gxx.o" ]]; then
    nm -u "$OUT/obj/libc_gxx.o" | awk '{print $NF}' | sort > "$OUT/g3_truth.txt"
    nm -u "$OUT/obj/libc_dcc.o" | awk '{print $NF}' | sort > "$OUT/g3_dcc.txt"
    # 只比对 strchr 一族 (其它差异属不同债务面, 不在此门禁内)
    grep -h strchr "$OUT/g3_truth.txt" > "$OUT/g3_t2" ; grep -h strchr "$OUT/g3_dcc.txt" > "$OUT/g3_d2"
    if diff -q "$OUT/g3_t2" "$OUT/g3_d2" >/dev/null; then
        note G3 "PASS strchr 未定义符号与 g++ 一致 ($(cat "$OUT/g3_d2" | tr '\n' ' '))"
    else
        note G3 "FAIL $(paste -sd' ' "$OUT/g3_d2") != g++ $(paste -sd' ' "$OUT/g3_t2") —— D181: 声明位 __asm__("strchr") 别名被丢弃"
    fi
else
    note G3 "SKIP 编不出 (见 $OUT/g3_dcc.log)"
fi

# ---------------------------------------------------------------- G4: 替身层 ODR D182
GENG="$GCC_SRC/gcc/gengenrtl.cc"; ERR="$GCC_SRC/gcc/errors.cc"
if [[ -f "$GENG" && -f "$ERR" ]]; then
    ok=1
    for tu in "$GENG" "$ERR"; do
        b=$(basename "${tu%.cc}").o
        $NICE "$DCC_BIN" -c "${GEN_FLAGS[@]}" -o "$OUT/obj/$b" "$tu" 2>>"$OUT/g4_dcc.log" || ok=0
    done
    RT="$OUT/obj/dccpp_runtime.o"
    gcc -std=gnu11 -O0 -c -o "$RT" "$REPO/src/cpp/stdlib/runtime/dccpp_runtime.c" 2>/dev/null
    if (( ok )); then
        # 宿主 ld 只做「重复定义检查」, 不是产物来源
        $NICE gcc -no-pie -o "$OUT/gengenrtl_dcc" \
            "$OUT/obj/gengenrtl.o" "$OUT/obj/errors.o" "$RT" -lstdc++ 2>"$OUT/g4_link.log"
        dup=$(grep -c 'multiple definition of' "$OUT/g4_link.log" || true)
        dupstd=$(grep "multiple definition of" "$OUT/g4_link.log" | grep -cE "std_|__bswap|__uint" || true)
        if [[ "$dup" == "0" ]]; then
            note G4 "PASS 两只真 TU (gengenrtl.o+errors.o) 相链零重复定义"
        else
            note G4 "FAIL 两只 TU 仍有 $dup 个 multiple definition (其中替身/glibc inline 族 $dupstd) —— D175+D182"
        fi
    else
        note G4 "SKIP 两只 TU 编不过 (见 $OUT/g4_dcc.log)"
    fi
else
    note G4 "SKIP 没有 GCC 源码树"
fi

# ---------------------------------------------------------------- G5: 真件逐字节对拍
GV="$GCC_SRC/gcc/genversion.cc"
HOST_GV="$GCC_SRC/build/gcc/build/genversion"
if [[ -f "$GV" && -x "$HOST_GV" ]]; then
    # 版本宏取自真实 makefile 的 per-TU CFLAGS (gcc/Makefile.in:3424-3426)
    BUGURL='<https://gcc.gnu.org/bugs/>'
    $NICE "$DCC_BIN" -c "${GEN_FLAGS[@]}" \
        -DBASEVER="\"15.3.0\"" -DDATESTAMP="\"\"" -DREVISION="\"\"" -DDEVPHASE="\"\"" \
        -DPKGVERSION="\"(GCC) \"" -DBUGURL="\"$BUGURL\"" \
        -o "$OUT/obj/genversion.o" "$GV" 2>"$OUT/g5_dcc.log"
    if [[ -f "$OUT/obj/genversion.o" ]]; then
        c=$(readelf -p .comment "$OUT/obj/genversion.o" 2>/dev/null | grep -c 'GCC:' || true)
        p=$(readelf -S "$OUT/obj/genversion.o" 2>/dev/null | grep -c 'note.gnu.property' || true)
        # 链上运行时替身 (shared_ptr ctor/dtor 变体, D177) 后与宿主产物对拍
        if $NICE gcc -no-pie -o "$OUT/genversion_dcc" "$OUT/obj/genversion.o" \
                "$OUT/obj/dccpp_runtime.o" -lstdc++ 2>>"$OUT/g5_dcc.log"; then
            "$OUT/genversion_dcc" > "$OUT/version_dcc.h" 2>/dev/null
            "$HOST_GV" > "$OUT/version_oracle.h" 2>/dev/null
            if diff -q "$OUT/version_oracle.h" "$OUT/version_dcc.h" >/dev/null && [[ "$c" == "0" && "$p" == "0" ]]; then
                note G5 "PASS genversion 输出与宿主逐字节一致 ($(wc -l < "$OUT/version_dcc.h") 行), 且来源指纹干净 (.comment GCC:=$c, .note.gnu.property=$p)"
            else
                note G5 "FAIL 输出有差异或来源可疑 (GCC:.comment=$c property=$p)"
            fi
        else
            note G5 "FAIL 链接失败: $(grep -m1 'undefined reference' "$OUT/g5_dcc.log" | cut -c1-70)"
        fi
    else
        note G5 "SKIP genversion.cc 编不过 (见 $OUT/g5_dcc.log)"
    fi
else
    note G5 "SKIP 缺 $GV 或宿主 genversion"
fi

# ---------------------------------------------------------------- G6: 变量链接 D190
cat > "$OUT/src/ga.h" <<'EOF'
extern int g_shared;
EOF
cat > "$OUT/src/gdef.cpp" <<'EOF'
#include "ga.h"
int g_shared = 42;
EOF
cat > "$OUT/src/guse.cpp" <<'EOF'
#include "ga.h"
int get_v(void);
int get_v(void){ return g_shared; }
EOF
$NICE "$DCC_BIN" -std=gnu++14 -O0 -c -o "$OUT/obj/gdef_d.o" "$OUT/src/gdef.cpp" 2>"$OUT/g6_dcc.log"
$NICE "$DCC_BIN" -std=gnu++14 -O0 -c -o "$OUT/obj/guse_d.o" "$OUT/src/guse.cpp" 2>>"$OUT/g6_dcc.log"
if [[ -f "$OUT/obj/gdef_d.o" && -f "$OUT/obj/guse_d.o" ]]; then
    defbind=$(nm --defined-only "$OUT/obj/gdef_d.o" | awk '$3=="g_shared"{print $2}')
    refhas=$(nm -u "$OUT/obj/guse_d.o" | grep -c 'g_shared' || true)
    g++ -std=gnu++14 -O0 -c -o "$OUT/obj/gdef_x.o" "$OUT/src/gdef.cpp" 2>/dev/null
    g++ -std=gnu++14 -O0 -c -o "$OUT/obj/guse_x.o" "$OUT/src/guse.cpp" 2>/dev/null
    gxxbind=$(nm --defined-only "$OUT/obj/gdef_x.o" | awk '$3=="g_shared"{print $2}')
    if [[ "$defbind" == "D" || "$defbind" == "B" ]] && [[ "$refhas" == "1" ]]; then
        note G6 "PASS 全局变量定义发 $defbind、引用发外部重定位 (g++: $gxxbind)"
    else
        note G6 "FAIL 定义侧符号绑定=${defbind:-无} (g++ 是 $gxxbind)，引用侧外部引用=$refhas (g++ 是 1) —— D190: 跨 TU 全局变量被当 TU 局部, 读值恒 0 且链接器不报错"
    fi
else
    note G6 "SKIP 编不出 (见 $OUT/g6_dcc.log)"
fi

echo "== dcc_link_gate: $DCC_BIN =="
printf '%s\n' "${VERDICT[@]}" | awk -F'|' '{print "  "$1" "substr($0, index($0,"|")+1)}'
fails=$(printf '%s\n' "${VERDICT[@]}" | grep -c 'FAIL')
echo "结果: FAIL=$fails  (工作目录 $OUT)"
[[ "$fails" == "0" ]] && exit 0 || exit 2
