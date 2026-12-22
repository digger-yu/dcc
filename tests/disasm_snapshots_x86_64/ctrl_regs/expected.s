read_cr4:
sub $0x58,%rsp
mov %rbx,0x48(%rsp)
mov %rbp,0x40(%rsp)
mov %r12,0x38(%rsp)
mov %r13,0x30(%rsp)
mov %r14,0x28(%rsp)
mov %r15,0x20(%rsp)
mfence
rex mov %cr4,%rax
mov %rax,0x10(%rsp)
mfence
mov 0x10(%rsp),%rcx
mov %rcx,%rax
mov 0x20(%rsp),%r15
mov 0x28(%rsp),%r14
mov 0x30(%rsp),%r13
mov 0x38(%rsp),%r12
mov 0x40(%rsp),%rbp
mov 0x48(%rsp),%rbx
add $0x58,%rsp
ret
<nop padding>
write_cr3:
sub $0x48,%rsp
mov %rbx,0x38(%rsp)
mov %rbp,0x30(%rsp)
mov %r12,0x28(%rsp)
mov %r13,0x20(%rsp)
mov %r14,0x18(%rsp)
mov %r15,0x10(%rsp)
mov %rdi,(%rsp)
mov (%rsp),%rax
mfence
rex mov %rax,%cr3
mfence
mov 0x10(%rsp),%r15
mov 0x18(%rsp),%r14
mov 0x20(%rsp),%r13
mov 0x28(%rsp),%r12
mov 0x30(%rsp),%rbp
mov 0x38(%rsp),%rbx
add $0x48,%rsp
ret
<nop padding>
read_dr7:
sub $0x58,%rsp
mov %rbx,0x48(%rsp)
mov %rbp,0x40(%rsp)
mov %r12,0x38(%rsp)
mov %r13,0x30(%rsp)
mov %r14,0x28(%rsp)
mov %r15,0x20(%rsp)
mfence
rex mov %db7,%rax
mov %rax,0x10(%rsp)
mfence
mov 0x10(%rsp),%rcx
mov %rcx,%rax
mov 0x20(%rsp),%r15
mov 0x28(%rsp),%r14
mov 0x30(%rsp),%r13
mov 0x38(%rsp),%r12
mov 0x40(%rsp),%rbp
mov 0x48(%rsp),%rbx
add $0x58,%rsp
ret
