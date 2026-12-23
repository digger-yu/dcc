u128_eq:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x10(%r13)
mov %rsi,-0x8(%r13)
mov %rdi,%rsi
mov -0x8(%r13),%rax
xor %rdx,%rsi
xor %rax,%rcx
or %rcx,%rsi
cmp $0x0,%rsi
sete %al
movzbq %al,%rax
add $0x20,%rsp
pop %r13
ret
