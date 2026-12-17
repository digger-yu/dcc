loop_sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %edi,%ecx
jl <loop_sum>
mov %rdx,%rax
ret
mov $0x1,%eax
test %eax,%eax
je <loop_sum>
lea (%rcx,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %edi,%ecx
jge <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
jmp <loop_sum>
ret
loop_u64:
mov $0x0,%edx
mov $0x0,%ecx
cmp %rdi,%rcx
jb <loop_u64>
mov %rdx,%rax
ret
mov $0x1,%eax
test %eax,%eax
je <loop_u64>
lea (%rcx,%rdx,1),%rdx
lea 0x1(%rcx),%rcx
cmp %rdi,%rcx
jae <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
jmp <loop_u64>
ret
<nop padding>
plus_zero:
mov %rdi,%rax
ret
ret
<nop padding>
minus_zero:
mov %rdi,%rax
ret
ret
