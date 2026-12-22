sum_pair:
sub $0x18,%rsp
mov %rdi,%rcx
mov %rsi,%rax
lea (%rcx,%rax,1),%rax
add $0x18,%rsp
ret
<nop padding>
sum_ptf:
sub $0x18,%rsp
movsd %xmm0,0x8(%rsp)
movss 0x8(%rsp),%xmm1
movss 0xc(%rsp),%xmm0
addss %xmm0,%xmm1
movsd %xmm1,%xmm0
add $0x18,%rsp
ret
<nop padding>
make_pair:
sub $0x18,%rsp
lea (%rsp),%rcx
mov %rdi,(%rcx)
mov (%rcx),%rax
mov %rsi,0x8(%rcx)
mov 0x8(%rcx),%rax
mov %rcx,%r10
mov (%r10),%rax
mov 0x8(%r10),%rdx
add $0x18,%rsp
ret
