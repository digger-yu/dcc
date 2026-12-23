frame_probe:
sub $0x58,%rsp
mov %rbp,0x48(%rsp)
lea (%rdi,%rsi,1),%rsi
lea (%rdx,%rcx,1),%rax
lea (%rdi,%rsi,1),%rax
sub %rcx,%rax
mov 0x48(%rsp),%rbp
add $0x58,%rsp
ret
