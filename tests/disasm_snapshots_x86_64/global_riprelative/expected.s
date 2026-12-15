set_i:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rax
mov %edi,(%rax)
pop %r13
ret
pop %r13
ret
<nop padding>
get_i:
lea 0x0(%rip),%rax
movslq (%rax),%rax
ret
ret
<nop padding>
set_l:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rax
mov %rdi,(%rax)
pop %r13
ret
pop %r13
ret
<nop padding>
get_l:
lea 0x0(%rip),%rax
mov (%rax),%rax
ret
ret
<nop padding>
set_d:
push %r13
mov %rsp,%r13
lea 0x0(%rip),%rax
movsd %xmm0,(%rax)
pop %r13
ret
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
