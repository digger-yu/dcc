// 缺陷 (libcpp probe: `directives` TU 的 `struct pragma_entry` 形状拖出, 登记 D42):
//
//   类内**内联写的**函数指针成员 `void (*handler)(cpp_reader *);` 走
//   `src/cpp/parser.rs::parse_member_fnptr`, 而该函数把成员类型**一律降级成
//   `void*` (旧注释: 「dcc Cpp AST 无函数指针类型, 降级为 void* 成员」)。
//   这个前提早已不成立: `MangleType::Function{ret, params}` 存在, 且
//   sema `convert_type` / lower_ir / 四个后端都吃 `Pointer(Function)` ——
//   全局变量 (`parse_global_fnptr_decl`)、形参 (`parse_param_list`)、
//   typedef 别名 (`parse_typedef_decl`)、局部括号声明符四条路径全是这个形状。
//
//   代价落在**使用点**: `p->handler` 的类型是 `void*`, 于是
//   `(*p->handler)(pfile)` 在 `lower_ir` 的间接调用臂上拿不到形参表也拿不到
//   返回类型 (旧实现按「无参 + void 返回」发射, 实参与返回值全靠宿主 ABI 巧合
//   才对得上; 加了窄门控以后则直接硬错)。typedef 写法 (`pragma_cb handler;`)
//   不经这条路径, 所以同一结构的 typedef 版一直是好的 —— 缺口只在内联写法。
//
// 修法 (`parse_member_fnptr`): 先按精确文法解析声明符 (`(*name)` + 参数表),
//   成员类型登记 `Pointer{ptr_layers}(Function{ret, params})`; 形状不认识
//   (返回类型解析失败 / 括号里嵌数组 / 返回函数指针的多组参数 / 参数表语法不认)
//   时**整段回退**旧实现 (lex/peek 一起恢复), 保住原有容错覆盖面。
//   括号**前**的 `*` 属于被指函数的返回类型 (`char *(*alloc)(size_t)` 的 ret 是
//   `char*`), 因此 `ret` 用未拆层的完整类型。
//   legacy C 文本侧无差异: `mangle_to_c` 对 `Function` 只发返回类型, 故
//   `Pointer(Function{void,..})` 与改动前的 `Pointer(Void)` **逐字一致**, 布局
//   同为 8 字节 —— 本夹具里的 `after` 字段偏移与 `sizeof` 就是这个护栏。
#include <cstdio>

typedef struct reader {
    int x;
} cpp_reader;

/* 内联写的函数指针成员 (directives.cc pragma_entry 的真实写法之一) */
struct entry {
    int flag;
    void (*handler)(cpp_reader *);
    unsigned int after; /* 必须排在成员之后 8 字节处, 不被降级打乱布局 */
};

/* 非 void 返回 + 多实参: 返回值必须真的带回来 (旧路径记成 void 会丢) */
struct cmp_box {
    int (*cmp)(int, int);
    char tag;
};

/* 返回类型本身是指针 (`*` 在括号前, 属被指函数的返回类型) */
struct alloc_box {
    cpp_reader *(*clone)(cpp_reader *);
    unsigned int count;
};

/* 同一形状写在 union 里 (directives.cc 的 pragma_entry 就是这么写的)。
   注: 把定义放文件作用域是因为「函数体内内联定义 + 后置实例名」
   (`union { … } ch;`) 是另一格语句侧缺口, 不属本夹具要钉的类型侧问题;
   成员是否为真 `Pointer(Function)` 与定义位置无关。 */
union choice {
    void (*on_reader)(cpp_reader *);
    unsigned int ident;
};

cpp_reader global_r;

void note(cpp_reader *r) { r->x = r->x * 10 + 1; }
int diff(int a, int b) { return a - b; }
cpp_reader *dup(cpp_reader *r) { global_r.x = r->x; return &global_r; }

/* 经 `const struct T *` 形参调用成员指针 (charset/`do_pragma` 的调用形状) */
int run_const(const struct entry *p, cpp_reader *r) {
    (*p->handler)(r);
    return r->x;
}

int main() {
    /* 成员是指针宽, 不是 void; 后置字段偏移正常 */
    printf("sz=%d,%d\n", (int)sizeof(((struct entry *)0)->handler),
                         (int)sizeof(struct entry)); // 8,24 (int+pad+ptr+uint+pad)

    struct entry e;
    e.flag = 0;
    e.after = 500;
    e.handler = note;
    cpp_reader r;
    r.x = 0;
    /* 两种写法: 不解引用 (`e.handler(&r)`) 与函数指示符转换 (`(*e.handler)(&r)`) */
    e.handler(&r);
    printf("v1=%d\n", r.x); // 1
    (*e.handler)(&r);
    printf("v2=%d\n", r.x); // 11
    printf("after=%u\n", e.after); // 500 (成员后的字段没被写坏)

    /* 经指针形参间接调用 (旧路径在这里拿不到返回类型与形参表)。
       拆成两条语句: 同一 printf 的实参之间求值序未指定, 而被调函数会改 `r.x`。 */
    r.x = 5;
    int via_param = run_const(&e, &r);
    printf("param=%d,%d\n", via_param, r.x); // 51,51

    /* 非 void 返回值 + 两个实参 (long/int 混排的 ABI 适配走 lower_call_arg) */
    struct cmp_box cb;
    cb.cmp = diff;
    cb.tag = 'C';
    printf("cmp=%d,%d\n", (*cb.cmp)(9, 4), (int)cb.tag); // 5,67

    /* 返回类型是指针: `(*clone)(r)` 的结果要能继续取成员 */
    struct alloc_box ab;
    ab.clone = dup;
    ab.count = 3;
    cpp_reader src;
    src.x = 77;
    cpp_reader *out = (*ab.clone)(&src);
    printf("alloc=%d,%d,%u\n", out->x, global_r.x, ab.count); // 77,77,3

    /* union 成员指针 (内联写的函数指针成员同样走这条路) */
    union choice ch;
    ch.ident = 9;
    ch.on_reader = note;
    r.x = 2;
    (*ch.on_reader)(&r);
    printf("uni=%d\n", r.x); // 21
    return 0;
}
