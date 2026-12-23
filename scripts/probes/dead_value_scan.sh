#!/usr/bin/env bash
# scripts/probes/dead_value_scan.sh —— 机器层的「值有没有人读」扫描（只读产物，不改编译）。
#
# 四个子命令，回答四个问题：
#
#   slots    基本块内的同槽往返
#              RELOAD_LIVE  存槽的源寄存器到读点时还没被改写 ⇒ 可直接用寄存器
#              RELOAD_DEAD  已经被改写 ⇒ 值需要留在寄存器（分配问题，不是窥孔）
#              RMW          `mov rX,[槽]; op rX,imm; mov [槽],rX` ⇒ 可折成一条
#   restore  调用后的帧槽恢复装载，目的寄存器在该点已死（跨调用保活的上界）
#   pushpop  块内 push/pop 配对，pop 的目的寄存器已死
#   deadslot 整函数内从未被装载过的帧槽，其每条存槽都是死存储
#
# 为什么是 awk 不是 Python：仓库规则要求入库脚本优先 bash；本工具只做
# 「objdump 文本 + 一张地址→计数表 + 聚合」，正是 awk 的形状。
#
# 动态权重来自 Callgrind（`--dump-instr=yes` 的 `Ir`），按**记录地址**取值；
# 没有 `--cg` 时动态列打印 `-`，静态读数仍然有效。
#
# 用法:
#   scripts/probes/dead_value_scan.sh <slots|restore|pushpop|deadslot|all> <binary> \
#       [--cg <callgrind.instr.out>] [--top N] [--func NAME]
set -o pipefail

die() { echo "error: $*" >&2; exit 1; }

CMD=${1:-}; shift || true
BIN=${1:-}; shift || true
[ -n "$CMD" ] && [ -n "$BIN" ] || die "用法见文件头"
[ -f "$BIN" ] || die "找不到二进制: $BIN"

CG=""; TOP=12; ONLY=""
while [ $# -gt 0 ]; do
    case $1 in
        --cg) CG=$2; shift 2 ;;
        --top) TOP=$2; shift 2 ;;
        --func) ONLY=$2; shift 2 ;;
        *) die "未知参数: $1" ;;
    esac
done
[ -z "$CG" ] || [ -f "$CG" ] || die "找不到 callgrind 剖面: $CG"

TMP=$(mktemp -d /tmp/dvs.XXXXXX) || die "mktemp 失败"
trap 'rm -rf "$TMP"' EXIT
objdump -d --no-show-raw-insn -Mintel "$BIN" > "$TMP/dis.txt" || die "objdump 失败"

