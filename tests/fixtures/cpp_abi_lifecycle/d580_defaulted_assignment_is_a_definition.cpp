// D580 交叉夹具（g++ 逐值）—— **第一次声明处写成 `= default` 的赋值运算符就是这条运算符的定义**
// ([dcl.fct.def.default]/1)，实体必须由编译器提供。
//
// 修前 `CppDecl::OperatorFn` 没有 `is_defaulted` 这一位: `parse_operator_fn` 调
// `skip_specifiers()` 却把返回值整个丢掉，于是 `A& operator= (const A&) = default;` 与
// `A& operator= (const A&);` 在 AST 里逐字节同形 —— 只登记符号、不建体，调用点照发
// ⇒ 编得过而死在链接期: `undefined reference to 'A_operatoraS_RKCA'`
// (实测 `/tmp/d579/cop.cpp`)。少体是**坏 `.o`**，所以本夹具的牙两面都有 (读数 + 符号表，
// 见 `tests/integration/cpp_lang.rs::cpp_explicitly_defaulted_assign_emits_a_body`)。
//
// 兑现的内容不是把 `D579` 那份初始化表换个写法: [class.copy.assign]/1-2 的逐子对象
// **赋值**与 [class.copy.ctor]/17 的逐子对象**初始化**是两条决议 ([over.match.oper]/3 对
// [over.match.ctor])，共用一份就等于宣称它们同形。基类那一格写成「`Base& = *this` 与
// `const Base& = src` 两枚引用之间赋值」，因为 `Base::operator= (o)` 作为语句整体降级成
// `OpaqueStmt`、而 `(Base&) *this = o` 撞 `assignment to lvalue kind: "Cast"`
// (两形各立一条: `D585`/`D586`)。
//
// 本站同时立 `D583`: 二元运算符的候选排序以前只看类型 (`op_arg_rank`)，两边同型时
// 「谁先声明谁赢」，于是 `m = (Mem&&) o.m;` 走的是拷贝那一枚 (实测 g++ `8 0` / 修前
// `1001 1`)。值类别的读数与构造实参共用同一座 `bind_source_is_lvalue`，且**只罚不拒**
// —— 只声明了 `T&&` 而实参是左值时不新增拒绝 (那是 `D137`/`D139` 的硬拒轴)。
//
// 还放开 `lower_aggregate_ref_whole_store` 的 `size == 8` 限制 (`D126` 之后
// `store_pointee_ty` 原样保留 `Struct` pointee，经地址的 `Store` 已走后端「按值整体拷贝」
// 全宽路；旧注释自己写着「前提已过时」)。基类没有用户 `operator=` 时，逐子对象赋值那一格
// 就是「通过一枚 `Base&` 把源子对象整体写回」，修前交 `unknown aggregate copy` 类拒
// (实测 `/tmp/d580/b4.cpp` 编译不过) 而 g++ 跑 `der 1 1002`。
//
// 观察值 (g++ -std=c++14 实测，与本文件输出逐字节一致):
//    copy-scalar 1 120      标量格就地写: `= default` 拷贝赋值把 a/c 逐个拷
//    copy-member 1005 5     成员那一格交回**成员自己的** `operator=` (+1000)，标量原样
//    copy-base-user 2 1002 3 基类那一格交回**基类自己的** `operator=` (+1)，成员格 +1000
//    copy-base-plain 1 4    基类没有用户 `operator=` ⇒ 子对象整体写回，宽度算得准
//    move-fall 10           移动赋值的成员格按 xvalue 交回 `Mem` 的移动赋值 (+7)
//    xvalue-move 8 0         用户写的 `m = (Mem&&) o.m;` 同走移动那一枚并把源清零 —— `D583` 的那一档
//    ref-wide 1 2 3 4 77    16 字节聚合穿引用整体写，邻位哨兵未被动过
//    tmpl-instance 1001     合成实例 (`Box<Pile>`) 的默认赋值在 drain 那遍兑现
//    tmpl-instance 3        同一模板的标量实例 (`Box<int>`) 也在同一拍兑现
//    out-of-line 11         类外的 `Out::operator= (const Out&) = default;` 兑现成同一实体
//    decl-only 2 3          两枚隐式删除形只声明不使用: 两侧都在声明处收 ([class.copy.assign]/4)
//
// 界外（本站不动，读数已如实记录在账本）：
//   * const / 引用成员 ⇒ 隐式删除 ([class.copy.assign]/4)。声明一形两侧同收
//     (`decl-only` 那两枚类在本文件里**只声明不使用**)；使用一形 g++ 交
//     `use of deleted function` 而 dcc 交链接期断链 —— 缺的是「符号被删」这条轴 (`D420`)，
//     按实测登记为 `D584`。
//   * 带虚基的类 `= default` 赋值落进 `lower_ir` 的 vbtable 红线，读数是有名有姓的编译期拒
//     (实测 `/tmp/d580/vb1.cpp` g++ `2 2` / dcc `reference binding of a class 9 object to
//     its virtual base 8`) —— 与 `D581` 同一格。

#include <cstdio>

// 子对象自己写了拷贝赋值 (+1000) 与移动赋值 (+7 并把源清 0): 值类别决定走哪一条。
struct Mem {
  int v;
  Mem(int x = 0) : v(x) {}
  Mem& operator=(const Mem& o) {
    v = o.v + 1000;
    return *this;
  }
  Mem& operator=(Mem&& o) {
    v = o.v + 7;
    o.v = 0;
    return *this;
  }
};

