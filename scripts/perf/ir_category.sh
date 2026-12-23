#!/usr/bin/env bash
export DCC_MIR_FALLBACK="${DCC_MIR_FALLBACK:-1}"
# scripts/perf/ir_category.sh —— 动态指令分类：把 Callgrind 的「地址 → 执行次数」
# 与 objdump 的「地址 → 助记符/操作数」接起来，按**指令形态**聚合。
#
# 为什么需要它：按函数归因（cg_func_diff.sh）只能回答「哪个函数多」，
# 回答不了「多出来的指令长什么样」。这个脚本回答后者：
#
#   FRAME_LOAD/STORE   帧指针相对（r13/rbp）的装载/存储 —— 局部变量的家
#   STACK_LOAD/STORE   rsp 相对 —— 无帧指针的局部、调用实参暂存、push/pop
#   FIELD_LOAD/STORE   其它基址 —— 结构体/数组字段
#   REG_COPY           reg→reg 的 mov —— 暂存搬运
#   MOV_IMM            立即数搬入寄存器
#   EXTEND             movzx/movsx/movsxd（含内存源；单独成类，不再计入 LOAD）
#   ADDR_CALC          lea，以及 add/sub $imm,reg 的地址算术
#   ALU                寄存器之间的算术/逻辑
#   FRAME_RMW/STACK_RMW/FIELD_RMW  内存目的地的读改写（addl $1,-off(%r13) 这类）
#   CMP_TEST / SETCC / BRANCH / CALL_RET / STACK_PUSH / SIMD / OTHER
#
# **口径声明**（必须和读数一起看）：
#   * 用「基址寄存器」判族：dcc 的局部帧基址是 %r13；gcc 有帧指针时是 %rbp，
#     -O2 下常常没有帧指针、局部直接 rsp 相对。所以 gcc 的 FRAME_* 会偏小、
#     STACK_* 会偏大；拿 gcc 的 FRAME_* 直接和 dcc 的比是错的，要 FRAME+STACK 一起看。
#   * SPILL_RELOAD 和 CALL_SAVE_RESTORE 需要帧布局/ABI 信息，本脚本不做推断：
#     push/pop 单列 STACK_PUSH，其余一律按「访问形态」归类。
#   * 只统计落在给定二进制 .text 里的地址；libc/PLT 的执行量单列 EXTERNAL，
#     所以本表的总和小于程序总 Ir（覆盖率会打印出来）。
#
# 用法：
#   scripts/perf/ir_category.sh <cg.instr.out> <binary> [--func NAME]
#   scripts/perf/ir_category.sh --pair <ref.out>=<ref.bin> <cand.out>=<cand.bin> [--func NAME]
#
# 采集（必须有 --dump-instr=yes，否则没有指令地址）：
#   valgrind --tool=callgrind --dump-instr=yes --callgrind-out-file=cg.out \
#       ./speedtest1 --testset main --memdb :memory:
set -o pipefail

die() { echo "error: $*" >&2; exit 1; }

