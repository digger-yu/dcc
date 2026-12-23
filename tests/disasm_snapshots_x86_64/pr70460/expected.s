foo:
lea 0x0(%rip),%rdx
lea 0x0(%rip),%rcx
movslq %edi,%rax
movslq (%rcx,%rax,4),%rax
lea (%rdx,%rax,1),%rax
jmp *%rax
lea 0x0(%rip),%rax
addl $0x2,(%rax)
lea 0x0(%rip),%rax
addl $0x1,(%rax)
.Ll_foo_.lab0:
ret
main:
push %r13
mov %rsp,%r13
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
pop %r13
ret
