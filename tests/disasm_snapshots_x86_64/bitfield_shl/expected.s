set_b:
mov (%rdi),%eax
and $0x3,%eax
and $0xfffffffc,%eax
and $0x3,%esi
or %eax,%esi
movslq %esi,%rcx
mov (%rdi),%eax
and $0xfffffffc,%eax
and $0x3,%ecx
or %ecx,%eax
mov %eax,(%rdi)
mov (%rdi),%eax
and $0x3,%eax
ret
