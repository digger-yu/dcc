#!/usr/bin/env python3
"""扫描内核源码里「符号位移 + 非 RIP 寄存器基址」的内联 asm 内存操作数。

背景
----
dcc 旧版 `parse_asm_mem` 把任何非数值位移一律早退成 `SymDisp(sym, 0)`，于是
`sym(%rax)` / `16+sym(%rax)` / `sym(,%rdi,8)` 的 base/index 被静默丢弃，编码成
`0x0(%rip)` + `R_X86_64_PC32`。GAS 对这类形态发的是符号**绝对地址**
`R_X86_64_32S`，两者语义完全不同。

为什么必须扫源码而不是产物
--------------------------
错编产物本身就是 `(%rip)` 形式，与合法的 RIP 相对引用在机器码层面完全不可
区分（长度可能一模一样），`objdump -dr` 静态审计对本案无效。唯一可靠的定位
手段是回到源码，找「双引号字符串里出现 `sym(%reg)` / `(,%reg,scale)`」的 TU。

注意
----
* `.S` 文件由 GAS 汇编，不经 dcc，跳过。
* `%rip` 是合法的 PC32 形态（`PER_CPU_VAR(var)` = `%gs:(var)(%rip)`），排除。
* 纯寄存器间接 `(%rax)`、数值位移 `-8(%rbp)` 不受影响，正则天然不匹配。
* 结果需要人工复核：字符串拼接可能把不相邻的字面量接在一起造成误报。

用法
----
  scripts/probes/scan_asm_symreg.py                      # 摘要: 每文件命中数
  scripts/probes/scan_asm_symreg.py -v                   # 逐条列出命中
  scripts/probes/scan_asm_symreg.py --objects            # 只输出 .o 相对路径（喂给重编）
  scripts/probes/scan_asm_symreg.py --root /root/linux-7.1
"""

import argparse
import os
import re
import sys

SKIP_DIRS = {"Documentation", "tools", "scripts", "samples", "usr", ".git"}
# 只扫 x86 构建会编到的目录：非 x86 的 arch/ 子目录（如 arch/m68k 的
# `d(%sp)`）与本内核构建无关。其他顶层目录（kernel/mm/fs/drivers…）全扫。

# 字符串字面量（处理 \" \\ 转义）；不解码其他转义，asm 里常见 \n \t 无所谓。
STR_RE = re.compile(r'"((?:[^"\\]|\\.)*)"')

# x86-64 通用寄存器白名单。刻意不写通配 [a-z]+：printf 格式串 `foo(%d)` 会
# 把整个字符串 blob 变成误报源（首版全树 14190 命中，绝大多数是这类）。
_GP64 = r"r(?:ax|bx|cx|dx|si|di|bp|sp|[89]|1[0-5])"
_GP32 = r"(?:e(?:ax|bx|cx|dx|si|di|bp|sp)|r(?:[89]|1[0-5])d)"
_GP16 = r"(?:r(?:[89]|1[0-5])w|ax|bx|cx|dx|si|di|bp|sp)"
_GP8 = r"(?:r(?:[89]|1[0-5])b|[abcd][lh]|[sd]il|[sb]pl)"
REG = r"(?:" + "|".join((_GP64, _GP32, _GP16, _GP8)) + r")(?![a-z0-9])"

# sym(%reg) / sym+8(%reg) / sym-0x10(%reg)；base 排除 %rip。
# 标识符允许 . 与 $（内核符号常见 .cold / __per_cpu_offset）。
# 关键约束：符号与 `(` 之间**不允许空白**。asm 模板里助记符与操作数用 tab
# 分隔（`nopl\t-42(%rax)`），放行空白会把助记符当符号名（alternative.c 即此误报）。
SYM_REG_RE = re.compile(
    r"(?<![\w$.])([A-Za-z_.$][\w.$]*)"          # 符号名
    r"((?:[+-](?:0x[0-9a-fA-F]+|\d+))*)?"         # 紧贴的加数
    r"\(\s*%(" + REG + r")\s*\)"               # (%reg，白名单排除 %rip
)

