// D78: 具名转换 (`const_cast` / `static_cast` / `reinterpret_cast` /
// `dynamic_cast`) 在文法上是 cast-expression，即 postfix-expression 的一种
// ([expr.static.cast]/[expr.const.cast])，其后必须能接 `->m` / `.m` / `[i]`。
//
// 真实触发点：`libcpp/line-map.cc:722` 的
//   `const_cast <line_map_ordinary *> (map)->included_from = from;`
// —— 此前 `parse_unary` 的四个具名转换分支提前 return，绕过了与 `typeid`
// 共用的那条后缀循环 (`parse_postfix_tail`)，`->included_from` 无处安放，
// 整条语句降级 `OpaqueStmt`，成为 `line-map` TU 的首错。
//
// 本夹具的判据不只是「编得过」：降级成 OpaqueStmt 是干净拒绝，而把
// `cast(...)->member = v` 接错层（例如后缀丢在 cast 之前、或写进错误的
// 对象）会产出**静默错值**，所以每个形状都写回再读回，与 g++ 逐值比对。
#include <cstdio>

struct S
{
  int x;
  int y;
};

struct Big
{
  int a[4];
};

struct Wrap
{
  S *p;
};

struct Base
{
  int tag;
  Base () : tag (0) {}
  virtual ~Base () {}
};

struct Derived : Base
{
  int payload;
  Derived () : Base (), payload (7) {}
};

int
main ()
{
  S s = { 1, 2 };
  const S *cs = &s;

  // 1) `->` 成员赋值：line-map.cc:722 的原形（两空格风格的 `<` 也覆盖到）。
  const_cast <S *> (cs)->x = 10;
  printf ("arrow_assign %d %d\n", s.x, s.y);

  // 2) `->` 成员读取：后缀链在表达式语境里同样必须成立。
  printf ("arrow_read %d\n", const_cast <S *> (cs)->y);

  // 3) 经成员指针的 `->` 链（基是 `const_cast` 的实参，两跳）。
  Wrap w = { &s };
  const_cast <S *> (w.p)->y = 20;
  printf ("chain_arrow_assign %d\n", s.y);

  // 4) `const_cast<T &>` 后接 `.` —— 引用形态的后缀。
  const S &cref = s;
  const_cast <S &> (cref).x = 30;
  printf ("ref_dot_assign %d\n", s.x);
  printf ("ref_dot_read %d\n", const_cast <S &> (cref).y);

  // 5) `reinterpret_cast` 后接 `[i]`：读与写。
  Big b = { { 1, 2, 3, 4 } };
  printf ("subscript_read %d\n", reinterpret_cast <int *> (&b)[2]);
  reinterpret_cast <int *> (&b)[1] = 22;
  printf ("subscript_assign %d %d\n", b.a[1], reinterpret_cast <int *> (&b)[1]);

  // 6) `static_cast` 后接 `->`（同一条后缀循环的另一个消费者）。
  S *ms = &s;
  printf ("static_arrow_read %d\n", static_cast <S *> (ms)->x);

  // 7) `dynamic_cast` 后接 `->`（运行时转换结果同样可后缀）。
  Derived d;
  Base *bp = &d;
  printf ("dynamic_arrow_read %d\n", dynamic_cast <Derived *> (bp)->payload);

  // 8) 回归护栏：括号形态 `(...)->m` 在本站之前就能编，行为不得改变。
  (const_cast <S *> (cs))->x = 44;
  printf ("paren_guard %d\n", s.x);

  // 9) 后缀链嵌进更大表达式（与二元、三目同处），确认降级的不只是整条语句。
  const S *two = &s;
  printf ("in_expr %d\n", const_cast <S *> (two)->x + const_cast <S &> (cref).y);
  printf ("in_cond %d\n", const_cast <S *> (two)->x == 44 ? 1 : 0);

  return 0;
}
