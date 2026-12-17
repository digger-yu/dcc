get:
movslq 0xc(%rdi),%rax
ret
<nop padding>
getu:
mov 0x8(%rdi),%eax
ret
<nop padding>
getc:
movsbq 0x5(%rdi),%rax
ret
