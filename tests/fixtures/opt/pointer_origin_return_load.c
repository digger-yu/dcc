void linker_error(void);

__attribute__((noinline))
int *return_loaded_pointer(int **p)
{
    return *p;
}

__attribute__((noinline))
void make_pointer_self_referential(int **p)
{
    *p = (int *)p;
}

int main(void)
{
    int val = 0;
    int *a = &val;
    int *b = return_loaded_pointer(&a);

    if (b == (int *)&a)
        linker_error();
    if (a != &val)
        linker_error();
    if (b != &val)
        linker_error();

    make_pointer_self_referential(&a);
    b = return_loaded_pointer(&a);
    if (b != (int *)&a)
        return 1;

    return 0;
}
