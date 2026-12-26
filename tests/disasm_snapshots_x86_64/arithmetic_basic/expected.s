arith_basic:
mov %esi,%eax
imul %edx,%eax
lea (%rdi,%rax,1),%r8d
mov %edi,%eax
sub %esi,%eax
test %edx,%edx
mov $0x1,%ecx
cmovne %edx,%ecx
cltd
idiv %ecx
mov %eax,%eax
shl $0x2,%edi
sar $0x1,%esi
lea (%rdi,%rsi,1),%esi
movslq %r8d,%rdx
mov %rdx,%rcx
sar $0x3f,%rcx
xor %rcx,%rdx
sub %rcx,%rdx
movabs $0x92492493,%r11
imul %r11,%rdx
shr $0x22,%rdx
xor %rcx,%rdx
sub %rcx,%rdx
mov %edx,%edx
imul $0x7,%edx,%edx
mov %r8d,%ecx
sub %edx,%ecx
lea (%r8,%rax,1),%eax
lea (%rax,%rsi,1),%eax
lea (%rax,%rcx,1),%eax
ret
<nop padding>
arith_unsigned:
shl $0x4,%edi
shr $0x4,%esi
or %edi,%esi
mov %rsi,%rax
ret
