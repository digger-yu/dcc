// D465: 构造需求的实参必须折开 typedef 别名，`poly_int (const poly_int<N, Ca> &)` 这一类
// 形参是**模板 id** 的构造模板才代得出来。四格各一个互不相同的值：
//   1 `Pi a = make();`    转换在 return 上（语料那一形）             7
//   2 `Pi b(w);`         直接初始化的转换构造（w 是 Pl）             5
//   3 `Pi c = v;`        拷贝初始化的转换构造（v 是 Pl）             13
//   4 `Pi y(x);`         同类左值经别名 ⇒ 必须仍走拷贝那条轴         11
// 第 4 格是反向件：折开别名之后 `Pi` 与 `P<int>` 是同一枚类，
// 不许因此多登记一枚 `ctor<P<int>>` 需求（`D438`/`D461` 的账）。
template <typename C> struct P {
  C c;
  P() : c(0) {}
  template <typename Ca> P(const P<Ca>& o) : c(o.c) {}
};

typedef P<int> Pi;
typedef P<long> Pl;

Pi make() {
  Pl a;
  a.c = 7;
  return a;
}

int main() {
  Pi a = make();
  Pl w;
  w.c = 5;
  Pi b(w);
  Pl v;
  v.c = 13;
  Pi c = v;
  Pi x;
  x.c = 11;
  Pi y(x);
  return (int)(a.c + b.c + c.c + y.c);   // g++ 36
}
