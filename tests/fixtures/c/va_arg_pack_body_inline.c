static inline __attribute__((always_inline)) int
emit_pack(int fixed, ...)
{
    char first[16];
    char second[16];
    int nargs = __builtin_va_arg_pack_len();

    if (nargs != 2)
        __builtin_abort();
    __builtin_sprintf(first, "%d", __builtin_va_arg_pack());
    __builtin_sprintf(second, "%d", __builtin_va_arg_pack());
    if (__builtin_strcmp(first, "99") != 0 || __builtin_strcmp(second, "99") != 0)
        __builtin_abort();
    return fixed + nargs;
}

static inline __attribute__((always_inline)) int
forward_pack(int fixed, ...)
{
    int nargs = __builtin_va_arg_pack_len();

    if (nargs != 2)
        __builtin_abort();
    return emit_pack(fixed, __builtin_va_arg_pack());
}

int
main(void)
{
    int fixed_calls = 0;
    int pack_calls = 0;
    int value;

    value = forward_pack(10, 99, 7);
    if (value != 12)
        return 1;
    forward_pack(fixed_calls++, 99, pack_calls++);
    if (fixed_calls != 1 || pack_calls != 1)
        return 2;
    return 0;
}
