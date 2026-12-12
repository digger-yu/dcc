j_signed:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%ebx
mov %esi,%r12d
mov %ebx,%eax
mov %r12d,%r8d
cmp %r8d,%eax
jge <j_signed>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
mov %ebx,%eax
mov %r12d,%r8d
cmp %r8d,%eax
jl <j_signed>
mov $0x2,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
mov $0x3,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
j_unsigned:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%ebx
mov %esi,%r12d
mov %rbx,%rax
mov %r12,%r8
cmp %r8d,%eax
jbe <j_unsigned>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
mov %rbx,%rax
mov %r12,%r8
cmp %r8d,%eax
ja <j_unsigned>
mov $0x2,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
mov $0x3,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_narrow:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
movzbl %dil,%ebx
mov %rbx,%rax
movzbq %al,%rax
cmp $0xc8,%eax
jle <j_narrow>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x0,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
j_ptr:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
test %rax,%rax
je <j_ptr>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov %rbx,%rax
test %rax,%rax
jne <j_ptr>
mov $0x2,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x3,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
j_ternary:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%ebx
mov %esi,%r12d
mov %ebx,%eax
mov %r12d,%r8d
cmp %r8d,%eax
mov $0x16,%eax
mov $0xb,%r8d
cmovl %r8,%rax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_dowhile:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%r12d
mov $0x0,%ebx
mov %r12d,%eax
mov %ebx,%r8d
add %r8d,%eax
mov %eax,%ebx
mov %r12d,%eax
add $0xffffffff,%eax
mov %eax,%r12d
mov %r12d,%eax
test %eax,%eax
jle <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
mov %ebx,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_float_still_materializes:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
movsd %xmm0,-0x18(%r13)
movsd %xmm1,-0x20(%r13)
movsd -0x18(%r13),%xmm0
sub $0x8,%rsp
movsd %xmm0,(%rsp)
movsd -0x20(%r13),%xmm0
movapd %xmm0,%xmm1
movsd (%rsp),%xmm0
add $0x8,%rsp
comisd %xmm1,%xmm0
setb %al
setnp %ah
and %ah,%al
movzbq %al,%rax
test %eax,%eax
je <j_float_still_materializes>
mov $0x1,%eax
mov %eax,%eax
add $0x30,%rsp
pop %r13
ret
mov $0x0,%eax
mov %eax,%eax
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_bitfield_still_materializes:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov (%rax),%eax
and $0x7,%rax
cmp $0x3,%eax
sete %al
movzbq %al,%rax
test %eax,%eax
je <j_bitfield_still_materializes>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x0,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
j_nested_value_via_copy:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%ebx
mov %esi,%r12d
mov $0x0,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_bool_result_via_copy:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %edi,%ebx
mov %esi,%r12d
mov %ebx,%eax
mov %r12d,%r8d
cmp %r8d,%eax
jne <j_bool_result_via_copy>
mov $0x1,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
mov $0x0,%eax
mov %eax,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
