static int sink;
static int *alloc_ptr(int fail) { return fail ? 0 : &sink; }

int f(int fail)
{
    int rc = 0;
    int *p = alloc_ptr(fail);

    if (rc == 0) {
        if (p == 0) {
            rc = 12;
        }
    }

    if (rc == 0) {
        *p = 7;
    }
    return rc;
}

int main(void)
{
    return f(1) == 12 ? 0 : 1;
}
