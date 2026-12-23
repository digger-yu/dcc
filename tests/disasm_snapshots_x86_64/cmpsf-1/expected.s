feq:
ucomiss %xmm1,%xmm0
jnp <feq>
mov $0x0,%eax
jmp <feq>
sete %al
movzbq %al,%rax
test %eax,%eax
jne <feq>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
fne:
ucomiss %xmm1,%xmm0
jnp <fne>
mov $0x1,%eax
jmp <fne>
setne %al
movzbq %al,%rax
test %eax,%eax
jne <fne>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
flt:
ucomiss %xmm0,%xmm1
seta %al
movzbq %al,%rax
test %eax,%eax
jne <flt>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
fge:
ucomiss %xmm1,%xmm0
setae %al
movzbq %al,%rax
test %eax,%eax
jne <fge>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
fgt:
ucomiss %xmm1,%xmm0
seta %al
movzbq %al,%rax
test %eax,%eax
jne <fgt>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
fle:
ucomiss %xmm0,%xmm1
setae %al
movzbq %al,%rax
test %eax,%eax
jne <fle>
mov $0x8c,%eax
ret
mov $0xd,%eax
ret
<nop padding>
main:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %rbx,-0x8(%r13)
mov %rbp,-0x10(%r13)
mov %r12,-0x18(%r13)
mov %r14,-0x20(%r13)
mov %r15,-0x28(%r13)
lea 0x0(%rip),%r15
mov $0x0,%r12d
lea 0x0(%rip),%r14
movslq %r12d,%rax
movss (%r14,%rax,4),%xmm2
mov $0x0,%ebp
movslq %ebp,%rax
movss (%r14,%rax,4),%xmm3
movsd %xmm2,-0x30(%r13)
movsd %xmm3,-0x38(%r13)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
lea 0x4(%r15),%rbx
cmp (%r15),%eax
jne <main>
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
lea 0x4(%rbx),%r15
cmp (%rbx),%eax
je <main>
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
lea 0x4(%r15),%rbx
cmp (%r15),%eax
je <main>
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
lea 0x4(%rbx),%r15
cmp (%rbx),%eax
je <main>
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
lea 0x4(%r15),%rbx
cmp (%r15),%eax
je <main>
call <main>
movsd -0x30(%r13),%xmm2
movsd -0x38(%r13),%xmm3
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd -0x30(%r13),%xmm2
lea 0x4(%rbx),%r15
cmp (%rbx),%eax
je <main>
call <main>
movsd -0x30(%r13),%xmm2
lea 0x1(%rbp),%ebp
cmp $0x8,%ebp
jge <main>
mov %ebp,%ebp
jmp <main>
mov $0x0,%rdi
mov -0x28(%r13),%r15
mov -0x20(%r13),%r14
mov -0x18(%r13),%r12
mov -0x10(%r13),%rbp
mov -0x8(%r13),%rbx
add $0x40,%rsp
pop %r13
jmp <main>
call <main>
movsd -0x30(%r13),%xmm2
mov %rbx,%r15
jmp <main>
lea 0x1(%r12),%r12d
cmp $0x8,%r12d
jge <main>
mov %r12d,%r12d
jmp <main>