# disp(,%idx,scale)：绝对寻址 + 索引，无基址。空 base 才是关键形态。
SIB_NBASE_RE = re.compile(
    r"\(\s*,\s*%(" + REG + r")"                   # (,%idx
    r"\s*(?:,\s*(\d+)\s*)?"                      # 可选 scale
    r"\)"
)

# sym(%0)：base 是扩展 asm 的操作数占位符（`"r"` 约束）。字符串里没有具体
# 寄存器名，寄存器名白名单掳不到；替换后同样会形成 sym(%rax) 形态。
SYM_PLACEHOLDER_RE = re.compile(
    r"(?<![\w$.])([A-Za-z_.$][\w.$]*)"
    r"((?:[+-](?:0x[0-9a-fA-F]+|\d+))*)?"
    r"\(\s*%(\d+)\s*\)"
)


def extract_asm_blob(path):
    """把文件内所有双引号字面量按出现顺序拼成 blob，并记录每个字符的起始行号。"""
    try:
        with open(path, "r", encoding="utf-8", errors="replace") as f:
            text = f.read()
    except OSError:
        return None, None
    parts = []
    line_of = []  # line_of[i] = blob[i] 所在源码行
    for m in STR_RE.finditer(text):
        line = text.count("\n", 0, m.start(1)) + 1
        s = m.group(1)
        parts.append(s)
        line_of.extend([line] * len(s))
    if not parts:
        return "", []
    return "".join(parts), line_of


def scan_file(path):
    blob, line_of = extract_asm_blob(path)
    if blob is None or not blob:
        return []
    hits = []
    for m in SYM_REG_RE.finditer(blob):
        sym, addend, base = m.group(1), (m.group(2) or "").strip(), m.group(3)
        if base == "rip":
            continue
        hits.append((line_of[m.start()], m.group(0).strip(), "sym+base"))
    for m in SIB_NBASE_RE.finditer(blob):
        hits.append((line_of[m.start()], m.group(0).strip(), "nobase+sib"))
    for m in SYM_PLACEHOLDER_RE.finditer(blob):
        hits.append((line_of[m.start()], m.group(0).strip(), "sym+opnd%N"))
    hits.sort()
    return hits


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--root", default="/root/linux-7.1", help="内核源码根目录")
    ap.add_argument("-v", "--verbose", action="store_true", help="逐条列出命中")
    ap.add_argument("--objects", action="store_true", help="只输出 .o 相对路径")
    args = ap.parse_args()

    root = os.path.abspath(args.root)
    if not os.path.isdir(root):
        sys.exit(f"源码根目录不存在: {root}")

    total_hits = 0
    files_with_hits = []
    for dirpath, dirnames, filenames in os.walk(root):
        rel = os.path.relpath(dirpath, root)
        if rel != "." and rel.split(os.sep)[0] in SKIP_DIRS:
            dirnames[:] = []
            continue
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        # 非 x86 架构目录整棵跳过（arch/x86 例外）。
        if rel.startswith("arch" + os.sep) and not rel.startswith("arch" + os.sep + "x86"):
            dirnames[:] = []
            continue
        for fn in filenames:
            if not fn.endswith((".c", ".h")):
                continue
            path = os.path.join(dirpath, fn)
            hits = scan_file(path)
            if not hits:
                continue
            relpath = os.path.relpath(path, root)
            files_with_hits.append((relpath, hits))
            total_hits += len(hits)

    if args.objects:
        objs = sorted({os.path.splitext(rp)[0] + ".o" for rp, _ in files_with_hits})
        for o in objs:
            print(o)
        sys.stderr.write(f"[scan_asm_symreg] {len(objs)} objects, {total_hits} sites\n")
        return

    for relpath, hits in sorted(files_with_hits):
        if args.verbose:
            print(f"\n== {relpath}  ({len(hits)} sites)")
            for line, text, kind in hits:
                print(f"   L{line}: [{kind}] {text}")
        else:
            print(f"{len(hits):4d}  {relpath}")
    print(f"\n总计: {len(files_with_hits)} 文件, {total_hits} 站点")


if __name__ == "__main__":
    main()
