classify:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
movslq %ebx,%rax
test %eax,%eax
jge <classify>
mov $0xffffffffffffffff,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
movslq %ebx,%rax
test %eax,%eax
jne <classify>
mov $0x0,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x1,%eax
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
mov $0x0,%eax
mov %eax,%ebx
mov $0x0,%eax
mov %eax,%r12d
movslq %r12d,%rax
movslq %r14d,%r8
cmp %r8d,%eax
jge <sum_range>
movslq %r12d,%rax
movslq %ebx,%r8
add %r8,%rax
movslq %eax,%rax
mov %eax,%ebx
movslq %r12d,%rax
add $0x1,%rax
movslq %eax,%rax
mov %eax,%r12d
movslq %r12d,%rax
movslq %r14d,%r8
cmp %r8d,%eax
jge <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
movslq %ebx,%rax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
mov -0x18(%r13),%r14
add $0x30,%rsp
pop %r13
ret
