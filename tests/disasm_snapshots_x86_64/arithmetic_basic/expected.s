arith_basic:
mov %rdi,%r9
mov %esi,%eax
imul %edx,%eax
mov %r9d,%r8d
add %eax,%r8d
mov %r9d,%eax
sub %esi,%eax
test %edx,%edx
mov $0x1,%ecx
cmovne %edx,%ecx
cltd
idiv %ecx
mov %eax,%edi
mov %r9d,%ecx
shl $0x2,%ecx
mov %esi,%eax
sar $0x1,%eax
mov %ecx,%esi
add %eax,%esi
mov %r8d,%eax
cltd
mov $0x7,%ecx
idiv %ecx
mov %r8d,%eax
add %edi,%eax
add %esi,%eax
add %edx,%eax
ret
ret
<nop padding>
arith_unsigned:
mov %edi,%eax
shl $0x4,%eax
mov %esi,%ecx
shr $0x4,%ecx
or %ecx,%eax
ret
ret
