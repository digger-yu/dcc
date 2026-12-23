sum:
mov $0x0,%eax
cmp %esi,%eax
jl <sum>
mov $0x0,%ecx
mov %rcx,%rax
ret
mov $0x0,%edx
mov $0x0,%ecx
movslq %edx,%rax
movslq (%rdi,%rax,4),%rax
lea (%rax,%rcx,1),%ecx
lea 0x1(%rdx),%edx
cmp %esi,%edx
jge <sum>
mov %edx,%edx
mov %ecx,%ecx
jmp <sum>
mov %ecx,%ecx
jmp <sum>
