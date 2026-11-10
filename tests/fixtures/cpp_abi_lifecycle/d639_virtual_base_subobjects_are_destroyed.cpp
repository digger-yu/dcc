// D639/D640 交叉夹具（g++ 逐值）—— 虚基类子对象必须被销毁一次，`delete` 释放的必须是分配起点。
//
// `D639`（析构收尾那一格）：`lower_dtor_epilogue` 按 ABI 的 `dtor_order` 逆序收尾
// 「成员 → 非虚基 → 虚基」，前两支有实现，第三支过去直接
// `Unsupported("virtual base destructor")` —— 整格硬拒。于是它被三道**代理豁免**绕开：
// 隐式析构不合成、自动量不发析构调用、`delete` 不发析构。三道一起把「虚基子对象
// 的析构」这一格做没了，而且不响：修前实测 `S2/S5 : virtual P` 一族交
// `… 0 0 1 … end 2`，g++ 交 `… d2 … d5 end 4`（少两条析构、计数少 2）。
// 三道豁免全部作废（「要不要析构」只问 `class_needs_destruction` 一座），收尾按
// vbtable 运行期读子对象地址 —— 与静态上转型**共用同一份算法**
// (`lower_vbase_adjust_operand`)。D1 (`_dtor_complete`) 销毁虚基，D2 (`_dtor_base`)
// 不销毁 ([class.dtor]/9)：两者共享同一份 HIR body，唯一的区分是入口名。
//
// `D640`（`delete` 释放那一格）：多态点型经 vtable 析构槽虚派发，传进去的 `this` 是
// **子对象**地址，而 `operator delete` 必须拿到分配起点。修前把子对象指针直接交出去
// （实测 `delete (A*) new B` 先打印 `~A 7`，随后 `free(): invalid size` 中止 rc=134）。
// offset_to_top 恒在 address point 前一格（typeinfo 在 -8、offset_to_top 在 -16），
// 且必须在析构**之前**回推：析构体入口会把自己的 vptr 改写成基类的，之后再读拿到的是
// 另一张表。
//
// 反向件（不许发过头）：
//  • 平凡可析构的虚基（`N`）没有析构实体 ⇒ 一条 `_dtor_base` 调用都不发（那是链接期
//    undefined），`q=7` 那一行只证明「跳过而不炸」；
//  • D2 不许销毁虚基：`E` 自带析构，虚基 `A` 只由它的 D1 毁一次 —— `dA5` 只出现一枚；
//  • 同一枚子对象只有一个地址：`q->a`（经 vbtable 读的上转型）与 `z.a`（成员路径）同值。
//
// 本夹具不写间接虚基那一形：`D : B`、`B : virtual A` 且链上无虚函数时，同一枚子对象在
// 布局层有三个不同偏移（vbtable / 成员访问 / 上转型），收尾跟着上转型一起错 —— 那是
// `D641`，按实测另立，不塞进本条。
//
// 观察值 (g++ 15 `-std=c++14` 与 `-std=c++17` 两份真值逐字节相同；dcc 同值)：
//   cA cB b=7 dA5 |         隐式析构的类也销毁虚基子对象 (D639)
//   cA cE e=14 5 dE dA5 |   自带析构的虚基类：修前在这一格硬拒；虚基只毁一次
//   cA cB dA5 dEnd |        `delete (A*) new B`：析构走虚槽，释放完整对象 (D640)
//   cQ q=7 |                平凡可析构的虚基：一条析构都不发
#include <cstdio>

struct A {
  int a;
  A (): a (5) { printf ("cA "); }
  virtual ~A () { printf ("dA%d ", a); }
};

struct B : virtual A {
  int b;
  B (): b (2) { printf ("cB "); }
};

struct E : virtual A {
  int e;
  E (): e (9) { printf ("cE "); }
  ~E () { printf ("dE "); }
};

struct N {
  int n;
  N (): n (3) { }
};

struct Q : virtual N {
  int q;
  Q (): q (4) { printf ("cQ "); }
};

int main () {
  {
    B x;
    printf ("b=%d ", x.a + x.b);
  }
  {
    E z;
    A *q = &z;
    printf ("e=%d %d ", z.a + z.e, q->a);
  }
  {
    A *p = new B ();
    delete p;
    printf ("dEnd ");
  }
  {
    Q w;
    printf ("q=%d ", w.q + w.n);
  }
  return 0;
}
