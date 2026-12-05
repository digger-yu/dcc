call_with:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x8(%r13)
mov %rsi,-0x10(%r13)
mov %rdi,%rax
push %rax
movslq %esi,%rdi
mov $0x0,%al
pop %r11
call *%r11
movslq %eax,%rax
add $0x20,%rsp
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
