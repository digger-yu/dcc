u128_eq:
sub $0x28,%rsp
mov %rdi,0x10(%rsp)
mov %rsi,0x18(%rsp)
mov %rdx,(%rsp)
mov %rcx,0x8(%rsp)
mov %rdi,%rsi
mov 0x18(%rsp),%rdx
mov (%rsp),%rcx
mov 0x8(%rsp),%rax
xor %rcx,%rsi
xor %rdx,%rax
or %rax,%rsi
cmp $0x0,%rsi
sete %al
movzbq %al,%rax
add $0x28,%rsp
ret
