// D511 [expr.ass]/1: 整体赋值的结果是**左侧那枚 lvalue 对象**, 不是一枚值。
//
// 修前逐格实测 (每格单独一枚 TU, 免得前面的崩溃盖住后面的读数; dcc 一律 rc=0 且落 `.o`):
//   A (h.m = c).w            **SIGSEGV (core dumped)** + `warning[W1010]: member access on
//                            non-struct/union type`, 位置写着 `<hir>:1:1` —— 左侧是类别名
//                            对象 (字段 / 元素 / 解引用 / this) 时结果被 `Operand::Void` 冒充,
//                            使用点按 `int` 算地址。B/C/D/E/F/G/H/I 同轴 (基数与字段不同而已)。
//   N (g ()->m = c).w        **SIGSEGV**; 它钉的是「左侧只求址一次」: 若改用「把左侧再降
//                            一遍」冒充结果, `nc` 会变成 2 而不是 1。
//   K1/K2 类别名结果作实参    g++ `5 6` / dcc **`0 0`** (静默错值, 修前就在, 带一条 W1010)
//   L   按值 return 结果      g++ `3`    / dcc **`0`**    (同上)
//   M1  用它初始化一个对象    g++ `3 4`  / dcc **`0 0`**  (同上)
//   J   Q& re = (h.m = c)    修前是**响亮拒** (`address of non-addressable object`,
//                            即 `D515` 记的那一格)。本形状 (左侧是地址型对象) 随本站闭合;
//                            `D515` 只剩「左侧是具名局部」那一支 (`Q& re = (e = a);`),
//                            那一支今天仍拒, 本夹具不碰。
//
// 不动的对照格 (修前就对, 本站一条都不许动):
//   M2 行 = 局部类别名 `((a = b).w = 5)`: 那两支的结果今天已按对象本体交付 (D508 的
//        夹具 L 格同一形状), 换轨会把既有通过面无端卷进来。
//   O 行 = 用户 `operator=` 落在字段上: 那是重载决议那条轴, 与内建整体赋值无关。
//        两个实参之间无顺序, 直接写进同一条 `printf` 时两侧都能"对" (探针实测踩过),
//        所以这里先落一个序点再读。
#include <cstdio>

struct Q {
  int w;
  int v;
  Q (int x = 0, int y = 0) : w (x), v (y) { }
};

struct H { Q m; };
struct K { H k; };
struct R { Q m; int f (R x) { return (this->m = x.m).w; } };

Q c (3, 4);
H h;
K kk;

void by_value (Q q) { printf ("K1 %d %d\n", q.w, q.v); }
void by_ref (const Q &r) { printf ("K2 %d %d\n", r.w, r.v); }
Q take_out () { return (h.m = c); }

H h3;
int nc = 0;
H *g () { nc++; return &h3; }

struct Z { int w; Z (int x = 0) : w (x) { } Z &operator= (int x) { w = 42; return *this; } };
struct HH { Z m; };
HH hh;

int main () {
  printf ("A %d\n", (h.m = c).w);                                    // 全局对象的字段
  H hh2;
  printf ("B %d\n", (hh2.m = c).w);                                  // 自动存储对象
  H *ph = &h;
  printf ("C %d\n", (ph->m = c).w);                                  // 指针基数
  Q arr[2];
  printf ("D %d\n", (arr[0] = c).w);                                 // 数组元素
  printf ("E %d\n", (kk.k.m = c).w);                                  // 嵌套字段
  R r, s;
  s.m = Q (11, 12);
  printf ("F %d\n", r.f (s));                                         // this 基数
  Q b (5, 6);
  printf ("G %d %d\n", (h.m = b).w, (h.m = b).v);                     // 第二个字段
  int hw = ((h.m = c).w = 5);                                         // 结果作左值写穿
  printf ("H %d %d %d\n", hw, h.m.w, h.m.v);
  int r0 = (h.m = b).w;                                               // 存储确实发生了
  printf ("I %d %d %d\n", r0, h.m.w, h.m.v);
  Q &re = (h.m = c);                                                  // 引用绑到结果
  printf ("J %d %d\n", re.w, (&re == &h.m));
  re.w = 9;
  printf ("J2 %d\n", h.m.w);
  h.m = Q (1, 2);
  by_value (h.m = b);                                                 // 按值实参
  by_ref (h.m = b);                                                   // 引用实参
  printf ("L %d\n", take_out ().w);                                   // 按值返回
  Q t (0, 0);
  t = (h.m = c);
  printf ("M1 %d %d\n", t.w, t.v);
  Q q1 (1, 2);
  Q q2 (5, 6);
  ((q1 = q2).w = 5);
  printf ("M2 %d %d\n", q1.w, q1.v);                                  // 局部左侧: 不许动
  int x = (g ()->m = c).w;
  printf ("N %d %d\n", x, nc);                                        // 基数只求一次
  int ow = (hh.m = 7).w;                                              // 先落一个序点: 两个实参之间无顺序, 直接写进同一条 printf 时 g++ 与 dcc 都能"对" (本站探针实测踩过)
  printf ("O %d %d\n", ow, hh.m.w);
  return 0;
}
