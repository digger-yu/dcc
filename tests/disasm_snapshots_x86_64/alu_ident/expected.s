loop_sum:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %edi,%r14d
mov $0x0,%ebx
mov $0x0,%r12d
mov %r12d,%eax
cmp %r14d,%eax
jge <loop_sum>
add %r12d,%ebx
add $0x1,%r12d
mov %r12d,%eax
cmp %r14d,%eax
jge <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
mov %ebx,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x30,%rsp
pop %r13
ret
<nop padding>
loop_u64:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %r14,-0x18(%r13)
mov %rdi,%r14
mov $0x0,%ebx
mov $0x0,%r12d
mov %r12,%rax
cmp %r14,%rax
jae <loop_u64>
add %r12,%rbx
add $0x1,%r12
mov %r12,%rax
cmp %r14,%rax
jae <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
mov %rbx,%rax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x30,%rsp
pop %r13
ret
<nop padding>
plus_zero:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
mov %ebx,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
minus_zero:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
mov %ebx,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
