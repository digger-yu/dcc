mul3:
lea (%rdi,%rdi,2),%rax
ret
ret
<nop padding>
mul5:
lea (%rdi,%rdi,4),%rax
ret
ret
<nop padding>
mul9:
lea (%rdi,%rdi,8),%rax
ret
ret
<nop padding>
mul8:
shl $0x3,%rdi
mov %rdi,%rax
ret
ret
<nop padding>
mul16:
shl $0x4,%rdi
mov %rdi,%rax
ret
ret
<nop padding>
mul1000:
imul $0x3e8,%rdi,%rdi
mov %rdi,%rax
ret
ret
<nop padding>
mulneg3:
imul $0xfffffffffffffffd,%rdi,%rdi
mov %rdi,%rax
ret
ret
<nop padding>
mul1:
mov %rdi,%rax
ret
ret
<nop padding>
imul3:
lea (%rdi,%rdi,2),%eax
ret
ret
<nop padding>
imul7:
imul $0x7,%edi,%edi
mov %rdi,%rax
ret
ret
