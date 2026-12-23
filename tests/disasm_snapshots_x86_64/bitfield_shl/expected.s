set_b:
mov (%rdi),%eax
and $0x3,%eax
and $0x3,%esi
mov $0x0,%eax
or %esi,%eax
movslq %eax,%rcx
mov (%rdi),%eax
and $0xfffffffc,%eax
and $0x3,%ecx
or %ecx,%eax
mov %eax,(%rdi)
mov (%rdi),%eax
and $0x3,%eax
ret
