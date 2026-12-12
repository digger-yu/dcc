atomic_add:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %rdi,%r12
mov %esi,%r14d
mov (%r12),%ebx
mov %r12,%rax
push %rax
mov %ebx,%eax
mov %r14d,%r8d
add %r8d,%eax
pop %rcx
mov %eax,(%rcx)
mov %ebx,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x40,%rsp
pop %r13
ret
<nop padding>
atomic_swap:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %rdi,%rbx
mov %rsi,%r14
mov (%rbx),%r12
mov %rbx,%rax
mov %rax,%rcx
mov %r14,%rax
mov %rax,(%rcx)
mov %r12,%rax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x30,%rsp
pop %r13
ret
