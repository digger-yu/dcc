// D460: 实例类的**构造候选表**必须收得下同一个类的多条成员模板构造重载。
//
// 源头是 gcc/wide-int.h:781/784 的两枚
//   generic_wide_int (const T &);
//   generic_wide_int (const T &, unsigned int);
// —— 模板形参名同为 `T`、构造在注册表里又共享候选名 `{class}::ctor`
// ([over.load] 的「名字 + 函数类型」口径)。`TemplateDecl::fingerprint` 把
// `CppDecl::Ctor` 落进 `_ => "other"` 时，两条重载折成**同一枚指纹** ⇒
// `register` 的 `retain` 把先登记那条当成「同实体重声明」抹掉，实例类的构造候选表
// 永远只剩一枚 (实测 `ctorapply … cands=1` 紧跟 `ctorwhy … why=deduce_none`，
// generator 里那 21 枚 TU 的共同首错)。
//
// 本夹具钉的是「两条成员模板构造各自有身份」：两枚实参的直接初始化选中第二条，
// 一枚实参的拷贝初始化选中第一条。后两形当时各自被 `D461` / `D462` 挡着，两条落地之后
// 这里把它们**收回来一起钉** —— 夹具不该永久停留在「当年哪格是坏的」那个宽度上。
//
// 每格给一个互不相同的值：只登记一条、选错重载、或退成默认构造都会当场红。
struct tag {};

template<typename S> struct GW {
  unsigned len;
  GW() : len(0) {}
  template<typename T> GW(const T& x) : len(1u) { (void)&x; }
  template<typename T> GW(const T& x, unsigned p) : len(p + 2u) { (void)&x; }
};

// 非模板类里的同一形 —— 走源 AST 那条注册路径，与实例路径共用同一枚指纹判据。
struct PL {
  unsigned len;
  PL() : len(0) {}
  template<typename T> PL(const T& x) : len(7u) { (void)&x; }
  template<typename T> PL(const T& x, unsigned p) : len(p * 3u) { (void)&x; }
};

template<typename T1, typename T2> unsigned call_site(const T1& x, const T2& y) {
  GW<tag> a = x;      // 1
  GW<tag> b(x, 5u);   // 7
  PL c = x;           // 7
  PL d(y, 3u);        // 9
  return a.len + b.len + c.len + d.len;   // 24
}

int main() {
  tag t;
  unsigned via_template = call_site(t, 3u);   // 24
  GW<tag> g0;                                 // 0
  GW<tag> g2(t, 4u);                          // 6
  PL p0;                                      // 0
  PL p2(t, 2u);                               // 6
  return (int)(via_template + g0.len + g2.len + p0.len + p2.len);  // 36
}
