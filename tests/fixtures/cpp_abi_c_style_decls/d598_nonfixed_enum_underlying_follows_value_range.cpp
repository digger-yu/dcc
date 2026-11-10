// 缺陷 D598：[dcl.enum]/5 的**非固定底层类型**（不带 enum-base 的非 scoped 枚举）那一段
// 从来没建模。`D492` 立过「枚类型符号的 `ty` 是底层整数的唯一真源」——布局 (`abi_layout`
// 的 `Enum` 臂) 与位域存取 (`lower_ir` → codegen 的 `is_signed_int(f.ty)`) 都从它取——
// 而那一源对「没写 enum-base」的情况**无条件交 `int`**，于是：
//  * `struct U { enum E { q } v : 3; };` 写 5 读回 `-3`（g++ 读 5）——**静默错值**；
//  * `enum E { a = 0x100000000LL }` 该占 8 字节却占 4——**静默错布局**；
//  * `enum BigU { bu = 4294967295u }` 存成 `int` 后读回 `-1`，`bu > 0` 判假。
// GCC 的规则（本站逐形实测，g++ 15 -std=c++17 为 oracle）：枚举量**全非负** ⇒ 取装得下
// 最大值的**无符号**型（`{a=1,b=2}`、`{q}`、`{a=INT_MAX}`、空枚举体都是 `unsigned int`）；
// **有负值** ⇒ 取装得下 `[min,max]` 的**有符号**型；32 位装不下就加宽到 64 位
// （`{a=0x100000000LL}` 是无符号且 `sizeof` 变 8）。
//
// 修法（`sema.rs::nonfixed_enum_underlying` 一座真源 + `register_enum` 一处收口）：
// `register_enum` 把「求值」提到「登记枚类型符号」之前，再按三条分岔取底层整数——
// 写了 enum-base ⇒ 按**书写**（`F1`/`F2` 两形钉住「书写优先」）；
// scoped 且没写 ⇒ **固定的** `int`（[dcl.enum]/6，`S1` 钉住「值规则不许碰 scoped」）；
// 其余（非固定族）⇒ 按枚举量的值推。有一条初值折不出就**维持旧的 `int` 口径**（`G1`）：
// 按猜出来的值推符号性会把「响亮的不确定」变成「静默的错布局」，这条红线不动。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（值与 `sizeof` 逐行核对）。**为什么每形都配一枚
// 4 位位域**：非位域的枚举对象在 4 字节里存着，符号性看不出来；位域把「读回时按有符号还是
// 无符号扩展」这一位直接照出来，而 `sizeof` 把「底层宽度该不该加宽」照出来。
//
// 观察值 (g++ 15 -std=c++17 实测，dcc 输出与本文件逐字节一致):
//    bf_nonneg 8 4     全非负（隐式 0 起）⇒ 无符号：写 8 读 8（修前读 -8）
//    bf_neg -8 4       有负值 ⇒ 有符号：写 8 读 -8（修前后同，反向件）
//    bf_bigU 8 4       枚量本身就是 UINT_MAX ⇒ 无符号
//    bf_bigW 8 8       枚量要 33 位 ⇒ 无符号**且底层加宽**（修前 `sizeof` 是 4）
//    bf_anon 8 4       匿名枚举走同一条规则
//    bf_empty 8 4      空枚举体按 0 处理 ⇒ 无符号
//    val_bigU 1 4      非位域位点：`bu` 读回应等于 4294967295（修前存成 int 变 -1）
//    val_bigW 1 8      非位域位点：`bw` 读回应等于 2^32，且 `sizeof` 是 8
//    cmp_bigU 1        比较位点：`bu > 0` 在无符号下为真（修前 -1 > 0 为假）
//    cmp_neg 1         反向半边：有负值那一族仍按有符号比（`m1 == -1` 为真）
//    bf_scoped_no_base -8 4  反向半边：`enum class` 不写 enum-base 时底层固定 int
//                        ([dcl.enum]/6)，值规则不参与 —— 摘掉 scoped 那一臂就读回 8 而不是 -8
#include <cstdio>

enum AllNonNeg { n0 = 0, n1 = 1 };
enum WithNeg { m1 = -1, p1 = 1 };
enum BigU { bu = 4294967295u };
enum BigW { bw = 0x100000000LL };
enum Empty {};

struct BF { enum AllNonNeg v : 4; };
struct BFn { enum WithNeg v : 4; };
struct GBF { enum BigU v : 4; };
struct WBF { enum BigW v : 4; };
struct Abf { enum { q } v : 4; };
struct Ebf { enum Empty v : 4; };
struct SC { enum class S { a } v : 4; };   // 反向半边: scoped 不写 enum-base ⇒ 固定 int

int main () {
  BF bf; bf.v = (AllNonNeg) 8;
  printf ("bf_nonneg %d %zu\n", (int) bf.v, sizeof (BF));
  BFn bfn; bfn.v = (WithNeg) 8;
  printf ("bf_neg %d %zu\n", (int) bfn.v, sizeof (BFn));
  GBF g; g.v = (BigU) 8;
  printf ("bf_bigU %d %zu\n", (int) g.v, sizeof (GBF));
  WBF w; w.v = (BigW) 8;
  printf ("bf_bigW %d %zu\n", (int) w.v, sizeof (WBF));
  Abf a; a.v = (decltype(a.v)) 8;
  printf ("bf_anon %d %zu\n", (int) a.v, sizeof (Abf));
  Ebf e; e.v = (decltype(e.v)) 8;
  printf ("bf_empty %d %zu\n", (int) e.v, sizeof (Ebf));
  SC sc; sc.v = (decltype(sc.v)) 8;
  printf ("bf_scoped_no_base %d %zu\n", (int) sc.v, sizeof (SC));
  BigU g2 = bu;
  printf ("val_bigU %d %zu\n", (int) ((long) g2 == 4294967295L), sizeof (BigU));
  BigW g3 = bw;
  printf ("val_bigW %d %zu\n", (int) ((long long) g3 == 4294967296LL), sizeof (BigW));
  BigU g5 = bu;
  printf ("cmp_bigU %d\n", (int) (g5 > 0));
  WithNeg g6 = m1;
  printf ("cmp_neg %d\n", (int) (g6 == -1));
  return 0;
}
