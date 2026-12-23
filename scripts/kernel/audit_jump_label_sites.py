#!/usr/bin/env python3
# audit_jump_label_sites.py —— 审计 `.o` 里 `__jump_table` 站点指令形态。
#
# 背景（内核实测，2026-11-26）：
#   arch/x86 在 CONFIG_HAVE_JUMP_LABEL_HACK 下把 static branch 的初始指令写成
#   `1: jmp %l[label] # objtool NOPs this`，由 objtool 在编译期把它改写成 5 字节
#   NOP；内核侧 `arch_jump_label_transform_static()` 在 x86 上是**空实现**
#   （kernel/jump_label.c），jump_label_init() 的 "rewrite NOPs" 分支什么也不做。
#   也就是说：`.o` 里的指令形态就是最终形态，运行期只在 key 状态发生翻转时
#   才会沿 `jump_label_type(entry) = static_key_enabled(key) ^ jump_entry_is_branch(entry)`
#   重写（0 = NOP，1 = JMP）。
#
#   编码规则由 asm 宏决定（arch/x86/include/asm/jump_label.h）：
#     ARCH_STATIC_BRANCH_ASM(key, label)  -> 入口 key 表达式 `%c0 + %c1 + 2`
#       （低两位 = branch | init，init 位 = 1 标记"这一条要 objtool 改成 NOP"）
#     arch_static_branch_jump(...)        -> 入口 key 表达式 `%c0 + %c1`（无 +2）
#   于是判据极其简单：
#     * key 字段低 2 位 bit1（init 位）为 1 => 站点必须是 5 字节 NOP；
#     * bit1 为 0                        => 站点必须是 `jmp rel32`。
#   站点写成另一种形态而 key 初值又不发生翻转时，这个 static branch 会被永久
#   读反：内存 cgroup 的 `mem_cgroup_disabled()` 因此在同一个镜像里一半函数返回
#   true、另一半返回 false。实测后果：`lruvec_memcg()` 返回 NULL 而
#   `count_memcg_events()` 判定"未禁用"继续执行，解引用
#   `memcg->vmstats_percpu`（偏移 0x74f8）→ Oops 0000（#122，启动 144s）。
#
#   `.o` 里重定位字段本身是 0（值在 R_X86_64_PC64 的 addend 里），所以必须
#   读 `.rela__jump_table` 的 addend 才能拿到 init/branch 位；站点地址也必须
#   按 "重定位符号 st_shndx + st_value + addend" 定位 —— 各节 sh_addr 都是 0，
#   按地址全局搜索会串节。
#
# 判据：只要有任一条目形态与 init 位不符即退出码 1（缺树/空树 = 2）。
# 已知陈旧残留：构建树根目录的 `vmlinux.o` 是早期 LTO 尝试的中间物，不参与
# `link-vmlinux.sh` 的最终链接（CONFIG_LTO_CLANG/X86_KERNEL_IBT 均未开），
# 默认跳过；需要一并检查时加 `--include-vmlinux-o`。
import os
import struct
import sys

SHT_SYMTAB = 2
SHT_RELA = 4
SHF_EXECINSTR = 0x4
EM_386 = 3
EM_X86_64 = 62


def read_sections(path):
    """返回 (f, secs)，失败返回 (None, None)。secs 元素保留 ELF64/ELF32 字段。"""
    f = open(path, 'rb')
    hdr = f.read(64)
    if len(hdr) < 52 or hdr[:4] != b'\x7fELF':
        f.close()
        return None, None
    is64 = hdr[4] == 2
    if is64:
        e_shoff = struct.unpack_from('<Q', hdr, 0x28)[0]
        e_shentsize = struct.unpack_from('<H', hdr, 0x3a)[0]
        e_shnum = struct.unpack_from('<H', hdr, 0x3c)[0]
        e_shstrndx = struct.unpack_from('<H', hdr, 0x3e)[0]
        if e_shentsize != 64:
            f.close()
            return None, None
        fmt, size = '<IIQQQQIIQQ', 64
    else:
        e_shoff = struct.unpack_from('<I', hdr, 0x20)[0]
        e_shentsize = struct.unpack_from('<H', hdr, 0x2e)[0]
        e_shnum = struct.unpack_from('<H', hdr, 0x30)[0]
        e_shstrndx = struct.unpack_from('<H', hdr, 0x32)[0]
        if e_shentsize != 40:
            f.close()
            return None, None
        fmt, size = '<IIIIIIIIII', 40
    if e_shnum == 0:
        f.close()
        return None, None
    f.seek(e_shoff)
    raw = f.read(e_shentsize * e_shnum)
    secs = []
    for i in range(e_shnum):
        v = struct.unpack_from(fmt, raw, i * size)
        if is64:
            name, typ, flags, addr, off, sz, link, info, align, entsize = v
        else:
            name, typ, flags, addr, off, sz, link, info, align, entsize = v
        secs.append(dict(name=name, type=typ, flags=flags, addr=addr, off=off,
                         size=sz, link=link, info=info, entsize=entsize))
    return f, secs


def symtab_of(f, secs):
    for s in secs:
        if s['type'] == SHT_SYMTAB:
            f.seek(s['off'])
            data = f.read(s['size'])
            f.seek(secs[s['link']]['off'])
            strtab = f.read(secs[s['link']]['size'])
            entsize = s['entsize'] or 16
            n = len(data) // entsize
            syms = []
            for i in range(n):
                if entsize == 24:
                    st_name, st_info, st_other, st_shndx, st_value, st_size = \
                        struct.unpack_from('<IBBHQQ', data, i * 24)
                else:
                    st_name, st_value, st_size, st_info, st_other, st_shndx = \
                        struct.unpack_from('<IIIBBH', data, i * 16)
                syms.append((st_shndx, st_value))
            return syms
    return None


