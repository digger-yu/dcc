loop_sum:
mov $0x0,%eax
cmp %edi,%eax
jge <loop_sum>
mov $0x0,%ecx
mov $0x0,%edx
lea (%rcx,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %edi,%ecx
jl <loop_sum>
mov %rdx,%rax
ret
mov $0x0,%edx
jmp <loop_sum>
<nop padding>
loop_u64:
mov $0x0,%rax
cmp %rdi,%rax
jae <loop_u64>
mov $0x0,%rcx
mov $0x0,%rdx
lea (%rcx,%rdx,1),%rdx
lea 0x1(%rcx),%rcx
cmp %rdi,%rcx
jb <loop_u64>
mov %rdx,%rax
ret
mov $0x0,%rdx
jmp <loop_u64>
<nop padding>
plus_zero:
mov %rdi,%rax
ret
<nop padding>
minus_zero:
mov %rdi,%rax
ret
