// 缺陷 (D496，逐形与 g++ 15.3 对照数值)：值初始化的那一格在**有基类**的类上三面俱坏 ——
// `struct deep : full { int w; };` 的 `deep()` 既不被决议那一圈承认 (它按聚合性放行，
// 而 `class_is_aggregate` 用的是 C++03 的「不许有基类」)，也没有构造实体可调
// (`synthesize_implicit_default_ctor` 的 `class_needs_construction` 门不放纯数据类)，
// 补零那一半又被降级端的形状判据拦住 (`try_trivial_place_init` 的「基类一律不接」)。
// 于是同一问按书写形态落在三种不同的坏法上，逐形实测 (修前)：
//   `take (deep ())`          g++=`A 0 0`   dcc=编译 rc=0 + `nm -u` 有 `U deep_ctor_complete`
//                             ⇒ **LINKGAP** (`undefined reference to 'deep_ctor_complete'`)
//   `take (D ())`（基类有用户构造）g++=`B 700 0`  dcc=`B 700 32767` ⇒ **🔴 静默错值**
//   `deep b = deep ()`        g++=`C 0 0`   dcc=REJ `no matching function for call to
//                             'deep::deep()' in initialization`
//   `deep e {}` / `deep arr[2] = {}`  g++=`0 0`  dcc=REJ `in-place materialization declined`
//   `wrap w = wrap ()`（成员是带基类的类）g++=`G 0 0` dcc=LINKGAP `wrap_ctor_complete`
//   `new node ()`             g++=`H 0 0`   dcc=LINKGAP
// 三格坏法不同根不同：把 LINKGAP 接回「照发那条构造调用」会交出静默错值（本站实测踩过，
// 已在 `docs/reference/cpp_native_gcc_ledger_local.md` 的 D496 条里记为撤回的负结果）。真正的语义
// 只有一句 ([dcl.init]/8 + [class.default.ctor]/1)：**类自己没有用户声明构造时，空实参表
// 那一格是值初始化** —— 先把整枚对象零初始化（基类子对象与成员同一份槽序
// `init_subobjects`），再默认构造需要构造的子对象。分派交回 D408 那份既有真源
// `value_init_place`，本件逐值钉的就是那六圈。
//
// 基类有用户构造那一格 (`B 700 0`) 是本件的反向牙：值初始化**不是**「整块抹零就完事」，
// 需要构造的子对象仍要被构造 —— 零初始化只覆盖拿不出构造的那些叶子。反过来它也不许把
// 本类自己的标量成员留在栈垃圾上（那正是修前的 `32767`）。
//
// 拒侧（`ND`/`H`/`Ag` 那一族「默认构造拿不拿得出」）不在本件钉，由单位测
// `d424_default_init_asks_the_availability_judge_on_every_ring` 逐圈管着；本件只钉
// 「可用那一侧的六圈取值」。
#include <cstdio>

struct full { int v; };
struct deep : full { int w; };

// 基类有用户构造：值初始化 = 零初始化未被构造的叶子 + 照常构造基类子对象。
struct B { B () : v (700) { } int v; };
struct D : B { int w; };

// 成员是「带基类的类」：这一形修前发一条从未定义的 `wrap_ctor_complete`。
struct wrap { deep m; };

// `new` 那一圈用**另一枚**带基类的类：本站量到一枚与本条不同根的形状毒 ——
// 同一枚类先按值交进函数 (合成隐式拷贝构造)、再拿它当 `new` 的类型 id, 类型名就查不
// 回来了 (实测 `deep x; take (x); deep *p = new deep ();` ⇒ `unknown type name: deep`，
// 无基类的 `full` 同形、`new` 写在按值调用**之前**则过)。那一问按实测点名另立 `D503`，
// 本件不许被它的顺序敏感性绑住，所以 `new` 那一格换 `node` 写。
struct node : full { int n; };

// 三层链：零初始化要一路走到最里的叶子。
struct C : B { int w; };
struct E : C { int x; };

template<typename W> struct P { W c; int d; };

void take (deep d) { printf ("A %d %d\n", d.v, d.w); }
void take2 (D d) { printf ("B %d %d\n", d.v, d.w); }

int main (void) {
  take (deep ());
  take2 (D ());
  deep b = deep ();
  printf ("C %d %d\n", b.v, b.w);
  deep e {};
  printf ("D %d %d\n", e.v, e.w);
  deep arr[2] = {};
  printf ("E %d %d %d %d\n", arr[0].v, arr[0].w, arr[1].v, arr[1].w);
  wrap w = wrap ();
  printf ("G %d %d\n", w.m.v, w.m.w);
  node *p = new node ();
  printf ("H %d %d\n", p->v, p->n);
  E ed = E ();
  printf ("I %d %d %d\n", ed.v, ed.w, ed.x);
  P<deep> x = P<deep> ();
  printf ("J %d %d\n", x.c.v, x.d);
  delete p;
  return 0;
}
