// 第 18 轮（续 29）：`offsetof` 的 member-designator 所在的复合赋值语句
//
// [cmacro]/4：`offsetof (type, member-designator)` 的第二实参不是单个字段名，
// 而是 `identifier ( . identifier | [ constant-expression ] )*` 的序列。
// GCC `alloc-pool.h:271` 的 `size += offsetof (allocation_object, u.data);`
// 预处理后是 `size += __builtin_offsetof (allocation_object, u.data);`：
// dcc 的解析器只吃一个裸 Ident `u`，在 `.` 处报 Unexpected(")")，整条复合赋值
// 语句降级 OpaqueStmt（`c-family/c-format.cc` 首错）。
//
// 修后：member-designator 按 `.` 链整条读入，偏移逐段问布局字段表 —— 与
// `&o.f` 的成员寻址同一张展平字段表，两处不会各算一份而漂移。第二形把
// `alloc-pool.h` 的真实宿主也钉住：类型操作数是**类模板实例的嵌套类**
// （`base_pool_allocator<T>::allocation_object`），它在符号表里按 D301 的
// 扁平名登记，类型位置的裸短名要按 [temp.local]/1 解析回同一实体。
// 两编译器逐值相同（`8 0 8 8`，rc=0）。
#include <stdio.h>

struct allocation_object
{
  union
  {
    char data[1];
    char *align_p;
    long long align_i;
  } u;
};

template <typename TBlockAllocator>
class base_pool_allocator
{
  struct allocation_object
  {
    union
    {
      char data[1];
      char *align_p;
      long long align_i;
    } u;
  };

public:
  unsigned long
  initialize_size (unsigned long size)
  {
    size += __builtin_offsetof (allocation_object, u.data);
    return size;
  }
};

int
main ()
{
  unsigned long size = 8;
  size += __builtin_offsetof (allocation_object, u.data);
  unsigned long off = __builtin_offsetof (allocation_object, u.data);
  base_pool_allocator<int> pool;
  printf ("%lu %lu %lu %lu\n", size, off,
	  (unsigned long) sizeof (allocation_object),
	  pool.initialize_size (8));
  return 0;
}
