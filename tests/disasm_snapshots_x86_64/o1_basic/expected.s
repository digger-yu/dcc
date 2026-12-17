sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %esi,%ecx
jl <sum>
mov %rdx,%rax
ret
mov $0x1,%eax
test %eax,%eax
je <sum>
movslq %ecx,%rax
movslq (%rdi,%rax,4),%rax
lea (%rax,%rdx,1),%edx
lea 0x1(%rcx),%ecx
cmp %esi,%ecx
jge <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
jmp <sum>
ret
