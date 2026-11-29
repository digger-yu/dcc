/* tree-ssa/pr20913: `b = a` 之后 `a == b` 恒真，死臂里的 link_error
   引用必须消失；第一段 else 删掉后 x 只剩 `x = c` 一条写，第二段的
   `x == c` 才跟着恒真。两处 link_error 都无定义：漏掉任何一处即链接失败。 */
extern void link_error(void);

int foo(int a, int b, int c, int d) {
    int x, y;

    b = a;
    if (a == b)
        x = c;
    else {
        link_error();
        x = d;
    }
    if (x == c)
        return a;
    else {
        link_error();
        return b;
    }
}

/* 遮蔽守门 1：唯写是 `b = t`，但内层又声明了一个 `t`。读点代成 `t`
   会绑到内层的 2，代换必须放弃。 */
int shadow_rhs(int a, int b) {
    int t = 1;

    b = t;
    {
        int t = 2;
        if (b != 1)
            return 10;
        (void)t;
    }
    return 0;
}

/* 遮蔽守门 2：内层重声明了同名 `b`，形参候选要与局部写混在一起，
   必须整条放弃。 */
int shadow_param(int a, int b) {
    b = a;
    {
        int b = 5;
        if (b != 5)
            return 11;
    }
    return 0;
}

int main(void) {
    if (foo(1, 2, 3, 4) != 1)
        return 1;
    if (foo(-5, 0, -5, 9) != -5)
        return 2;
    if (shadow_rhs(7, 0) != 0)
        return 3;
    if (shadow_param(1, 0) != 0)
        return 4;
    return 0;
}
