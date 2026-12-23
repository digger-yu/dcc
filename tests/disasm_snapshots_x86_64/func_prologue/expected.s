frame_probe:
push %r13
mov %rsp,%r13
sub $0x50,%rsp
mov %rbp,-0x8(%r13)
lea (%rdi,%rsi,1),%rsi
lea (%rdx,%rcx,1),%rax
lea (%rdi,%rsi,1),%rax
sub %rcx,%rax
mov -0x8(%r13),%rbp
add $0x50,%rsp
pop %r13
ret
