inc_b:
mov (%rdi),%eax
and $0x7,%eax
lea 0x1(%rax),%ecx
mov (%rdi),%eax
and $0xfffffff8,%eax
and $0x7,%ecx
or %ecx,%eax
mov %eax,(%rdi)
mov (%rdi),%eax
and $0x7,%eax
ret
