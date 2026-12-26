classify:
test %edi,%edi
jge <classify>
mov $0xffffffff,%eax
ret
test %edi,%edi
mov $0x1,%eax
mov $0x0,%r10d
cmove %r10d,%eax
ret
sum_range:
mov $0x0,%eax
cmp %edi,%eax
jge <sum_range>
mov $0x0,%ecx
mov $0x0,%edx
lea (%rcx,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %edi,%ecx
jl <sum_range>
mov %rdx,%rax
ret
mov $0x0,%edx
jmp <sum_range>
