ld_identity:
sub $0x18,%rsp
lea (%rsp),%rax
movdqu 0x20(%rsp),%xmm0
movdqu %xmm0,(%rax)
fldt (%rax)
add $0x18,%rsp
ret
<nop padding>
ld_add:
sub $0x38,%rsp
lea 0x20(%rsp),%rdx
movdqu 0x40(%rsp),%xmm0
movdqu %xmm0,(%rdx)
lea 0x10(%rsp),%rcx
movdqu 0x50(%rsp),%xmm0
movdqu %xmm0,(%rcx)
lea (%rsp),%rax
fldt (%rdx)
fldt (%rcx)
faddp %st,%st(1)
fstpt (%rax)
fldt (%rax)
add $0x38,%rsp
ret
<nop padding>
ld_mul:
sub $0x38,%rsp
lea 0x20(%rsp),%rdx
movdqu 0x40(%rsp),%xmm0
movdqu %xmm0,(%rdx)
lea 0x10(%rsp),%rcx
movdqu 0x50(%rsp),%xmm0
movdqu %xmm0,(%rcx)
lea (%rsp),%rax
fldt (%rdx)
fldt (%rcx)
fmulp %st,%st(1)
fstpt (%rax)
fldt (%rax)
add $0x38,%rsp
ret
