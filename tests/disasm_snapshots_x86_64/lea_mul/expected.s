mul3:
mov %rdi,%rax
imul $0x3,%rax,%rax
ret
ret
<nop padding>
mul5:
mov %rdi,%rax
imul $0x5,%rax,%rax
ret
ret
<nop padding>
mul9:
mov %rdi,%rax
imul $0x9,%rax,%rax
ret
ret
<nop padding>
mul8:
mov %rdi,%rax
shl $0x3,%rax
ret
ret
<nop padding>
mul16:
mov %rdi,%rax
shl $0x4,%rax
ret
ret
<nop padding>
mul1000:
mov %rdi,%rax
imul $0x3e8,%rax,%rax
ret
ret
<nop padding>
mulneg3:
mov %rdi,%rax
imul $0xfffffffffffffffd,%rax,%rax
ret
ret
<nop padding>
mul1:
mov %rdi,%rax
ret
ret
<nop padding>
imul3:
mov %edi,%eax
imul $0x3,%eax,%eax
ret
ret
<nop padding>
imul7:
mov %edi,%eax
imul $0x7,%eax,%eax
ret
ret
