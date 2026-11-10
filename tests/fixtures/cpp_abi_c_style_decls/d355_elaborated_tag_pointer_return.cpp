// D355: **elaborated-type-specifier 起手（或夹在 cv 之后）的返回类型带指针/引用层**时，
// 整条成员函数声明被派给成员变量臂、在形参表处失败 ⇒ 类内 Opaque = 硬错（`D324` 那一臂）。
//
// 起点是 `D352` 站之后 GCC 生成器组件的 top-1（`--component=generator` 实测 34 枚里 26 枚
// 失败，其中 **14 枚**的第一条错误同文）：
// ```
// unparsable class member declaration in class 'md_reader': const void *ptr);
// ```
// 原文 `gcc/read-md.h:194` `const struct ptr_loc *get_md_ptr_loc (const void *ptr);`
// （同族还有 `:196` 的 `void fprint_md_ptr_loc (FILE *outf, const void *ptr);`）。
//
// 失守点**两处**，本站逐一实测过（`struct Tag` 是否为本类的嵌套类**无关**，`const` 是否
// 前缀决定走哪一处）：
//   * `struct Tag *f(int)` —— tag 起手走分发器的 elaborated 臂，那里只看 `struct`/`Tag`
//     之后固定两三个 token：`t2` 是 `*` 时两条判据（`(` 与 `Ident`+`(`）同时落空，于是
//     整条落给成员变量臂。修法是把「跨过声明符层之后是不是 `Ident` 紧跟 `(`」收成一条
//     前瞻（`declarator_layers_then_fn_at`），层的跨法沿用 `D347` 立好的
//     `attribute_specifier_seq_end_at`，不另发明文法。
//   * `const struct Tag *f(int)` —— 起始是 `const`，走的是「类型关键字起手」那条通用前瞻；
//     它的类型词表认 `int`/`void`/`unsigned`… 却**不含** `struct`/`union`/`enum`/`class`
//     （`is_type_kw_or_qual` 认它们作为起始，两处表不同源正是这一族的病根），于是前瞻在
//     `struct` 处当场 break，把 tag 关键字当成了「既不是类型词也不是声明符名」的东西。
//     修法是给那张表补上 elaborated-type-specifier 的两种 token 形态。
//
// 判据（§5：双向 + 自己 printf 出全部观察值）：形状 1-5 是四枚成员函数（cv 前缀 + `*`、
// 无 cv + `*`、`union` 形、`&` 形）加一枚既有的值返回形状，全部**类外定义**并用
// elaborated 拼写重新书写返回类型（声明与定义必须认成同一个实体，否则调用点会去要另一枚
// 链接名）；形状 6/7 是同一条前瞻的**另一侧** —— `struct Tag *field;` 与
// `const struct Tag arr[3];` 必须**仍然**是数据成员（新前瞻把 `(` 作为唯一放行条件，
// 这两形的下一个 token 是 `;` 与 `[`）。被钉的是成员的存在、顺序、偏移与尺寸，外加四枚
// 函数各自的返回值 —— 「降级 Opaque ⇒ 成员丢失 ⇒ 本类布局全错」正是它会破坏的东西。
//
// 本站**不**在本夹具里钉的两形（都实测过，都不属于本条口径）：
// * `struct S { enum f(); };` —— gcc 拒（`use of enum ‘f’ without previous declaration`，
//   **语义层**），dcc 收下。走的是 HEAD 里就存在的 `at_ident(&t2) && at_lparen(&t3)` 那一臂
//   （`git show HEAD:src/cpp/parser.rs` 可证），与本站改动无关；记在 `D345`/`D354` 那条
//   「接受面比 gcc 宽」的账上。
// * `struct S { struct *f(); };` / `union *f();` / `class *f();` / `const struct 5 *f();`
//   —— gcc 拒，dcc **也拒**（本站新前瞻的直接近邻，四形都实测同侧；反向件在
//   `cpp_lang.rs::cpp_elaborated_tag_return_member_keeps_the_rejected_side_with_gcc`）。
//
// 写夹具时照出的两条**本站不修**的静默收下（都是 `D345` 那条「接受面比 gcc 宽」在
// C++ 一侧的又一形，与本站的前瞻无关）：初稿里 `const struct file_location arr[3];`
// 未初始化（gcc `uninitialized const member`）与 `field = get_md_ptr_loc(&x)` 那枚
// `const ptr_loc*` → `ptr_loc*` 的失效转换（gcc `invalid conversion`），dcc 两形都 `rc=0`
// 编过并**照跑**（`S67` 当时读回未初始化栈上的 `73729`）。判据缺位在转换/初始化那一层，
// 不在成员分发前瞻上，所以本站只把夹具改合法，不在这条形上动编译器。
#include <cstdio>
#include <cstddef>

