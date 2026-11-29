// D468 [class.mem]/7 + [temp.inst]/8: 由成员函数模板代出来的**构造特化**，它的体要按
// 自己的定义位置检查，不按宿主类那一格。形：宿主类 `A` 只声明构造模板，构造模板的类外
// 定义排在后面，而体里那枚局部量的类型 (`holder<T>`) 是代入之后才具体的类模板特化 ——
// 该特化的落位下界是模板 `holder` 的**定义锚点** (M51)，永远压不到宿主类之前，所以
// 「体在宿主类那一格检查」必然报 `invalid use of incomplete type`。
// 四格 = 21 + 35 + 2 + 0 = 58，每一格都要真跑那一枚构造的体（体没建出来就是链接期
// undefined reference，本夹具连同测试一起把那一格钉住）。
template <typename T> class holder;

struct A {
  A() : v(0) {}
  template <typename T> A(const T &x);
  long v;
};

template <typename T> class holder { // 定义排在宿主类之后
public:
  holder(const T &x) : v(x) {}
  T v;
};

template <typename T> inline A::A(const T &x) {
  holder<T> h(x); // 构造点要求 holder<T> 当场完整
  v = h.v;
}

// 第二枚宿主类：非模板构造的体不许被新判据吃掉（它不是成员模板的特化）。
struct B {
  int w;
  B(int k) : w(k + 0) {}
};

int main() {
  A a(7);   // ⇒ 7  (走代出来的 A::A<int>)
  A b(35L); // ⇒ 35 (走代出来的 A::A<long>)
  B c(2);   // ⇒ 2  (源码里写死的构造)
  A d;      // ⇒ 0  (默认构造)
  return (int)(a.v * 3 + b.v + c.w + d.v);
}
