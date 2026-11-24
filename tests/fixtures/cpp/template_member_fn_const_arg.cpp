// 成员函数模板 `T &` 形参绑 const 成员 (GCC `inchash.h:117` + `genoutput.cc:597`)。
//
// `op_info` 是 `const operand_data *` 时, `op_info->mode` 是 `const machine_mode`
// 左值。按 [temp.deduct.call]/3, `T` 必须吃掉实参对象的顶层 cv —— 即
// `T = const machine_mode`, 注入的特化形参才是 `const machine_mode &`。
// 旧实现按「可行性口径」取实参类型 (丢掉顶层 cv), 推成 `T = machine_mode`,
// 注入 `machine_mode &`, sema 只能报
// `binding reference of type 'machine_mode &' to 'const machine_mode' discards
// qualifiers`。

namespace inchash
{
struct hash
{
  unsigned long val;
  void add (const void *data, unsigned long len) { val += len; }
  template <class T> void add_object (T &obj) { add (&obj, sizeof (T)); }
};
}

enum machine_mode { MODE_A, MODE_B };

struct operand_data
{
  machine_mode mode;
  int strict_low;
};

int main ()
{
  inchash::hash h;
  h.val = 0;
  const operand_data od = { MODE_B, 3 };
  /* const 左值成员: T 必须推成 const machine_mode。  */
  h.add_object (od.mode);
  /* 非 const 左值成员: 同一枚模板的另一个特化 (`T = machine_mode`)。  */
  operand_data mut = { MODE_A, 1 };
  h.add_object (mut.mode);
  return h.val == 2 * sizeof (machine_mode) ? 0 : 1;
}
