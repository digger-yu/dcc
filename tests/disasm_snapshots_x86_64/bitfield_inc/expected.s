inc_b:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rdi,-0x10(%r13)
mov %rdi,%rax
mov %rax,-0x20(%r13)
mov (%rax),%eax
mov %rax,-0x28(%r13)
mov $0x1,%eax
mov %rdi,%r8
mov (%r8),%r8d
and $0x7,%r8
add %r8d,%eax
and $0x7,%rax
mov -0x20(%r13),%rcx
mov (%rcx),%ecx
and $0xfffffffffffffff8,%rcx
or %rax,%rcx
mov -0x20(%r13),%rdx
mov %ecx,(%rdx)
mov -0x20(%r13),%rdx
mov (%rdx),%edx
and $0x7,%rdx
mov %rdx,%rax
add $0x40,%rsp
pop %r13
ret
