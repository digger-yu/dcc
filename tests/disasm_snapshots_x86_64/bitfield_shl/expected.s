set_b:
push %r13
mov %rsp,%r13
mov (%rdi),%eax
and $0x3,%eax
and $0xfffffffc,%eax
and $0x3,%esi
or %esi,%eax
movslq %eax,%rcx
mov (%rdi),%eax
and $0xfffffffc,%eax
and $0x3,%ecx
or %ecx,%eax
mov %eax,(%rdi)
mov (%rdi),%eax
and $0x3,%eax
pop %r13
ret
pop %r13
ret