# ---------------------------------------------------------------- 公共 awk 函数
awk_lib() {
    cat <<'AWK'
function hex2dec(s,   i,n,c) {
    sub(/^0x/, "", s); n = 0
    for (i = 1; i <= length(s); i++) {
        c = index("0123456789abcdef", tolower(substr(s, i, 1))) - 1
        if (c < 0) return -1
        n = n * 16 + c
    }
    return n
}
function init_tables(   i, a) {
    split("rax rcx rdx rbx rsp rbp rsi rdi", a, " "); for (i = 1; i <= 8; i++) REG[a[i]] = i - 1
    for (i = 8; i <= 15; i++) REG["r" i] = i
    split("eax ecx edx ebx esp ebp esi edi", a, " "); for (i = 1; i <= 8; i++) REG[a[i]] = i - 1
    split("ax cx dx bx sp bp si di", a, " "); for (i = 1; i <= 8; i++) REG[a[i]] = i - 1
    split("al cl dl bl spl bpl sil dil", a, " "); for (i = 1; i <= 8; i++) REG[a[i]] = i - 1
    split("ah ch dh bh", a, " "); for (i = 1; i <= 4; i++) REG[a[i]] = i - 1
    for (i = 8; i <= 15; i++) { REG["r" i "d"] = i; REG["r" i "w"] = i; REG["r" i "b"] = i; REG["r" i "l"] = i }
    split("mov movq movl movw movb", a, " "); for (i in a) MOVSET[a[i]] = 1
    split("movzx movsx movsxd movabs", a, " "); for (i in a) EXTSET[a[i]] = 1
    split("add sub and or xor adc sbb shl shr sar sal rol ror neg not inc dec imul", a, " ")
    for (i in a) ALUSET[a[i]] = 1
}
function reg(t,   s) { s = tolower(t); gsub(/[ \t%]/, "", s); return (s in REG) ? REG[s] : -1 }
function commafy(n,   s, r) {
    if (n < 0) return "-" commafy(-n)
    s = sprintf("%d", n); r = ""
    while (length(s) > 3) { r = "," substr(s, length(s) - 2) r; s = substr(s, 1, length(s) - 3) }
    return s r
}
function pct(a, b) { return (b > 0) ? sprintf("%.1f%%", 100.0 * a / b) : "-" }
function has_mem(s) { return index(s, "[") > 0 }
# 内存操作数的 (base, disp) 键；非内存返回 ""
function memkey(s,   m, b, d) {
    if (index(s, "[") == 0) return ""
    m = s; sub(/^[^[]*\[/, "", m); sub(/\].*/, "", m)
    b = m; sub(/[+*-].*/, "", b); gsub(/[ \t%]/, "", b)
    d = m; sub(/^[^+*-]*/, "", d); gsub(/[ \t]/, "", d)
    MB[b, d] = 1
    return b SUBSEP d
}
function membase(k,   p) { split(k, p, SUBSEP); return p[1] }
function memdisp(k,   p) { split(k, p, SUBSEP); return p[2] }
function is_frame(k,   b) { b = membase(k); return b == "r13" || b == "rbp" || b == "rsp" }
AWK
}

# ---------------------------------------------------------------- 反汇编装载
# 产出：FN[addr]、MN[addr]、OPS[addr]、IR[addr]（可选）、函数序 ORDER[1..NFN]
LOAD_AWK='
'"$(awk_lib)"'
BEGIN { init_tables(); HAS_CG = (ARGV[1] != "/dev/null") }
FILENAME == ARGV[1] {
    if ($0 ~ /^totals:/) { hold = 1; next }
    if ($0 ~ /^(c?fn)=/) { hold = 0; next }
    if ($0 ~ /^calls=/) { call = 1; next }
    if ($0 ~ /^(fl|fi|fe|ob|cob|cfl|cfi|jump|jcnd|jumps)=/) next
    if ($0 ~ /^#/ || $0 ~ /^[a-z]+:/) next
    if (hold || NF < 2) next
    if (call) { call = 0; next }
    p = $1
    if (p == "*") { }
    else if (p ~ /^0x/) addr = strtonum(p)
    else if (p ~ /^\+/) addr += strtonum(substr(p, 2))
    else if (p ~ /^-/)  addr -= strtonum(substr(p, 2))
    else next
    if ($NF ~ /^[0-9]+$/) IR[addr] += $NF
    next
}
/^[0-9a-f]+ <(.+)>:$/ {
    name = $0; sub(/^[0-9a-f]+ </, "", name); sub(/>:$/, "", name)
    fn = name; if (!(fn in SEEN)) { SEEN[fn] = 1; ORDER[++NFN] = fn }
    next
}
/^[ ]*[0-9a-f]+:\t/ {
    if (fn == "") next
    split($0, TF, "\t")
    ins = TF[2]; if (ins == "") next
    a = TF[1]; gsub(/[ :]/, "", a); a = hex2dec(a)
    if (!(fn in SEEN)) { SEEN[fn] = 1; ORDER[++NFN] = fn }
    ADDR[fn, ++CNT[fn]] = a
    FN[a] = fn
    MN[a] = ins; sub(/[ \t].*/, "", MN[a])
    OPS[a] = ins; sub(/^[^ \t]+[ \t]+/, "", OPS[a])
    next
}'

# ---------------------------------------------------------------- slots
run_slots() {
    { echo "$LOAD_AWK"; cat <<'AWK'
END {
    for (fi = 1; fi <= NFN; fi++) {
        fname = ORDER[fi]
        if (want != "" && fname != want) continue
        scan_slots(fname)
    }
    split("RELOAD_LIVE RELOAD_DEAD RMW", ks, " ")
    print "== 静态候选（条）"
    for (i = 1; i <= 3; i++) printf "  %-12s %7d\n", ks[i], KIND[ks[i]] + 0
    if (HAS_CG) {
        print "== 动态权重（Ir，按候选指令的地址计）"
        for (i = 1; i <= 3; i++) printf "  %-12s %14s\n", ks[i], commafy(DYN[ks[i]] + 0)
    }
    print "== Top " top " 函数"
    printf "  %10s %14s  %s\n", "candidates", (HAS_CG ? "dyn_Ir" : "-"), "function"
    n = 0; for (ff in FNCNT) ORD[++n] = ff
    for (i = 2; i <= n; i++) { v = ORD[i]; j = i - 1
        while (j >= 1 && (FNIR[ORD[j]] < FNIR[v] || (FNIR[ORD[j]] == FNIR[v] && FNCNT[ORD[j]] < FNCNT[v]))) { ORD[j+1] = ORD[j]; j-- }
        ORD[j+1] = v
    }
    for (i = 1; i <= n && i <= top; i++) { ff = ORD[i]; printf "  %10d %14s  %s\n", FNCNT[ff], commafy(FNIR[ff]), ff }
}
function emit(kind, a, fnm) {
    KIND[kind]++; if (a in IR) DYN[kind] += IR[a]
    FNCNT[fnm]++; FNIR[fnm] += (a in IR) ? IR[a] : 0
}
function scan_slots(fname,   n,i,j,bi,nb,a,mn,ops,t,last, np,only,r,ver,stores,prev,alu,
                          nops,op,dm,sm,dreg,dmem,smem,src,slot,sv,kind,cc,cs,k,EXV,EXS) {
    n = CNT[fname]

    split("", TGT)
    for (i = 1; i <= n; i++) {
        a = ADDR[fname, i]; mn = MN[a]; ops = OPS[a]
        if (mn == "jmp" || mn ~ /^j/) if (match(ops, /^[0-9a-f]+/)) TGT[hex2dec(substr(ops, 1, RLENGTH))] = 1
    }
    nb = 0; BS[0] = 1
    for (i = 1; i <= n; i++) {
        a = ADDR[fname, i]
        if (i > 1 && BS[nb] < i && (a in TGT)) { BE[nb] = i - 1; BS[++nb] = i }
        if (MN[a] == "jmp" || MN[a] == "ret") { BE[nb] = i; BS[++nb] = i + 1 }
    }
    # 收尾：`nb` 是已闭合块数，下标 nb 是当前打开的块；
    # 它非空就闭合它（块数 +1），空就丢掉。
    if (BS[nb] <= n) { BE[nb] = n; nb++ }

    split("", SUC)
    for (bi = 0; bi < nb; bi++) {
        for (i = BS[bi]; i <= BE[bi]; i++) {
            a = ADDR[fname, i]; mn = MN[a]; ops = OPS[a]
            if ((mn == "jmp" || mn ~ /^j/) && match(ops, /^[0-9a-f]+/)) {
                t = hex2dec(substr(ops, 1, RLENGTH))
                for (j = 0; j < nb; j++) if (ADDR[fname, BS[j]] == t) SUC[bi, j] = 1
            }
        }
        last = MN[ADDR[fname, BE[bi]]]
        if (last != "ret" && last != "jmp" && bi + 1 < nb) SUC[bi, bi + 1] = 1
    }
    split("", EXV); split("", EXS); split("", DONE)
    for (bi = 0; bi < nb; bi++) {
        np = 0; only = -1
        for (j = 0; j < nb; j++) if ((j, bi) in SUC) { np++; only = j }
        split("", ver); split("", stores)
        if (np == 1 && (only in DONE)) {
            for (r = 0; r < 16; r++) ver[r] = EXV[only, r]
            for (k in EXS) if (index(k, only SUBSEP) == 1) stores[substr(k, length(only) + 2)] = EXS[k]
        }
        prev = -1; alu = 0
        for (i = BS[bi]; i <= BE[bi]; i++) {
            a = ADDR[fname, i]; mn = MN[a]; ops = OPS[a]
            nops = split(ops, op, ",")
            dmem = (nops > 0) ? memkey(op[1]) : ""
            smem = (nops > 1) ? memkey(op[2]) : ""
            dreg = (nops > 0 && !has_mem(op[1])) ? reg(op[1]) : -1
            if ((mn in MOVSET) && dmem != "" && is_frame(dmem)) {
                src = (nops > 1 && !has_mem(op[2])) ? reg(op[2]) : -1
                slot = dmem
                if (prev >= 0 && src >= 0 && alu > 0 && PLOT[prev] == slot && PREG[prev] == src) emit("RMW", prev, fname)
                if (src >= 0) stores[slot] = src SUBSEP ver[src]; else delete stores[slot]
                prev = -1
                continue
            }
            if ((mn in MOVSET) && dreg >= 0 && smem != "" && is_frame(smem)) {
                slot = smem
                if (slot in stores) {
                    split(stores[slot], sv, SUBSEP)
                    emit((ver[sv[1]] == sv[2]) ? "RELOAD_LIVE" : "RELOAD_DEAD", a, fname)
                }
                prev = a; PLOT[a] = slot; PREG[a] = dreg; alu = 0; ver[dreg]++
                continue
            }
            if ((mn in EXTSET) && dreg >= 0 && smem != "" && is_frame(smem)) {
                slot = smem
                if (slot in stores) {
                    split(stores[slot], sv, SUBSEP)
                    emit((ver[sv[1]] == sv[2]) ? "RELOAD_LIVE" : "RELOAD_DEAD", a, fname)
                }
                prev = -1; ver[dreg]++
                continue
            }
            if (prev >= 0 && (mn in ALUSET) && dreg == PREG[prev] && !has_mem(ops)) {
                alu++; ver[dreg]++
                if (alu > 3) prev = -1
                continue
            }
            prev = -1; alu = 0
            if (dmem != "" && !is_frame(dmem)) split("", stores)
            if (mn == "call") {
                split("0 1 2 6 7 8 9 10 11", cs, " ")
                for (cc = 1; cc <= 9; cc++) ver[cs[cc]]++
                split("", stores)
            } else if (mn == "ret") {
                split("", stores)
            } else if (mn ~ /^push/ || mn ~ /^pop/ || ((mn == "sub" || mn == "add") && dreg == 4)) {
                for (k in stores) if (index(k, "rsp" SUBSEP) == 1) delete stores[k]
            }
            if (dreg >= 0 && mn != "cmp" && mn != "test" && mn != "push" && mn != "nop" && mn !~ /^j/ && mn != "endbr64" && mn != "ud2") ver[dreg]++
        }
        for (r = 0; r < 16; r++) EXV[bi, r] = ver[r]
        for (k in stores) EXS[bi SUBSEP k] = stores[k]
        DONE[bi] = 1
    }
}
AWK
    } > "$TMP/slots.awk"
    awk -v want="$ONLY" -v top="$TOP" -f "$TMP/slots.awk" "${CG:-/dev/null}" "$TMP/dis.txt"
}



# ---------------------------------------------------------------- deadslot
# 整函数内从未被装载过的帧槽：对它的每条存槽都是死存储。
# 只在「本函数没有取过帧地址」时成立（`lea reg,[r13/rbp+…]` 一出现就放弃本函数）：
# 取过地址后，调用或被调方都可能通过指针读写这些槽，静态看不到。
run_deadslot() {
    { echo "$LOAD_AWK"; cat <<'AWK'
END {
    for (fi = 1; fi <= NFN; fi++) {
        f = ORDER[fi]
        if (want != "" && f != want) continue
        scan_deadslot(f)
    }
    print "== 整函数内从未被装载过的帧槽（每条存槽都是死存储）"
    printf "  %-16s %8d\n", "stores", TOT
    if (HAS_CG) printf "  %-16s %14s\n", "dead (dyn Ir)", commafy(DSIR)
    print "== Top " top " 函数"
    printf "  %8s %14s  %s\n", "sites", (HAS_CG ? "dyn_Ir" : "-"), "function"
    n = 0; for (k in CNT_F) ORD2[++n] = k
    for (i = 2; i <= n; i++) { v = ORD2[i]; j = i - 1
        while (j >= 1 && (CNT_IR[ORD2[j]] < CNT_IR[v] || (CNT_IR[ORD2[j]] == CNT_IR[v] && CNT_F[ORD2[j]] < CNT_F[v]))) { ORD2[j+1] = ORD2[j]; j-- }
        ORD2[j+1] = v
    }
    for (i = 1; i <= n && i <= top; i++) printf "  %8d %14s  %s\n", CNT_F[ORD2[i]], (HAS_CG ? commafy(CNT_IR[ORD2[i]]) : "-"), ORD2[i]
}
function is_frame13(k,   b) { b = membase(k); return b == "r13" || b == "rbp" }
function scan_deadslot(f,   i,a,k,nops,op,mk,haslea) {
    haslea = 0
    for (i = 1; i <= CNT[f]; i++) {
        a = ADDR[f, i]
        if (MN[a] != "lea") continue
        nops = split(OPS[a], op, ",")
        for (k = 1; k <= nops; k++) { mk = memkey(op[k]); if (mk != "" && is_frame13(mk)) haslea = 1 }
    }
    if (haslea) return
    split("", LDS)
    for (i = 1; i <= CNT[f]; i++) {
        a = ADDR[f, i]; nops = split(OPS[a], op, ",")
        if (((MN[a] in MOVSET) || (MN[a] in EXTSET)) && nops > 1) {
            mk = memkey(op[2]); if (mk != "" && is_frame13(mk)) LDS[mk] = 1
        }
    }
    for (i = 1; i <= CNT[f]; i++) {
        a = ADDR[f, i]; nops = split(OPS[a], op, ",")
        if (!(MN[a] in MOVSET) || nops < 1) continue
        mk = memkey(op[1])
        if (mk == "" || !is_frame13(mk)) continue
        if (mk in LDS) continue
        TOT++; if (HAS_CG) DSIR += (a in IR) ? IR[a] : 0
        CNT_F[f]++; CNT_IR[f] += (a in IR) ? IR[a] : 0
    }
}
AWK
    } > "$TMP/dead.awk"
    awk -v want="$ONLY" -v top="$TOP" -f "$TMP/dead.awk" "${CG:-/dev/null}" "$TMP/dis.txt"
}

case "$CMD" in
    slots) run_slots ;;
    deadslot) run_deadslot ;;
    all) run_slots; echo; run_deadslot ;;
    *) die "未知子命令: $CMD（slots|deadslot|all）" ;;
esac
