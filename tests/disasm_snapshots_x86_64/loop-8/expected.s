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
movzbl %al,%eax
test %eax,%eax
je <bar>
jmp <bar>
ret
<nop padding>
main:
sub $0x18,%rsp
mov $0x0,%ecx
movsd 0x0(%rip),%xmm1
lea 0x0(%rip),%rdx
movslq %ecx,%rax
movsd (%rdx,%rax,8),%xmm2
movsd %xmm2,%xmm0
ucomisd %xmm1,%xmm2
seta %al
movzbl %al,%eax
test %eax,%eax
jne <main>
mov %ecx,%ecx
lea 0x1(%rcx),%ecx
cmp $0x3,%ecx
jge <main>
mov %ecx,%ecx
jmp <main>
lea 0x8(%rsp),%rsi
movsd %xmm0,(%rsi)
mov $0x1,%rdi
call <main>
movsd 0x8(%rsp),%xmm0
movsd %xmm0,(%rsp)
mov $0x1,%rdi
call <main>
movsd (%rsp),%xmm0
lea 0x8(%rsp),%rsi
movsd %xmm0,(%rsi)
mov $0x0,%rdi
call <main>
movsd 0x8(%rsp),%xmm0
mov $0x0,%rdi
call <main>
mov $0x0,%eax
add $0x18,%rsp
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
movzbl %al,%eax
test %eax,%eax
je <__dcc_spec_bar_1>
jmp <__dcc_spec_bar_1>
ret
