vadd:
sub $0x38,%rsp
movdqu %xmm0,0x20(%rsp)
movdqu %xmm1,0x10(%rsp)
lea (%rsp),%rax
movdqu 0x20(%rsp),%xmm1
movdqu 0x10(%rsp),%xmm0
addps %xmm0,%xmm1
movdqu %xmm1,(%rax)
mov %rax,%r10
movdqu (%r10),%xmm0
add $0x38,%rsp
ret
<nop padding>
vsub:
sub $0x38,%rsp
movdqu %xmm0,0x20(%rsp)
movdqu %xmm1,0x10(%rsp)
lea (%rsp),%rax
movdqu 0x20(%rsp),%xmm1
movdqu 0x10(%rsp),%xmm0
subps %xmm0,%xmm1
movdqu %xmm1,(%rax)
mov %rax,%r10
movdqu (%r10),%xmm0
add $0x38,%rsp
ret
<nop padding>
vdot:
sub $0x38,%rsp
movdqu %xmm0,0x10(%rsp)
movdqu %xmm1,(%rsp)
movdqu 0x10(%rsp),%xmm1
movdqu (%rsp),%xmm0
mulps %xmm0,%xmm1
movdqu %xmm1,0x20(%rsp)
movss 0x20(%rsp),%xmm1
movss 0x24(%rsp),%xmm0
addss %xmm0,%xmm1
movss 0x28(%rsp),%xmm0
addss %xmm0,%xmm1
movss 0x2c(%rsp),%xmm0
addss %xmm0,%xmm1
movsd %xmm1,%xmm0
add $0x38,%rsp
ret
