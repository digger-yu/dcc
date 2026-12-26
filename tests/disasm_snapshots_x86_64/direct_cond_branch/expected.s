j_signed:
cmp %esi,%edi
mov $0x2,%eax
mov $0x1,%r10d
cmovl %r10d,%eax
ret
<nop padding>
j_unsigned:
cmp %esi,%edi
mov $0x2,%eax
mov $0x1,%r10d
cmova %r10d,%eax
ret
<nop padding>
j_narrow:
movzbl %dil,%eax
cmp $0xc8,%eax
mov $0x0,%eax
mov $0x1,%r10d
cmovg %r10d,%eax
ret
<nop padding>
j_ptr:
test %rdi,%rdi
mov $0x2,%eax
mov $0x1,%r10d
cmovne %r10d,%eax
ret
<nop padding>
j_ternary:
cmp %esi,%edi
mov $0x16,%eax
mov $0xb,%r10d
cmovl %r10d,%eax
ret
<nop padding>
j_dowhile:
mov %edi,%edi
mov $0x0,%ecx
jmp <j_dowhile>
mov %edi,%edi
lea (%rdi,%rcx,1),%ecx
lea -0x1(%rdi),%edi
test %edi,%edi
jg <j_dowhile>
mov %rcx,%rax
ret
j_float_still_materializes:
ucomisd %xmm0,%xmm1
seta %al
movzbl %al,%eax
test %eax,%eax
mov $0x0,%eax
mov $0x1,%r10d
cmovne %r10d,%eax
ret
<nop padding>
j_bitfield_still_materializes:
mov (%rdi),%eax
and $0x7,%eax
cmp $0x3,%eax
mov $0x0,%eax
mov $0x1,%r10d
cmove %r10d,%eax
ret
j_nested_value_via_copy:
mov $0x0,%eax
ret
<nop padding>
j_bool_result_via_copy:
cmp %esi,%edi
mov $0x0,%eax
mov $0x1,%r10d
cmove %r10d,%eax
ret
