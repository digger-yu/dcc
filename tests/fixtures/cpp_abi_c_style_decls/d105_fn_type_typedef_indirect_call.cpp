// 缺陷 D105：函数**类型** typedef（名后裸 `(params)`：`typedef Ret Name(params);` 及
// D103 的括号形 `typedef Ret (Name)(params);`）此前被 M30.2/D103 **整段 depth-skip
// 丢弃 `(params)`、擦成返回类型基底占位**（分阶段缺口）。于是 `Name*` 退化成
// `Pointer(返回类型)` 而非 `Pointer(Function)`，经它间接调用撞 lower_ir
// `indirect call target is not a function pointer`。GCC 真实形状：
// `gcc/gengtype.cc:1902` 的 `typedef outf_p (frul_actionrout_t)(input_file*, char**, char**);`
// 作 `file_rule_st` 成员 `frul_actionrout_t* frul_action`（:1917），:2229
// `(files_rules[rulix].frul_action)(...)` 经它间接调用。[dcl.fct]：名后 `(params)` 使
// 声明符类型是**函数类型**，取地址/加 `*` 得函数指针，调用按 [expr.call] 间接调用。
// 修复（单一真源、非另起炉灶）：parse_typedef_decl 的 `(params)` 分支改用全树共用的
// `parse_param_list` 真正解析形参表，`InitDeclarator.fn_params` 携带，`full_ty` 按
// [dcl.fct] 从返回类型往外套成 `MangleType::Function{ret,params}`；下游 sema
// `convert_type`（已有 MangleType::Function 臂）、`Pointer(Function)` 布局（D42）、
// 函数→指针退化 [conv.func]、间接调用（D40）全部复用既有真源。构造性零回归兜底：
// 罕见形参若 parse_param_list 失败则词法回卷、退回旧擦除行为，绝不把此前能接受的
// typedef 变成硬错（实测真源函数定义遍用同一 parse_param_list，不会走到兜底）。
//
// 走完全确定子集（g++ 为有效 oracle，仅 <cstdio>）：
// ① 函数类型 typedef 取指针后经它间接调用（裸调用 + (*p) 解引用调用）；
// ② D103 括号形函数类型 typedef 经它间接调用；③ 忠实 gengtype 形状：函数类型 typedef
// 作结构体成员指针 + NULL 判定 + 经成员间接调用；④ 回归护栏：函数**指针** typedef
// （D39 路径）；⑤ 回归护栏：纯 grouping 标量别名 typedef（无 params，不进 D105 支）。
#include <cstdio>

// (A) D105 本体：函数**类型** typedef + 取其指针 + 间接调用。
typedef int fn_t(int, int);
static int add2(int a, int b) { return a + b; }

// (B) D103 括号形（声明符名被冗余括号包裹）函数类型 typedef。
typedef int (fn2_t)(int, int);
static int mul2(int a, int b) { return a * b; }

// (C) 忠实 gengtype.cc 形状：返回类型本身是指针 typedef + 函数类型 typedef 作成员指针。
struct input_file { int fd; };
typedef input_file* outf_p;
typedef outf_p (frul_actionrout_t)(input_file*, char**, char**);
#define NULL_FRULACT (frul_actionrout_t*)0
struct file_rule_st { frul_actionrout_t* frul_action; };
static input_file g_out;
static outf_p act(input_file* f, char**, char**) { return f; }

// (D) 回归护栏：函数**指针** typedef（D39 路径），此前一直正常。
typedef int (*fp_t)(int, int);
static int sub2(int a, int b) { return a - b; }

// (E) 回归护栏：纯 grouping 标量别名（无 params，不进 D105 函数类型支）。
typedef int (int_alias_t);

// (F) 函数类型 typedef 的返回类型写成声明符级 `*`：`typedef int *fnret_t(int);` = 「返回
// int* 的函数」= Function{ ret: Pointer(int) }。CodeReview 坐实旧实现把 Function 套在
// layers 之前会误成 Pointer(Function{ ret: int })、经它间接调用仍撞同一硬错（残留缺口）。
// full_ty 修正后 Function 套在 layers 之后，返回类型正确携带 `*`。
typedef int *fnret_t(int);
static int g_target = 99;
static int *retf(int x) { (void)x; return &g_target; }

int main() {
    fn_t *p = add2;
    int a1 = p(3, 4);                 // 间接调用（裸）      = 7
    int a2 = (*p)(10, 20);            // 间接调用（解引用形）= 30

    fn2_t *q = mul2;
    int b1 = q(6, 7);                 // = 42

    file_rule_st rules[] = { { act }, { NULL_FRULACT } };
    char *oa = 0, *ob = 0;
    input_file* r0 = 0;
    if (rules[0].frul_action)
        r0 = (rules[0].frul_action)(&g_out, &oa, &ob);   // 经成员函数指针间接调用
    int c1 = (r0 == &g_out) ? 1 : 0;
    int c2 = (rules[1].frul_action == NULL_FRULACT) ? 1 : 0;

    fp_t d = sub2;
    int d1 = d(10, 3);                // = 7

    int_alias_t e = 41;               // = 41

    fnret_t *fr = retf;               // 函数返回 int* 的函数类型取指针
    int *fback = fr(0);               // 经它间接调用，返回 int*
    int f1 = *fback;                  // = 99

    printf("a1=%d\na2=%d\nb1=%d\nc1=%d\nc2=%d\nd1=%d\ne=%d\nf1=%d\n",
           a1, a2, b1, c1, c2, d1, e, f1);
    return (a1 == 7 && a2 == 30 && b1 == 42 && c1 == 1 && c2 == 1 && d1 == 7 && e == 41
                && f1 == 99)
               ? 0 : 1;
}
