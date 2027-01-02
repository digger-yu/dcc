set_i:
mov %edi,0x0(%rip)
ret
<nop padding>
get_i:
mov 0x0(%rip),%eax
ret
<nop padding>
set_l:
mov %rdi,0x0(%rip)
ret
get_l:
mov 0x0(%rip),%rax
ret
set_d:
movsd %xmm0,0x0(%rip)
ret
<nop padding>
get_d:
movsd 0x0(%rip),%xmm0
ret
