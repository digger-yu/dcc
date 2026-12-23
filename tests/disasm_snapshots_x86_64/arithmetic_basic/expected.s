arith_basic:
mov %esi,%eax
imul %edx,%eax
lea (%rdi,%rax,1),%r9d
mov %edi,%eax
sub %esi,%eax
test %edx,%edx
mov $0x1,%ecx
cmovne %edx,%ecx
cltd
idiv %ecx
mov %eax,%r8d
shl $0x2,%edi
sar $0x1,%esi
lea (%rdi,%rsi,1),%esi
mov %r9d,%eax
cltd
mov $0x7,%ecx
idiv %ecx
mov %edx,%edx
lea (%r9,%r8,1),%eax
lea (%rax,%rsi,1),%eax
lea (%rax,%rdx,1),%eax
ret
<nop padding>
arith_unsigned:
shl $0x4,%edi
shr $0x4,%esi
or %edi,%esi
mov %rsi,%rax
ret
