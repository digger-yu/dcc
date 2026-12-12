atomic_add:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %rdi,%r12
mov %esi,%r14d
movslq (%r12),%rax
mov %eax,%ebx
mov %r12,%rax
push %rax
movslq %ebx,%rax
movslq %r14d,%r8
add %r8,%rax
movslq %eax,%rax
pop %rcx
mov %eax,(%rcx)
movslq %ebx,%rax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x40,%rsp
pop %r13
ret
atomic_swap:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %rdi,%rbx
mov %rsi,%r14
mov (%rbx),%rax
mov %rax,%r12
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
