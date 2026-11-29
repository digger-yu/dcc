// D80 (§0.3): 下标 / 解引用 / arrow 成员的**基数**要的是「那个指针表达式的值」,
// 而 `src/semantics.rs::lvalue_address` 给的是「那个 lvalue 所在的地址」—— 两者只在
// 基数是恒等表达式 (id-expression, 可穿透 Cast) 或非 lvalue 的指针 rvalue 时重合。
// 旧实现用语法类别猜 (`Expr::Index` 臂只在 `arr` 是 `Expr::Member` 且指针类型时补
// 一次加载), 于是 `(*gpp)[i]` / `(gpp[0])[i]` / `((int *)(*gpp))[i]` / `(**&gpp)[i]`
// 都对「存放指针的那个位置」做偏移: 读是静默错值 (改动前实测 gcc `102` /
// dcc `4214832`), 写是越界写 (`(*gpp)[2] = 777` 改动前段错误)。
// 修法: 三处消费点 (`Expr::Index` 的基数、`Expr::Deref` 的 `e`、
// `Expr::Member{is_arrow:true}` 的 `base`) 统一改调 `value_address`, 判据是纯函数
// `needs_load_for_value` (直测见 `semantics::tests::d80_*`, 9 条)。
//
// 本夹具是**自校验**的: 每个观察值都与上面注释里那批 gcc 直编实测常量逐条比对,
// 返回不一致的条数 (gcc 自己跑也必须是 0)。刻意不覆盖的正交缺口:
//   * 基数是标量的 `(*(p + 1))[i]` (p 为 `int *`): gcc 报 "subscripted value is
//     neither array nor pointer nor vector", dcc 仍接受 —— 见 §0.3 D94;
//   * `int (*row)[3]` 形参: C 前端把声明符解成「3 个 int* 的数组」, `(*row)[j]`
//     因此拿 `lea` 当基址 (gcc 1 / dcc 11) —— 见 §0.3 D95。
#include <stdio.h>

int ga[4];
int *gp;
int **gpp;
int gb[2][3];

struct H
{
    int *p;
    int arr[4];
    int *pp2;
};
struct H gh;
struct H *ghp;

int call_count;
const int *sink_returner(int v)
{
    call_count++;
    return &ga[v];
}

/* 基数已经「就是值」的一类: 改动前后都必须正确, 是回归护栏。 */
int o_glob_array(int i) { return ga[i]; }
int o_glob_ptr(int i) { return gp[i]; }
int o_local_ptr(int i)
{
    int *lp = ga;
    return lp[i];
}
int o_param_ptr(const int *p, int i) { return p[i]; }
int o_member_array(int i) { return gh.arr[i]; }
int o_arrow_array(int i) { return ghp->arr[i]; }
int o_glob_2d(int i, int j) { return gb[i][j]; }
int o_decay_row(int j) { return (gb[1])[j]; }
int o_local_member_ptr(int i)
{
    struct H lh;
    lh.p = ga;
    return lh.p[i];
}
int o_rvalue_base(const int *p, int i) { return (p + 1)[i]; }
int o_call_base(int i) { return sink_returner(0)[i]; }

/* D80 正主: 基数是「存放指针的那个对象」, 必须先加载一次才拿到指针值。 */
int o_deref_ptr(int i) { return (*gpp)[i]; }
int o_deref_add_index(int i) { return (gpp[0])[i]; }
int o_double_deref(int i) { return (**&gpp)[i]; }
int o_star_star(int i)
{
    (void)i;
    return **gpp;
}
int o_member_ptr(int i) { return gh.p[i]; }
int o_arrow_ptr_first_field(int i) { return ghp->p[i]; }
int o_arrow_ptr_later_field(int i) { return ghp->pp2[i]; }
int o_cast_ident_ptr(int i) { return ((int *)gp)[i]; }
int o_cast_deref_ptr(int i) { return ((int *)(*gpp))[i]; }
int o_local_deref_ptr(int i)
{
    int *lp = ga;
    int **lpp = &lp;
    return (*lpp)[i];
}
/* `&E1[E2]` 用的是元素地址, 不是基数的值: 补加载只发生在「取基数」那一跳。 */
int o_addr_of_ptr_elem(int i) { return (int)((long)&gp[i] - (long)ga == (long)i * 4 ? 1 : 0); }
int o_addr_of_deref_elem(int i)
{
    return (int)((long)&(*gpp)[i] - (long)ga == (long)i * 4 ? 1 : 0);
}

