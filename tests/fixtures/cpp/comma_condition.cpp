// [stmt.cond]/1 + [stmt.switch]/1: `if` / `while` / `do` / `switch` 的条件文法
// 是 expression, 逗号运算符在其中合法。
//
// dcc 的三处条件解析此前都用 `parse_expr` (只到赋值层), 于是
// `while (fscanf (f, "%*[^@]"), buf[0] = '\0', fscanf (…) != -1)` 这种多步
// 逗号条件整条降级 OpaqueStmt —— 实测 `gcc/genhooks.cc` 的
// `read_attrs` 即此, 整个 genhooks.o 编不过。
int
comma_conditions (int n)
{
  int a = 0;
  int b = 0;

  while (a++, b++, a < n)
    ;

  if (a = n, a > 2)
    b = a;

  do
    a--;
  while (a--, b-- > 0);

  switch (a = 1, 1)
    {
    case 1:
      b = 2;
      break;
    default:
      break;
    }

  return a + b;
}
