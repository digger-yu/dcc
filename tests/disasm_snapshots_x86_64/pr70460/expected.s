foo:
lea 0x0(%rip),%rdx
lea 0x0(%rip),%rcx
movslq %edi,%rax
movslq (%rcx,%rax,4),%rax
lea (%rdx,%rax,1),%rax
jmp *%rax
lea 0x0(%rip),%rcx
movslq (%rcx),%rax
lea 0x2(%rax),%eax
mov %eax,(%rcx)
lea 0x0(%rip),%rcx
movslq (%rcx),%rax
lea 0x1(%rax),%eax
mov %eax,(%rcx)
.Ll_foo_.lab0:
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
