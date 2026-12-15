get:
mov %rdi,%rax
add $0xc,%rax
movslq (%rax),%rax
ret
ret
<nop padding>
getu:
mov %rdi,%rax
add $0x8,%rax
mov (%rax),%eax
ret
ret
<nop padding>
getc:
mov %rdi,%rax
add $0x5,%rax
movsbq (%rax),%rax
ret
ret
