// D352: 友元声明的**声明符带限定符**（`::name` / `a::b`）与**类型位置以 `::` 起始**
// （`::T *`）曾被整条成员声明拒收。
//
// 起点是 GCC 生成器组件的共同首错（`--component=generator` 修前 34 枚 TU 里 **18 枚**
// 的第一条错误都是这一句）：
// ```
// unparsable class member declaration in class 'file_cache':
//     void ::gt_ggc_mx_string_concat_db (void *x_p);
// ```
// 原文是 `gcc/input.h:292-294`（另有 `gcc/dumpfile.h:762` 的
// `friend bool ::enable_rtl_dump_file (void);` 与 `:765` 的
// `friend int ::opt_info_switch_p (const char *arg);`）。[class.friend]/4 里友元的
// declarator 可以是 qualified-id，`::` 属于**声明符**；而本机的类型解析器
// `parse_mangle_type_depth` 在取到类型词之后**无条件**跨 `::` 续接限定名（M26 那条链），
// 于是 `void ::gt_ggc_mx_…` 里 `void ::gt_ggc_mx_string_concat_db` 整体被当成一个类型名，
// 声明符名被吃掉 ⇒ 分发器看到的是 `(` 起始的残渣 ⇒ D324 的「成员位 Opaque = 硬错」
// 在合法代码上开火。
//
// 修法三处，都不新发明文法：
//   * M26 那条链加一道闸 `name_from_ident`：[basic.lookup.qual]/1 里 nested-name-specifier
//     的每一段只能是类名或命名空间名，类型词取自内建/tag 关键字时 `::` 只能属于声明符；
//   * `parse_friend_decl` 在声明符名之前吃一枚 `::`（global-scope 限定符），
//     `friend class` 臂里按段吃 `a::b::c`；
//   * 类型起始处吃一枚 `::`（`friend int f(::T *x);`、形状 6 的命名作用域定义）。旧口径
//     在此直接 `Err(Unexpected("type", ::))`，即比 gcc 窄，先吃只可能让原本失败的输入成功。
//
// 判据（§5：双向 + 自己 printf 出全部观察值）：友元声明在 native 后端不产出任何代码，
// 所以被钉的是**本类的成员存在、顺序、偏移与尺寸**（「降级 Opaque ⇒ 成员丢失 ⇒ 布局全错」
// 正是它会破坏的东西），外加友元关系本身可用（被友元的函数/类读私有成员并打印）。
// 形状 7 是同族的另一侧回归件：不带 `friend` 限定符的普通友元必须**仍然**能在类里声明
// 出一条可调用自由函数 —— 三处改动若把 `::` 的判定写歪，这一形立刻转红。
//
// gcc 自己在这族形状上的两条硬规矩也照抄进本夹具（不是本机加的），因为它们是「正向件
// 必须真编译过」的前提：友元的 `::name` 必须**先**在全局作用域声明过（否则
// 「should have been declared inside ‘::’」），而**定义**的声明符不许带 `::`
// （否则「explicit qualification in declaration」）。
//
// 本站**没有**修的一形（登记为 `D355`，实测读数写在台账行里）：
// `struct H { friend void ::f(int *x); };` 而 `::f` 从未在全局作用域声明 —— gcc 以
// 「‘void f(int*)’ should have been declared inside ‘::’」拒绝，本机现在**接受**
// （友元声明顺手把 `f` 登记成了一个全局声明）。这是接受面比 gcc 宽，不是拒收。
#include <cstdio>
#include <cstddef>

// 形状 1: `gcc/input.h:292` 原形 —— `friend void ::name (void *x_p);`
struct string_concat_db;
void gt_ggc_mx_string_concat_db(void *x_p);

struct string_concat_db {
    int payload;

    friend void ::gt_ggc_mx_string_concat_db(void *x_p);
    // 被友元的定义读私有成员：友元关系真的建立，而不是解析碰巧通过
    int secret;

    string_concat_db() {
        payload = 71;
        secret = 17;
    }
    int tail() const { return secret; }
};

void gt_ggc_mx_string_concat_db(void *x_p) {
    string_concat_db *d = (string_concat_db *)x_p;
    printf("S1 %d %d\n", d->payload, d->secret);
}

// 形状 2: `gcc/dumpfile.h:762` 原形 —— bool 返回 + `(void)` 形参
class dump_state;
bool enable_rtl_dump_file(void);

class dump_state {
    int flag;

    friend bool ::enable_rtl_dump_file(void);

  public:
    dump_state() { flag = 1; }
};

bool enable_rtl_dump_file(void) {
    dump_state s;
    return s.flag != 0;
}

// 形状 3: `gcc/dumpfile.h:765` 原形 —— `const char *` 形参
class switch_table;
int opt_info_switch_p(const char *arg);

class switch_table {
    int hit;

    friend int ::opt_info_switch_p(const char *arg);

  public:
    switch_table() { hit = 0; }
};

int opt_info_switch_p(const char *arg) {
    switch_table t;
    return t.hit + (arg[0] == 'x' ? 3 : 0);
}

// 形状 4: `::` 出现在**形参类型**上（本站改动的第三个消费点）
struct payload;
struct holder;
int take_payload(payload *p);

struct payload {
    int a;
};

struct holder {
    int seen;

    friend int ::take_payload(::payload *p);

  public:
    holder() { seen = 4; }
};

int take_payload(payload *p) {
    holder h;
    return h.seen + p->a;
}

// 形状 5: `friend class ns::reader;`（`gcc/dump-context.h:45` 的
// `friend class selftest::temp_dump_context;` 同形）—— 限定名整条属于被友元的类名。
// 这里让被友元的成员**定义在类外**并读取私有 `value`：友元关系真生效，而不只是解析通过。
struct boxed;
namespace ns {
class reader {
  public:
    int read_boxed(const boxed &b) const;
};
} // namespace ns

struct boxed {
    int value;

    friend class ns::reader;

    boxed() { value = 21; }
};

int ns::reader::read_boxed(const boxed &b) const {
    return b.value * 2;
}

// 形状 6: 命名作用域里的定义，形参类型以 `::` 起始（非友元，走的是普通函数定义那条路）
void paint_payload(::payload *p) {
    p->a = 9;
}

// 形状 7: 回归件 —— 不带 `::` 的友元仍然声明出一枚可调用的全局自由函数
struct plain;
int make_five_plain(void);

struct plain {
    int n;

    friend int make_five_plain(void);

  public:
    plain() { n = 5; }
};

int make_five_plain(void) {
    plain p;
    return p.n;
}

int main() {
    string_concat_db d;
    gt_ggc_mx_string_concat_db(&d);
    printf("S1L %zu %zu\n", sizeof(string_concat_db), offsetof(string_concat_db, secret));

    printf("S2 %d\n", (int)enable_rtl_dump_file());

    char arg[2];
    arg[0] = 'x';
    arg[1] = 0;
    printf("S3 %d\n", opt_info_switch_p(arg));

    payload p;
    p.a = 6;
    printf("S4 %d\n", take_payload(&p));

    ns::reader r;
    boxed b;
    printf("S5 %d\n", r.read_boxed(b));

    payload q;
    q.a = 1;
    paint_payload(&q);
    printf("S6 %d\n", q.a);

    printf("S7 %d %zu\n", make_five_plain(), sizeof(plain));
    printf("S5L %zu %zu\n", sizeof(boxed), offsetof(boxed, value));
    printf("S4L %zu %zu\n", sizeof(holder), offsetof(holder, seen));
    return 0;
}
