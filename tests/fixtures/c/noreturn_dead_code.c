/* noreturn 调用后的死代码消除回归夹具.
 *
 * gcc.dg/torture/builtin-noret-1.c/-2.c 都是 dg-do link: `abort();`、
 * `exit(1);` 等调用之后跟一条 `link_failure();`，后者永远不可达，
 * 编译器必须一格码都不发 —— link_failure 没有定义，只要保留引用就
 * 链接失败。GCC 即使只看得到 `extern void abort (void);` 这种无属性
 * 声明也认这四个 libc 名字（abort/exit/_exit/_Exit）为 noreturn。
 *
 * 另一半判据是标签保护: C 允许 goto 跳进「死代码」，死代码里的 label
 * 及其后的语句必须照发。本夹具两者都测，且不链任何额外库。
 */

extern void abort(void);
extern void exit(int);
extern void link_failure(void);

/* 死代码：两条 link_failure 引用都必须消失，否则链接失败. */
void never_abort(void)
{
    abort();
    link_failure();
}

void never_exit(void)
{
    exit(1);
    link_failure();
}

static int jumped;

/* label 在 abort() 之后：n!=0 时 goto 直接跳进去，必须照发并执行. */
static int label_after_abort(int n)
{
    if (n)
        goto live;
    abort();
live:
    jumped = 1;
    return jumped;
}

int main(void)
{
    if (label_after_abort(1) != 1)
        return __LINE__;
    if (jumped != 1)
        return __LINE__;
    return 0;
}
