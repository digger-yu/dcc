static inline __attribute__((always_inline)) int
pack_len(int fixed, ...)
{
    return __builtin_va_arg_pack_len();
}

static inline __attribute__((always_inline)) int
forward_len(int fixed, ...)
{
    return pack_len(fixed, 7, __builtin_va_arg_pack());
}

int
main(void)
{
    int calls = 0;

    if (pack_len(0) != 0)
        return 1;
    if (pack_len(0, calls++) != 1 || calls != 1)
        return 2;
    if (pack_len(calls++, 10, 20, 30) != 3 || calls != 2)
        return 3;
    if (forward_len(0) != 1)
        return 4;
    if (forward_len(0, calls++, calls++) != 3 || calls != 4)
        return 5;
    return 0;
}
