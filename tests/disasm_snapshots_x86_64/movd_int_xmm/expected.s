negate_f:
movss 0x0(%rip),%xmm1
xorps %xmm1,%xmm0
ret
<nop padding>
negate_d:
movsd 0x0(%rip),%xmm1
xorpd %xmm1,%xmm0
ret
