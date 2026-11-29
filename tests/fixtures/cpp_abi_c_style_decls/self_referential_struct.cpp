// 缺陷 (libcpp probe: 硬 L0 阻塞——任何按值实例化自/互反指针 struct 的 TU
// 都在**编译期**栈溢出崩溃 SIGSEGV, 与是否 `#include <stdio.h>` 无关):
//
// lower_ir.rs 的 `lower_type` 对 `CxxType::Pointer(inner)` 无条件
// `lower_type(inner)` **内联展开所指 class**; 而 `CxxType::Class(id)` 走
// `lower_class_type` → `collect_flattened_fields` → `field_type_by_name` →
// `lower_type` 回到起点。链表 `struct Node { struct Node *next; }`、glibc
// `_IO_FILE` ↔ `_IO_marker` (互相经指针引用) 因此**无限互调 → 编译器自身
// 栈溢出崩溃** (`abort` / SIGSEGV)。`struct Node{struct Node*next;}` 一旦
// 按值实例化即触发, 是 pre-existing 的 L0 硬阻塞。
//
// 修法 (只断循环回边, 不动非回边的完整内联): `lower_class_type` 用
// thread_local `HashSet<ClassId>` 重入守卫, 对**正在展开中**的 class 返回
// **空字段占位** (`Type::Struct/Union(name, [], align, false)`) 断开递归。
// 依据: 按值循环在 C++ 本就不合法, 回边只会经指针到达; 指针只需 8 字节地址,
// 成员偏移由 sema 布局层 (`field_offset_in_class`) 在访问点直接查, 不依赖此处
// 内联字段。首个 (非回边) 展开仍**完整内联**, 不影响 RTTI / typeinfo 读取具名
// struct 的路径 (曾试过把 pointer 所指一律降级为 `Type::Named`, 结果 6 组
// cpp_abi 全回归——RTTI 依赖 inline struct——故回退为仅断回边)。
//
// 注: 本夹具刻意用**逐字段赋值**构造对象 (而非 `= {...}` 大括号初始化) ——
// local **aggregate 大括号初始化** (`struct S s = {1,2}`) 是 lower_init_list
// 只实现数组、对 struct 走 IndexStore 的**另一条独立预存在缺口**, 与 D22 的
// 编译期栈溢出正交, 不在本夹具范围。
//
// 本夹具覆盖 D22 真实修复面: 自反指针 struct (链表) 按值实例化 + `->next`
// arrow 遍历; 前向声明互反 struct (`A`↔`B` 各持对方指针); `sizeof`;
// `#include <stdio.h>` + `FILE *` (stdio 内部 `_IO_FILE`↔`_IO_marker` 循环)。
#include <cstdio>

// 1) 自反指针 struct (链表节点)。
struct Node {
  int v;
  struct Node *next;
};

// 2) 互反指针 struct (前向声明断开定义环)。
struct B;
struct A {
  struct B *b;
  int tag_a;
};
struct B {
  struct A *a;
  int tag_b;
};

int main() {
  // 链表: 三个节点栈上按值实例化 (逐字段赋值), 用 next 串起来, arrow 遍历求和。
  struct Node c; c.v = 3; c.next = 0;
  struct Node bNode; bNode.v = 2; bNode.next = &c;
  struct Node aNode; aNode.v = 1; aNode.next = &bNode;
  long sum = 0;
  for (struct Node *p = &aNode; p; p = p->next)
    sum += p->v;
  printf("sum=%ld\n", sum); // 1+2+3 = 6

  // 反向指针: aNode.next->v (经一次 deref)。
  printf("back=%d\n", aNode.next->v); // 2

  // sizeof: Node = int(4)+pad(4)+ptr(8) = 16; A/B 各含 ptr+int = 16。
  printf("szNode=%zu szA=%zu szB=%zu\n", sizeof(struct Node), sizeof(struct A),
         sizeof(struct B));

  // 互反 struct 经指针访问。
  struct B bb; struct A aa;
  bb.a = &aa; aa.b = &bb;
  aa.tag_a = 10; bb.tag_b = 20;
  printf("cross=%d %d\n", bb.a->tag_a, aa.b->tag_b); // 10 20

  // FILE 不透明指针 (声明 `FILE *` 即触发 stdio 内部 _IO_FILE↔_IO_marker 循环
  // 的按值 class 降级; 不用 stdin —— 其真值依赖 libc 初始化, 非确定)。
  FILE *f = 0;
  printf("fileIsNull=%d\n", f == 0); // 1 (仅强制 FILE 类型降级, 不 deref)

  return 0;
}
