read_cr4:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %rbp,-0x10(%r13)
mov %r12,-0x18(%r13)
mov %r14,-0x20(%r13)
mov %r15,-0x28(%r13)
mfence
rex mov %cr4,%rax
mov %rax,-0x38(%r13)
mfence
mov -0x38(%r13),%rcx
mov %rcx,%rax
mov -0x28(%r13),%r15
mov -0x20(%r13),%r14
mov -0x18(%r13),%r12
mov -0x10(%r13),%rbp
mov -0x8(%r13),%rbx
add $0x40,%rsp
pop %r13
ret
<nop padding>
write_cr3:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %rbp,-0x10(%r13)
mov %r12,-0x18(%r13)
mov %r14,-0x20(%r13)
mov %r15,-0x28(%r13)
mov %rdi,-0x38(%r13)
mov -0x38(%r13),%rax
mfence
rex mov %rax,%cr3
mfence
mov -0x28(%r13),%r15
mov -0x20(%r13),%r14
mov -0x18(%r13),%r12
mov -0x10(%r13),%rbp
mov -0x8(%r13),%rbx
add $0x40,%rsp
pop %r13
ret
<nop padding>
read_dr7:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %rbp,-0x10(%r13)
mov %r12,-0x18(%r13)
mov %r14,-0x20(%r13)
mov %r15,-0x28(%r13)
mfence
rex mov %db7,%rax
mov %rax,-0x38(%r13)
mfence
mov -0x38(%r13),%rcx
mov %rcx,%rax
mov -0x28(%r13),%r15
mov -0x20(%r13),%r14
mov -0x18(%r13),%r12
mov -0x10(%r13),%rbp
mov -0x8(%r13),%rbx
add $0x40,%rsp
pop %r13
ret
