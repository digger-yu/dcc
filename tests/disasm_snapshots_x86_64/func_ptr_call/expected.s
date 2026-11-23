call_with:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x10(%r13)
mov %rsi,-0x18(%r13)
sub $0x10,%rsp
mov %rdi,%rax
mov %rax,0x8(%rsp)
movslq -0x18(%r13),%rax
mov %rax,(%rsp)
mov (%rsp),%rdi
mov $0x0,%al
mov 0x8(%rsp),%r11
call *%r11
add $0x10,%rsp
movslq %eax,%rax
add $0x20,%rsp
pop %r13
ret
<nop padding>
caller_calls:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x18(%r13)
mov 0x0(%rip),%rax
mov %rax,-0x10(%r13)
sub $0x10,%rsp
mov %rax,0x8(%rsp)
movslq -0x18(%r13),%rax
mov %rax,(%rsp)
mov (%rsp),%rdi
mov $0x0,%al
mov 0x8(%rsp),%r11
call *%r11
add $0x10,%rsp
movslq %eax,%rax
add $0x20,%rsp
pop %r13
ret
