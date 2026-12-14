#!/usr/bin/env python3
"""scripts/block_liveness_scan.py —— 机器层基本块 + 寄存器活性，用来量「调用后恢复装载
的目的寄存器已经死了」这一类的浪费（`persist_ext_homes` 的上界）。

为什么需要它：`docs/dcc-codegen-quality-gap.md` §2.7 显示局部槽流量占差距 44.6%，
其中一部分是「调用前后无条件存/取扩展寄存器家」。判断一对存/取有没有意义，只需要一个
标准活性问题：**恢复装载写出的寄存器，在这条指令之后还活着吗？** 不活 ⇒ 这条装载
（以及为它服务的那次存出）是死的。

本脚本只做机器层分析，不依赖编译器的 IR：

  * 基本块：函数入口、任何跳转目标、`jmp`/`ret` 之后切块；条件分支不断开落空边。
  * `USE/DEF`：GP 号集合；写 8/16/32 位别名按「整号被定义」处理（保守，宁可少报死值）。
  * `LIVE_OUT[B] = ∪ LIVE_IN[S]`，`LIVE_IN[B] = USE[B] ∪ (LIVE_OUT[B] − DEF[B])`，
    逆向不动点迭代。
  * 未知助记符一律按「读到它提到的所有寄存器、不定义任何寄存器」处理 —— 只会少报，不会
    多报，所以输出是**下界**。

用法：
    block_liveness_scan.py <binary> [--cg <callgrind.instr.out>] [--top N] [--json OUT]

输出：
    CALL_RESTORE_DEAD   紧跟在 call 之后的帧槽装载，且目的寄存器在该点不活跃
    CALL_RESTORE_ALL    紧跟在 call 之后的帧槽装载总数
    （可选）动态权重按装载指令地址从 Callgrind 剖面取。
"""

import argparse
import collections
import json
import re
import subprocess
import sys

REG64 = {"rax": 0, "rcx": 1, "rdx": 2, "rbx": 3, "rsp": 4, "rbp": 5, "rsi": 6, "rdi": 7}
for _i in range(8, 16):
    REG64["r%d" % _i] = _i
ALIAS = {
    "eax": 0, "ecx": 1, "edx": 2, "ebx": 3, "esp": 4, "ebp": 5, "esi": 6, "edi": 7,
    "ax": 0, "cx": 1, "dx": 2, "bx": 3, "sp": 4, "bp": 5, "si": 6, "di": 7,
    "al": 0, "cl": 1, "dl": 2, "bl": 3, "ah": 0, "ch": 1, "dh": 2, "bh": 3,
    "spl": 4, "bpl": 5, "sil": 6, "dil": 7,
}
for _i in range(8, 16):
    ALIAS["r%dd" % _i] = _i
    ALIAS["r%dw" % _i] = _i
    ALIAS["r%db" % _i] = _i
    ALIAS["r%dl" % _i] = _i

# call 之后的调用者保存寄存器：call 定义它们（kill）
CALLER_SAVED = {0, 1, 2, 6, 7, 8, 9, 10, 11}
# 返回指令读到（`ret` 之后 rax 是返回值）
RET_USES = {0}

ALU_RMW = {"add", "sub", "and", "or", "xor", "adc", "sbb", "shl", "shr", "sar", "sal",
           "rol", "ror", "neg", "not", "inc", "dec", "imul"}
MOVS = {"mov", "movabs", "movq", "movl", "movw", "movb"}
EXTS = {"movzx", "movsx", "movsxd"}

MEM_RE = re.compile(r"\[([^\]]*)\]")


def reg_of(tok):
    t = tok.strip().lstrip("%").lower()
    return REG64.get(t, ALIAS.get(t))


def mem_regs(op):
    """内存操作数里出现的寄存器号（base/index）。"""
    m = MEM_RE.search(op)
    if not m:
        return set()
    out = set()
    for part in re.split(r"[+*-]", m.group(1)):
        r = reg_of(part.split("*")[0])
        if r is not None:
            out.add(r)
    return out


def split_ops(ops):
    if not ops:
        return []
    return [o.strip() for o in ops.split(",")]


