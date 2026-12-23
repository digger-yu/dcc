u128_eq:
sub $0x28,%rsp
mov %rdi,0x10(%rsp)
mov %rsi,0x18(%rsp)
mov %rdi,%rsi
mov 0x18(%rsp),%rax
xor %rdx,%rsi
xor %rax,%rcx
or %rcx,%rsi
cmp $0x0,%rsi
sete %al
movzbq %al,%rax
add $0x28,%rsp
ret
