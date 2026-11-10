// D490 夹具（g++ 逐值）—— 条件折成编译期常量时，`D374` 只建**取用**那一支（死支的拼写
// 可能触发本站不支持的实例化），但 [expr.cond]/2 的**公共类型**与两支的可行性跟条件取值
// 无关：修前折叠路径连死支是什么类型都没算，`int v = (1 ? 0 : p);` 整条绕过 `D478`
// （g++ 拒、dcc 收）；同时折叠结果是一枚**条件表达式**而不是源码字面量，[conv.ptr]/1 的
// 空指针常量身份不许从取用支漏过来（`char *q = 1 ? 0 : 5;` g++ 拒、修前 dcc 收）。
//
// 本件只量**值**这一侧（拒的那一侧在 `tests/integration/cpp_lang.rs` 的 D478 矩阵里逐形
// 对 g++ 判过）：折叠必须仍只求取用支 —— 死支里那次调用一次都不许跑（`calls`），而公共
// 类型那一层转换（空指针常量 → 指针）必须真的落到值上（两枚指针都读成 null）。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 7 0            `1 ? 7 : side ()` —— 取 then，死支不求值
//   B 8 0            `0 ? side () : 8` —— 取 else
//   C 9              `1 ? 9 : 10L` 公共类型 long，值仍是 9
//   D 11 0           `1 ? (1 ? 11 : side ()) : 12` —— 嵌套折叠同样只求最内层取用支
//   E 1 0            `1 ? 0 : p` —— 空指针常量按公共类型（指针）交出 null
//   F 1 0            `0 ? p : 0` —— 对侧取用也走同一条公共类型
//   G 65             `char c = 1 ? 65 : 66` —— 目的类型仍由外层声明圈问
//
// 本件**不放**命名作用域的常量初值（`int *gp = 1 ? 0 : 5;`）：那一格的写归
// `native::cpp_static_initializer` 的数据段折叠，记在 `D491`，混进来会把「折叠判据已闭合」
// 与「写端不在 sema」写成同一格。

#include <cstdio>

int calls = 0;
int side () { calls = calls + 1; return 99; }

int a_true () { return 1 ? 7 : side (); }
int b_false () { return 0 ? side () : 8; }
long c_common () { return 1 ? 9 : 10L; }
int d_nested () { return 1 ? (1 ? 11 : side ()) : 12; }
int *e_null_then (int *p) { return 1 ? 0 : p; }
int *f_null_else (int *p) { return 0 ? p : 0; }

int main () {
    int a = a_true ();
    printf ("A %d %d\n", a, calls);
    int b = b_false ();
    printf ("B %d %d\n", b, calls);
    long c = c_common ();
    printf ("C %ld\n", c);
    int d = d_nested ();
    printf ("D %d %d\n", d, calls);
    int dummy = 3;
    int *e = e_null_then (&dummy);
    printf ("E %d %d\n", e == 0, calls);
    int *f = f_null_else (&dummy);
    printf ("F %d %d\n", f == 0, calls);
    char g = 1 ? 65 : 66;
    printf ("G %d\n", (int) g);
    return 0;
}
