// CC1 站 (GCC `gcc/attribs.h:373/387` 的真实形状):
//   static constexpr char mode_chars[5] = { '-', 'r', 'w', 'x', '^' };
//   ...
//   case mode_chars[access_none]: return access_none;
// case 标签是**类作用域 static constexpr 数组**的元素, 下标是嵌套枚举量。
// [class.static.data]/5: 带类内初值的静态成员数组与全局 const 数组同一种
// 编译期对象, 只是名字挂在类上; [basic.lookup.unqual]/8: 类外定义的成员函数
// 体里裸名先查本类作用域。修前两条都缺 ⇒ case 标签折不出常量 (硬错)。
#include <stdio.h>

struct attr_access
{
  enum access_mode
  {
    access_none,
    access_read_only,
    access_write_only,
    access_read_write,
    access_deferred
  };

  static constexpr char mode_chars[5] = { '-', 'r', 'w', 'x', '^' };

  static access_mode from_mode_char (char c);

  // 类体内 inline 定义 (同一类作用域, 不经类外定义那条通道)。
  static int inline_digit (char c)
  {
    switch (c)
      {
      case mode_chars[access_read_only]:
	return 1;
      case mode_chars[access_write_only]:
	return 2;
      }
    return 0;
  }
};

// 类外定义 (attribs.h 里的写法): 裸名 `mode_chars` 在这里是成员函数体里的
// 类作用域查找, 不是全局变量。
attr_access::access_mode
attr_access::from_mode_char (char c)
{
  switch (c)
    {
    case mode_chars[access_none]:
      return access_none;
    case mode_chars[access_read_only]:
      return access_read_only;
    case mode_chars[access_write_only]:
      return access_write_only;
    case mode_chars[access_read_write]:
      return access_read_write;
    case mode_chars[access_deferred]:
      return access_deferred;
    }
  return access_deferred;
}

int
main ()
{
  // case 标签的折叠值必须与 g++ 一致: '-'=0 r=1 w=2 x=3 ^=4。
  printf ("%d %d %d %d %d\n",
	  (int) attr_access::from_mode_char ('-'),
	  (int) attr_access::from_mode_char ('r'),
	  (int) attr_access::from_mode_char ('w'),
	  (int) attr_access::from_mode_char ('x'),
	  (int) attr_access::from_mode_char ('^'));
  // 未命中任何 case ⇒ 落到函数末尾的默认返回。
  printf ("%d\n", (int) attr_access::from_mode_char ('?'));
  // 同一个类在类体内定义的那条路。
  printf ("%d %d %d\n",
	  attr_access::inline_digit ('r'),
	  attr_access::inline_digit ('w'),
	  attr_access::inline_digit ('x'));
  return 0;
}
