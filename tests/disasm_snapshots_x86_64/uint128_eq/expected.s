u128_eq:
sub $0x28,%rsp
xor %rdx,%rdi
xor %rsi,%rcx
or %rcx,%rdi
test %rdi,%rdi
sete %al
movzbl %al,%eax
add $0x28,%rsp
ret
