// D475 夹具（g++ 逐值）—— **类源交进另类形参**：一枚函数按值（或按 `const &`）收一枚
// 类形参，实参是**另一枚类**，那一次转换要走的构造若来自**成员模板**，它的特化必须在
// 使用点之前物化 —— sema 的 `select_converting_ctor` 只看类体里**已登记**的构造符号。
//
// 修前 `request_call_arg_ctor_conversions` 的开火面按「实参**是不是**类」一刀切
// （`D375` 当年为守 `Pair p2 (p1);` 收窄过），于是语料 `gcc/rtl.h:2461`
// `subreg_lsb_1 (machine_mode, machine_mode, poly_uint64)` 被一枚 `poly_uint16`
// （= `poly_int<1, unsigned short>`）实参调用时，要的
// `poly-int.h:383` 那枚 `template<typename Ca> poly_int (const poly_int<N, Ca> &)`
// 从未被请求：实测 `conv-ctor-ask … table=0`（整份日志里那一枚宿主只有 `args=[Uint]`
// 一条需求被结算）⇒ 榜首 **18** 枚 TU 同一句
// `conversion from '…poly_int_n1_ushort' to non-scalar type '…poly_int_n1_ulong' in call argument`。
//
// 本站不是把这条判据在这一圈**再写一遍**，而是把这一圈接进初始化那一圈已有的**同一条**
// 需求环 [`register_ctor_request`]：宿主名集合、别名折叠、[class]/2 的完整性请求、
// **拷贝轴排除**、去重全在那一份里。排除面按 [over.match.copy]/1 问「形参就是被构造的
// 那枚类」，即按**宿主名集合**问，不按「实参是类」问。
//
// 牙在 B 那一格，而且是**实测出来的**：把开火面直接放宽（去掉「实参是类 ⇒ 跳过」又不
// 补排除）时，同类左值交进同类形参会给 catch-all 成员模板代出 `cp (const cp &)`
// —— 实测 `ctorapply host=cp args=[Class("cp")]` + `ctorinst cp::ctor args=[Class("cp")] idx=0`，
// 即**静默物化一枚模板拷贝构造**（正是 `D464` 立「拷贝构造必须非模板」要挡的事、
// `D438` 那个 `redefinition of 'cp'` 的现场）；接进共用那一圈之后同一格改口
// `ctorwhy why=copy_axis hosts=["cp"] arg=Class("cp")`，且那两条读数一起消失。
// B 因此按**选中了哪一枚构造**取值（用户非模板拷贝构造 = 7，模板那枚 = 2），
// 只测「编得过」会把这两种读数混成同一种。
//
// 观察值 (g++ 15 实测，与本文件输出逐字节一致):
//   A 2 23       另类类交进**按值**类形参 —— 走系数换算那一枚（本条新轴）
//   B 7 5        **拷贝轴对照组**：同类左值交进同类形参 ⇒ 用户非模板拷贝构造赢
//                ([temp.func.order] 非模板优先)，catch-all 那枚不得被物化/选中
//   C 3 9        `D374` 那一轴（标量交进类形参）仍开火，没被本站换掉
//   D 2 23       形参写作 **typedef 名**（别名折开之后才判同类，与 B 同一判据的另一半）
//   E 2 23       **按 `const &`** 形参：绑定临时量同样要那枚转换构造 ([dcl.init.ref]/5)
//   F 2 0        实参是另类类的**右值** (`take_int (pi_long ())`) —— 先默认构造 (码 1)，
//                再换算进形参 (码 2)：两条需求各一次，不许多跑一枚用户构造
//   G 7 31       **另一枚实例**的拷贝轴：`poly<2,int>` 的同类左值交进 `poly<2,int>` 形参。
//                B 守的是书写名重合的那一格，这一格守的是排除面必须按**实例名**也问一遍
//                （`pi_two` 的宿主名是实例键下的声明名）—— 少那一条就退回上面 M1 的读数
//
// 反方向的「不同 N 交不进」那几形（`poly<2,…>` → `poly<1,…>` 形参）本站**不放**在夹具里：
// 交叉核对只收「两侧都编得过并跑出同值」的形，拒绝侧由
// `cpp_class_to_class_call_argument_rejects_non_matching_specialization` 逐形与 g++ 对侧。

#include <cstdio>

static int which;
static int seen;

template<int N, typename C> struct poly {
  C coeff;
  poly () : coeff () { which = 1; }
  // 系数换算那一枚 —— 语料要的就是它 (`gcc/poly-int.h:383`)
  template<typename Ca> poly (const poly<N, Ca> &o) : coeff (o.coeff) { which = 2; }
  // 标量换算那一枚 —— `D374` 那一轴 (`gcc/poly-int.h:390` 的变参形的单参近似)
  template<typename C0> poly (const C0 &c0) : coeff (c0) { which = 3; }
  // 用户非模板拷贝构造 —— B 那一格的读数只能来自它
  poly (const poly &o) : coeff (o.coeff) { which = 7; }
};

typedef poly<1, int> pi_int;
typedef poly<1, long> pi_long;
typedef poly<2, int> pi_two;
typedef pi_int pi_alias;

void take_int (pi_int p) { seen = p.coeff; }
void take_alias (pi_alias p) { seen = p.coeff; }
void take_ref (const pi_int &p) { seen = p.coeff; }
void take_two (pi_two p) { seen = p.coeff; }

int
main (void)
{
  pi_long l;
  l.coeff = 23;
  pi_int b;
  b.coeff = 5;
  pi_two t;
  t.coeff = 31;

  which = 0; seen = 0;
  take_int (l);
  printf ("A %d %d\n", which, seen);

  which = 0; seen = 0;
  take_int (b);
  printf ("B %d %d\n", which, seen);

  which = 0; seen = 0;
  take_int (9);
  printf ("C %d %d\n", which, seen);

  which = 0; seen = 0;
  take_alias (l);
  printf ("D %d %d\n", which, seen);

  which = 0; seen = 0;
  take_ref (l);
  printf ("E %d %d\n", which, seen);

  which = 0; seen = 0;
  take_int (pi_long ());
  printf ("F %d %d\n", which, seen);

  which = 0; seen = 0;
  take_two (t);
  printf ("G %d %d\n", which, seen);

  return 0;
}
