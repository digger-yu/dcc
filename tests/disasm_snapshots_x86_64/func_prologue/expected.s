frame_probe:
sub $0x48,%rsp
lea (%rdi,%rsi,1),%rax
lea (%rdi,%rax,1),%rax
sub %rcx,%rax
add $0x48,%rsp
ret
