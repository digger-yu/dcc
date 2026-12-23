classify:
cmp $0x0,%edi
jl <classify>
cmp $0x0,%edi
je <classify>
mov $0x1,%eax
ret
mov $0xffffffff,%eax
ret
mov $0x0,%eax
ret
<nop padding>
sum_range:
mov $0x0,%eax
cmp %edi,%eax
jl <sum_range>
mov $0x0,%edx
mov %rdx,%rax
ret
mov $0x0,%ecx
mov $0x0,%edx
lea (%rcx,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %edi,%ecx
jge <sum_range>
mov %ecx,%ecx
mov %edx,%edx
jmp <sum_range>
mov %edx,%edx
jmp <sum_range>
