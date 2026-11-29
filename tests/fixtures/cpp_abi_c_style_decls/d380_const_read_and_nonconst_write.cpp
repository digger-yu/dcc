// D380 [dcl.type.cv]/4 的**反证件**：本站新立的「写入只读对象 ⇒ 硬拒」判据不许把
// 合法的读与非 const 的写一起拒掉。这一枚夹具里**每一形 gcc 都收**，因此它红一次
// 就说明判据写宽了一格（拒绝件在集成件 `cpp_const_objects_reject_writes_and_keep_reads`
// 里逐形钉，夹具不收拒形 —— 编不过的夹具在这一枚门禁里没有值可比）。
//
// 形状选取的口径：
//  * 具名 const 对象的**读** (`c + 1` / `c * 2` / `1 + c`) 与**初始化**必须照旧通过 ——
//    本站第一版把判据挂在整段 BinOp 前面，`int d = c + 1;` 这种「读 const 作左操作数」
//    当场被读成写入，这一枚夹具就是那次的反证件；
//  * `mutable` 成员在 const 对象上**可写**（本站刻意不收成员写：`mutable` 位在
//    `CppField` 有解析而没有进符号层，按对象 const 一刀切会把这一形弄成假拒，记 `D382`）；
//  * 引用与指针**指向**非 const 对象时可写（cv 在所指类型上，不在符号上）；
//  * const 成员函数体里读成员（`get()`）走的是既有路径。
#include <cstdio>

struct Pair {
  int a;
  int b;
};

struct Mut {
  mutable int n;
  int fixed;
};

class Reader {
 public:
  int v;
  Reader(int x) : v(x) {}
  int get() const { return v + 1; }
};

static int add_through(int base, const int k[1]) { return base + k[0]; }

int main() {
  // ---- 1. 具名 const 对象：初始化 + 三种读法 ----
  const int c = 5;
  int d0 = c;
  int d1 = c + 1;
  int d2 = 1 + c;
  int d3 = c * 2;
  printf("A %d %d %d %d\n", d0, d1, d2, d3);

  // ---- 2. 非 const 对象照旧可写（标量与复合赋值）----
  int w = 1;
  w = 2;
  w += 3;
  w *= 2;
  ++w;
  int w_before = w;
  w--;
  printf("B %d %d\n", w_before, w);

  // ---- 3. 类对象：非 const 可写、const 只读 ----
  Pair p0 = {1, 2};
  const Pair cp = {3, 4};
  p0.a = 10;
  printf("C %d %d %d\n", p0.a, cp.a, cp.b);

  // ---- 4. mutable：const 对象上那一枚成员可写 ----
  const Mut m = {1, 2};
  m.n = 7;
  printf("D %d %d\n", m.n, m.fixed);

  // ---- 5. 引用与指针的 cv 在所指上 ----
  int x = 1;
  int *pi = &x;
  int &ri = x;
  const int *ci = &x;
  *pi = 2;
  ri = 3;
  printf("E %d %d\n", x, *ci);

  // ---- 6. const 成员函数与 const 形参的读 ----
  Reader r(4);
  const Reader cr(4);
  printf("F %d %d\n", r.get(), cr.get());

  // ---- 7. const 数组作实参（读元素）----
  const int k[1] = {6};
  printf("G %d\n", add_through(1, k));

  // ---- 8. 循环里写非 const、读 const ----
  int sum = 0;
  for (int i = 0; i < 4; ++i) {
    sum += i + c;
  }
  printf("H %d\n", sum);
  return 0;
}
