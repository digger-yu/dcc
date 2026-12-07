l_b:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
movsbq (%rax),%rax
movsbq %al,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
l_s:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
movswq (%rax),%rax
movswq %ax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
l_i:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
movslq (%rax),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
l_l:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov (%rax),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
l_off:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
add $0x18,%rax
mov (%rax),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
l_glob:
push %r13
mov %rsp,%r13
mov 0x0(%rip),%rax
pop %r13
ret