struct BaseUser {
  int b;
  BaseUser(int x = 0) : b(x) {}
  BaseUser& operator=(const BaseUser& o) {
    b = o.b + 1;
    return *this;
  }
};

// 基类里塞一个 16 字节的聚合: 拷贝赋值时「基类那一格」就走整体写回，宽度必须算得准。
struct Pad {
  int p0, p1, p2, p3;
  Pad(int x = 0) : p0(x), p1(x + 1), p2(x + 2), p3(x + 3) {}
};
struct BasePlain {
  int b;
  Pad pad;
  BasePlain(int x = 0) : b(x), pad(x) {}
};

struct Plain {
  int a;
  char c;
  Plain(int x, char y) : a(x), c(y) {}
  Plain& operator=(const Plain&) = default;
};

struct WithMem {
  Mem m;
  int s;
  WithMem(int x) : m(x), s(x) {}
  WithMem& operator=(const WithMem&) = default;
};

struct DerUser : BaseUser {
  Mem m;
  int t;
  DerUser(int x, int y, int z) : BaseUser(x), m(y), t(z) {}
  DerUser& operator=(const DerUser&) = default;
};

struct DerPlain : BasePlain {
  int tail;
  DerPlain(int x, int y) : BasePlain(x), tail(y) {}
  DerPlain& operator=(const DerPlain&) = default;
};

// 移动赋值: `Mem` 只写了拷贝赋值 ⇒ 成员格退到那一枚。
struct MoveFall {
  Mem m;
  MoveFall(int x) : m(x) {}
  MoveFall& operator=(MoveFall&&) = default;
};

// 显式 xvalue 那一格必须走移动那一条 (`D583` 的牙)。
struct MovePick {
  Mem m;
  MovePick(int x) : m(x) {}
  MovePick& operator=(MovePick&& o) {
    m = (Mem&&)o.m;
    return *this;
  }
};

// 模板实例: 默认赋值的兑现排在 drain 那一遍 (合成实例的成员体表)。
// 载荷类型另立一枚 (`Mem` 写了移动赋值 ⇒ 它的隐式拷贝构造按 [class.copy.ctor]/11 被删,
// 而 `Box (T x)` 的值形参那一格要用它)。
struct Pile {
  int v;
  Pile(int x = 0) : v(x) {}
  Pile& operator=(const Pile& o) {
    v = o.v + 1000;
    return *this;
  }
};

template <typename T>
struct Box {
  T payload;
  Box(T x) : payload(x) {}
  Box& operator=(const Box&) = default;
};

// 通过引用做的整体写: 宽度超过一枚指针 (16 字节)，邻位放一枚哨兵。
struct Big {
  int a, b, c, d;
  Big(int x = 0) : a(x), b(x + 1), c(x + 2), d(x + 3) {}
};

// 类外的 `= default` 定义 (声明在类体内, 实体在类体外)。
struct Out {
  int w;
  Out(int x) : w(x) {}
  Out& operator=(const Out&);
};
Out& Out::operator=(const Out&) = default;

// 只声明不使用的两枚隐式删除形 ([class.copy.assign]/4): 两侧都必须在**声明处**收。
struct HasConstScalar {
  int k;
  const int j;
  HasConstScalar(int x) : k(x), j(x) {}
  HasConstScalar& operator=(const HasConstScalar&) = default;
};
struct HasConstMember {
  const Mem c;
  HasConstMember(int x) : c(x) {}
  HasConstMember& operator=(const HasConstMember&) = default;
};

int main() {
  Plain p(1, 'x');
  Plain q(9, 'y');
  q = p;
  printf("copy-scalar %d %d\n", q.a, (int)q.c);

  WithMem w1(5), w2(7);
  w2 = w1;
  printf("copy-member %d %d\n", w2.m.v, w2.s);

  DerUser du1(1, 2, 3), du2(8, 9, 10);
  du2 = du1;
  printf("copy-base-user %d %d %d\n", du2.b, du2.m.v, du2.t);

  DerPlain dp1(1, 4), dp2(8, 9);
  dp2 = dp1;
  printf("copy-base-plain %d %d\n", dp2.b, dp2.pad.p3);

  MoveFall mf1(3), mf2(4);
  mf2 = (MoveFall&&)mf1;
  printf("move-fall %d\n", mf2.m.v);

  MovePick mp1(1), mp2(2);
  mp2 = (MovePick&&)mp1;
  printf("xvalue-move %d %d\n", mp2.m.v, mp1.m.v);

  Big bp(1), bq(9);
  int guard = 77;
  Big& bref = bq;
  bref = bp;
  printf("ref-wide %d %d %d %d %d\n", bq.a, bq.b, bq.c, bq.d, guard);

  Box<Pile> bm1(Pile(1)), bm2(Pile(7));
  bm2 = bm1;
  printf("tmpl-instance %d\n", bm2.payload.v);
  Box<int> bi1(3), bi2(9);
  bi2 = bi1;
  printf("tmpl-instance %d\n", bi2.payload);

  Out o1(11), o2(12);
  o2 = o1;
  printf("out-of-line %d\n", o2.w);

  HasConstScalar hcs(2);
  HasConstMember hmm(3);
  printf("decl-only %d %d\n", hcs.k, hmm.c.v);
  return 0;
}
