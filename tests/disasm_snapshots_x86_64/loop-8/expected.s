bar:
test %edi,%edi
jne <bar>
movsd (%rsi),%xmm1
movsd 0x0(%rip),%xmm0
ucomisd %xmm0,%xmm1
jnp <bar>
mov $0x1,%eax
jmp <bar>
setne %al
movzbq %al,%rax
test %eax,%eax
jne <bar>
ret
jmp <bar>
<nop padding>
main:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
mov $0x0,%ecx
movsd 0x0(%rip),%xmm0
lea 0x0(%rip),%rdx
movslq %ecx,%rax
movsd (%rdx,%rax,8),%xmm1
movsd %xmm1,-0x8(%r13)
movsd -0x8(%r13),%xmm1
ucomisd %xmm0,%xmm1
seta %al
movzbq %al,%rax
test %eax,%eax
jne <main>
mov %ecx,%ecx
lea 0x1(%rcx),%ecx
cmp $0x3,%ecx
jge <main>
mov %ecx,%ecx
jmp <main>
lea -0x8(%r13),%rsi
mov $0x1,%rdi
call <main>
mov $0x1,%rdi
call <main>
lea -0x8(%r13),%rsi
mov $0x0,%rdi
call <main>
mov $0x0,%rdi
call <main>
mov $0x0,%eax
add $0x10,%rsp
pop %r13
ret
<nop padding>
__dcc_spec_bar_0:
jmp <__dcc_spec_bar_0>
<nop padding>
__dcc_spec_bar_1:
movsd (%rsi),%xmm1
movsd 0x0(%rip),%xmm0
ucomisd %xmm0,%xmm1
jnp <__dcc_spec_bar_1>
mov $0x1,%eax
jmp <__dcc_spec_bar_1>
setne %al
movzbq %al,%rax
test %eax,%eax
je <__dcc_spec_bar_1>
jmp <__dcc_spec_bar_1>
ret