// 形状 0: GCC 原文里的嵌套 tag（`read-md.h:154-157`），形状 1 的返回类型指向它。
struct file_location {
    int line;
};

class md_reader {
  public:
    struct ptr_loc {
        const void *ptr;
        file_location loc;
    };

    // 形状 1: `gcc/read-md.h:194` 原形 —— cv 前缀 + elaborated tag + `*`
    const struct ptr_loc *get_md_ptr_loc(const void *ptr);
    // 形状 2: `gcc/read-md.h:196` 原形 —— 多枚形参里带 `const void *`
    int fprint_md_ptr_loc(struct file_location *outf, const void *ptr);
    // 形状 3: tag 起手 + `*`（无 cv 前缀）—— 走 elaborated 臂那一处失守点
    struct ptr_loc *mutable_md_ptr_loc(const void *ptr);
    // 形状 4: 值返回（既有臂），本站的回归件
    struct file_location loc_of(int line);
    // 形状 5: 引用层 —— 与 `*` 同一道新前瞻
    struct file_location &ref_of(int line);

    // 形状 6: 数据成员（`struct Tag *field;`）—— 新前瞻**不许**把它读成函数
    struct ptr_loc *field;
    // 形状 7: 数组数据成员 —— 同一条前瞻不许把它读成函数（下一个 token 是 `[` 不是 `(`）
    struct file_location arr[3];
    int tail;

    md_reader() {
        tail = 61;
        field = 0;
        arr[0].line = 1;
        arr[1].line = 2;
        arr[2].line = 3;
    }
};

// 类外定义同样用 elaborated 拼写：声明与定义必须是同一个实体
const struct md_reader::ptr_loc *md_reader::get_md_ptr_loc(const void *ptr) {
    static md_reader::ptr_loc stored;
    stored.loc.line = 11;
    stored.ptr = ptr;
    return &stored;
}

int md_reader::fprint_md_ptr_loc(struct file_location *outf, const void *ptr) {
    return outf->line + (ptr != 0 ? 3 : 0);
}

struct md_reader::ptr_loc *md_reader::mutable_md_ptr_loc(const void *ptr) {
    static md_reader::ptr_loc stored;
    stored.loc.line = 22;
    stored.ptr = ptr;
    return &stored;
}

struct file_location md_reader::loc_of(int line) {
    file_location f;
    f.line = line;
    return f;
}

struct file_location &md_reader::ref_of(int line) {
    static file_location f;
    f.line = line;
    return f;
}

int main() {
    md_reader r;
    int x = 0;
    printf("S1 %d %d\n", r.get_md_ptr_loc(&x)->loc.line, r.get_md_ptr_loc(&x)->ptr == &x);
    file_location f;
    f.line = 7;
    printf("S2 %d\n", r.fprint_md_ptr_loc(&f, &x));
    printf("S3 %d\n", r.mutable_md_ptr_loc(0)->loc.line);
    printf("S4 %d\n", r.loc_of(4).line);
    printf("S5 %d\n", r.ref_of(5).line);
    // 数据成员那两形必须还在：偏移与尺寸是这条前瞻「没有越界」的直接证据
    r.field = r.mutable_md_ptr_loc(&x);
    printf("S67 %d %d %d\n", r.field->loc.line, r.arr[0].line + r.arr[2].line, r.tail);
    printf("L %zu %zu %zu %zu\n", sizeof(md_reader), sizeof(md_reader::ptr_loc),
           offsetof(md_reader, field), offsetof(md_reader, tail));
    return 0;
}
