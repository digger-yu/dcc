classify:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
mov %ebx,%eax
test %eax,%eax
jge <classify>
mov $0xffffffffffffffff,%rax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov %ebx,%eax
test %eax,%eax
jne <classify>
mov $0x0,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
sum_range:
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
mov %r14d,%r8d
cmp %r8d,%eax
jge <sum_range>
mov %r12d,%eax
mov %ebx,%r8d
add %r8d,%eax
mov %eax,%ebx
mov %r12d,%eax
add $0x1,%eax
mov %eax,%r12d
mov %r12d,%eax
mov %r14d,%r8d
cmp %r8d,%eax
jge <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
mov %ebx,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x30,%rsp
pop %r13
ret
