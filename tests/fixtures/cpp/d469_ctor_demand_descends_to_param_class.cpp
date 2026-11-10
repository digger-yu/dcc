// D469 [dcl.init]/16 + [dcl.init.ref]/5.2.2：实参交不进目标类时，构造需求要**沿目标类
// 构造的形参类型再问一层** —— 形参那一枚类自己的（成员模板）构造必须先被特化出来，
// sema 那条本来就问对了的转换构造问句才看得到候选。
//
// 三格 = 7 + 18 + 35 = 60。每一格的「形参类」那一枚一元构造都写成**成员模板**：
// 修前 native 只问「用 int 造 wrapper」，那一问无候选就静默（实测
// `[tpl] ctorskip host=… args=[Int] cands=0`），形参类的构造因此永不被特化，
// 现场是 sema 端 `conv-ctor-ask … table=0` +
// `invalid initialization of reference of type 'const inner &' from expression of type 'int'`。
// 第一格形参类是**原生类**、第二格是**实例类**、第三格形参是**按值**的类目标 ——
// 三形同一条判据，缺一形就只剩半条轴。

// 第一格：形参类是原生类，构造是它的成员模板
struct inner_n {
  int v;
  template <typename U> inner_n(const U &u) : v((int)u) {}
};
template <typename T> struct wrap_n {
  T m;
  wrap_n(const T &x) : m(x) {}
};

// 第二格：形参类自己也是一枚实例类（构造模板要按实例名登记）
template <typename T> struct inner_i {
  int v;
  template <typename U> inner_i(const U &u) : v((int)u * 2) {}
};
template <typename T> struct wrap_i {
  T m;
  wrap_i(const T &x) : m(x) {}
};

// 第三格：形参是**按值**的类目标（同一档，[dcl.init]/16 的 copy-init）
struct by_val {
  int v;
  template <typename U> by_val(const U &u) : v((int)u) {}
};
struct wrap_v {
  by_val m;
  wrap_v(const by_val &x) : m(x) {}
};

int main() {
  wrap_n<inner_n> a(7);      // 7
  wrap_i<inner_i<int>> b(9);  // 18
  wrap_v c(35);               // 35
  return a.m.v + b.m.v + c.m.v;
}
