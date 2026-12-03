atomic_add:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rdi,-0x10(%r13)
mov %rsi,-0x18(%r13)
mov %rdi,%rax
movslq (%rax),%rax
mov %eax,%r8d
mov %rdi,%rax
movslq %r8d,%rax
movslq %esi,%r9
add %r9,%rax
movslq %eax,%rax
mov %rdi,%rcx
mov %eax,(%rcx)
movslq %r8d,%rax
add $0x30,%rsp
pop %r13
ret
<nop padding>
atomic_swap:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x8(%r13)
mov %rsi,-0x10(%r13)
mov %rdi,%rax
mov (%rax),%rax
mov %rax,%r8
mov %rdi,%rax
mov %rax,%rcx
mov %rsi,%rax
mov %rax,(%rcx)
mov %r8,%rax
add $0x20,%rsp
pop %r13
ret
