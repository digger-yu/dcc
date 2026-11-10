/* D688 accept 侧：`auto` 这一枚说明符**收得下**的那一半。
 *
 * 本站那一问（`file-scope declaration of ‘x’ specifies ‘auto’`）拒的是「文件作用域 + storage
 * class 位的 auto」，因此本页逐形给出**同一枚 token 的其余四格**，按 gcc 15.3.0
 * （`gcc -O0 -std=gnu2x` / `dcc -std=gnu23`）实测都收、且跑出同一组真值：
 * ①块作用域写 auto（storage class 位，合法）；②C23 推导那一格（`auto n = …`，无类型）；
 * ③函数**定义**那一格（gcc 交 warning `function definition declared ‘auto’` 而 rc=0、落产物）；
 * ④`extern`/`static`/不带存储类的文件作用域声明（撞过或没写 auto）。
 * 真值: `(deduced 9) (fdef 15) (ext 7) (sum 10) (blk 6) (d2 3)`
 */
static int buf[4] = {1, 2, 3, 4};
int glob;            /* 不带存储类：既不是 auto 也不撞 */
extern int ext_def;  /* 那一格是 extern */
int ext_def = 7;     /* 定义 */

/* ②C23 推导那一格：`auto` 后面没吃类型 ⇒ gcc 的 storage_class 不是 csc_auto */
static int deduced(int seed)
{
    auto n = seed + 1;      /* 推导 = int */
    auto long m;            /* 写了类型 ⇒ storage class 位，块作用域合法 */
    m = n * 2;
    return (int)(m + n);
}

/* ③函数定义那一格：gcc 在 `start_function` 交的是 warning，不是本站那一句 */
auto int fdef(int x)
{
    return x * 3;
}

int main(void)
{
    /* ①块作用域写 auto（storage class 位） */
    auto int blk = 6;
    auto int d2;
    d2 = 3;
    int sum = 0;
    for (int i = 0; i < 4; i++)
        sum += buf[i];
    if (deduced(2) != 9)
        return 1;
    if (fdef(5) != 15)
        return 2;
    if (ext_def != 7)
        return 3;
    if (sum != 10)
        return 4;
    if (blk != 6 || d2 != 3)
        return 5;
    (void)glob;
    return 0;
}