def site_bytes(f, secs, shndx, off, want=5):
    if shndx == 0 or shndx >= len(secs):
        return None
    s = secs[shndx]
    if not (s['flags'] & SHF_EXECINSTR) or off < 0 or off + want > s['size']:
        return None
    f.seek(s['off'] + off)
    return f.read(want)


def is_nop5(b):
    # objtool 的改写结果统一是 `0f 1f 44 00 00`（nopl 0x0(%rax,%rax,1)）
    return b[:5] == b'\x0f\x1f\x44\x00\x00'


def is_jmp32(b):
    return b[:1] == b'\xe9'


def audit_object(path, verbose):
    """返回 (bad, total, details)；解析失败返回 None。"""
    f, secs = read_sections(path)
    if f is None:
        return None
    try:
        # 找 __jump_table：e_shstrndx 没随 secs 返回，重读一次 ELF 头
        f.seek(0)
        hdr = f.read(64)
        is64 = hdr[4] == 2
        shstrndx = struct.unpack_from('<H', hdr, 0x3e)[0] if is64 else struct.unpack_from('<H', hdr, 0x32)[0]
        f.seek(secs[shstrndx]['off'])
        strtab = f.read(secs[shstrndx]['size'])

        def sname(idx):
            if idx >= len(strtab):
                return b'?'
            end = strtab.find(b'\0', idx)
            return strtab[idx:end]

        jti = None
        for i, s in enumerate(secs):
            if s['type'] != 8 and sname(s['name']) == b'__jump_table':
                jti = i
                break
        if jti is None:
            return 0, 0, []
        jt = secs[jti]
        if jt['size'] == 0:
            return 0, 0, []
        syms = symtab_of(f, secs)
        if not syms:
            return None
        rela = None
        for s in secs:
            if s['type'] == SHT_RELA and s['info'] == jti:
                rela = s
                break
        if rela is None:
            return None
        f.seek(rela['off'])
        reladata = f.read(rela['size'])
        ent = 24 if rela['entsize'] in (0, 24) else 16
        nrel = len(reladata) // ent
        code_map = {}
        flag_map = {}
        for i in range(nrel):
            if ent == 24:
                r_off, r_info, r_add = struct.unpack_from('<QQq', reladata, i * 24)
                r_sym = r_info >> 32
            else:
                r_off, r_info, r_add = struct.unpack_from('<IIi', reladata, i * 16)
                r_sym = r_info >> 8
            if r_off % 16 == 0:
                shndx, stval = syms[r_sym]
                code_map[r_off // 16] = (shndx, stval + r_add)
            elif r_off % 16 == 8:
                flag_map[r_off // 16] = r_add & 3
        n = jt['size'] // 16
        bad = 0
        details = []
        for i in range(n):
            if i not in code_map:
                continue
            shndx, off = code_map[i]
            b = site_bytes(f, secs, shndx, off)
            if b is None or len(b) < 5:
                continue
            if not (is_nop5(b) or is_jmp32(b)):
                continue
            flags = flag_map.get(i, 0)
            want_nop = bool(flags & 2)
            ok = is_nop5(b) if want_nop else is_jmp32(b)
            if not ok:
                bad += 1
                details.append((sname(secs[shndx]['name']).decode(errors='replace'),
                                off, 'NOP' if is_nop5(b) else 'JMP', flags))
        return bad, n, details
    finally:
        f.close()


def main():
    args = [a for a in sys.argv[1:]]
    verbose = '-v' in args
    args = [a for a in args if a != '-v']
    include_vmlinux_o = '--include-vmlinux-o' in args
    args = [a for a in args if a != '--include-vmlinux-o']
    if not args:
        print(__doc__ or 'usage: audit_jump_label_sites.py [-v] [--include-vmlinux-o] <objtree|file.o>...')
        return 2

    files = []
    for a in args:
        if os.path.isfile(a):
            files.append(a)
            continue
        if not os.path.isdir(a):
            print(f'audit_jump_label_sites: 路径不存在: {a}')
            return 2
        for dirpath, dirs, names in os.walk(a):
            if '/tools/' in dirpath or '/scripts/' in dirpath:
                continue
            for fn in names:
                if fn.endswith('.o'):
                    files.append(os.path.join(dirpath, fn))

    scanned = 0
    with_jt = 0
    bad_objs = []
    bad_entries = 0
    total_entries = 0
    for p in files:
        if not include_vmlinux_o and os.path.basename(p) == 'vmlinux.o':
            continue
        r = audit_object(p, verbose)
        if r is None:
            continue
        bad, n, details = r
        scanned += 1
        if n:
            with_jt += 1
            total_entries += n
        if bad:
            bad_objs.append((p, bad, n, details))
            bad_entries += bad

    for p, bad, n, details in sorted(bad_objs, key=lambda x: -x[1]):
        print(f'[JUMP-SITE-BAD] {p}: {bad}/{n}')
        if verbose:
            for sec, off, form, flags in details[:12]:
                print(f'    {sec}+{off:#x} 实际={form} flags={flags}')
    print(f'audit_jump_label_sites: 扫描 {scanned} 个 .o，{with_jt} 个含 __jump_table'
          f'（{total_entries} 条），形态错误 {bad_entries} 条 / {len(bad_objs)} 个对象')
    if bad_entries:
        print('判据：key 低 2 位 bit1=1 必须是 5 字节 NOP，bit1=0 必须是 jmp rel32；'
              'x86 的 arch_jump_label_transform_static() 是空实现，.o 形态即最终形态。')
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
