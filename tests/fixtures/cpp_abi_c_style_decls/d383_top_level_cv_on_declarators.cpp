// D383 [dcl.type.cv]/4 + [dcl.decl]: 指针声明符上有**两个** cv 位置 —— 写在
// `*` 前的是**所指类型**的 cv (`const char *s` 的 const 属于 char), 写在最后一个
// `*` 之后的是**对象自身**的顶层 cv (`char *const a` 的 const 属于 a)。修前
// parser 把两半合成一位、且方向正好记反: `const char *s; s++;` 假拒、`char *const
// a; a++;` 放行。这一枚夹具只收**两侧都接受**的形态 (拒形在集成件
// `cpp_top_level_cv_on_declarators_reject_writes` 里逐形钉), 走 g++/dcc 交叉口径。
//
// 覆盖的读写组合:
//  * 所指 const、指针可写 (`p = &y` / `*p` 读);
//  * 对象 const、所指可写 (`*q = 7` 经由解引用, 指针本身不动);
//  * 两层都 const 的只读;
//  * 后缀拼写 `int const` 与逗号声明符里**非 const 的那一个**;
//  * 类成员的 `int *const q` / `const int *p`: 构造里初始化, 成员函数里解引用写/读;
//  * 全局与静态局部各一形 (全局路径与局部路径是两条解析入口)。
#include <cstdio>

struct Box {
  int *const q;
  const int *p;
  Box(int *q0, const int *p0) : q(q0), p(p0) {}
  int peek() const { return *q + *p; }
};

static int gv = 10;
static const int *gp = &gv;       // 所指 const, 指针本身可写
static char *const gq = nullptr;  // 对象 const, 初始化后只读

int main() {
  int x = 1;
  int y = 2;

  // ---- 1. 所指 const、指针本身可写 ----
  const int *p = &x;
  p = &y;
  int v1 = *p;  // 2

  // ---- 2. 对象 const、所指可写 (只经解引用写) ----
  int *const q = &x;
  *q = 7;
  int v2 = *q;  // 7

  // ---- 3. 两层都 const: 只读 ----
  const int *const r = &y;
  int v3 = *r;  // 2

  // ---- 4. 后缀 const 拼写 `int const` 的读 ----
  int const z = 3;
  int v4 = z * 2;  // 6

  // ---- 5. 逗号声明符: 第一个对象 const, 第二个不是, 后者照旧可写 ----
  char *const a = nullptr, *b = nullptr;
  b = a;
  bool v5 = (b == a);

  // ---- 6. 成员的 const 指针/所指 const: 解引用写与读 ----
  Box box(&x, &y);
  *box.q = 9;
  int v6 = box.peek();  // 9 + 2 = 11

  // ---- 7. 全局与静态局部 ----
  gp = &gv;             // 全局所指 const, 指针可写
  int v7 = *gp;         // 10
  static int *const sp = &gv;
  *sp = 20;             // 静态 const 指针的解引用写
  bool v8 = (gq == nullptr);

  printf("%d %d %d %d %d %d %d %d %d\n", v1, v2, v3, v4, int(v5), v6, v7, gv,
         int(v8));
  return 0;
}
