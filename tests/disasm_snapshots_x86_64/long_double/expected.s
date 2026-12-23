ld_identity:
push %r13
mov %rsp,%r13
sub $0x10,%rsp
lea -0x10(%r13),%rcx
mov 0x10(%r13),%rax
mov %rax,(%rcx)
mov 0x18(%r13),%rax
mov %rax,0x8(%rcx)
fldt (%rcx)
add $0x10,%rsp
pop %r13
ret
<nop padding>
ld_add:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
lea -0x10(%r13),%rdx
mov 0x10(%r13),%rax
mov %rax,(%rdx)
mov 0x18(%r13),%rax
mov %rax,0x8(%rdx)
lea -0x20(%r13),%rcx
mov 0x20(%r13),%rax
mov %rax,(%rcx)
mov 0x28(%r13),%rax
mov %rax,0x8(%rcx)
lea -0x30(%r13),%rax
fldt (%rdx)
fldt (%rcx)
faddp %st,%st(1)
fstpt (%rax)
fldt (%rax)
add $0x30,%rsp
pop %r13
ret
<nop padding>
ld_mul:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
lea -0x10(%r13),%rdx
mov 0x10(%r13),%rax
mov %rax,(%rdx)
mov 0x18(%r13),%rax
mov %rax,0x8(%rdx)
lea -0x20(%r13),%rcx
mov 0x20(%r13),%rax
mov %rax,(%rcx)
mov 0x28(%r13),%rax
mov %rax,0x8(%rcx)
lea -0x30(%r13),%rax
fldt (%rdx)
fldt (%rcx)
fmulp %st,%st(1)
fstpt (%rax)
fldt (%rax)
add $0x30,%rsp
pop %r13
ret
