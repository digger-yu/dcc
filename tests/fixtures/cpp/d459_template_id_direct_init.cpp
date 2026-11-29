// D459: 声明类型是**模板特化**时，`PT<ulong> a(实参表)` 的实参表必须进到构造决议里。
// 修前 parser 的 `direct_init_from_paren_args` 只有 `Class` 那一支，`Template` 落进
// 「两枚以上实参 ⇒ None」，于是**整张实参表被丢掉**；一枚实参时更隐蔽 —— 落进
// 「原样透传」那一支，把标量直接塞给类对象，看起来对（其实选中了转换构造），
// 两枚以上就退化成默认构造 + 裸名链接。两侧都是**静默错值**：编译 rc=0、链接 rc=0。
// 读数取在「被选中的那一枚构造真的跑了」：每个重载给一个**互不相同**的值，
// 走错构造当场红。六格覆盖三条轴：实参是临时量 / 具名变量（局部、全局）；
// 声明位置是块作用域 / 命名作用域；实参类型是标量 / 空类 / 非空类。
struct full {};
struct tag {
    int k;
};

template<typename S> struct PT {
    S v;
    PT() : v(0) {}
    PT(S x) : v(x) {}
    PT(full f, S x) : v(x + 1) { (void)&f; }
    PT(tag t, S x) : v(x + t.k + 100) { (void)&t; }
};

typedef unsigned long ulong;

// 命名作用域那一格: 同一形写在文件作用域。
PT<ulong> gg(full(), 20UL);   // g++ 21

int main() {
    int ok = 1;
    PT<ulong> a(7UL);            // PT(S)            ⇒ 7
    PT<ulong> b(full(), 8UL);    // PT(full, S)      ⇒ 9
    PT<ulong> c(tag{3}, 8UL);    // PT(tag, S)       ⇒ 8 + 3 + 100 = 111
    full fa;
    PT<ulong> d(fa, 4UL);        // 具名实参, 块作用域 ⇒ 5
    ok = ok && a.v == 7;
    ok = ok && b.v == 9;
    ok = ok && c.v == 111;
    ok = ok && d.v == 5;
    ok = ok && gg.v == 21;
    return ok ? 0 : 1;
}
