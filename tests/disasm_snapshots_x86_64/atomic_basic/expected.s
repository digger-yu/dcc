atomic_add:
push %r13
mov %rsp,%r13
movslq (%rdi),%rcx
mov %ecx,%eax
add %esi,%eax
mov %eax,(%rdi)
movslq (%rdi),%rax
mov %rcx,%rax
pop %r13
ret
pop %r13
ret
<nop padding>
atomic_swap:
push %r13
mov %rsp,%r13
mov (%rdi),%rcx
mov %rsi,(%rdi)
mov (%rdi),%rax
mov %rcx,%rax
pop %r13
ret
pop %r13
ret
