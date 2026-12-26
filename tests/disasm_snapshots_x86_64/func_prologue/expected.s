frame_probe:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
lea (%rdi,%rsi,1),%rsi
lea (%rdx,%rcx,1),%rax
lea (%rdi,%rsi,1),%rax
sub %rcx,%rax
add $0x40,%rsp
pop %r13
ret
