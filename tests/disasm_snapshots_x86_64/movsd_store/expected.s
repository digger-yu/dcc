store_d:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
movsd %xmm0,-0x20(%r13)
lea 0x0(%rip),%rax
push %rax
movslq %ebx,%rcx
imul $0x8,%rcx,%rcx
pop %rax
add %rcx,%rax
push %rax
movsd -0x20(%r13),%xmm0
pop %rcx
movsd %xmm0,(%rcx)
xor %eax,%eax
mov -0x8(%r13),%rbx
add $0x30,%rsp
pop %r13
ret
<nop padding>
load_d:
push %r13
mov %rsp,%r13
sub $0x30,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
movslq %ebx,%rcx
lea 0x0(%rip),%r11
movsd (%r11,%rcx,8),%xmm0
mov -0x8(%r13),%rbx
add $0x30,%rsp
pop %r13
ret
