sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %esi,%ecx
jl <sum>
mov %edx,%eax
ret
movslq %r8d,%rcx
movslq (%rdi,%rcx,4),%rcx
lea (%rcx,%rax,1),%edx
mov %r8d,%eax
lea 0x1(%rax),%ecx
cmp %esi,%ecx
jl <sum>
mov %edx,%eax
jmp <sum>
mov %ecx,%r8d
mov %edx,%eax
jmp <sum>
mov %ecx,%r8d
mov %edx,%eax
jmp <sum>
ret
