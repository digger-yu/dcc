// D578 交叉夹具（g++ 逐值）—— **纯虚函数那条 vtable 槽放的是 `__cxa_pure_virtual`**
// ([class.virtual]/10 的纯虚定义式 + Itanium ABI §3.3.7)。
//
// 修前 parser 把 `virtual void f () = 0;` 与 `virtual void f ();` 折成同一条无体声明
// (`CppDecl::MemberFn` 没有「写成 `= 0`」这一位), 于是 sema 只登记符号、不发实体,
// 而布局层照旧把**实现符号**填进槽里 —— 那条符号本 TU 从不定义 ⇒ 编得过而死在链接期:
//   `undefined reference to 'A_f_K'`（`/tmp/d578/b1`，登记时点名的那一枚坏 `.o`）。
// 少一槽的内容不是「表里少一个符号」而是**坏 `.o`**，所以本夹具的牙两面都有：读数 +
// 符号/重定位表（见 `tests/integration/cpp_lang.rs::cpp_pure_virtual_slot_holds_the_trap`）。
//
// 「有没有实体」与「槽里放什么」是两条独立的轴，本站按 g++ 实测分开设牙：
// 类外给纯虚函数写了定义的，实体照发（`T _ZN1B1fEv`，`/tmp/d578b/b.o`），槽里仍是陷阱；
// 反过来「派生类给出了覆写」时陷阱才被真实现换掉 —— 这一位永远跟着**最终覆写者**，
// 与槽的身份无关（`M : A { virtual int f () = 0; }` 把继承来的那一槽重新变纯，实测
// `f` 的读数仍由最派生类交出，而 `M` 自己的 vtable 那一槽是陷阱）。
//
// 观察值 (g++ 15 -std=c++17 实测，与本文件输出逐字节一致):
//    b 4 3                 纯虚 + 普通虚各一条: 虚调用绑到 B 的覆写, 未覆写的走 A 的实现
//    d 5 3 6               纯虚落在中间层: 两条链上各自绑到 D 的实现
//    both 13 7 17 11       多继承: 两条独立链各有自己的纯虚, secondary vtable 也照样绑对
//    dtor q p              纯虚析构: 槽里是陷阱, 而析构体必须有实体 ⇒ 销毁链完整跑完
//    repurify 9 9 3        中间类把继承来的虚槽重新写成 `= 0`: 最派生类的实现仍然顶上
//    op 23 19              纯虚**运算符函数**同一条判据 (虚派发 + 未覆写的那条走基类)
//
// 界外（本站不动，读数已如实记录在账本）：
//  - `b.A::f ()` 那一形（限定名写的成员调用）在 dcc 里整体不认，与纯不纯无关
//    （`/tmp/d578p/p4.cpp`: 非纯虚同形同错）⇒ 另立 **D588**；因此「类外定义了纯虚函数、
//    再用限定调用取它」这一格只能由符号/重定位那一面取证，本夹具不写。
//  - `struct V { int operator+ (const V&) const; }; struct W : V { int operator+ (const V&)
//    const; };  W w; w + w2;` 静默落回内建 `+` 并交**垃圾值**（`/tmp/d578p/p9.cpp` 交
//    g++ `23 1` / dcc `73729 73729`，与本站的纯度位无关：把 `= 0` 全去掉读数不变）
//    ⇒ 另立红线 **D589**。本夹具那一形改用标量形参的运算符，避开这堵墙而不是掩盖它。

#include <cstdio>

// 一形: 抽象基类只有一条纯虚 + 一条普通虚函数, 都在类外给定义 (让 A 自己的
// `_ZTV1A` 落在本 TU —— 纯虚那一槽必须是陷阱, 普通虚那一槽是实现符号)。
struct A {
  virtual int f () = 0;
  virtual int k ();
};
int A::k () { return 3; }
struct B : A {
  int f () override { return 4; }
};

// 二形: 纯虚落在中间层, 最派生类把两条都覆写。
struct C : A {
  virtual int g () = 0;
};
struct D : C {
  int f () override { return 5; }
  int g () override { return 6; }
};

// 三形: 多继承, 两条独立链各有自己的纯虚 —— secondary vtable 的槽同样不能放实现符号。
struct L {
  virtual int lf () = 0;
  virtual int lk ();
};
int L::lk () { return 7; }
struct R {
  virtual int rf () = 0;
  virtual int rk ();
};
int R::rk () { return 11; }
struct Both : L, R {
  int lf () override { return 13; }
  int rf () override { return 17; }
};

// 四形: 纯虚析构。槽里是陷阱, 而**实体必须有** —— 删除表达式要沿链销毁基类子对象。
struct P {
  virtual ~P () = 0;
};
P::~P () {
  printf ("p ");
}
struct Q : P {
  ~Q () override {
    printf ("q ");
  }
};

// 五形: 中间类把继承来的那一槽重新写成纯虚 ([class.virtual]/10 允许), 最派生类再覆写。
struct M : A {
  virtual int f () = 0;
};
struct F : M {
  int f () override { return 9; }
};

// 六形: 纯虚**运算符函数** (D571 已让运算符进虚槽, 纯度是同一条判据)。
struct OV {
  virtual int operator+ (int) const = 0;
  virtual int v () const;
};
int OV::v () const { return 19; }
struct OW : OV {
  int operator+ (int) const override { return 23; }
};

int main () {
  B b;
  A *pa = &b;
  printf ("b %d %d\n", pa->f (), pa->k ());

  D d;
  A *ad = &d;
  C *cd = &d;
  printf ("d %d %d %d\n", ad->f (), ad->k (), cd->g ());

  Both bo;
  L *pl = &bo;
  R *pr = &bo;
  printf ("both %d %d %d %d\n", pl->lf (), pl->lk (), pr->rf (), pr->rk ());

  P *pp = new Q;
  printf ("dtor ");
  delete pp;
  printf ("\n");

  F f;
  A *af = &f;
  M *mf = &f;
  printf ("repurify %d %d %d\n", af->f (), mf->f (), af->k ());

  OW w;
  OV *pv = &w;
  printf ("op %d %d\n", (*pv) + 5, pv->v ());
  return 0;
}
