muladd_f:
mulss %xmm1,%xmm0
addss %xmm2,%xmm0
ret
ret
<nop padding>
muladd_d:
mulsd %xmm1,%xmm0
addsd %xmm2,%xmm0
ret
ret
<nop padding>
recip:
movsd 0x0(%rip),%xmm1
divsd %xmm0,%xmm1
movsd %xmm1,%xmm0
ret
ret
