outer:
push %r13
mov %rsp,%r13
sub $0x50,%rsp
mov %rdi,-0x18(%r13)
mov %r13,%rdi
and $0xfffffffffffff000,%rdi
sub $0x1000,%rdi
mov $0x2000,%esi
mov $0x7,%edx
mov $0xa,%eax
syscall
lea 0x0(%rip),%rax
lea -0x48(%r13),%rdi
movb $0x49,(%rdi)
movb $0xba,0x1(%rdi)
mov %r13,0x2(%rdi)
movb $0x49,0xa(%rdi)
movb $0xbb,0xb(%rdi)
mov %rax,0xc(%rdi)
movb $0x41,0x14(%rdi)
movb $0xff,0x15(%rdi)
movb $0xe3,0x16(%rdi)
movb $0x90,0x17(%rdi)
movq $0xffffffff90909090,0x18(%rdi)
mov $0x0,%eax
mov %eax,-0x10(%r13)
mov $0xa,%eax
mov %eax,-0x10(%r13)
mov $0x5,%edi
mov $0x0,%al
mov %r13,%r10
call <outer>
movslq %eax,%rax
add $0x50,%rsp
pop %r13
ret
<nop padding>
inner_outer.0:
push %r13
mov %rsp,%r13
sub $0x40,%rsp
mov %r10,-0x40(%r13)
mov %rdi,-0x10(%r13)
mov %r10,%r11
mov -0x18(%r11),%eax
movslq %edi,%r8
add %r8,%rax
mov %r10,%r11
mov -0x10(%r11),%r8d
add %r8,%rax
movslq %eax,%rax
add $0x40,%rsp
pop %r13
ret
