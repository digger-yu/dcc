/* P1 回归夹具：取地址路径 `&arr[i]` 的下标求值不该把基址押栈。
 *
 * 落点：`src/codegen/x86_64/emit/expr/dispatch.rs` 的 `gen_lvalue_addr` 取地址臂
 * （`&arr[i]`）。读路径（`lvalue.rs`）早用 `rhs_only_writes_stage(idx)` 判据决定
 * 要不要押基址，取地址臂却一直无条件 `push %rax / gen_expr(idx,1) / pop %rax`。
 *
 * 形状：`&tab[h->n]` —— 下标是「读一个 int 成员」，求值只写 `%rcx`，不碰 `%rax`
 * 里停着的基址 ⇒ 白名单放行 ⇒ 不必押栈。
 *
 * 判据（观察对象）：函数体内 `push %rax` / `pop %rax` 的**配对**数量。
 * 少一对 = P1 生效。行为正确性由 main 的返回值覆盖（押栈若被误省，
 * 基址会被下标求值踩掉 ⇒ 取到错误地址）。
 */
struct Holder {
    int n;
    int m;
};

struct Item {
    long long v;
};

/* 取地址路径：返回 &tab[h->n] */
long long *take_addr(struct Holder *h, struct Item *tab)
{
    return &tab[h->n].v;
}

/* 同形但下标是成员链（读成员再减 1） */
long long *take_addr2(struct Holder *h, struct Item *tab)
{
    return &tab[h->n - 1].v;
}

/* 下标是调用：必须继续押栈（调用会踩 %rax） */
extern int pick_index(void);

long long *take_addr_call(struct Holder *h, struct Item *tab)
{
    return &tab[pick_index()].v;
}

int main(void)
{
    struct Item tab[4];
    struct Holder h;
    long long *p;

    tab[0].v = 10;
    tab[1].v = 20;
    tab[2].v = 30;
    tab[3].v = 40;
    h.n = 2;
    h.m = 7;

    p = take_addr(&h, tab);
    if (*p != 30) {
        return 1;
    }
    p = take_addr2(&h, tab);
    if (*p != 20) {
        return 2;
    }
    p = take_addr_call(&h, tab);
    if (*p != 10) {
        return 3;
    }
    return 0;
}

/* take_addr_call 的下标：固定取 0，验证「下标是调用」这条路径的值也对 */
int pick_index(void)
{
    return 0;
}