# ---------------------------------------------------------------- 分类核心
# 输入：<callgrind.instr.out> <binary> [func-filter]
# 输出：<category>\t<Ir>
classify_one() {
    local cg=$1 bin=$2 want=${3:-}
    local tmp; tmp=$(mktemp -d /tmp/ircat.XXXXXX) || die "mktemp 失败"

    objdump -d --no-show-raw-insn -Mintel "$bin" > "$tmp/dis.txt" || die "objdump 失败"

    # 1) 地址 → 类别 + 所属函数
    awk -v want="$want" '
        function hex2dec(s,   i,n,c) {
            sub(/^0x/, "", s); n = 0
            for (i = 1; i <= length(s); i++) {
                c = index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
                if (c < 0) return -1
                n = n * 16 + c
            }
            return n
        }
        function membase(op,   s) {
            if (index(op, "[") == 0) return ""
            s = op; sub(/^[^[]*\[/, "", s); sub(/\].*/, "", s)
            sub(/[+*-].*/, "", s)
            gsub(/[ \t]/, "", s)
            return s
        }
        function is_mem(op) { return index(op, "[") > 0 }
        # 目的地/源在 Intel 语法里是 op1 / op2
        function classify(mn, ops,   n, op, dst, src, b) {
            if (mn ~ /^(jmp|j[a-z]+)$/) return "BRANCH"
            if (mn ~ /^call/) return "CALL_RET"
            if (mn ~ /^ret/) return "CALL_RET"
            if (mn == "cmp" || mn == "test") return "CMP_TEST"
            if (mn ~ /^set/) return "SETCC"
            if (mn == "push" || mn == "pop") return "STACK_PUSH"
            if (mn == "lea") return "ADDR_CALC"
            if (mn ~ /^cmov/) return "ALU"
            if (mn ~ /^(add|sub|and|or|xor|shl|shr|sar|sal|imul|mul|idiv|div|neg|not|inc|dec|adc|sbb|rol|ror)$/) {
                n = split(ops, op, ",")
                dst = op[1]
                if (is_mem(dst)) {
                    b = membase(dst)
                    if (b == "r13" || b == "rbp") return "FRAME_RMW"
                    if (b == "rsp") return "STACK_RMW"
                    return "FIELD_RMW"
                }
                return "ALU"
            }
            if (mn ~ /^mov(zx|sx|sxd|abs)/) {
                # 扩展装载本身也是装载：按来源再分一次，否则帧流量会被 EXTEND 吃掉
                n = split(ops, op, ",")
                src = op[2]
                if (is_mem(src)) {
                    b = membase(src)
                    if (b == "r13" || b == "rbp") return "EXT_FRAME"
                    if (b == "rsp") return "EXT_STACK"
                    return "EXT_FIELD"
                }
                return "EXTEND"
            }
            if (mn ~ /^(cdqe|cdq|cqo|cwde|cbw)$/) return "EXTEND"
            if (mn == "mov" || mn == "movq" || mn == "movl" || mn == "movd") {
                n = split(ops, op, ",")
                dst = op[1]; src = op[2]
                if (is_mem(src)) {
                    b = membase(src)
                    if (b == "r13" || b == "rbp") return "FRAME_LOAD"
                    if (b == "rsp") return "STACK_LOAD"
                    return "FIELD_LOAD"
                }
                if (is_mem(dst)) {
                    b = membase(dst)
                    if (b == "r13" || b == "rbp") return "FRAME_STORE"
                    if (b == "rsp") return "STACK_STORE"
                    return "FIELD_STORE"
                }
                if (src ~ /^\$/) return "MOV_IMM"
                return "REG_COPY"
            }
            if (mn ~ /^(pxor|movaps|movups|movdqa|movdqu|vp|movss|movsd)/) return "SIMD"
            if (mn == "nop" || mn == "endbr64" || mn == "ud2" || mn == "hlt") return "OTHER"
            return "OTHER"
        }
        /^[0-9a-f]+ <(.+)>:$/ {
            name = $0; sub(/^[0-9a-f]+ </, "", name); sub(/>:$/, "", name)
            cur = name
            next
        }
        /^[ ]*[0-9a-f]+:\t/ {
            split($0, f, "\t")
            ins = f[2]
            if (ins == "") next
            mn = ins; sub(/[ \t].*/, "", mn)
            ops = ins; sub(/^[^ \t]+[ \t]+/, "", ops)
            # 地址在第一个 tab 之前
            a = f[1]; gsub(/[ :]/, "", a)
            printf "%d\t%s\t%s\n", hex2dec(a), classify(mn, ops), cur
        }
    ' "$tmp/dis.txt" > "$tmp/insn.tsv" || die "反汇编解析失败"

    # 2) 地址 → 动态 Ir（Callgrind 的 instr 位置是压缩的：绝对 / +N / -N / *）
    awk '
        /^part:/   { next }
        /^totals:/ { hold = 1; next }
        /^(fn|cfn)=/ { hold = 0; next }
        /^calls=/  { call = 1; next }
        /^(fl|fi|fe|ob|cob|cfl|cfi|jump|jcnd|jumps)=/ { next }
        /^#/ || /^[a-z]+:/ { next }
        NF >= 2 && !hold {
            if (call) { call = 0; next }
            p = $1
            if (p == "*") { }
            else if (p ~ /^0x/) addr = strtonum(p)
            else if (p ~ /^\+/) addr += strtonum(substr(p, 2))
            else if (p ~ /^-/)  addr -= strtonum(substr(p, 2))
            else next
            ir[addr] += $NF
        }
        END { for (a in ir) printf "%s\t%d\n", a, ir[a] }
    ' "$cg" > "$tmp/ir.tsv" || die "callgrind 解析失败"

    # 3) 连接 + 聚合
    awk -F'\t' '
        NR == FNR { cat[$1] = $2; fn[$1] = $3; next }
        {
            c = cat[$1]
            if (c == "") { ext += $2; next }
            if (want != "" && fn[$1] != want) { skip += $2; next }
            tot[c] += $2; all += $2
        }
        END {
            for (c in tot) printf "%s\t%d\n", c, tot[c]
            printf "__TOTAL__\t%d\n__EXTERNAL__\t%d\n__SKIPPED__\t%d\n", all, ext, skip
        }
    ' want="$want" "$tmp/insn.tsv" "$tmp/ir.tsv" > "$tmp/cat.tsv"

    cat "$tmp/cat.tsv"
    rm -rf "$tmp"
}

print_table() { # <label>，从 stdin 读 cat.tsv
    awk -F'\t' -v label="$1" '
        $1 == "__TOTAL__"    { total = $2; next }
        $1 == "__EXTERNAL__" { ext = $2; next }
        $1 == "__SKIPPED__"  { skip = $2; next }
        { v[$1] = $2; s += $2 }
        END {
            printf "%-12s %14s %8s\n", "category", "Ir", "share"
            # 固定顺序，未知类别排最后
            order = "FRAME_LOAD FRAME_STORE EXT_FRAME STACK_LOAD STACK_STORE EXT_STACK " \
                    "FIELD_LOAD FIELD_STORE EXT_FIELD FRAME_RMW STACK_RMW FIELD_RMW " \
                    "REG_COPY MOV_IMM EXTEND ADDR_CALC " \
                    "ALU CMP_TEST SETCC BRANCH CALL_RET STACK_PUSH SIMD OTHER"
            n = split(order, o, " ")
            for (i = 1; i <= n; i++)
                if (o[i] in v) printf "%-12s %14d %7.2f%%\n", o[i], v[o[i]], 100*v[o[i]]/s
            for (c in v) if (index(" " order " ", " " c " ") == 0)
                printf "%-12s %14d %7.2f%%\n", c, v[c], 100*v[c]/s
            printf "%-12s %14d %7.2f%%\n", "== in-binary", s, 100
            if (skip) printf "%-12s %14d\n", "== other fns", skip
            printf "%-12s %14d\n", "== external", ext
            printf "%-12s %14d\n", "== program", s + ext + skip
        }
    '
}

case ${1:-} in
    --pair)
        a=$2; b=$3; shift 3
        want=""; while [ $# -gt 0 ]; do case $1 in --func) want=$2; shift 2 ;; *) die "未知参数 $1" ;; esac; done
        [ -n "$a" ] && [ -n "$b" ] || die "pair 需要 <out>=<bin> <out>=<bin>"
        ta=$(mktemp /tmp/ircat.a.XXXXXX); tb=$(mktemp /tmp/ircat.b.XXXXXX)
        trap 'rm -f "$ta" "$tb"' EXIT
        classify_one "${a%%=*}" "${a#*=}" "$want" > "$ta"
        classify_one "${b%%=*}" "${b#*=}" "$want" > "$tb"
        awk -F'\t' -v an="${a%%=*}" -v bn="${b%%=*}" '
            NR == FNR { A[$1] = $2; next }
            { B[$1] = $2 }
            END {
                order = "FRAME_LOAD FRAME_STORE EXT_FRAME STACK_LOAD STACK_STORE EXT_STACK " \
                        "FIELD_LOAD FIELD_STORE EXT_FIELD FRAME_RMW STACK_RMW FIELD_RMW " \
                        "REG_COPY MOV_IMM EXTEND ADDR_CALC " \
                        "ALU CMP_TEST SETCC BRANCH CALL_RET STACK_PUSH SIMD OTHER"
                printf "%-12s %14s %14s %14s %8s\n", "category", "ref_Ir", "cand_Ir", "delta", "ratio"
                n = split(order, o, " ")
                for (i = 1; i <= n; i++) {
                    c = o[i]
                    if (!(c in A) && !(c in B)) continue
                    d = B[c] - A[c]
                    r = (A[c] > 0) ? sprintf("%.2f", B[c]/A[c]) : "-"
                    printf "%-12s %14d %14d %14d %8s\n", c, A[c], B[c], d, r
                }
                printf "%-12s %14d %14d %14d\n", "== in-binary", A["__TOTAL__"], B["__TOTAL__"], B["__TOTAL__"]-A["__TOTAL__"]
                printf "%-12s %14d %14d %14d\n", "== external", A["__EXTERNAL__"], B["__EXTERNAL__"], B["__EXTERNAL__"]-A["__EXTERNAL__"]
                printf "%-12s %14d %14d %14d\n", "== program", A["__TOTAL__"]+A["__EXTERNAL__"], B["__TOTAL__"]+B["__EXTERNAL__"], (B["__TOTAL__"]+B["__EXTERNAL__"])-(A["__TOTAL__"]+A["__EXTERNAL__"])
            }' "$ta" "$tb"
        exit 0
        ;;
    -h|--help|"") sed -n '2,40p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
esac

[ $# -ge 2 ] || die "用法: $0 <cg.instr.out> <binary> [--func NAME]"
cg=$1; bin=$2; shift 2
want=""; while [ $# -gt 0 ]; do case $1 in --func) want=$2; shift 2 ;; *) die "未知参数 $1" ;; esac; done
classify_one "$cg" "$bin" "$want" | print_table "Ir"
