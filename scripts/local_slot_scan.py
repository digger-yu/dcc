#!/usr/bin/env python3
"""scripts/local_slot_scan.py —— 局部槽的冗余访问扫描（静态形态 + 动态权重）。

回答的问题：`docs/dcc-codegen-quality-gap.md` §2.7 里那 44.6% 的局部槽流量，
有多少是**可以在基本块内证明冗余**的，并且它们动态执行了多少次。

两类候选（都只依赖反汇编 + 一条 Callgrind 的“地址→Ir”剖面）：

  RELOAD   `mov [base+D], rX` … `mov rY, [base+D]`，中间没有写 D、没有跳入中段、
           且 rX（或它的副本）没有被改写 ⇒ 第二次装载可直接用寄存器。
  RMW      `mov rX, [base+D]; op rX, imm; mov [base+D], rX` ⇒ 可折成一条
           `op imm, [base+D]`（或寄存器家时直接 `op rX, imm`）。
           动态权重按这条序列的装载指令计。

块边界（事实清零）：函数入口、任何跳转/调用的**目标地址**、call/ret/无条件 jmp 之后、
以及 rsp 相对槽遇到 push/pop/sub rsp/add rsp。

用法：
    local_slot_scan.py <binary> [--cg <callgrind.instr.out>] [--top N] [--json out]
                           [--only FN] [--base r13,rbp,rsp]

没有 `--cg` 时只出静态条数（此时动态列显示 `-`）。
Callgrind 必须用 `--dump-instr=yes` 采集，否则没有指令地址。
"""

import argparse
import collections
import re
import subprocess
import sys


REG64 = {
    "rax": 0, "rcx": 1, "rdx": 2, "rbx": 3, "rsp": 4, "rbp": 5, "rsi": 6, "rdi": 7,
}
for _i in range(8, 16):
    REG64["r%d" % _i] = _i
# 32/16/8 位别名 -> 同一个物理号（写别名也算写，保守到“整号失效”）
ALIAS = {
    "eax": 0, "ecx": 1, "edx": 2, "ebx": 3, "esp": 4, "ebp": 5, "esi": 6, "edi": 7,
    "ax": 0, "cx": 1, "dx": 2, "bx": 3, "sp": 4, "bp": 5, "si": 6, "di": 7,
    "al": 0, "cl": 1, "dl": 2, "bl": 3, "spl": 4, "bpl": 5, "sil": 6, "dil": 7,
}
for _i in range(8, 16):
    ALIAS["r%dd" % _i] = _i
    ALIAS["r%dw" % _i] = _i
    ALIAS["r%db" % _i] = _i


def reg_of(tok):
    t = tok.strip().lower()
    if t in REG64:
        return REG64[t]
    if t in ALIAS:
        return ALIAS[t]
    return None


MEM_RE = re.compile(
    r"^(?:(BYTE|WORD|DWORD|QWORD|XMMWORD|OWORD)\s+PTR\s+)?"
    r"\[([a-z0-9]+)(?:\s*([+-])\s*(0x[0-9a-f]+|\d+))?\]$",
    re.I,
)
SIZE = {"BYTE": 1, "WORD": 2, "DWORD": 4, "QWORD": 8}


def parse_mem(op):
    """返回 (base, disp, len) 或 None。len 未知（无 PTR 前缀）按 0。"""
    m = MEM_RE.match(op.strip())
    if not m:
        return None
    size, base, sign, num = m.groups()
    disp = 0
    if num:
        disp = int(num, 16) if num.lower().startswith("0x") else int(num)
        if sign == "-":
            disp = -disp
    return base.lower(), disp, SIZE.get((size or "").upper(), 0)


def parse_binary(path):
    """-> list of (fn, [(addr, mnemonic, ops), ...])，保持地址顺序。"""
    out = subprocess.run(
        ["objdump", "-d", "--no-show-raw-insn", "-Mintel", path],
        capture_output=True, text=True, check=True,
    ).stdout
    funcs = []
    cur = None
    for line in out.splitlines():
        m = re.match(r"^([0-9a-f]+) <(.+)>:$", line)
        if m:
            cur = (m.group(2), [])
            funcs.append(cur)
            continue
        m = re.match(r"^\s*([0-9a-f]+):\t(.*)$", line)
        if not m or cur is None:
            continue
        ins = m.group(2).strip()
        if not ins:
            continue
        parts = ins.split(None, 1)
        mn = parts[0]
        ops = parts[1] if len(parts) > 1 else ""
        cur[1].append((int(m.group(1), 16), mn, ops))
    return funcs


def jump_targets(insns):
    """所有 jmp/jcc/call 的立即数目标（块起点）。寄存器/内存目标不产生静态目标。"""
    t = set()
    for addr, mn, ops in insns:
        if not (mn.startswith("j") or mn == "call"):
            continue
        m = re.match(r"^([0-9a-f]+)\b", ops)
        if m:
            t.add(int(m.group(1), 16))
    return t