def effects(mn, ops):
    """(uses, defs, touches_mem) —— 对未知助记符取保守（全读、不写）。"""
    op = split_ops(ops)
    uses, defs = set(), set()
    for o in op:
        uses |= mem_regs(o)
    mem = any(MEM_RE.search(o) for o in op)
    d0 = reg_of(op[0]) if op and not op[0].startswith("[") else None
    s0 = reg_of(op[1]) if len(op) > 1 and not op[1].startswith("[") else None

    if mn in MOVS or mn in EXTS:
        if d0 is not None:
            defs.add(d0)
        if s0 is not None:
            uses.add(s0)
        return uses, defs, mem
    if mn == "lea":
        if d0 is not None:
            defs.add(d0)
        return uses, defs, False
    if mn in ("cmp", "test"):
        for o in op:
            r = reg_of(o)
            if r is not None:
                uses.add(r)
        return uses, defs, False
    if mn.startswith("set"):
        if d0 is not None:
            defs.add(d0)
        return uses, defs, False
    if mn.startswith("cmov"):
        if d0 is not None:
            defs.add(d0)
            uses.add(d0)
        if s0 is not None:
            uses.add(s0)
        return uses, defs, False
    if mn in ALU_RMW:
        if d0 is not None:
            defs.add(d0)
            uses.add(d0)
        if s0 is not None:
            uses.add(s0)
        return uses, defs, mem
    if mn == "push":
        if d0 is not None:
            uses.add(d0)
        uses.add(4)
        defs.add(4)
        return uses, defs, True
    if mn == "pop":
        if d0 is not None:
            defs.add(d0)
        uses.add(4)
        defs.add(4)
        return uses, defs, True
    if mn == "call":
        # 实参寄存器是**隐式读**：`mov rdi,[slot]; call f` 里的 rdi 显然不是死值。
        # 不建模这一条会把「下一个调用的实参准备」全算成死恢复装载（实测占七成）。
        uses |= {0, 1, 2, 6, 7, 8, 9}
        defs |= CALLER_SAVED
        return uses, defs, True
    if mn == "ret":
        return set(RET_USES) | {4}, set(), True
    if mn == "jmp":
        if op:
            r = reg_of(op[0])
            if r is not None:
                uses.add(r)
        return uses, defs, False
    if mn.startswith("j"):
        return uses, defs, False
    if mn in ("cdq", "cqo", "cdqe", "cwde"):
        uses.add(0)
        if mn in ("cdq", "cqo"):
            defs.add(2)
        return uses, defs, False
    if mn in ("idiv", "div"):
        uses |= {0, 2}
        defs |= {0, 2}
        return uses, defs, mem
    if mn == "mul":
        uses.add(0)
        defs |= {0, 2}
        return uses, defs, mem
    if mn == "xchg":
        for o in op:
            r = reg_of(o)
            if r is not None:
                uses.add(r)
                defs.add(r)
        return uses, defs, mem
    if mn in ("nop", "endbr64", "ud2", "hlt", "leave"):
        return uses, defs, mem
    # 未知：只读、不写（少报死值）
    for o in op:
        r = reg_of(o)
        if r is not None:
            uses.add(r)
    return uses, defs, mem


def parse_binary(path):
    out = subprocess.run(
        ["objdump", "-d", "--no-show-raw-insn", "-Mintel", path],
        capture_output=True, text=True, check=True,
    ).stdout
    funcs, cur = [], None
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
        p = ins.split(None, 1)
        cur[1].append((int(m.group(1), 16), p[0], p[1] if len(p) > 1 else ""))
    return funcs


def make_blocks(insns):
    targets = set()
    for a, mn, ops in insns:
        if mn == "jmp" or mn.startswith("j"):
            m = re.match(r"^([0-9a-f]+)\b", ops)
            if m:
                targets.add(int(m.group(1), 16))
    blocks, cur = [], []
    for ins in insns:
        if cur and (ins[0] in targets):
            blocks.append(cur)
            cur = []
        cur.append(ins)
        if ins[1] in ("jmp", "ret"):
            blocks.append(cur)
            cur = []
    if cur:
        blocks.append(cur)
    return blocks, targets


def successors(blocks):
    index = {b[0][0]: i for i, b in enumerate(blocks)}
    succ = [set() for _ in blocks]
    for i, b in enumerate(blocks):
        for a, mn, ops in b:
            if mn == "jmp" or mn.startswith("j"):
                m = re.match(r"^([0-9a-f]+)\b", ops)
                if m and int(m.group(1), 16) in index:
                    succ[i].add(index[int(m.group(1), 16)])
        last = b[-1][1]
        if last in ("ret", "jmp"):
            continue
        if i + 1 < len(blocks):
            succ[i].add(i + 1)
    preds = [set() for _ in blocks]
    for i, ss in enumerate(succ):
        for j in ss:
            preds[j].add(i)
    return succ, preds


