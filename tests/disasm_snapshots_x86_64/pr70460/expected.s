foo:
lea 0x0(%rip),%rdx
lea 0x0(%rip),%rcx
movslq %edi,%rax
movslq (%rcx,%rax,4),%rax
lea (%rdx,%rax,1),%rax
jmp *%rax
addl $0x2,0x0(%rip)
addl $0x1,0x0(%rip)
.Ll_foo_.lab0:
ret
<nop padding>
main:
sub $0x8,%rsp
mov $0x0,%edi
call <main>
cmpl $0x3,0x0(%rip)
je <main>
call <main>
mov $0x1,%edi
call <main>
cmpl $0x4,0x0(%rip)
je <main>
call <main>
mov $0x0,%eax
add $0x8,%rsp
ret
