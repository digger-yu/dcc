sum:
mov $0x0,%eax
cmp %esi,%eax
jge <sum>
mov $0x0,%edx
mov $0x0,%ecx
movslq %edx,%rax
add (%rdi,%rax,4),%ecx
lea 0x1(%rdx),%edx
cmp %esi,%edx
jl <sum>
mov %rcx,%rax
ret
mov $0x0,%ecx
jmp <sum>
