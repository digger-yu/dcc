// D402 / D403: 块作用域 `static` 上「元素需要构造的数组」必须在 **guard 分支之内**逐元素
// 构造，并把每个元素的析构逐个登记到退出链上。
//
// 修前这一形有两条路，都静默交出错值（`D399` 站把它抬成响亮拒绝，实现另登本站）：
//   * 常量形状那一条把初值**按数据**落进 .data —— `static W a[2] = {1,2}` 读回 `1 2`
//     （g++ `3 6`），构造函数一次都没跑；
//   * guard 那一条只会发**一条标量 `Store`**（聚合「一条 Store 写不完」是 D323 钉过的红线）。
// 而析构那一侧更早就缺着（`D403`）：块作用域 `static` 的**单个类对象**也只发构造、
// 不登记析构 —— 实测 g++ 打 `~S 6` 而 dcc 产物里 `__cxa_atexit` 计数 0，对象留在静态存储里。
//
// 本站把两种形状合流到同一份实现：构造交回 `D377` 的 `list_init_place`（命名作用域由
// `D399` 接上同一条链），析构登记交回 `build_atexit_registration`（单对象一枚、逐元素各一枚）。
// 三条判据因此都是这一枚夹具的牙齿，而不只是「值对上了」：
//   1. **首次控制进入才构造** ([stmt.dcl]/4)：`never()` 从未被调用 ⇒ 它里面的数组一个字节
//      都不该构造，`CTOR` 那一列因此分辨得开「guard 之下构造」与「程序启动就构造」；
//   2. **只构造一次**：同一函数调两次，构造史不变；
//   3. **逐元素逆序销毁**：析构史按元素索引**降序**打印（`__cxa_atexit` 后进先出，
//      登记按升序 ⇒ 销毁降序），而对象之间也是后构造的先销毁。
#include <cstdio>

static int g_ctor = 0;
// 「活着的对象数」：构造函数 +1，析构函数 -1。这一列把「块作用域 `static` 的对象在
// 作用域末尾被销毁」这一族变成**值**而不是行数 —— [basic.stc.static]/1 要它活到退出，
// 所以 `main` 里那一列必须是 3（修前每次调用都在块末销毁一次 ⇒ 少一甚至少更多）。
static int g_live = 0;

struct D {
  int v;
  int tag;
  D() : v(1), tag(-1) {
    g_ctor += 1;
    printf("ctor D def\n");
  }
  D(int x) : v(x * 3), tag(x) {
    g_ctor += 1;
    printf("ctor D %d\n", x);
  }
  ~D() { printf("dtor D %d\n", tag); }
};

struct W {
  int v;
  W(int x) : v(x * 3) {
    g_ctor += 1;
    g_live += 1;
    printf("ctor W %d\n", x);
  }
  ~W() {
    g_live -= 1;
    printf("dtor W %d\n", v);
  }
};

struct P {
  int a;
  int b;
};

// A 组：三元素数组只给了一个初始化子 ⇒ 尾部两枚走**默认构造**（[dcl.init.aggr]/2 的
// 「其余元素按自己的类型拷贝初始化，实参表为空」半边），不是补零。
D *arr3() {
  static D a[3] = {5};
  return a;
}

// B 组：嵌套列表逐层下传（`{{1},{2}}` 的每一层都是它自己那一格的拷贝初始化）。
W *nested() {
  static W b[2] = {{1}, {2}};
  return b;
}

// C 组：单个类对象（`D384` 那条轴）—— 构造照常，而本站给它补上了**一枚**析构登记。
W *one() {
  static W w = 7;
  return &w;
}

// D 组：从未被调用的函数里的静态数组。guard 语义要求「首次控制进入时才构造」，
// 所以这一组对 `CTOR` 列和析构史的贡献必须都是零 —— 把命名作用域那条 `.init_array`
// 路搬过来就会在这里露出来（程序启动就构造）。
W *never() {
  static W z[2] = {3, 4};
  return z;
}

// E 组反向件：非类数组仍归数据路径，本站不许把它拖进构造/登记轴。
int *plain() {
  static int p[3] = {7, 8, 9};
  return p;
}

int main() {
  D *a = arr3();
  printf("A %d %d %d\n", a[0].v, a[1].v, a[2].v);
  // 第二次调用：guard 已置位 ⇒ 构造史与值都不许再动。
  D *a2 = arr3();
  printf("A2 %d %d %d\n", a2[0].v, a2[1].v, a2[2].v);

  W *b = nested();
  printf("B %d %d\n", b[0].v, b[1].v);

  W *w = one();
  printf("C %d\n", w->v);
  // F 组：`one()` 再调一次。guard 已置位 ⇒ 不重新构造；而对象**不能**在第一次调用
  // 的末尾被销毁 —— [basic.stc.static]/1 要它活到退出。把「活着的 W 对象数」打印出来，
  // 这一族就从行数变成值：把静态对象当自动对象销毁一次，`LIVE` 就少一。
  // 此刻活着的 W = B 组 2 枚 + C 组 1 枚 = 3（D 组那枚从未构造）。
  W *w2 = one();
  printf("F %d %d\n", w2->v, (int)(w == w2));
  printf("LIVE %d\n", g_live);

  int *p = plain();
  printf("E %d %d %d\n", p[0], p[1], p[2]);

  // ctor 计数：A 组 3 枚（1 + 两枚默认）+ B 组 2 枚 + C 组 1 枚 = 6，D 组 0 枚。
  printf("CTOR %d\n", g_ctor);
  return 0;
}

// main 返回之后才跑的析构史也在本夹具的 stdout 口径内（g++ 同样打印）：
// 对象之间后构造的先销毁（C 的 `w` 最后构造 ⇒ 最先销毁），每个数组内部按元素索引降序。
