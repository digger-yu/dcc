set_i:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
mov %ebx,%eax
mov %eax,0x0(%rip)
xor %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
get_i:
push %r13
mov %rsp,%r13
movslq 0x0(%rip),%rax
mov %eax,%eax
pop %r13
ret
<nop padding>
set_l:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov %rax,0x0(%rip)
xor %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
get_l:
push %r13
mov %rsp,%r13
mov 0x0(%rip),%rax
pop %r13
ret
<nop padding>
set_d:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
movsd %xmm0,-0x18(%r13)
movsd -0x18(%r13),%xmm0
movsd %xmm0,0x0(%rip)
xor %eax,%eax
add $0x20,%rsp
pop %r13
ret
<nop padding>
get_d:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
movsd 0x0(%rip),%xmm0
add $0x10,%rsp
pop %r13
ret
