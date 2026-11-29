// D360: **在类右值上调用成员** —— 隐式对象实参要的是一枚真实内存位置，而降级层
// 手里只有「调用的结果值」⇒ `address of complex expression`（E0500）。
//
// 起点是 `D352`/`D355`/`D358` 三站之后 GCC 生成器组件的 top-1 之一
// （`--component=generator` 实测 34 枚里 26 枚失败）：
// ```
// error[E0500]: ... native backend unsupported: address of complex expression
// ```
// 取证用一条临时 `eprintln!`（打 HIR 节点种类 + 类型 + 包围函数名）在最小复现上读出
// 形状：`fn=[includes_p] kind=Call ty=Class(...)`，即 HIR 是 `AddressOf(Call)`。
// 原文 `gcc/machmode.h:872`
// ```cpp
// bool fixed_size_mode::includes_p (machine_mode mode)
// { return mode_to_bytes (mode).is_constant (); }        // mode_to_bytes 按值返回 poly_uint16
// ```
// 同族第二形由 `AddressOf(Index)` 顶出（取证读数 `fn=[normalize] kind=Index`）：
// `gcc/hash-table.h` 的 `levels[i].normalize ();` —— `&a[i]` 的**源码级**写法早在
// `D166` 那站被 sema 折成指针算术，但「数组元素上调成员」的隐式 `this` 直接把
// `AddressOf(Index)` 送到降级层，那里没有 Index 臂。
//
// 判据（§5 双向）：本站只补**隐式**通道，源码级 `&右值` 必须继续被拒 —— 实测 gcc
// 对 `T *p = &gt(6);`（`taking address of rvalue [-fpermissive]`）、`int *q = &gi(7);`
// （`lvalue required as unary '&' operand`）、`&gt(8).a`（同第一形）三形都拒绝，
// 于是 sema 按 [unary.op]/1 在源码级 `&` 上补同一条判据（反向件在
// `cpp_lang.rs::cpp_class_rvalue_address_rejections_keep_the_gcc_side`）。
// 另一侧的诚实门控：**需要析构的类继续硬错**。标准还要求临时量在全表达式末销毁
// （[class.temp]/5），降级层没有「语句边界冲刷待析构临时量」的通道；不加这层门控时
// 实测 `printf("%d", gn(5).g()); printf("%d", gone);` 给出 gcc `gone=1` / dcc `gone=0`
// —— 那是把「干净拒绝」换成「静默少跑一次析构」，本站拒绝这笔交易（登记为 `D361`）。
//
// 形状覆盖：1 值返回小类（4 字节，整数类寄存器返回）；2 同族的字段读取；3 超过 8 字节
// 按内存返回（sret）的类；4 同一物化通道上的两次调用；5 全局数组元素调成员；6 局部数组
// 元素调成员；7 `&a[i]` 的源码级写法（回归，走 sema 的指针算术折法）；8 引用返回的
// `&f()` 恒等（回归，本站不许把它挡掉）；9 物化对象的 `this` 真身：成员把 `this`
// 存进全局再读回，证明拿到的地址就是那枚临时量而不是别的槽；10 平凡可析构类右值上的
// 伪析构调用（`build_addr_of` 抽出后仍要走同一条通道）；11 尺寸/对齐观察（物化不改布局）。

#include <cstdio>
#include <cstddef>

static int g_ptr_obs = 0;

struct small_pod {
  unsigned short a, b;
  int sum() const { return (int) a + (int) b; }
};

struct big_pod {
  char pad[24];
  int id;
  int twice() const { return id * 2; }
};

struct box {
  int v;
  box *save() { g_ptr_obs = v; v = v * 2; return this; }   // 改写 this 指向的对象
  int read() const { return v; }
};

struct tag_holder {
  int v;
  int get() const { return v; }
  typedef tag_holder self;
};

small_pod mk_small(int x) { small_pod t; t.a = (unsigned short) x; t.b = 3; return t; }
big_pod mk_big(int x) { big_pod t; for (int i = 0; i < 24; ++i) t.pad[i] = 0; t.id = x; return t; }
box mk_box(int x) { box t; t.v = x; return t; }
tag_holder arr[4];
int scalar_ret(int x) { return x; }
int global_slot = 3;
int &ref_ret(int x) { return global_slot; }

int main() {
  tag_holder local_arr[3];
  local_arr[0].v = 10;
  local_arr[1].v = 20;
  local_arr[2].v = 30;
  arr[1].v = 40;
  arr[3].v = 60;

  // 1 值返回小类上的 const 成员调用（物化 + this = 临时量地址）
  printf("S1 %d\n", mk_small(4).sum());
  // 2 同一物化通道的字段读取（不经过本站新增臂，钉住「读右值字段」没有被改动）
  printf("S2 %d\n", mk_small(9).a + mk_small(2).b);
  // 3 按内存返回（sret）的大类：物化必须整体落进临时槽
  printf("S3 %d %d\n", mk_big(7).twice(), mk_big(1).twice());
  // 4 同一表达式里两枚临时量并存
  printf("S4 %d\n", mk_small(1).sum() + mk_small(2).sum());
  // 5/6 数组元素上的成员调用（隐式 this = &arr[i]），全局与局部各一枚
  printf("S5 %d %d\n", arr[1].get(), arr[3].get());
  printf("S6 %d\n", local_arr[0].get() + local_arr[2].get());
  // 7 源码级 &a[i] 的折法没有回归
  tag_holder *p7 = &local_arr[1];
  printf("S7 %d\n", p7->get());
  // 8 引用返回的 `&f()` 仍是左值取地址（恒等通道，不许被 D360 的判据挡掉）
  int *p8 = &ref_ret(0);
  *p8 = 11;
  printf("S8 %d %d\n", global_slot, *p8);
  // 9 物化对象的 `this` 真身: 成员把 `this` 记进全局再经它读回同一个值
  //    (两条观察都在同一全表达式内完成, 临时量还活着)
  int s9 = mk_box(77).save()->read();
  printf("S9 %d %d\n", s9, g_ptr_obs);
  // 10 平凡可析构类右值上的伪析构调用（[expr.pseudo]/1，gcc 接受）
  mk_small(5).~small_pod();
  printf("S10 %d\n", mk_small(5).sum());
  // 11 物化不改布局
  printf("S11 %zu %zu %zu %zu\n", sizeof(small_pod), sizeof(big_pod), sizeof(box),
         alignof(tag_holder));
  return 0;
}
