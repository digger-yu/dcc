set_i:
lea 0x0(%rip),%rax
mov %edi,(%rax)
ret
<nop padding>
get_i:
lea 0x0(%rip),%rax
movslq (%rax),%rax
ret
<nop padding>
set_l:
lea 0x0(%rip),%rax
mov %rdi,(%rax)
ret
<nop padding>
get_l:
lea 0x0(%rip),%rax
mov (%rax),%rax
ret
<nop padding>
set_d:
lea 0x0(%rip),%rax
movsd %xmm0,(%rax)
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
