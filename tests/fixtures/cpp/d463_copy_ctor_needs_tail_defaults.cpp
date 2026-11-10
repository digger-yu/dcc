// D463: [class.copy.ctor]/1 的后半句 —— 拷贝构造是「首形参为本类（可加 cv）的引用，
// **且其余形参全部带默认实参**」的那一枚。
//   cell A: `W(const W&, int)` 其余形参**没有**默认 ⇒ 它不是拷贝构造，
//           `W b(a)` 必须落回隐式拷贝构造（逐成员）⇒ 5。
//   cell B: `Z(const Z&, int = 7)` 其余形参全带默认 ⇒ 它就是 Z 的拷贝构造，
//           并且它是**用户声明**的拷贝构造（隐式那枚因此不会被声明）⇒ 5 + 7 = 12。
// 修前 A 那一格被 `classify_ctor` 只看首形参读成拷贝构造 ⇒ 交出一枚元数对不上的候选，
// 调用点既补不齐也不换别的 ⇒ `too few arguments to function 'W' (1 of 2 parameters supplied)`。

struct W {
  int v;
  W() : v(0) {}
  W(const W& o, int k) : v(o.v + k) {}
};

struct Z {
  int v;
  Z() : v(0) {}
  Z(const Z& o, int k = 7) : v(o.v + k) {}
};

int main() {
  W a;
  a.v = 5;
  W b(a);         // 隐式拷贝构造 ⇒ 5
  Z c;
  c.v = 5;
  Z d(c);         // 用户拷贝构造（带默认实参）⇒ 12
  return b.v + d.v;   // g++ 17
}
