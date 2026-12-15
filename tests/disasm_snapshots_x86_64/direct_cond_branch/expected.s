j_signed:
cmp %esi,%edi
jge <j_signed>
mov $0x1,%eax
ret
cmp %esi,%edi
jl <j_signed>
jmp <j_signed>
ret
jmp <j_signed>
mov $0x2,%eax
ret
mov $0x3,%eax
ret
jmp <j_signed>
jmp <j_signed>
<nop padding>
j_unsigned:
cmp %esi,%edi
jbe <j_unsigned>
mov $0x1,%eax
ret
cmp %esi,%edi
ja <j_unsigned>
jmp <j_unsigned>
ret
jmp <j_unsigned>
mov $0x2,%eax
ret
mov $0x3,%eax
ret
jmp <j_unsigned>
jmp <j_unsigned>
<nop padding>
j_narrow:
movzbl %dil,%eax
cmp $0xc8,%eax
jle <j_narrow>
mov $0x1,%eax
ret
mov $0x0,%eax
ret
ret
jmp <j_narrow>
<nop padding>
j_ptr:
cmp $0x0,%rdi
je <j_ptr>
mov $0x1,%eax
ret
cmp $0x0,%rdi
jne <j_ptr>
jmp <j_ptr>
ret
jmp <j_ptr>
mov $0x2,%eax
ret
mov $0x3,%eax
ret
jmp <j_ptr>
jmp <j_ptr>
<nop padding>
j_ternary:
cmp %esi,%edi
mov $0x16,%eax
mov $0xb,%r10d
cmovl %r10d,%eax
ret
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
add %r12d,%ebx
add $0xffffffff,%r12d
mov %r12d,%eax
test %eax,%eax
jle <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
mov %ebx,%eax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
j_float_still_materializes:
ucomisd %xmm1,%xmm0
setb %al
movzbq %al,%rax
setnp %r10b
movzbq %r10b,%r10
and %r10,%rax
test %eax,%eax
je <j_float_still_materializes>
mov $0x1,%eax
ret
mov $0x0,%eax
ret
ret
jmp <j_float_still_materializes>
j_bitfield_still_materializes:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov (%rbx),%eax
and $0x7,%rax
cmp $0x3,%eax
sete %al
movzbq %al,%rax
test %eax,%eax
je <j_bitfield_still_materializes>
mov $0x1,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mov $0x0,%eax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
j_nested_value_via_copy:
mov $0x0,%eax
ret
ret
<nop padding>
j_bool_result_via_copy:
cmp %esi,%edi
jne <j_bool_result_via_copy>
mov $0x1,%eax
ret
mov $0x0,%eax
ret
ret
jmp <j_bool_result_via_copy>
