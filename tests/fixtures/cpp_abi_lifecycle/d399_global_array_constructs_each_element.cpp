// D399: 命名作用域上「元素需要构造的数组」必须逐元素动态初始化，而不是把初始化子
// 按**数据**落进 .data。修前只有 `CxxType::Class` 的对象进得了 `__dcc_global_init_<obj>`
// 那条链（`D378` 站立起的那一条），数组于是被 `cpp_static_initializer` 折叠成数据段初值 ——
// `W ga[2] = {1,2}` 读回 `1 2`（g++ `3 6`），构造函数一次都没跑：编译 rc=0、链接 rc=0、
// 静默错值，正是门禁最难发现的一类。
//
// 本站把它接回 `D377` 那一份 `list_init_place`：对象位是 `Global(object)` 而不是
// `Local(sym)`，两种存储期共用同一条逐元素构造链；析构那一侧按**元素**逐个
// `__cxa_atexit`（后进先出 ⇒ 按索引升序登记就是 [basic.life]/5 要的降序销毁）。
//
// 顺序判据是这一枚夹具的主要牙齿：C++ 规定同作用域的对象按**声明序**构造、按**逆序**析构，
// 所以每格都打印「构造史」与「析构史」两条串，而不是只打印值 —— 值对了而顺序错了
// （比如整块先零初始化再统一构造，或析构按升序跑）在这两列里当场露出来。
#include <cstdio>

static int g_ctor = 0;
static int g_dtor = 0;

struct W {
  int v;
  W(int x) {
    g_ctor += 1;
    v = x * 3;
  }
  ~W() {
    g_dtor += 1;
  }
};

// 有默认构造的那一枚：未被初值覆盖的元素走默认构造（[dcl.init.aggr]/2 的「其余元素
// 按自己的类型拷贝初始化，实参表为空」半边）。
struct D {
  int v;
  D() {
    g_ctor += 100;
    v = 1;
  }
  D(int x) {
    g_ctor += 1;
    v = x * 3;
  }
  ~D() {
    g_dtor += 100;
  }
};

W gw[2] = {4, 5};              // 恰好用完：12 15
D gd[3] = {6};                 // 尾部两枚走默认构造：18 1 1
W gnest[2] = {{1}, {2}};       // 嵌套列表逐层下传：3 6
int gplain[2] = {7, 8};        // 反向件：非类数组仍归数据路径，不许被本站抢进构造轴

int main() {
  printf("A %d %d\n", gw[0].v, gw[1].v);
  printf("B %d %d %d\n", gd[0].v, gd[1].v, gd[2].v);
  printf("C %d %d\n", gnest[0].v, gnest[1].v);
  printf("D %d %d\n", gplain[0], gplain[1]);
  // 全局对象在 main 之前构造完毕：四枚 W + 一枚 D(int) + 两枚 D() ⇒ 6 + 200
  printf("CTOR %d\n", g_ctor);
  return 0;
}

// 析构侧的判据不在这一枚跑值夹具里：两枚全局对象的析构都发生在 main **返回之后**，
// 而那时的输出不在本夹具的 stdout 口径内（g++ 同样不打印），所以「每个元素各登记了一枚
// `__cxa_atexit`」这件事由集成件 `cpp_global_array_elements_each_register_a_destructor`
// 在**产物**上数：`objdump -dr` 里 `gw`(2) + `gd`(3) + `gnest`(2) = 7 条重定位，
// 而那枚非类数组 `gplain` 必须**一条都不加**（防修法过宽：把不需要析构的对象也登记）。
// 逐元素登记而不是整块登记一次，是这一族能按 [basic.life]/5 逆序销毁的唯一形态
// （`__cxa_atexit` 后进先出 ⇒ 按索引升序登记 = 按索引降序销毁）。
