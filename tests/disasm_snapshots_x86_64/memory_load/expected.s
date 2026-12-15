l_b:
movsbq (%rdi),%rax
ret
ret
<nop padding>
l_s:
movswq (%rdi),%rax
ret
ret
<nop padding>
l_i:
movslq (%rdi),%rax
ret
ret
<nop padding>
l_l:
mov (%rdi),%rax
ret
ret
<nop padding>
l_off:
mov %rdi,%rax
add $0x18,%rax
mov (%rax),%rax
ret
ret
<nop padding>
l_glob:
lea 0x0(%rip),%rax
mov (%rax),%rax
ret
ret
