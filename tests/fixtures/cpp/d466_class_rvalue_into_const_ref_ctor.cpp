// D466: 一枚**类右值**交进「另一枚类」的 `const 另类类 &` 形参 —— 两头都要有判据。
//
// 语料那一形 (`gcc/machmode.h:585` `mode_to_bits` 返回 `poly_uint16`) 里，`return e;` 的
// `e` 是一枚重载运算符的积 (纯右值)，而返回类型写作 typedef 别名。修前两处各缺一半：
//   (A) native 侧重写走查把 callee 裸名一律当**类型书写** ([expr.type.conv]/1 要求它必须是
//       类型名)，于是那一圈问的是「构造一枚名叫 `__dcc_tplfn_operatorml_2_long` 的类」，
//       返回类型那一问从未发出；
//   (B) sema 侧转换构造的可行性判据只在实参是**左值**时认 `const T &` 那条绑定
//       ([dcl.init.ref]/5.2.1 对右值同样成立)，于是 `P(const P<long>&)` 被筛成不可行。
// 每一格都按「改一件事」排：①语料形 (A+B)、②声明位 (A+B 的另一形)、③callee **是类型名**
// 时不许被 ① 的新判据误伤、④标量实参那一格 (既有轴，不许被放宽牵连)。
// 期望值 110 = 56 + 14 + 40。

template <typename C> struct P {
  C c;
  P() : c(0) {}
  // GCC `gcc/poly-int.h:384` 的那枚「另类类 → const 另类类 &」构造模板
  template <typename Ca> P(const P<Ca>& o) : c(o.c) {}
};

template <typename C> P<C> operator*(const P<C>& a, int k) {
  P<C> r;
  r.c = a.c * k;
  return r;
}
template <typename C> P<C> ident(const P<C>& a) {
  P<C> r;
  r.c = a.c;
  return r;
}

typedef P<short> Ps;
typedef P<long> Pl;

// ① 语料那一形：返回式是一枚重载运算符的积 (`P<long>` 的**纯右值**)，目标写作别名 `Ps`。
Ps make(const Pl& a) { return a * 8; }

// ② 同一条轴落在**声明位**：普通调用的结果 (`Pl` 右值) 交进 `Ps`，再乘回一枚右值。
Ps from_call(const Pl& a) {
  Pl t = ident(a);
  Ps s = t * 2;
  return s;
}

// ③ callee 是**类型名**时函数式记法照旧成立 ([expr.type.conv]/2 的临时量构造)。
struct Q {
  int v;
  Q() : v(0) {}
  explicit Q(int n) : v(n) {}
};
int via_type_call() {
  Q a = Q(40);
  Q b = Q(a);
  return b.v;
}

// ④ 标量实参交进 `const T&` 那一格 (D413③ 既有的 identity 档) 不许被本站改动牵连。
struct W {
  int v;
  W(const int& x) : v(x + 1) {}
};
int scalar_cell() {
  int k = 39;
  W w(k);
  return w.v;
}

int main() {
  Pl x;
  x.c = 7;
  int r = 0;
  r += (int)make(x).c;        // 56
  { Ps s = from_call(x); r += (int)s.c; }  // 14
  r += via_type_call();       // 40
  r += scalar_cell() - 40;    // 0  (39+1)
  return r;                   // 110
}