MOVOPS = ("mov", "movq", "movl", "movw", "movb")
EXTOPS = ("movzx", "movsx", "movsxd", "movabs")
ALUOPS = ("add", "sub", "and", "or", "xor", "shl", "shr", "sar", "sal",
          "imul", "neg", "not", "inc", "dec")


def split_blocks(insns):
    """按跳转目标与控制流终结切基本块；返回 [(start, insns)]。"""
    targets = jump_targets(insns)
    blocks = []
    cur = []
    for ins in insns:
        addr = ins[0]
        if cur and addr in targets:
            blocks.append(cur)
            cur = []
        cur.append(ins)
        if ins[1] in ("jmp", "ret"):
            blocks.append(cur)
            cur = []
    if cur:
        blocks.append(cur)
    return blocks


def successors(blocks):
    """块号 -> 后继块号集合（条件分支同时有目标边与落空边）。"""
    index = {}
    for i, b in enumerate(blocks):
        index[b[0][0]] = i
    succ = [set() for _ in blocks]
    for i, b in enumerate(blocks):
        # 块内的条件分支（后面还可能跟一条无条件 jmp）同样产生一条边：
        # 只看块尾会把 `jbe L; jmp M` 里的 L 边丢掉（实测丢掉的就是 dispatch 那个 reload）。
        for addr, mn, ops in b:
            if mn == "jmp" or mn.startswith("j"):
                m = re.match(r"^([0-9a-f]+)\b", ops)
                if m and int(m.group(1), 16) in index:
                    succ[i].add(index[int(m.group(1), 16)])
        addr, mn, ops = b[-1]
        nxt = i + 1 if i + 1 < len(blocks) else None
        if mn in ("ret", "jmp"):
            continue
        if nxt is not None:
            succ[i].add(nxt)
    preds = [set() for _ in blocks]
    for i, ss in enumerate(succ):
        for j in ss:
            preds[j].add(i)
    return preds


ALUOPS = ("add", "sub", "and", "or", "xor", "shl", "shr", "sar", "sal",
          "imul", "neg", "not", "inc", "dec")
MOVOPS = ("mov", "movq", "movl", "movw", "movb")
EXTOPS = ("movzx", "movsx", "movsxd", "movabs")


def scan_function(insns, bases):
    """块级扫描：唯一前驱继承事实，多前驱从空开始。"""
    blocks = split_blocks(insns)
    preds = successors(blocks)
    out = []
    exit_state = [None] * len(blocks)

    for bi, block in enumerate(blocks):
        if len(preds[bi]) == 1:
            st = exit_state[next(iter(preds[bi]))]
            if st is None:
                ver, stores = [0] * 16, {}
            else:
                ver, stores = list(st[0]), dict(st[1])
        else:
            ver, stores = [0] * 16, {}
        prev_load = None
        alu_run = 0

        for addr, mn, ops in block:
            opnd = split_ops(ops)
            dst_mem = parse_mem(opnd[0]) if opnd else None
            src_mem = parse_mem(opnd[1]) if len(opnd) > 1 else None
            dst_reg = reg_of(opnd[0]) if opnd and not opnd[0].startswith("[") else None

            # 帧槽写
            if mn in MOVOPS and dst_mem and dst_mem[0] in bases:
                base, disp, ln = dst_mem
                src = reg_of(opnd[1]) if len(opnd) > 1 else None
                if prev_load and src is not None and alu_run > 0 \
                        and prev_load["base"] == base and prev_load["disp"] == disp \
                        and prev_load["reg"] == src:
                    out.append({"kind": "RMW", "addr": prev_load["addr"],
                                "base": base, "disp": disp, "len": ln})
                if src is not None:
                    stores[(base, disp)] = (src, ver[src])
                else:
                    stores.pop((base, disp), None)
                prev_load = None
                continue

            # 整字帧槽读
            if mn in MOVOPS and dst_reg is not None and src_mem and src_mem[0] in bases:
                base, disp, ln = src_mem
                st = stores.get((base, disp))
                if st is not None:
                    kind = "RELOAD_LIVE" if ver[st[0]] == st[1] else "RELOAD_DEAD"
                    out.append({"kind": kind, "addr": addr,
                                "base": base, "disp": disp, "len": ln})
                prev_load = {"addr": addr, "reg": dst_reg, "base": base, "disp": disp}
                alu_run = 0
                ver[dst_reg] += 1
                continue

            # 扩展帧槽读
            if mn in EXTOPS and dst_reg is not None and src_mem and src_mem[0] in bases:
                base, disp, ln = src_mem
                st = stores.get((base, disp))
                if st is not None:
                    kind = "RELOAD_LIVE" if ver[st[0]] == st[1] else "RELOAD_DEAD"
                    out.append({"kind": kind, "addr": addr,
                                "base": base, "disp": disp, "len": ln})
                prev_load = None
                ver[dst_reg] += 1
                continue

            # RMW 左半之后的同号 ALU
            if prev_load and mn in ALUOPS and dst_reg == prev_load["reg"] \
                    and not any(parse_mem(o) for o in opnd):
                alu_run += 1
                ver[dst_reg] += 1
                if alu_run > 3:
                    prev_load = None
                continue

            prev_load = None
            alu_run = 0
            if opnd:
                dm = parse_mem(opnd[0])
                if dm and dm[0] not in bases:
                    stores.clear()
            if mn == "call":
                for r in (0, 1, 2, 6, 7, 8, 9, 10, 11):
                    ver[r] += 1
                stores.clear()
            elif mn == "ret":
                # 无后继：清不清都不影响别人；jmp 不清，它的目标要继承这份事实。
                stores.clear()
            elif mn.startswith("push") or mn.startswith("pop") or \
                    (mn in ("sub", "add") and dst_reg == 4):
                for k in [k for k in stores if k[0] == "rsp"]:
                    del stores[k]
            # 只写目的操作数的指令才推进版本号：cmp/test/push/jcc 都不写 op1
            if dst_reg is not None and mn not in ("cmp", "test", "push", "nop") \
                    and not mn.startswith("j") and mn not in ("endbr64", "ud2"):
                ver[dst_reg] += 1

        exit_state[bi] = (ver, stores)
    return out


