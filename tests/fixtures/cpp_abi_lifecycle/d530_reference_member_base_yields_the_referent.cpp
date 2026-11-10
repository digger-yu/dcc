// D530 [unary.op]/4 + [dcl.ref]/5: **「引用类型的成员访问」作左值基数时，地址那一圈要的是
// 被引用对象那一格，不是存放地址的那个槽**。`struct W { S& r; int t; }` 里 `r` 在 ABI 层就是
// 所指对象的地址：值那一圈 (`lower_member_object`，`D116` 的真源) 把槽读出来当基址，而地址那一圈
// (`lower_object_lvalue_addr` 的 `FieldAccess` 臂) 过去只会「递归取 `&w.r` = 基址 + 偏移」——
// 得到的是**槽自己的地址**。两圈分岔时八形静默错值 (两侧都 `rc=0`、无诊断，探针 `/tmp/d530` k01..k13)：
//   ++ w.r.b; 读 gs.b           g++ 3    dcc 2      (写落在槽上，对象纹丝不动)
//   w.r.b += 5                  g++ 7    dcc 2      同上
//   int v = ++ w.r.b            g++ 3/3  dcc 1/2    结果与内存两格一起错
//   int u = w.r.b ++            g++ 2/3  dcc 0/2    后缀形连旧值都读错
//   int* p = & w.r.b; *p += 5    g++ 7    dcc 2      ← 最坏的一形: 写进 `w` 内部那个槽
//   ref_set (w.r.b)             g++ 102  dcc 2      引用实参拿到的是槽的地址
//   printf ("%d", w.r.b); += 1   g++ 2/3  dcc 2/2    读对而写丢 (`D529` 那句「读对是最坏的一种坏」)
//   ref_set (w.r.b = 61)         g++ 161  dcc 61     ← `D525` 站为躲这一格立的界所挡住的交付面
// ⇒ 修法不是再补一道界，而是**把两份布局逻辑并成一份**：`lower_object_lvalue_addr` 的
//   `FieldAccess` 臂整体 delegate 给既有真源 `field_lvalue_addr` —— 引用那一支 (`D116` 的
//   「字段是引用时左值地址 = 把槽读出来」) 只在那里有，自己算偏移就漏。界 (`object_base_addr_seekable`
//   当年拒绝「引用类型的成员访问基数」) 随根一起删除，留着就是「问」比「做」保守。
//
// 本站不许动的对照格 (修前就对):
//   `w.r.b = 61` 纯赋值 (值那一圈本身是好的，`D525` 的交付面也在这格上)；
//   `show (w.r)` 把引用成员整个交出去 (`D116` 的账)；`w.r.a = 555` (`D511` 的整体赋值那一圈)；
//   `S& rr = w.r; rr.b += 5` —— 先把引用绑成具名变量再改，走的从来就是正确那一圈；
//   `gh.arr [1] += 5` —— 上一站 `D529` 的地址轨不许被本站打回。
// 本站**没有**闭合的一格：`& (flag ? w.r.b : w2.r.b)`（取址停在条件式前面）仍硬拒
// `address of complex expression` —— 那是 `lower_address_of` 的 `_` 臂缺条件式那一支，
// 与引用成员无关，记在 `D518`。
#include <cstdio>

struct S { int a; int b; };
struct W { S& r; int t; };
struct V { W& wv; };
struct HA { int arr[4]; };

S gs = {500, 2};
HA gh;

void ref_set(int& x) { x = x + 100; }
int show(S& s) { return s.a * 10 + s.b; }

int main() {
  W w = {gs, 7};
  // A: 前缀自增 —— 修前写落在槽上，对象一格没动。
  ++w.r.b;
  printf("A %d\n", gs.b);
  // B: 复合赋值。
  w.r.b += 5;
  printf("B %d\n", gs.b);
  // C: 结果与内存两格同时钉。
  int v = ++w.r.b;
  printf("C %d %d\n", v, gs.b);
  // D: 后缀自增 —— 旧值与新值。
  int u = w.r.b++;
  printf("D %d %d\n", u, gs.b);
  // E: 先读一次再改一次 (读一直是好的)。
  printf("E %d %d\n", w.r.b, gs.b);
  // F: 取址之后隔一枚指针写 —— 修前写进的是 `w` 内部那个槽。
  int* p = &w.r.b;
  *p += 5;
  printf("F %d\n", gs.b);
  // G: 引用形参实参拿到的是哪一格。
  ref_set(w.r.b);
  printf("G %d\n", gs.b);
  // H: `D525` 站被界挡住的那格交付面 —— 赋值结果本身。
  ref_set(w.r.b = 61);
  printf("H %d %d\n", gs.b, gs.a);
  // I: 纯赋值 (对照格，修前就对)。
  w.r.b = 77;
  printf("I %d\n", gs.b);
  // J: 整个引用成员交出去 (对照格)。
  printf("J %d\n", show(w.r));
  // K: 另一个字段上的整体赋值 (`D511` 那一圈)。
  w.r.a = 555;
  printf("K %d\n", gs.a);
  // L: 先绑成具名引用变量再改 (对照格)。
  S& rr = w.r;
  rr.b += 5;
  printf("L %d\n", gs.b);
  // M: 同一格两次取地址必须是同一枚地址 (`D521` 那条轴)。
  int* q1 = &w.r.b;
  int* q2 = &gs.b;
  printf("M %d\n", q1 == q2);
  // N: 两层引用成员链 (`v.wv.r` 再 `->b`)。
  V vv = {w};
  vv.wv.r.b += 1000;
  printf("N %d\n", gs.b);
  // O: 引用成员里的数组成员 (`D529` 的地址轨不许被本站打回)。
  gh.arr[1] += 5;
  printf("O %d\n", gh.arr[1]);
  // P: 前缀自增的结果直接再用一次。
  int t2 = (++w.r.b) + w.r.b;
  printf("P %d %d\n", t2, gs.b);
  // Q: 逗号式里的引用成员基数。
  int cq = (w.r.b += 2, w.r.b);
  printf("Q %d %d\n", cq, gs.b);
  return 0;
}
