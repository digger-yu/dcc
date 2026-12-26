feq:
ucomiss %xmm1,%xmm0
jnp <feq>
mov $0x0,%eax
jmp <feq>
sete %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
fne:
ucomiss %xmm1,%xmm0
jnp <fne>
mov $0x1,%eax
jmp <fne>
setne %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
flt:
ucomiss %xmm0,%xmm1
seta %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
fge:
ucomiss %xmm1,%xmm0
setae %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
fgt:
ucomiss %xmm1,%xmm0
seta %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
fle:
ucomiss %xmm0,%xmm1
setae %al
movzbl %al,%eax
test %eax,%eax
mov $0x8c,%eax
mov $0xd,%r10d
cmovne %r10d,%eax
ret
<nop padding>
main:
sub $0x38,%rsp
mov %rbx,0x28(%rsp)
mov %rbp,0x20(%rsp)
mov %r12,0x18(%rsp)
mov %r13,0x10(%rsp)
mov %r14,0x8(%rsp)
lea 0x0(%rip),%rbp
mov $0x0,%r12d
lea 0x0(%rip),%r14
movslq %r12d,%rax
movss (%r14,%rax,4),%xmm6
movss %xmm6,0x4(%rsp)
mov $0x0,%ebx
jmp <main>
call <main>
mov %r13,%rbp
movslq %ebx,%rax
movss (%r14,%rax,4),%xmm6
movss %xmm6,(%rsp)
movss 0x4(%rsp),%xmm0
movss %xmm6,%xmm1
call <main>
lea 0x4(%rbp),%r13
cmp 0x0(%rbp),%eax
je <main>
jmp <main>
mov $0x0,%rdi
call <main>
mov $0x0,%eax
mov 0x8(%rsp),%r14
mov 0x10(%rsp),%r13
mov 0x18(%rsp),%r12
mov 0x20(%rsp),%rbp
mov 0x28(%rsp),%rbx
add $0x38,%rsp
ret
movss 0x4(%rsp),%xmm0
movss (%rsp),%xmm1
call <main>
lea 0x4(%r13),%rbp
cmp 0x0(%r13),%eax
je <main>
call <main>
movss 0x4(%rsp),%xmm0
movss (%rsp),%xmm1
call <main>
lea 0x4(%rbp),%r13
cmp 0x0(%rbp),%eax
je <main>
call <main>
movss 0x4(%rsp),%xmm0
movss (%rsp),%xmm1
call <main>
lea 0x4(%r13),%rbp
cmp 0x0(%r13),%eax
je <main>
call <main>
movss 0x4(%rsp),%xmm0
movss (%rsp),%xmm1
call <main>
lea 0x4(%rbp),%r13
cmp 0x0(%rbp),%eax
je <main>
call <main>
movss 0x4(%rsp),%xmm0
movss (%rsp),%xmm1
call <main>
lea 0x4(%r13),%rbp
cmp 0x0(%r13),%eax
je <main>
call <main>
lea 0x1(%rbx),%ebx
cmp $0x8,%ebx
jl <main>
lea 0x1(%r12),%r12d
cmp $0x8,%r12d
jge <main>
jmp <main>
