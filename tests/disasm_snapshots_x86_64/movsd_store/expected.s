store_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd %xmm0,(%rcx,%rax,8)
ret
load_d:
lea 0x0(%rip),%rcx
movslq %edi,%rax
movsd (%rcx,%rax,8),%xmm0
ret
