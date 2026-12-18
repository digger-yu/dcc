call_with:
push %r13
mov %rsp,%r13
mov %rdi,%rax
mov %rsi,%rdi
pop %r13
jmp *%rax
<nop padding>
caller_calls:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x10(%r13)
mov 0x0(%rip),%rax
mov %rax,-0x8(%r13)
push %rax
mov -0x10(%r13),%edi
mov $0x0,%al
pop %r11
call *%r11
mov %eax,%eax
add $0x20,%rsp
pop %r13
ret
