/* D719 accept 侧：`register` 写得下的那一半。
 *
 * 本站那一问（`register name not specified for ‘x’`）拒的是「文件作用域 + 幸存的 storage class
 * 是 register **且本枚声明符没绑寄存器**」，因此本页逐形给出**同一枚说明符的其余四格**，
 * 按 gcc 15.3.0（`gcc -O0 -std=gnu2x -w` 与 `dcc -std=gnu23`）实测都收、且跑出同一组真值：
 * ①块作用域写 `register`（C23 6.7.1/6 那一格合法）；②文件作用域 + `register asm` 绑定
 * （豁免那一格，逐枚声明符读，两枚都绑 ⇒ 一句都不交）；③形参位写 `register`（`D680` 的那一族）；
 * ④函数定义与 `extern`/`static`/不带存储类的文件作用域对象。
 * 真值: `(blk 9) (prm 24) (gs 3) (sum 10) (rs2 5) (local 1)`
 */
static int gs = 3;
int gs_late;

/* ①块作用域：`register` 在体内合法，读写都照值 */
static int blk(int seed)
{
    register int r = seed + 1;
    register long q;
    q = r * 2;
    return (int)(q + r);
}

/* ②文件作用域 + register asm 绑定：本站座读到的是**本枚声明符**的绑定 ⇒ 豁免两句 */
register int r_one __asm__("rbx"), r_two __asm__("r12");

/* ③形参位写 register：D680 的那一族，一枚都不许多交 */
static int prm(int a, register int b)
{
    return a * b;
}

int main(void)
{
    register int local = 1;
    int arr[4] = {1, 2, 3, 4};
    int sum = 0;
    for (int i = 0; i < 4; i++)
        sum += arr[i];
    if (blk(2) != 9)
        return 1;
    if (prm(6, 4) != 24)
        return 2;
    if (gs != 3)
        return 3;
    if (sum != 10)
        return 4;
    /* 绑定选 callee-saved 那两枚（`rbx`/`r12`）：call-clobbered 的绑定 gcc 会警告、
       值也活不过调用。这里只**赋值再读回**，不取地址（gcc 对 global register
       变量禁止取地址），跑值两侧必须同 */
    r_two = 5;
    if (r_two != 5)
        return 5;
    if (local != 1)
        return 6;
    (void)r_one;
    (void)gs_late;
    return 0;
}
