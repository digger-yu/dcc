// [dcl.attr]/1: attribute-specifier-seq 可以写在 tag 关键字与 tag 名之间 ——
// libstdc++ `<bits/std_function.h:85>` 的
// `union [[gnu::may_alias]] _Any_data { … }` 就是这一形.
//
// 修前 C++ 前端把这条定义判成 elaborated 类型, 整条降级成 `Opaque`,
// sema 报 `unsupported opaque declaration` (libcody 全族首错).
//
// 期望: 编译并运行成功, 退出码 0.

union [[gnu::may_alias]] AliasUnion
{
  int i;
  long l;
};

struct [[gnu::may_alias]] AliasStruct
{
  int v;
};

class [[gnu::visibility ("default")]] Visible
{
public:
  int w;
};

int
main ()
{
  AliasUnion u;
  u.i = 3;
  AliasStruct s;
  s.v = 4;
  Visible vis;
  vis.w = 5;
  return (u.i == 3 && s.v == 4 && vis.w == 5) ? 0 : 1;
}
