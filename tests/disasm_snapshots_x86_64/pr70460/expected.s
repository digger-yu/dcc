foo:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x18(%r13)
lea 0x0(%rip),%rax
mov %rax,-0x8(%r13)
movslq %edi,%rcx
lea 0x0(%rip),%r11
movslq (%r11,%rcx,4),%r8
add %r8,%rax
mov %rax,-0x10(%r13)
jmp *%rax
mov $0x2,%eax
movslq 0x0(%rip),%r8
add %r8,%rax
movslq %eax,%rax
mov %eax,0x0(%rip)
lea 0x0(%rip),%rax
push %rax
lea 0x0(%rip),%rax
mov (%rax),%eax
mov %rax,%rcx
mov (%rsp),%rax
mov (%rax),%eax
add $0x1,%rax
mov (%rsp),%rdx
mov %eax,(%rdx)
pop %rdx
mov %rcx,%rax
.Ll_foo_.lab0:
mov $0x0,%eax
add $0x20,%rsp
pop %r13
ret
<nop padding>
main:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
mov $0x0,%edi
call <main>
movslq 0x0(%rip),%rax
cmp $0x3,%eax
je <main>
call <main>
jmp <main>
mov $0x1,%edi
call <main>
movslq 0x0(%rip),%rax
cmp $0x4,%eax
je <main>
call <main>
jmp <main>
mov $0x0,%eax
add $0x10,%rsp
pop %r13
ret