def split_ops(ops):
    # Intel 语法里逗号只在操作数之间（`[rbp+rcx*8+0x0]` 没有逗号）
    return ops.split(",") if ops else []


def load_cg(path):
    """Callgrind --dump-instr 的“地址→Ir”。与 ir_category.sh 同一套解码规则。"""
    ir = collections.Counter()
    addr = 0
    hold = call = False
    skip_re = re.compile(r"^(fl|fi|fe|ob|cob|cfl|cfi|jump|jcnd|jumps)=")
    for line in open(path, errors="replace"):
        line = line.rstrip("\n")
        if line.startswith("totals:"):
            hold = True
            continue
        if re.match(r"^(c?fn)=", line):
            hold = False
            continue
        if line.startswith("calls="):
            call = True
            continue
        if skip_re.match(line) or line.startswith("#") or re.match(r"^[a-z]+:", line):
            continue
        t = line.split()
        if len(t) < 2 or hold:
            continue
        if call:
            call = False
            continue
        p = t[0]
        if p == "*":
            pass
        elif p.startswith("0x"):
            addr = int(p, 16)
        elif p.startswith("+"):
            addr += int(p[1:])
        elif p.startswith("-"):
            addr -= int(p[1:])
        else:
            continue
        if t[-1].isdigit():
            ir[addr] += int(t[-1])
    return ir


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("--cg")
    ap.add_argument("--top", type=int, default=15)
    ap.add_argument("--only")
    ap.add_argument("--base", default="r13,rbp,rsp")
    ap.add_argument("--json")
    a = ap.parse_args()

    bases = set(x.strip() for x in a.base.split(",") if x.strip())
    ir = load_cg(a.cg) if a.cg else None

    rows = []
    for fn, insns in parse_binary(a.binary):
        if a.only and fn != a.only:
            continue
        for c in scan_function(insns, bases):
            c["fn"] = fn
            c["ir"] = ir.get(c["addr"], 0) if ir else 0
            rows.append(c)

    def agg(key):
        d = collections.Counter()
        for r in rows:
            d[key(r)] += 1
        return d

    total = collections.Counter()
    for r in rows:
        total[r["kind"]] += 1
    total_ir = collections.Counter()
    for r in rows:
        total_ir[r["kind"]] += r["ir"]

    print("== 静态候选（条）")
    for k in ("RELOAD_LIVE", "RELOAD_DEAD", "RMW"):
        print(f"  {k:12s} {total[k]:7d}")
    if ir:
        print("== 动态权重（Ir，按候选指令的地址计）")
        for k in ("RELOAD_LIVE", "RELOAD_DEAD", "RMW"):
            print(f"  {k:12s} {total_ir[k]:14,d}")

    by_fn = collections.Counter()
    by_fn_ir = collections.Counter()
    for r in rows:
        by_fn[r["fn"]] += 1
        by_fn_ir[r["fn"]] += r["ir"]
    order = sorted(by_fn, key=lambda f: (-by_fn_ir[f], -by_fn[f])) if ir else \
        sorted(by_fn, key=lambda f: -by_fn[f])
    print(f"== Top {a.top} 函数")
    print(f"  {'candidates':>10s} {'dyn_Ir':>14s}  function")
    for f in order[:a.top]:
        print(f"  {by_fn[f]:10d} {by_fn_ir[f]:14,d}  {f}")

    if a.json:
        import json
        with open(a.json, "w") as fh:
            json.dump(rows, fh)


if __name__ == "__main__":
    sys.exit(main())
