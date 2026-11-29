// D464 [class.copy.ctor]/1 的前半句：拷贝构造是一枚**非模板**构造函数。
// 成员模板 `X(const T&)` 在 `T = X` 代入后与 `X(const X&)` 逐字节同形，但它不是拷贝构造：
// g++ 对 `X b(a)` 走**隐式**拷贝构造（非模板赢，[over.match.best]/7），体内那句 `v = 9`
// 根本不跑。两格故意用互不相同的源值，让「任何一格退成模板那一臂」都改变总和。
struct st {
  int v;
  st() : v(0) {}
};

struct X {
  int v;
  X() : v(0) {}
  template <typename T> X(const T& t) {
    (void)&t;
    v = 9;
  }
};

template <typename S> struct GW : S {
  GW() {}
  template <typename T> GW(const T& t) {
    (void)&t;
    this->v = 9;
  }
};

typedef GW<st> G;

int main() {
  X a;
  a.v = 5;
  X b(a);          // 隐式拷贝构造 ⇒ 5
  G c;
  c.v = 6;
  G d(c);          // 实例类同形 ⇒ 6
  return b.v + d.v;   // g++ 11
}
