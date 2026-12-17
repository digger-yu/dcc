read_b:
mov (%rdi),%eax
and $0xf,%eax
shl $0x1c,%eax
sar $0x1c,%eax
ret
ret
