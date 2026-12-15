negate_f:
movd %xmm0,%r10d
xor $0x80000000,%r10d
movd %r10d,%xmm0
ret
ret
<nop padding>
negate_d:
movq %xmm0,%r10
btc $0x3f,%r10
movq %r10,%xmm0
ret
ret
