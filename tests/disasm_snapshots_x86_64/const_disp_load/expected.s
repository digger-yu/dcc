get:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
movslq 0xc(%rbx),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
getu:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov 0x8(%rbx),%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
getc:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
movsbq 0x5(%rbx),%rax
movsbq %al,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
