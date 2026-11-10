// D132 交叉夹具（g++ 逐值）—— 命名作用域上 `T name (实参表);` 里那条**实参表**的消歧。
//
// [dcl.fct.params]/1 的一条 parameter-declaration 形状是 `decl-specifier-seq declarator`，
// 而 decl-specifier-seq 的首 token 只能是说明符、类型名、`::` 限定的类型名或属性。于是
//   `plain g (&k);`、`bag<X> b (&x);`、`refh<int> r (gg);`
// 三形都**读不成**函数声明：`(&k)` 里那格以 `&` 起头，`(gg)` 里那一整格只是一个不是类型名
// 的 Ident。g++ 正是拿符号表消这个歧义的（`int f (x);` 而 `x` 是变量时它交的是「`f` 是按
// `x` 初始化的对象」，而不是「`x` 不是类型」那条错误 —— 实测 `/tmp/d370/t1.cpp` 两侧同收）。
//
// 修前顶层分流见到 Ident 开头就把整条交给 `parse_free_fn`，而判据
// `toplevel_paren_list_is_object_init` 只认「任一格以**字面量**开头」那一档（`D431`/`D486`
// 立的），于是 `(&k)` 与 `(gg)` 两形在形参表里撞开后整条冒泡降级 `CppDecl::Opaque`：
//   `unsupported opaque declaration:  g_pl (&k);`（连类型名都在降级文本里丢了）
// 这一格把 GCC 树里满地的「全局对象按指针/按变量初始化」整条挡在解析层，`D370` 登记的
// 「模板实例构造实体从不发射」今天也是被它盖住的（本站实测：把判据补全之后
// `bag<stat_obj> g_bag (&g_stat);` 在 `-O0/-O1/-O2/-O3` 四档都编得过、链得上、跑对，
// 实体 `__dcc_template_bag_stat_obj_ctor_complete_PCstat_obj` 是 `W`）。
//
// 反向半边必须照旧走函数分流，否则「能读成声明就读成声明」那条标准规则（[stmt.ambig]/3
// 同族）被本站写坏：`fn_my (myint)` / `fn_named (myint x)` / `fn_empty ()` /
// `fn_class (Q)` 四形的形参表各自含**类型名**或为空，声明合法存在。少了这一面，
// 「凡是带括号的顶层声明都当对象」这种变异照常绿。
//
// 观察值 (g++ 15 实测 -std=c++20，与本文件输出逐字节一致；dcc 同值):
//    addr 7 1            取地址作实参: `P g (&k);` 是对象定义，初值真指向 k
//    bag 0 1             模板实例同一条判据（登记在 `D370` 的那一形）
//    ref 41 1            整格只有一个非类型名 Ident: `refh<int> r (gg);` 绑到那个变量
//    box 7               字面量实参（`D431` 那一族）不回归
//    boxref 7            两格实参 `(7, 7)` 也走同一条判据
//    qual 7 9 9          说明符起头（`static` / `const`）那一格入口问的是同一座判据
//    mvp 11 12 4 6       四形反向半边: 含类型名的形参表 / 具名形参 / 空括号 / 类类型名形参
//                        仍是函数声明，各自的定义被调用到

#include <cstdio>

// 一形: 实参是**取地址表达式**。parameter-declaration 永不以 `&` 起头。
struct P {
  int *p;
  P (int *i) : p (i) {}
};
static int k = 7;
P g_addr (&k);

// 二形: 模板实例类型 + 取地址实参（`D370` 登记的那一形）。
template <class T> struct bag {
  T *item;
  bag (T *i) : item (i) {}
};
struct stat_obj {
  int total;
  stat_obj () : total (0) {}
};
static stat_obj g_stat;
bag<stat_obj> g_bag (&g_stat);

// 三形: 整格只有一个 Ident，而它**不是**类型名 ⇒ 只能是实参（名字表定夺）。
template <class T> struct refh {
  T &r;
  refh (T &x) : r (x) {}
};
static int gg = 41;
refh<int> g_ref (gg);

// 四形: 字面量实参（`D431` 已接的一族，本站的回归哨兵）与两格实参。
template <class T> struct box {
  T t;
  int u;
  box (T x, int y) : t (x), u (y) {}
};
box<int> g_box (7, 7);

// 五形: 同一条判据从**说明符起头**那一格入口进来（`static` / `const` 把首 token 换成关键字，
// 分流走的是另一条臂）。两条入口问的必须是同一座判据，否则「只补了 Ident 那一头」的修法
// 会把 `D133` 那类 `static T x (&k);` 留在原地。
static P g_static (&k);
const box<int> g_const (9, 9);

// 反向半边: 四形的括号里都能读成 parameter-declaration-list。
typedef int myint;
struct Q {
  int q;
};
int fn_my (myint);
int fn_named (myint x);
int fn_empty ();
int fn_class (Q);
int fn_my (myint x) { return x + 1; }
int fn_named (myint x) { return x + 2; }
int fn_empty () { return 6; }
int fn_class (Q a) { return a.q + 4; }

int main () {
  Q qq;
  qq.q = 0;
  printf ("addr %d %d\n", *g_addr.p, g_addr.p == &k);
  printf ("bag %d %d\n", g_bag.item->total, g_bag.item == &g_stat);
  printf ("ref %d %d\n", g_ref.r, &g_ref.r == &gg);
  printf ("box %d\n", g_box.t);
  printf ("boxref %d\n", g_box.u);
  printf ("qual %d %d %d\n", *g_static.p, g_const.t, g_const.u);
  printf ("mvp %d %d %d %d\n", fn_my (10), fn_named (10), fn_class (qq), fn_empty ());
  return 0;
}
