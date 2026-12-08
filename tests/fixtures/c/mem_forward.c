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
   - call_fields：调用只拿到其它局部对象时，浮点字段事实跨过调用与
     volatile 全局存储；已逃逸局部与未知指针实参是反向守门。
   - symbol_alias_guard / cast_pointer_guard / array_call_guard：符号别名、
     不同类型指针转换与数组退化实参不能套用直接对象名或成员后缀的分离证明。
   - may_alias_guard：显式 may_alias 记录必须继续与标量按可别名处理。
   - constp：`__builtin_constant_p` 对常量初值且从未被写的局部是档位相关
     的（-O0 答 0、-O1 起答 1，gcc 同形），对初值未知的局部答 0。 */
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

struct pair {
    int x;
    float y;
};

volatile float VX, VY;
static struct pair *saved;
float symbol_a;
float symbol_b __attribute__((alias("symbol_a")));

__attribute__((noinline)) static int bump_pair(struct pair *z, struct pair *y) {
    z->x++;
    y->x++;
    return 1;
}

void call_fields(int i) {
    struct pair x = { 0, 3.0f }, y = { 0, 4.0f }, z = { 0, 5.0f };
    struct pair *p;

    p = i ? &x : &z;
    x.y = 3.0f;
    p->x += bump_pair(&z, &y);
    VX = z.y;
    VY = p->y;
    if (x.y != 3.0f)
        link_error();
}

__attribute__((noinline)) static void save_pair(struct pair *p) {
    saved = p;
}

__attribute__((noinline)) static void change_saved(void) {
    saved->y = 9.0f;
}

__attribute__((noinline)) static void write_pair_float(struct pair *p) {
    p->y = 8.0f;
}

__attribute__((noinline)) static void write_float(float *p, float v) {
    *p = v;
}

__attribute__((noinline)) static void write_int(int *p, int v) {
    *p = v;
}

void escaped_call_guard(void) {
    struct pair x = { 0, 3.0f };

    save_pair(&x);
    x.y = 3.0f;
    change_saved();
    if (x.y != 9.0f)
        fwd_bad = 1;
}

void known_pointer_call_guard(void) {
    struct pair x = { 0, 3.0f };
    struct pair *p;

    p = &x;
    x.y = 3.0f;
    write_pair_float(p);
    if (x.y != 8.0f)
        fwd_bad = 1;
}

void opaque_call_guard(void) {
    struct pair x = { 0, 3.0f };

    x.y = 3.0f;
    write_float(&x.y, 7.0f);
    if (x.y != 7.0f)
        fwd_bad = 1;
}

void symbol_alias_guard(void) {
    symbol_a = 1.0f;
    symbol_b = 2.0f;
    if (symbol_a != 2.0f)
        fwd_bad = 1;
}

void cast_pointer_guard(void) {
    struct pair x = { 0, 3.0f };
    volatile unsigned char *p;

    VX = 0.0f;
    p = (volatile unsigned char *)&x;
    x.y = 3.0f;
    p[4] = 1;
    if (x.y == 3.0f)
        fwd_bad = 1;
}

struct __attribute__((may_alias)) alias_record {
    int v;
};

void may_alias_guard(void) {
    int x = 0;
    struct alias_record *p = (struct alias_record *)&x;

    VX = 0.0f;
    p->v = 1;
    x = 2;
    if (p->v != 2)
        fwd_bad = 1;
}

void array_call_guard(void) {
    int a[1] = { 0 };

    VX = 0.0f;
    a[0] = 2;
    write_int(a, 9);
    if (a[0] != 9)
        fwd_bad = 1;
}

/* `__builtin_constant_p` 对「初值是常量、从未被写」的源码局部：-O0 答 0（不做
   过程间常量证明），-O1 起答 1（gcc 同形，execute/builtin-constant.c 的判据）；
   初值未知的局部在任何档位都必须答 0。 */
volatile int VINT;

void constp(void) {
    int x = 1;
    int y = VINT;

#ifdef __OPTIMIZE__
    if (__builtin_constant_p(x) != 1)
        fwd_bad = 1;
#else
    if (__builtin_constant_p(x) != 0)
        fwd_bad = 1;
#endif
    if (__builtin_constant_p(y) != 0)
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
    call_fields(0);
    call_fields(20);
    escaped_call_guard();
    known_pointer_call_guard();
    opaque_call_guard();
    symbol_alias_guard();
    cast_pointer_guard();
    may_alias_guard();
    array_call_guard();
    constp();
    if (fwd_bad)
        return 1;
    return guards();
}
