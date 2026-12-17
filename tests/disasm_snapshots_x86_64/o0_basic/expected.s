sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %esi,%ecx
jge <sum>
movslq %ecx,%rax
movslq (%rdi,%rax,4),%rax
lea (%rax,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %esi,%ecx
jl <sum>
mov %rdx,%rax
ret
