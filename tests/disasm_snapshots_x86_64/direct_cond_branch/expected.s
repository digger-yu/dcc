j_signed:
cmp %esi,%edi
jl <j_signed>
cmp %esi,%edi
jge <j_signed>
mov $0x3,%eax
ret
mov $0x1,%eax
ret
mov $0x2,%eax
ret
ret
jmp <j_signed>
jmp <j_signed>
<nop padding>
j_unsigned:
cmp %esi,%edi
ja <j_unsigned>
cmp %esi,%edi
jbe <j_unsigned>
mov $0x3,%eax
ret
mov $0x1,%eax
ret
mov $0x2,%eax
ret
ret
jmp <j_unsigned>
jmp <j_unsigned>
<nop padding>
j_narrow:
movzbl %dil,%eax
cmp $0xc8,%eax
jg <j_narrow>
mov $0x0,%eax
ret
mov $0x1,%eax
ret
ret
jmp <j_narrow>
<nop padding>
j_ptr:
cmp $0x0,%rdi
jne <j_ptr>
cmp $0x0,%rdi
je <j_ptr>
mov $0x3,%eax
ret
mov $0x1,%eax
ret
mov $0x2,%eax
ret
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
mov $0x0,%ecx
mov $0x1,%eax
test %eax,%eax
je <j_dowhile>
lea (%rdi,%rcx,1),%ecx
lea -0x1(%rdi),%edi
cmp $0x0,%edi
jle <j_dowhile>
jmp <j_dowhile>
mov %rcx,%rax
ret
jmp <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
jmp <j_dowhile>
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
jne <j_float_still_materializes>
mov $0x0,%eax
ret
mov $0x1,%eax
ret
ret
jmp <j_float_still_materializes>
j_bitfield_still_materializes:
mov (%rdi),%eax
and $0x7,%eax
cmp $0x3,%eax
je <j_bitfield_still_materializes>
mov $0x0,%eax
ret
mov $0x1,%eax
ret
ret
jmp <j_bitfield_still_materializes>
j_nested_value_via_copy:
mov $0x0,%eax
ret
ret
<nop padding>
j_bool_result_via_copy:
cmp %esi,%edi
je <j_bool_result_via_copy>
mov $0x0,%eax
ret
mov $0x1,%eax
ret
ret
jmp <j_bool_result_via_copy>
