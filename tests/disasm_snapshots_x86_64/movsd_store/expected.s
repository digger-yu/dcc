store_d:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd %xmm0,(%rcx,%rax,8)
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
pop %r13
ret
pop %r13
ret
<nop padding>
load_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
ret
ret
