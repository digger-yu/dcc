get_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
ret
ret
<nop padding>
set_d:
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
get_f:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss (%rcx,%rax,4),%xmm0
ret
ret
<nop padding>
set_f:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss %xmm0,(%rcx,%rax,4)
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss (%rcx,%rax,4),%xmm0
pop %r13
ret
pop %r13
ret
