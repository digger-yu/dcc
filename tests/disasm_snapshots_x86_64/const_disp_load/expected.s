get:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
movslq 0xc(%rax),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
getu:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov 0x8(%rax),%eax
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
mov %rbx,%rax
movsbq 0x5(%rax),%rax
movsbq %al,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
