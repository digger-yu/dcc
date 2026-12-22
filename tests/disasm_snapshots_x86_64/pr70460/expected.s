foo:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rdi,-0x18(%r13)
lea 0x0(%rip),%rax
mov %rax,-0x8(%r13)
mov %edi,%ecx
lea 0x0(%rip),%r11
movslq (%r11,%rcx,4),%r8
add %r8,%rax
mov %rax,-0x10(%r13)
jmp *%rax
mov $0x2,%eax
movslq 0x0(%rip),%r8
add %r8d,%eax
mov %eax,0x0(%rip)
lea 0x0(%rip),%rax
push %rax
lea 0x0(%rip),%rax
mov (%rax),%eax
mov (%rsp),%rax
mov (%rax),%eax
add $0x1,%rax
mov (%rsp),%rdx
mov %eax,(%rdx)
pop %rdx
.Ll_foo_.lab0:
add $0x20,%rsp
pop %r13
ret
<nop padding>
main:
sub $0x8,%rsp
mov $0x0,%rdi
call <main>
lea 0x0(%rip),%rax
cmpl $0x3,(%rax)
je <main>
call <main>
mov $0x1,%rdi
call <main>
lea 0x0(%rip),%rax
cmpl $0x4,(%rax)
je <main>
call <main>
mov $0x0,%eax
add $0x8,%rsp
ret
