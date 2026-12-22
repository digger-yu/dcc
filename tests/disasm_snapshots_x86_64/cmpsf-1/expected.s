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
sub $0x48,%rsp
mov %rbx,0x38(%rsp)
mov %rbp,0x30(%rsp)
mov %r12,0x28(%rsp)
mov %r13,0x20(%rsp)
mov %r14,0x18(%rsp)
lea 0x0(%rip),%r14
mov $0x0,%r12d
lea 0x0(%rip),%r13
movslq %r12d,%rax
movss 0x0(%r13,%rax,4),%xmm2
mov $0x0,%ebp
movslq %ebp,%rax
movss 0x0(%r13,%rax,4),%xmm3
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
lea 0x4(%r14),%rbx
cmp (%r14),%eax
jne <main>
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
lea 0x4(%rbx),%r14
cmp (%rbx),%eax
je <main>
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
lea 0x4(%r14),%rbx
cmp (%r14),%eax
je <main>
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
lea 0x4(%rbx),%r14
cmp (%rbx),%eax
je <main>
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
lea 0x4(%r14),%rbx
cmp (%r14),%eax
je <main>
movsd %xmm2,0x10(%rsp)
movsd %xmm3,0x8(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
movsd 0x8(%rsp),%xmm3
movsd %xmm2,0x10(%rsp)
movss %xmm2,%xmm0
movss %xmm3,%xmm1
call <main>
movsd 0x10(%rsp),%xmm2
lea 0x4(%rbx),%r14
cmp (%rbx),%eax
je <main>
movsd %xmm2,0x10(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
lea 0x1(%rbp),%ebp
cmp $0x8,%ebp
jl <main>
lea 0x1(%r12),%r12d
cmp $0x8,%r12d
jl <main>
mov $0x0,%rdi
call <main>
mov $0x0,%eax
mov 0x18(%rsp),%r14
mov 0x20(%rsp),%r13
mov 0x28(%rsp),%r12
mov 0x30(%rsp),%rbp
mov 0x38(%rsp),%rbx
add $0x48,%rsp
ret
movsd %xmm2,0x10(%rsp)
call <main>
movsd 0x10(%rsp),%xmm2
mov %rbx,%r14
jmp <main>
