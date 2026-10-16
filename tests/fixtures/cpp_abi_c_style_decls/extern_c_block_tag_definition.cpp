// 缺陷 (libcpp probe: directives + init + files + symtab 四 TU 同墙, 登记 D45):
//
//   标签的**完整定义**写在 `extern "C" { ... }` 块里, 而此前同一 tag 已被前向
//   声明过 —— 真实包含链里就是这么撞上的:
//       glibc <obstack.h>       extern "C" { struct obstack; }        (前向)
//       GCC  include/obstack.h  ... struct obstack { ... };          (完整定义)
//   dcc 在随后的成员访问处报 `member 'chunk' not found` /
//   `member 'alignment_mask' not found` (symtab.cc), 而 g++ 接受。
//
//   根因: `extern "C" { }` 块在 native sema 里被存成 `CppDecl::RawExternC` 原文,
//   正式遍 (build_decl) 会剥壳重新解析块内声明, 但**第一遍前向占位**
//   (`register_classes_deep`) 不走进 RawExternC。于是块内的定义找不到可复用的
//   占位 ClassId (`find_forward_class_symbol` 一见符号已有类作用域就跳过它, 而
//   块内前向声明在正式遍已经把作用域建好了), 同一个 tag 分裂成两个符号: 带成员
//   的那个没人绑定, 函数签名/引用点绑到没有成员的空壳。
//
//   修法: 让占位遍也按同一剥壳/重解析约定走进 `extern "C" { ... }` 块, 使块内
//   的 tag 定义与其它位置的声明共享同一个 ClassId。
//
//   本夹具把 5 种「前向声明 x 完整定义」的位置组合全部铺开, 并让每种都实际
//   写入/读回成员 (布局差异会体现在 sizeof 上), 另外走一遍 typedef 别名与
//   限定名 (elaborated) 两条引用路径, 与 g++ 逐项对照。
extern "C" int printf(const char *fmt, ...);

// 形状 1: 前向声明与完整定义分处两个 extern "C" 块 (obstack 的真实形状)
extern "C" {
struct tag_a;
}
extern "C" {
struct tag_a {
    int m;
    char c;
};
}

// 形状 2: 前向声明与完整定义同在一条 extern "C" 块里
extern "C" {
struct tag_b;
struct tag_b {
    int m;
};
}

// 形状 3: 文件作用域前向声明 + extern "C" 块内完整定义
struct tag_c;
extern "C" {
struct tag_c {
    int m;
};
}

// 形状 4: extern "C" 块内前向声明 + 文件作用域完整定义
extern "C" {
struct tag_d;
}
struct tag_d {
    int m;
};

// 形状 5: 完整定义在前, extern "C" 里再来一次前向声明 (系统头反复包含同一 tag)
struct tag_e {
    int m;
};
extern "C" {
struct tag_e;
}

// 经由指针形参访问成员: 这些函数的签名在类体之后构建, 早期正是它们绑到了空壳
static int via_ptr_a(struct tag_a *p) {
    p->m = 11;
    p->c = 'x';
    return p->m + (int) p->c;
}
static int via_ptr_b(struct tag_b *p) {
    p->m = 12;
    return p->m;
}
static int via_ptr_c(struct tag_c *p) {
    p->m = 13;
    return p->m;
}
static int via_ptr_d(struct tag_d *p) {
    p->m = 14;
    return p->m;
}
static int via_ptr_e(struct tag_e *p) {
    p->m = 15;
    return p->m;
}

// typedef 别名与限定名 (elaborated) 两条引用路径也要落在同一个 ClassId 上
typedef struct tag_c tag_c_t;
static int via_typedef_c(tag_c_t *p) {
    p->m = 106;
    return p->m;
}
static int via_elaborated_c(struct tag_c *p) { return p->m; }

static struct tag_a obj_a;
static struct tag_b arr_b[2];
static struct tag_c obj_c;
static struct tag_d obj_d;
static struct tag_e obj_e;

// 块内定义的 tag 作为另一个类的成员类型 (箭头访问路径)。
// (注: 函数体内的内联聚合定义是 D43, 本夹具不涉及, 故放在文件作用域。)
struct wrap {
    struct tag_a *pa;
};
static struct wrap w;

int main() {
    printf("a=%d\n", via_ptr_a(&obj_a));
    printf("sizeof_a=%d\n", (int) sizeof(struct tag_a));
    printf("obj_dot=%d\n", obj_a.m);
    printf("obj_char=%d\n", obj_a.c);

    printf("b=%d\n", via_ptr_b(&arr_b[0]));
    arr_b[1].m = 2;
    printf("arr_b=%d\n", arr_b[0].m + arr_b[1].m);
    printf("sizeof_b=%d\n", (int) sizeof(struct tag_b));

    // typedef / 限定名 (elaborated) 两条引用路径必须落在同一个类型上:
    // 经普通形参写 13, 经别名写 106, 再经限定名读回。
    printf("c_set=%d\n", via_ptr_c(&obj_c));
    printf("c_typedef=%d\n", via_typedef_c(&obj_c));
    printf("c_elaborated=%d\n", via_elaborated_c(&obj_c));

    printf("d=%d\n", via_ptr_d(&obj_d));
    printf("e=%d\n", via_ptr_e(&obj_e));
    printf("dot_de=%d\n", obj_d.m + obj_e.m);

    // 箭头访问: 成员类型是块内定义的 tag
    w.pa = &obj_a;
    printf("arrow=%d\n", w.pa->m);

    return 0;
}
