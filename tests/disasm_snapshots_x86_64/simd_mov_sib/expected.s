get_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
ret
set_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd %xmm0,(%rcx,%rax,8)
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
ret
<nop padding>
get_f:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss (%rcx,%rax,4),%xmm0
ret
set_f:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss %xmm0,(%rcx,%rax,4)
lea 0x0(%rip),%rcx
movslq %edi,%rax
movss (%rcx,%rax,4),%xmm0
ret
