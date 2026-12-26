ld_identity:
sub $0x18,%rsp
lea (%rsp),%rcx
mov 0x20(%rsp),%rax
mov %rax,(%rcx)
mov 0x28(%rsp),%rax
mov %rax,0x8(%rcx)
fldt (%rcx)
add $0x18,%rsp
ret
ld_add:
sub $0x38,%rsp
lea 0x20(%rsp),%rdx
mov 0x40(%rsp),%rax
mov %rax,(%rdx)
mov 0x48(%rsp),%rax
mov %rax,0x8(%rdx)
lea 0x10(%rsp),%rcx
mov 0x50(%rsp),%rax
mov %rax,(%rcx)
mov 0x58(%rsp),%rax
mov %rax,0x8(%rcx)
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
mov 0x40(%rsp),%rax
mov %rax,(%rdx)
mov 0x48(%rsp),%rax
mov %rax,0x8(%rdx)
lea 0x10(%rsp),%rcx
mov 0x50(%rsp),%rax
mov %rax,(%rcx)
mov 0x58(%rsp),%rax
mov %rax,0x8(%rcx)
lea (%rsp),%rax
fldt (%rdx)
fldt (%rcx)
fmulp %st,%st(1)
fstpt (%rax)
fldt (%rax)
add $0x38,%rsp
ret
