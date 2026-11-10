// 缺陷 (D495，逐形与 g++ 15.3 对照数值)：一枚类里有**两枚只差 tag 形参**的构造函数模板时,
// 注册表选中并物化的是**注册顺序**的第一枚, 而不是实参那一枚。
//
// 根在推导侧而不在决议侧: `TemplateRegistry::deduce_args` 只从**含模板形参**的书写取绑定,
// 写成具体类的形参 (tag 那一形) 对推导既不可见、也从未与实参比较过。于是两枚候选对同一份
// 实参表**都**「推导成功」, `deduce_for_ctor` 的 `find_map` 取第一枚 ⇒ 只物化错的那一枚
// 实体, 对的那一枚**从来不进** sema 的候选表 (`DCC_TPL_DEBUG` 实测每个宿主只发一条
// `ctorinst … idx=0`)。下游是**静默错值**而不是硬拒: tag 实参与选中那枚不符时, sema 只能
// 落进「同元数取第一枚」的宽容档, 谁先声明谁赢 —— 撤掉本条判据实测三格翻值 (全件 rc=0):
//   `A hungry 4` (g++ 5) / `Ar full 5` (g++ 4) / `B hungry 4` (g++ 5)。
//
// 语料那一形是 `gcc/poly-int.h:455` 那一族的构造侧重写: `generic_wide_int (const T &)` 与
// `(const T &, unsigned)` 只差 tag / 元数, 挑错一枚就是 `which` 之类的值直接错。
//
// 派生→基类那一格 (`deep` 交进 `full`) 是本条的**反向牙**: 判不可行必须让开标准转换,
// 否则就是把 g++ 合法的形换成硬拒 (`D87` 那条「不把成功升级成失败」)。
//
// 未闭合的两格按实测另立 (不混进本件): 实参写成**函数式转换** (`Q<int> d (full (), 11)`)
// 时那一问走的是登记侧的 `infer_call_arg_ty`, 属 `D480`；具体**类**形参接**非类**实参
// (`P<1,int> c (9, 10)` 那形) 属 `D482`。
#include <cstdio>

static int which;

struct hungry { int v; };
struct full { int v; };
struct deep : full { int w; };

// 两枚只差 tag 的成员模板构造, tag 实参按具名对象交进。
template<typename C> struct A {
  C c;
  template<typename C0> A (full, const C0 &x) : c (x) { which = 4; }
  template<typename C0> A (hungry, const C0 &x) : c (x) { which = 5; }
};

// 同一对候选, 声明顺序反过来写: 归属不许跟着声明序翻。
template<typename C> struct Ar {
  C c;
  template<typename C0> Ar (hungry, const C0 &x) : c (x) { which = 5; }
  template<typename C0> Ar (full, const C0 &x) : c (x) { which = 4; }
};

// 普通类 + 成员模板构造 (第三格候选环也开火的形状)。
struct B {
  int c;
  template<typename C0> B (full, const C0 &x) : c (4) { (void)x; }
  template<typename C0> B (hungry, const C0 &x) : c (5) { (void)x; }
};

// 只有一枚构造模板: 本条不开火, 标量实参照样交得进 (单候选 TU 今天可编)。
struct S {
  int c;
  template<typename C0> S (const C0 &x) : c (x) { which = 9; }
};

int main (void) {
  full f;
  hungry h;
  deep d;
  which = 0; A<int> a (f, 7); printf ("A full    %d %d\n", which, a.c);
  which = 0; A<int> b (h, 7); printf ("A hungry  %d %d\n", which, b.c);
  which = 0; Ar<int> c (f, 7); printf ("Ar full   %d %d\n", which, c.c);
  which = 0; Ar<int> e (h, 7); printf ("Ar hungry %d %d\n", which, e.c);
  B g (d, 7); printf ("B derived->base %d\n", g.c);
  B i (h, 7); printf ("B hungry        %d\n", i.c);
  which = 0; S s (3); printf ("S single-candidate %d %d\n", which, s.c);
  return 0;
}
