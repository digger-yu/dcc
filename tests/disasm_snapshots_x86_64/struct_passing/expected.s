sum_pair:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
lea (%rdi,%rsi,1),%rax
add $0x10,%rsp
pop %r13
ret
<nop padding>
sum_ptf:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
movsd %xmm0,-0x8(%r13)
movss -0x8(%r13),%xmm1
movss -0x4(%r13),%xmm0
addss %xmm0,%xmm1
movsd %xmm1,%xmm0
add $0x10,%rsp
pop %r13
ret
<nop padding>
make_pair:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
lea -0x10(%r13),%rax
mov %rdi,(%rax)
mov %rsi,0x8(%rax)
mov %rax,%r10
mov (%r10),%rax
mov 0x8(%r10),%rdx
add $0x10,%rsp
pop %r13
ret
