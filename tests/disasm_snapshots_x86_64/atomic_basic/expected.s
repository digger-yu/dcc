atomic_add:
mov (%rdi),%ecx
lea (%rcx,%rsi,1),%eax
mov %eax,(%rdi)
mov %rcx,%rax
ret
<nop padding>
atomic_swap:
mov (%rdi),%rax
mov %rsi,(%rdi)
ret
