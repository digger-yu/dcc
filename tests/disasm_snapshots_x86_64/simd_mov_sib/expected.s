get_d:
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x3,%rcx
mov %rdx,%rax
add %rcx,%rax
movsd (%rax),%xmm0
ret
ret
<nop padding>
set_d:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x3,%rcx
mov %rdx,%rax
add %rcx,%rax
movsd %xmm0,(%rax)
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x3,%rcx
mov %rdx,%rax
add %rcx,%rax
movsd (%rax),%xmm0
pop %r13
ret
pop %r13
ret
<nop padding>
get_f:
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x2,%rcx
mov %rdx,%rax
add %rcx,%rax
movss (%rax),%xmm0
ret
ret
<nop padding>
set_f:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x2,%rcx
mov %rdx,%rax
add %rcx,%rax
movss %xmm0,(%rax)
lea 0x0(%rip),%rdx
movslq %edi,%rax
mov %rax,%rcx
shl $0x2,%rcx
mov %rdx,%rax
add %rcx,%rax
movss (%rax),%xmm0
pop %r13
ret
pop %r13
ret
