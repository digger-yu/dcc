read_b:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov (%rax),%eax
and $0xf,%rax
test $0x8,%rax
je <read_b>
or $0xfffffffffffffff0,%rax
movslq %eax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