/* 写侧: 偏移落在存放指针的位置上就是越界写 (改动前段错误)。 */
int w_ptr(int i, int v)
{
    gp[i] = v;
    return ga[i];
}
int w_deref_ptr(int i, int v)
{
    (*gpp)[i] = v;
    return ga[i];
}
int w_member_ptr(int i, int v)
{
    gh.p[i] = v;
    return gh.arr[i];
}
int w_arrow_ptr(int i, int v)
{
    ghp->p[i] = v;
    return ga[i];
}

void setup(void)
{
    int i;
    int j;
    for (i = 0; i < 4; i++) {
        ga[i] = 100 + i;
        gh.arr[i] = 300 + i;
    }
    for (i = 0; i < 2; i++) {
        for (j = 0; j < 3; j++) gb[i][j] = i * 10 + j;
    }
    gp = ga;
    gpp = &gp;
    gh.p = ga;
    gh.pp2 = ga;
    ghp = &gh;
    call_count = 0;
}

int fails;

void expect(const char *tag, int got, int want)
{
    if (got != want) {
        fails++;
        printf("%s got=%d want=%d\n", tag, got, want);
    }
}

int main(void)
{
    setup();
    /* 值形态基数 */
    expect("glob_array", o_glob_array(2), 102);
    expect("glob_ptr", o_glob_ptr(2), 102);
    expect("local_ptr", o_local_ptr(2), 102);
    expect("param_ptr", o_param_ptr(ga, 2), 102);
    expect("member_array", o_member_array(2), 302);
    expect("arrow_array", o_arrow_array(2), 302);
    expect("glob_2d", o_glob_2d(1, 2), 12);
    expect("decay_row", o_decay_row(2), 12);
    expect("local_member_ptr", o_local_member_ptr(2), 102);
    expect("rvalue_base", o_rvalue_base(ga, 2), 103);
    expect("call_base", o_call_base(2), 102);
    expect("call_count", call_count, 1);
    /* 地址形态基数 (D80) */
    expect("deref_ptr", o_deref_ptr(2), 102);
    expect("deref_add_index", o_deref_add_index(2), 102);
    expect("double_deref", o_double_deref(2), 102);
    expect("star_star", o_star_star(2), 100);
    expect("member_ptr", o_member_ptr(2), 102);
    expect("arrow_ptr_first_field", o_arrow_ptr_first_field(2), 102);
    expect("arrow_ptr_later_field", o_arrow_ptr_later_field(2), 102);
    expect("cast_ident_ptr", o_cast_ident_ptr(2), 102);
    expect("cast_deref_ptr", o_cast_deref_ptr(2), 102);
    expect("local_deref_ptr", o_local_deref_ptr(2), 102);
    expect("addr_of_ptr_elem", o_addr_of_ptr_elem(2), 1);
    expect("addr_of_deref_elem", o_addr_of_deref_elem(2), 1);
    /* 写侧 (每条形都先 setup 复位, 互不串扰) */
    setup();
    expect("w_ptr", w_ptr(1, 555), 555);
    setup();
    expect("w_deref_ptr", w_deref_ptr(2, 777), 777);
    setup();
    expect("w_member_ptr", w_member_ptr(3, 888), 303);
    setup();
    expect("w_arrow_ptr", w_arrow_ptr(2, 666), 666);
    return fails;
}
