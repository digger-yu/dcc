// 第 18 轮（续 10）：**不完整嵌套类**的类内前向声明。
//
// 真源是 GCC `gcc/timevar.h` 的 `class timer`：
//   :176  class named_items;                     // 嵌套类前向声明
//   :199  named_items *m_jit_client_items;       // 指针成员（不要求完整）
//   :201  friend class named_items;              // 友元（不要求完整）
// `named_items` 的完整定义只在 `timevar.cc` 里，本 TU 永远看不到。
//
// 修前两条独立的缺口：
//   1) `class Tag;` 不被当成前向声明（类内那条判据只认 `struct`/`union`），
//      落到成员变量的类型位置后在 `;` 处失败 ⇒ 整条降级 `Opaque`，sema 硬报
//      `unparsable class member declaration`；
//   2) 即便写成 `struct Tag;`，那条前向声明也只是被静默丢掉（没有登记成
//      **不完整嵌套类**），于是后面的裸名 `Tag *p;` 解析不到 —— 这正是
//      `c-family/c-lex.cc` / `c-family/c-pch.cc` 的首错
//      `unknown class type: named_items (使用点: timer)`。
// 判据：[dcl.type.elab]/1 —— 类体内的 elabored-type-specifier 只**声明**一枚
// 不完整的嵌套类；指针 / 引用 / friend 都不要求它完整，按值使用才要求
// （`incomplete_use` 那一支与 g++ 同样被拒，故不放进对照夹具）。
//
// `container` 那一组钉第 2 条的**另一个症状**：`struct elem;` 之后紧跟的
// 标识符（`elem *first;` 的 `elem`）曾被当成前一条声明的声明符名，合成出
// 一枚按值字段 `elem`。

class timer
{
public:
  class named_items;

private:
  named_items *m_jit_client_items;
  int m_pushes;

public:
  timer () : m_jit_client_items (0), m_pushes (0) {}

  int pushes () const { return m_pushes; }
  bool no_items () const { return m_jit_client_items == 0; }

  friend class named_items;
};

class container
{
public:
  struct elem;

  elem *first;
  int count;

  container () : first (0), count (0) {}
};

#include <stdio.h>

int main ()
{
  timer t;
  container c;

  /* 两条前向声明都不占空间：只剩一个指针 + 一个 int */
  printf ("%d %d\n", (int) sizeof (timer), (int) sizeof (container));
  printf ("%d %d %d %d\n", t.pushes (), t.no_items () ? 1 : 0,
	  c.first == 0, c.count);
  return 0;
}
