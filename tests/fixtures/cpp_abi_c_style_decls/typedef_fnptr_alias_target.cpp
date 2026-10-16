// 缺陷 (libcpp probe: `directives` TU 首错 `dereference of non-pointer type`,
// 真实触发点 libcpp/directives.cc:2053 `(*p->u.handler) (pfile)`, 登记 D39):
//
//   `typedef void (*pragma_cb) (cpp_reader *);` —— 声明符的 `*` 在**括号内**,
//   参数组在别名名之后。`parse_typedef_decl` 解析出返回类型后, 把 `(*name)` 与
//   `(Args)` 两段都只按深度**吞掉**以定位别名名, 却把别名的**目标类型**登记成
//   返回类型本身 (旧代码: `if fp_name.is_some() { (target, Vec::new()) }`, 旧
//   注释「`*` 在括号里、参数组已按深度整体消费, 不参与这次层级拆分」)。
//   于是 `pragma_cb` 在 sema 里是 `Void` —— 每个用该别名的声明 (局部/全局变量、
//   struct/union 成员、形参) 都拿到 `Void`, `p->u.handler` 的类型也是 `Void`,
//   `(*p->u.handler)(pfile)` 遂报 `dereference of non-pointer type [DIAG ty=Void]`。
//
//   同一形状写成**内联类型** (`union { void (*handler)(cpp_reader *); } u;`) 走
//   声明符层级路径早已正确 —— 缺口只在 typedef 别名这一条路径。这也解释了为何
//   六个「函数指针变量 / struct 成员 / union 成员」隔离复现全部编过: 它们写的
//   都是内联类型, 没有经过别名。
//
// 修法 (`src/cpp/parser.rs::parse_typedef_decl`, 单函数): `(*name)` 之后的参数组
//   改为**真正解析** (`parse_param_list`, 与函数指针形参同一入口), 别名目标登记
//   `MangleType::Pointer(Function{ret, params})` —— 与该变体既有约定同一真源
//   (其注释: 「只能出现在 Pointer(...) 里」, native sema 的重载决议要靠完整
//   签名比等)。参数表语法不认时回退 lex 状态并按深度跳过, 不把原先吞得下的
//   typedef 升级成硬错。`*` 与别名名之间的 cv-qualifier 一并消化 (与
//   `parse_param_list` / `parse_member_fnptr` 同形)。
//   legacy C 输出侧无需改动: `mangle_to_c` 对 `Function` 只发返回类型, 因此
//   `Pointer(Function{ret,..})` 与改动前的 `Pointer(ret)` **逐字一致**。
//
// 注: 本夹具同时检查「别名是**指针**」这件事本身 (`sizeof(别名) == sizeof(void*)`)
//   以及带 typedef 函数指针成员的结构体**布局** (指针后的字段偏移), 这两条在
//   旧路径下都会因成员塌成 `Void` 而错位。
#include <cstdio>

typedef struct reader {
    int x;
} cpp_reader;

typedef void (*pragma_cb)(cpp_reader *);
typedef int (*unary_cb)(int);

/* libcpp directives.cc 的 pragma_entry 形状: 匿名 union + typedef 函数指针 */
struct pragma_entry {
    struct pragma_entry *next;
    int is_deferred;
    int allow_expansion;
    union {
        pragma_cb handler;
        struct pragma_entry *space;
        unsigned int ident;
    } u;
};

/* typedef 函数指针作普通成员, 且后面还有别的字段 (布局须按 8 字节算) */
struct dispatcher {
    unary_cb on_int;
    unsigned int tag;
};

cpp_reader sink;
int hits;

void note(cpp_reader *r) { r->x = r->x * 10 + 1; hits++; }
int add10(int v) { return v + 10; }
int mul3(int v) { return v * 3; }

/* 别名作形参 */
int run_handler(pragma_cb cb, cpp_reader *r) {
    (*cb)(r);
    return r->x;
}

/* 别名作形参并按指针直接调用 (不解引用) */
int call_twice(unary_cb cb, int v) { return cb(v) + cb(v); }

int main() {
    /* 别名即指针类型: 尺寸必须等于指针宽, 不是 void */
    printf("sz=%d,%d\n", (int)sizeof(pragma_cb), (int)sizeof(unary_cb)); // 8,8

    /* 别名作局部变量: `fp(&sink)` 与 `(*fp)(&sink)` 两种写法 */
    sink.x = 0;
    hits = 0;
    pragma_cb fp = note;
    fp(&sink);
    printf("v1=%d,%d\n", sink.x, hits); // 1,1
    (*fp)(&sink);
    printf("v2=%d,%d\n", sink.x, hits); // 11,2

    /* 别名作形参 (拆成两条语句: 同一 printf 的实参之间求值序未指定) */
    sink.x = 5;
    int via_param = run_handler(note, &sink);
    printf("param=%d,%d\n", via_param, sink.x); // 111,111

    /* 非 void 返回类型必须真的带回来 (旧路径记成 Void 会丢返回值) */
    unary_cb t = mul3;
    printf("ret1=%d\n", t(7));        // 21
    printf("ret2=%d\n", (*t)(5));     // 15
    printf("ret3=%d\n", call_twice(add10, 3)); // 26
    printf("ret4=%d\n", 100 + (*t)(0));        // 100

    /* typedef 函数指针成员的布局 + 经成员间接调用 */
    struct dispatcher d;
    d.on_int = add10;
    d.tag = 900;
    printf("mem=%d,%u\n", (*d.on_int)(1), d.tag); // 11,900

    /* 匿名 union 成员 (directives.cc 原形状): 写 handler 后只读 handler。
       写完指针再去读 `u.ident` 是类型双关 (取的是函数地址低 32 位), 值不确定,
       不能作为交叉验证断言。*/
    struct pragma_entry e;
    e.next = 0;
    e.is_deferred = 0;
    e.allow_expansion = 0;
    e.u.ident = 7;
    e.u.handler = note;
    sink.x = 0;
    hits = 0;
    struct pragma_entry *p = &e;
    if (p->is_deferred) {
        sink.x = (int)p->u.ident;
    } else {
        (*p->u.handler)(&sink);
    }
    printf("union=%d,%d\n", sink.x, hits); // 1,1
    printf("chain=%d\n", p->next == 0 ? 1 : 0); // 1
    return 0;
}
