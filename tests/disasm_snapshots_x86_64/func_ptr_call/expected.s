call_with:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %rdi,%rbx
mov %esi,%r12d
mov %rbx,%rax
push %rax
movslq %r12d,%rdi
mov $0x0,%al
pop %r11
call *%r11
movslq %eax,%rax
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x30,%rsp
pop %r13
ret
<nop padding>
caller_calls:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x10(%r13)
mov 0x0(%rip),%rax
mov %rax,-0x8(%r13)
push %rax
movslq -0x10(%r13),%rdi
mov $0x0,%al
pop %r11
call *%r11
movslq %eax,%rax
add $0x20,%rsp
pop %r13
ret
