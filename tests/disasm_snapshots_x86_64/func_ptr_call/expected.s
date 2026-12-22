call_with:
mov %rdi,%rax
mov %rsi,%rdi
jmp *%rax
caller_calls:
lea 0x0(%rip),%rax
jmp *%rax