def liveness(insns):
    """返回 (blocks, live_out_at: addr -> set(reg))。"""
    blocks, _ = make_blocks(insns)
    succ, _ = successors(blocks)
    use = []
    deff = []
    for b in blocks:
        u, d = set(), set()
        for a, mn, ops in b:
            us, ds, _ = effects(mn, ops)
            u |= us - d
            d |= ds
        use.append(u)
        deff.append(d)
    n = len(blocks)
    live_in = [set() for _ in range(n)]
    live_out = [set() for _ in range(n)]
    changed = True
    while changed:
        changed = False
        for i in range(n - 1, -1, -1):
            out = set()
            for s in succ[i]:
                out |= live_in[s]
            new_in = use[i] | (out - deff[i])
            if out != live_out[i] or new_in != live_in[i]:
                live_out[i] = out
                live_in[i] = new_in
                changed = True
    per_addr = {}
    for i, b in enumerate(blocks):
        live = set(live_out[i])
        for a, mn, ops in reversed(b):
            per_addr[a] = set(live)
            us, ds, _ = effects(mn, ops)
            live = (live - ds) | us
    return per_addr, blocks


def is_frame_load(mn, ops):
    """`mov rX, [frame+disp]` -> (dst, base) 或 None。"""
    if mn not in MOVS and mn not in EXTS:
        return None
    op = split_ops(ops)
    if len(op) < 2 or op[0].startswith("["):
        return None
    dst = reg_of(op[0])
    if dst is None:
        return None
    m = MEM_RE.search(op[1])
    if not m:
        return None
    base = re.split(r"[+*-]", m.group(1))[0].strip().lstrip("%")
    if base not in ("r13", "rbp", "rsp"):
        return None
    return dst, base


def scan_dead_slots(insns):
    """整函数内从没有装载过的帧槽：对它的每一条存槽都是死存储。

    只在「本函数没有取过帧地址」时成立（`lea reg,[r13+…]` 一出现就放弃本函数）：
    取过地址后，调用或被调方都可能通过指针读写这些槽，静态看不到。
    """
    for a, mn, ops in insns:
        if mn == "lea":
            for o in split_ops(ops):
                m = MEM_RE.search(o)
                if m and re.split(r"[+*-]", m.group(1))[0].strip().lstrip("%") in ("r13", "rbp"):
                    return []
    loads, stores = collection_sets()
    for a, mn, ops in insns:
        op = split_ops(ops)
        if len(op) < 2:
            continue
        m = MEM_RE.search(op[1] if (mn in MOVS or mn in EXTS) else "")
        m2 = MEM_RE.search(op[0])
        if (mn in MOVS or mn in EXTS) and m:
            base = re.split(r"[+*-]", m.group(1))[0].strip().lstrip("%")
            if base in ("r13", "rbp"):
                loads.add((base, m.group(1).strip()))
            continue
        if mn in MOVS and m2:
            base = re.split(r"[+*-]", m2.group(1))[0].strip().lstrip("%")
            # 只认帧基址；rsp 相对的存槽可能是**出参区**（被调方读），
            # 在本函数里看不到装载，按「死」判会大面积误报。
            if base in ("r13", "rbp"):
                stores.append((a, (base, m2.group(1).strip())))
    out = []
    for a, key in stores:
        if key not in loads:
            out.append({"addr": a})
    return out


def collection_sets():
    return set(), []


def scan_push_pop(blocks, live_out):
    """块内 push/pop 配对；pop 的目的号在该点已死 ⇒ 这对是纯浪费。"""
    out = []
    for b in blocks:
        stack = []
        for a, mn, ops in b:
            if mn == "push":
                stack.append(a)
            elif mn == "pop":
                dst = reg_of((ops or "").split(",")[0])
                src = stack.pop() if stack else None
                if dst is None or dst not in CALLER_SAVED:
                    continue
                out.append({
                    "addr": a,
                    "push": src,
                    "dst": dst,
                    "dead": dst not in live_out.get(a, set()),
                })
    return out


