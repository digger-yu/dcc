#!/usr/bin/env python3
# audit_void_ptr_step.py —— 审计 `.o` 里残留的「零步长自增」（void* 指针原地不动）。
#
# 背景（内核实测，2026-11-26）：
#   C 的 `sizeof(void) == 1`（GCC/Clang 口径），而 dcc 的 `Type::Void.size()` 是 0。
#   修复前 `increment.rs`（`p++`/`p--`）、`dispatch.rs`（`p ± n`）与 `const_eval.rs`
#   （`pointee_byte_scale` / `pointee_size`）直接拿 0 当步长，于是：
#     * `void *p; p++`   -> `add $0x0,%rax`，指针永远停在原地；
#     * `void *p + 4`    -> 常量折叠成 +0。
#   实测后果：`mm/maccess.c` 的 `strncpy_from_kernel_nofault` 里 `src++` 变
#   `src += 0`，`dst` 冲过缓冲区踩穿调用者栈（#121 启动 20s 在 `dump_mapping`
#   的 `fname[64]` 上 Oops 0002）；`regmap_i2c_smbus_i2c_read_reg16` 的
#   `*((u8 *)val++) = ret` 把每个字节都写回同一个地址；`x509_note_signature`
#   的 `value++` 让 raw_sig 指向 BIT STRING 元数据而不是签名。
#   修复是三个 `.max(1)`（与 x86_16 后端 `incdec_step` 同一口径）。
#
# 判据（只认确凿形态，避免误报）：
#   后缀自增在旧 dcc 里生成如下骨架（`d` 是变量的栈槽）：
#       mov    d(%r13),%rX
#       push   %rX
#       add    $0x0,%rX        <-- 步长 0：真正要抓的站点
#       mov    %rX,d(%r13)
#       pop    %rX
#   合法的「偏移 0 地址计算」（`p + 0`、成员偏移 0）不会把 `add $0x0` 夹在
#   同一寄存器的 push/pop 之间，所以该判据误报极低。`imul $0x0,%rX` 表示缩放
#   成 0，一律记录。前缀自增（`++p`）没有 push/pop，无法与本判据区分；这类
#   站点由源码候选清单 + 重编兜底（见报告 §8.19）。
#
# 用法：
#   python3 scripts/audit_void_ptr_step.py <objtree|file.o>...
#   -v                    打印每个站点（对象、函数、地址、形态）
#   --include-vmlinux-o   把构建树根目录陈旧的 LTO 中间物 vmlinux.o 也纳入
# 退出码：0 干净、1 有站点、2 输入错误（路径不存在/没有输入）。
import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

ADD0 = re.compile(r'^\s*[0-9a-f]+:\s+add\s+\$0x0,%(\w+)\s*$')
IMUL0 = re.compile(r'^\s*[0-9a-f]+:\s+imul\s+\$0x0,')
PUSH = re.compile(r'^\s*[0-9a-f]+:\s+push\s+%(\w+)\s*$')
POP = re.compile(r'^\s*[0-9a-f]+:\s+pop\s+%(\w+)\s*$')
FUNC = re.compile(r'^[0-9a-f]+ <([^>]+)>:')


def scan(path):
    """返回 [(kind, func, insn)]；objdump 失败返回 None。"""
    try:
        out = subprocess.run(['objdump', '-d', '--no-show-raw-insn', path],
                             capture_output=True, text=True, timeout=300).stdout
    except (OSError, subprocess.SubprocessError):
        return None
    lines = out.splitlines()
    hits = []
    for i, ln in enumerate(lines):
        kind = None
        m = ADD0.match(ln)
        if m:
            reg = m.group(1)
            before = lines[max(0, i - 2):i]
            after = lines[i + 1:i + 3]
            pushed = any((mm := PUSH.match(x)) and mm.group(1) == reg for x in before)
            popped = any((mm := POP.match(x)) and mm.group(1) == reg for x in after)
            if pushed and popped:
                kind = 'post-inc'
        elif IMUL0.match(ln):
            kind = 'imul0'
        if kind is None:
            continue
        fn = ''
        for j in range(i, -1, -1):
            fm = FUNC.match(lines[j])
            if fm:
                fn = fm.group(1)
                break
        hits.append((kind, fn, ln.strip()))
    return hits


def main():
    args = [a for a in sys.argv[1:]]
    verbose = '-v' in args
    args = [a for a in args if a != '-v']
    include_vmlinux_o = '--include-vmlinux-o' in args
    args = [a for a in args if a != '--include-vmlinux-o']
    if not args:
        print('usage: audit_void_ptr_step.py [-v] [--include-vmlinux-o] <objtree|file.o>...')
        return 2

    files = []
    for a in args:
        if os.path.isfile(a):
            files.append(a)
            continue
        if not os.path.isdir(a):
            print(f'audit_void_ptr_step: 路径不存在: {a}')
            return 2
        for dirpath, dirs, names in os.walk(a):
            if '/tools/' in dirpath or '/scripts/' in dirpath:
                continue
            for fn in names:
                if fn.endswith('.o'):
                    files.append(os.path.join(dirpath, fn))
    files = [p for p in files
             if include_vmlinux_o or os.path.basename(p) != 'vmlinux.o']

    with ThreadPoolExecutor(max_workers=8) as ex:
        results = list(ex.map(scan, files))
    bad_objs = 0
    sites = 0
    for p, r in zip(files, results):
        if not r:
            continue
        bad_objs += 1
        sites += len(r)
        print(f'[VOIDPTR-STEP] {p}: {len(r)}')
        if verbose:
            for kind, fn, insn in r:
                print(f'    {kind} {fn}: {insn}')
    print(f'audit_void_ptr_step: 扫描 {len(files)} 个 .o，'
          f'零步长站点 {sites} 处 / {bad_objs} 个对象')
    if sites:
        print('判据：add $0x0,%rX 夹在同一寄存器的 push/pop 之间（后缀自增骨架）；'
              '或 imul $0x0。修复后应为 add $0x1（void*）或按元素大小的非零步长。')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
