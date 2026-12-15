sum:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rdi,-0x20(%r13)
mov %rsi,-0x28(%r13)
movl $0x0,-0x10(%r13,%riz,1)
movl $0x0,-0x18(%r13,%riz,1)
mov -0x18(%r13),%eax
cmp -0x28(%r13,%riz,1),%eax
jge <sum>
mov -0x20(%r13),%rax
mov -0x18(%r13),%ecx
movslq %ecx,%rcx
mov (%rax,%rcx,4),%eax
add -0x10(%r13,%riz,1),%eax
mov %eax,-0x10(%r13)
addl $0x1,-0x18(%r13)
jmp <sum>
mov -0x10(%r13),%eax
add $0x30,%rsp
pop %r13
ret