def scan_function(insns):
    live_out, blocks = liveness(insns)
    out = []
    for bi, b in enumerate(blocks):
        for k, (a, mn, ops) in enumerate(b):
            if mn != "call":
                continue
            # 看同一个块里 call 之后的 12 条以内：persist_ext_homes 的恢复装载
            # 就贴在调用点后面（实参准备在 call 之前）。
            for j in range(k + 1, min(len(b), k + 13)):
                la, lmn, lops = b[j]
                fl = is_frame_load(lmn, lops)
                if fl is None:
                    continue
                dst, base = fl
                # 只统计**调用者保存**号上的恢复装载：rbx/r12-r15 的「死」
                # 是 ABI 义务（被调方必须为调用者恢复），不是浪费。
                if dst not in CALLER_SAVED:
                    continue
                out.append({
                    "addr": la,
                    "call": a,
                    "dst": dst,
                    "base": base,
                    "dist": j - k,
                    "dead": dst not in live_out.get(la, set()),
                })
    return out, scan_push_pop(blocks, live_out)


def load_cg(path):
    ir = collections.Counter()
    addr = 0
    hold = call = False
    skip = re.compile(r"^(fl|fi|fe|ob|cob|cfl|cfi|jump|jcnd|jumps)=")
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
        if skip.match(line) or line.startswith("#") or re.match(r"^[a-z]+:", line):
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
    ap.add_argument("--top", type=int, default=12)
    ap.add_argument("--json")
    a = ap.parse_args()

    ir = load_cg(a.cg) if a.cg else None
    rows = []
    push_rows = []
    slot_rows = []
    for fn, insns in parse_binary(a.binary):
        calls, pops = scan_function(insns)
        for r in scan_dead_slots(insns):
            r["fn"] = fn
            r["ir"] = ir.get(r["addr"], 0) if ir else 0
            slot_rows.append(r)
        for r in calls:
            r["fn"] = fn
            r["ir"] = ir.get(r["addr"], 0) if ir else 0
            rows.append(r)
        for r in pops:
            r["fn"] = fn
            r["ir"] = ir.get(r["addr"], 0) if ir else 0
            push_rows.append(r)

    total = len(rows)
    dead = [r for r in rows if r["dead"]]
    print("== 调用之后的帧槽恢复装载")
    print(f"  {'all':16s} {total:8d}")
    print(f"  {'dead(dst)':16s} {len(dead):8d}  ({100.0*len(dead)/total if total else 0:.1f}%)")
    if ir:
        d_ir = sum(r["ir"] for r in dead)
        t_ir = sum(r["ir"] for r in rows)
        print(f"  {'all (dyn Ir)':16s} {t_ir:14,d}")
        print(f"  {'dead (dyn Ir)':16s} {d_ir:14,d}  ({100.0*d_ir/t_ir if t_ir else 0:.1f}%)")

    pd = [r for r in push_rows if r["dead"]]
    print()
    print("== 块内 push/pop 配对（调用者保存号）")
    print(f"  {'all':16s} {len(push_rows):8d}")
    print(f"  {'dead(dst)':16s} {len(pd):8d}  "
          f"({100.0*len(pd)/len(push_rows) if push_rows else 0:.1f}%)")
    if ir:
        p_ir = sum(r["ir"] for r in push_rows)
        pd_ir = sum(r["ir"] for r in pd)
        print(f"  {'all (dyn Ir)':16s} {p_ir:14,d}")
        print(f"  {'dead (dyn Ir)':16s} {pd_ir:14,d}  "
              f"({100.0*pd_ir/p_ir if p_ir else 0:.1f}%)")

    s_ir = sum(r["ir"] for r in slot_rows) if ir else 0
    print()
    print("== 整函数内从未被装载过的帧槽（每条存槽都是死存储）")
    print(f"  {'stores':16s} {len(slot_rows):8d}")
    if ir:
        print(f"  {'dead (dyn Ir)':16s} {s_ir:14,d}")

    by_fn = collections.Counter()
    by_fn_ir = collections.Counter()
    for r in dead:
        by_fn[r["fn"]] += 1
        by_fn_ir[r["fn"]] += r["ir"]
    order = sorted(by_fn, key=lambda f: (-by_fn_ir[f], -by_fn[f]))
    print(f"== Top {a.top} 函数（按死恢复装载）")
    print(f"  {'sites':>8s} {'dyn_Ir':>14s}  function")
    for f in order[: a.top]:
        print(f"  {by_fn[f]:8d} {by_fn_ir[f]:14,d}  {f}")

    if a.json:
        with open(a.json, "w") as fh:
            json.dump(rows, fh)


if __name__ == "__main__":
    sys.exit(main())
