/* 直线内存转发（store → load）：同一对象的读点必须能代回刚存的值。
   link_error 无定义：该折的没折，链接就会失败。

   - triple：pr2480 形状，三个不同宽度的成员依次存储，读点跨过别的成员
     的存储（成员地址互不重叠，事实要留住）。
   - join：20040721-1 形状，两条分支写同一个常量，汇合点后读它。
   - alias：ssa-fre-61 test1/2 形状，两个可能别名的指针存同一个值；
     test3 形状用 `int tem = *p` 把 *p 记成 tem。
   - guards：位域与联合体是反向守门，值不等价时必须把调用留到运行期，
     否则运行时校验会失败。
   - ordered：同一表达式里的调用可能写穿已存对象，调用之后的读不得
     拿调用前的事实。
   - constp：`__builtin_constant_p` 是语法查询，源码局部刚存过常量也不
     算 proven。 */
extern void link_error(void);

struct triple {
    char a;
    int b;
    char c;
};

void triple(struct triple *p) {
    p->a = 1;
    p->b = 2;
    p->c = 3;
    if (p->a != 1)
        link_error();
    if (p->b != 2)
        link_error();
    if (p->c != 3)
        link_error();
}

static int G;

void join(int i) {
    if (i > 0)
        G = 3;
    else
        G = 3;
    if (G != 3)
        link_error();
}

void alias(int *p, int *q, int t) {
    *p = 1;
    *q = 1;
    if (*p != 1)
        link_error();
    *p = t;
    *q = t;
    if (*p != t)
        link_error();
    {
        int tem = *p;

        *q = tem;
        if (*p != tem)
            link_error();
    }
}

struct bits {
    int a : 3;
} bits;

union uu {
    struct __attribute__((packed)) {
        char c;
        int b;
    } s;
    int a;
} uu;

int guards(void) {
    int bad = 0;

    bits.a = 9;
    bad += bits.a != 1;
    uu.s.b = 1;
    uu.a = 1;
    /* 打包结构里 b 在偏移 1：a=1 把它的低字节冲成 0，等值代换会读成 1。 */
    bad += uu.s.b != 0;
    return bad;
}

/* 调用可能写穿 `&v`，`||` 右操作数在调用之后求值。 */
__attribute__((noinline)) static int poke(int *p) {
    *p = 7;
    return 1;
}

int fwd_bad;

void ordered(void) {
    int v = 1;

    if (poke(&v) != 1 || v != 7)
        fwd_bad = 1;
}

/* 源码局部即使刚存过常量，`__builtin_constant_p` 也必须答 0。 */
void constp(void) {
    int x = 1;

    if (__builtin_constant_p(x) != 0)
        fwd_bad = 1;
}

int main(void) {
    struct triple t;
    int x = 0;
    int y = 0;

    triple(&t);
    join(1);
    join(-1);
    alias(&x, &y, 7);
    ordered();
    constp();
    if (fwd_bad)
        return 1;
    return guards();
}
