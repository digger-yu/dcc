sum:
mov $0x0,%edx
mov $0x0,%ecx
cmp %esi,%ecx
jge <sum>
jmp <sum>
movslq %r9d,%rcx
mov %rcx,%rdx
shl $0x2,%rdx
mov %rdi,%rcx
add %rdx,%rcx
movslq (%rcx),%rcx
mov %ecx,%r8d
add %eax,%r8d
mov %r9d,%edx
mov %edx,%eax
add $0x1,%eax
mov %eax,%ecx
cmp %esi,%ecx
jge <sum>
jmp <sum>
ret
ret
mov %ecx,%r9d
mov %edx,%eax
jmp <sum>
mov %edx,%eax
jmp <sum>
mov %ecx,%r9d
mov %r8d,%eax
jmp <sum>
mov %r8d,%eax
jmp <sum>
