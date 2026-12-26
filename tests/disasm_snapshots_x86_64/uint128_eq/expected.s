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
test %rsi,%rsi
sete %al
movzbl %al,%eax
add $0x20,%rsp
pop %r13
ret
