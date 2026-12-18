sum_pair:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
lea -0x10(%r13),%rax
mov %rdi,(%rax)
mov %rsi,0x8(%rax)
lea -0x10(%r13),%rax
mov (%rax),%rcx
lea -0x10(%r13),%rax
mov 0x8(%rax),%rax
lea (%rcx,%rax,1),%rax
add $0x10,%rsp
pop %r13
ret
<nop padding>
sum_ptf:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
movsd %xmm0,-0x18(%r13)
lea -0x18(%r13),%rax
movss (%rax),%xmm0
sub $0x8,%rsp
movss %xmm0,(%rsp)
lea -0x18(%r13),%rax
add $0x4,%rax
movss (%rax),%xmm0
movapd %xmm0,%xmm1
movss (%rsp),%xmm0
add $0x8,%rsp
addss %xmm1,%xmm0
add $0x20,%rsp
pop %r13
ret
<nop padding>
make_pair:
push %r13
mov %rsp,%r13
sub $0x50,%rsp
mov %rbx,-0x8(%r13)
mov %r12,-0x10(%r13)
mov %rdi,%rbx
mov %rsi,%r12
lea -0x20(%r13),%rax
mov %rax,%rcx
mov %rbx,%rax
mov %rax,(%rcx)
lea -0x20(%r13),%rax
add $0x8,%rax
mov %rax,%rcx
mov %r12,%rax
mov %rax,(%rcx)
mov -0x20(%r13),%rax
mov -0x18(%r13),%rdx
mov -0x8(%r13),%rbx
mov -0x10(%r13),%r12
add $0x50,%rsp
pop %r13
ret
