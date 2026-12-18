atomic_add:
movslq (%rdi),%rcx
lea (%rcx,%rsi,1),%eax
mov %eax,(%rdi)
movslq (%rdi),%rax
mov %rcx,%rax
ret
<nop padding>
atomic_swap:
mov (%rdi),%rcx
mov %rsi,(%rdi)
mov (%rdi),%rax
mov %rcx,%rax
ret
