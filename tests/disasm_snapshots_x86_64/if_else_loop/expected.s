classify:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x10(%r13)
movslq %edi,%rax
test %eax,%eax
jge <classify>
mov $0xffffffffffffffff,%rax
add $0x20,%rsp
pop %r13
ret
movslq -0x10(%r13),%rax
test %eax,%eax
jne <classify>
mov $0x0,%eax
add $0x20,%rsp
pop %r13
ret
mov $0x1,%eax
add $0x20,%rsp
pop %r13
ret
<nop padding>
sum_range:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,-0x18(%r13)
mov $0x0,%eax
mov %eax,%r8d
mov $0x0,%eax
mov %eax,%ebx
movslq %ebx,%rax
movslq %edi,%r9
cmp %r9d,%eax
jge <sum_range>
mov $0x1,%eax
test %eax,%eax
je <sum_range>
movslq %ebx,%rax
movslq %r8d,%r9
add %r9,%rax
movslq %eax,%rax
mov %eax,%r8d
movslq %ebx,%rax
add $0x0,%rax
movslq %eax,%rax
add $0x1,%rax
movslq %eax,%rax
add $0x0,%rax
movslq %eax,%rax
mov %eax,%ebx
movslq %ebx,%rax
movslq -0x18(%r13),%r9
cmp %r9d,%eax
jge <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
jmp <sum_range>
movslq %r8d,%rax
mov -0x8(%r13),%rbx
add $0x30,%rsp
pop %r13
ret
