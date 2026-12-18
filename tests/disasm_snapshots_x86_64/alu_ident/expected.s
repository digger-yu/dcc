loop_sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %edi,%ecx
jge <loop_sum>
lea (%rcx,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %edi,%ecx
jl <loop_sum>
mov %rdx,%rax
ret
<nop padding>
loop_u64:
mov $0x0,%eax
movslq %eax,%rdx
mov $0x0,%eax
movslq %eax,%rcx
cmp %rdi,%rcx
jae <loop_u64>
lea (%rcx,%rdx,1),%rdx
lea 0x1(%rcx),%rcx
cmp %rdi,%rcx
jb <loop_u64>
mov %rdx,%rax
ret
<nop padding>
plus_zero:
mov %rdi,%rax
ret
<nop padding>
minus_zero:
mov %rdi,%rax
ret
