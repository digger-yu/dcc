sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %esi,%edx
jl <sum>
mov %rcx,%rax
ret
mov $0x1,%eax
test %eax,%eax
je <sum>
movslq %edx,%rax
movslq (%rdi,%rax,4),%rax
lea (%rax,%rcx,1),%ecx
lea 0x1(%rdx),%edx
cmp %esi,%edx
jge <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
ret
