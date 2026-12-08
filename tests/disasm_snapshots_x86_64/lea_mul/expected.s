mul3:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
lea (%rax,%rax,2),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mul5:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
lea (%rax,%rax,4),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mul9:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
lea (%rax,%rax,8),%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mul8:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
shl $0x3,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mul16:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
shl $0x4,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
mul1000:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
imul $0x3e8,%rax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
mulneg3:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
imul $0xfffffffffffffffd,%rax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
mul1:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %rdi,%rbx
mov %rbx,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
imul3:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
movslq %ebx,%rax
lea (%rax,%rax,2),%rax
movslq %eax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
<nop padding>
imul7:
push %r13
mov %rsp,%r13
sub $0x20,%rsp
mov %rbx,-0x8(%r13)
mov %edi,%ebx
movslq %ebx,%rax
imul $0x7,%rax,%rax
movslq %eax,%rax
mov -0x8(%r13),%rbx
add $0x20,%rsp
pop %r13
ret
