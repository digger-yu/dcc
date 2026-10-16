// D126: 「经地址（解引用）对聚合做整体赋值」的全宽整对象拷贝 —— 静默错值 / 越界写类, 红线优先。
//
// 现场: `src/cpp/lower_ir.rs` `lower_assign` 的 `Dereference` / `UnaryOp{Deref}` 两支对
// `*dp = *sp` 发的是**不带宽度的单条 `InstKind::Store{e:ptr, src}`**; SSA→AST 重建经
// `src/ssa.rs::store_pointee_ty` 从地址操作数 `Ptr(聚合)` 还原点类型。旧实现把
// Struct/Union 一律降 `Void`、后端按 `Void` 回退固定 8 字节 —— 实测:
//   • 4 字节聚合 `*dp = *sp` → 8 字节越界写坏紧邻对象 (`arr[1]` 被清成 0, g++ `42 222`);
//   • 16 字节聚合 `*dp = *sp` → 静默欠拷只剩前 8 字节 (`11 22 0 0`, g++ `11 22 33 44`)。
// 两者都**不报错** —— 正是最高红线。
//
// 修法 (保型而非降 Void, 非门控拒绝): `store_pointee_ty` **原样保留** `Struct`/`Union`
// pointee → 后端据 `Deref{ty: 聚合}` 按**真实尺寸**选 store: >8 走既有「按值整体拷贝」
// (rep movsb) 路径逐字节搬运 (与 C 的 `*dp = *sp` 大结构体同一发射体); 1/2/4/8 走标量
// store 阶梯的**同宽精确**写。宽度信息本就存于地址操作数 `Ptr(聚合)` 里, 只是旧实现
// 主动丢弃。之所以**不**沿用 D125 式尺寸门控: 门控把 libcpp 的 charset/directives/
// files/macro (经 `*dp=*sp` 拷 16/80 字节聚合) 由「静默欠拷但能编译」挡成干净拒绝 =
// probe 能力回归 (§0.3 D126)。
//
// **精确边界 (勿夸大)**: 尺寸 ∉ {1,2,4,8} 且 ≤8 的奇数字节聚合 (packed 的 3/5/6/7 字节)
// 仍会落后端标量阶梯的 `_ => 8 字节` 分支而**越界** —— 那是 codegen 层 (`dispatch.rs` 的
// `is_deref_aggregate` 阈值 `size()>8`) 的独立根因、C 路径同样命中、先于本站, 另登记
// **§0.3 D136**, 不在本夹具覆盖内 (下方观察点都是 ∈{4,8,16} 的可精确发射尺寸)。
//
// 观察点 (全部与 g++ -std=c++17 逐值一致):
//  - d16_1: 8 字节聚合经指针整体赋值 (`*dp = src`, src 为 `const P&`), 写穿正确、恰覆盖 arr[0]。
//  - d16_2: **16 字节聚合经指针整体赋值** (`*dp = *sp`, 旧静默欠拷 → 现全宽), 两字段全对、canary 完好。
//  - d16_3: **4 字节聚合经指针整体赋值** (`*dp = *sp`, 旧 8 字节越界写坏 arr[1] → 现严格 4 字节), canary 完好。
//  - d16_4: 16 字节经数组元素 (`arr[0]=bsrc`, IndexStore 带 ty) 与经字段 (`o.sub=bsrc`,
//    MemberStore 带 ty) 的既有全宽锚点 —— 证明修法未波及已成立的整对象拷贝路径。
#include <cstdio>
using std::printf;

struct P { int a; int b; };      // 8 字节 == 一个指针宽度
struct S4 { int a; };            // 4 字节 (< 指针宽度, 旧实现会 8 字节越界)
struct Big { long x; long y; };  // 16 字节 (> 指针宽度, 旧实现静默欠拷)
struct Outer { Big sub; long tail; };

// 8 字节经指针整体赋值 (走 Dereference 支)。
void by_ptr (P *dp, const P &src) { *dp = src; }
// 16 字节经指针整体赋值 (`*dp = *sp`, 两侧都是解引用) —— D126 全宽锚点。
void by_ptr_16 (Big *dp, Big *sp) { *dp = *sp; }
// 4 字节经指针整体赋值 —— D126 不越界锚点 (紧邻 canary 必须原样保留)。
void by_ptr_4 (S4 *dp, S4 *sp) { *dp = *sp; }

int main() {
    // d16_1: 8 字节经地址整对象拷贝, 逐字节写穿, 恰好覆盖 arr[0] 不碰 arr[1]。
    P arr[2]; arr[0].a = 0; arr[0].b = 0; arr[1].a = 999; arr[1].b = 888;
    P s; s.a = 7; s.b = 8;
    by_ptr (&arr[0], s);
    printf("d16_1=%d %d | canary=%d %d\n", arr[0].a, arr[0].b, arr[1].a, arr[1].b);

    // d16_2: 16 字节经地址整对象拷贝 (全宽), 后 8 字节不再丢失, canary 不受污染。
    Big barr[2]; barr[0].x = 0; barr[0].y = 0; barr[1].x = 55; barr[1].y = 66;
    Big bsrc; bsrc.x = 11; bsrc.y = 22;
    by_ptr_16 (&barr[0], &bsrc);
    printf("d16_2=%ld %ld | canary=%ld %ld\n", barr[0].x, barr[0].y, barr[1].x, barr[1].y);

    // d16_3: 4 字节经地址整对象拷贝 (严格 4 字节, 不再越界), 紧邻 arr[1].a 保持 222。
    S4 sarr[2]; sarr[0].a = 0; sarr[1].a = 222;
    S4 s4src; s4src.a = 42;
    by_ptr_4 (&sarr[0], &s4src);
    printf("d16_3=%d | canary=%d\n", sarr[0].a, sarr[1].a);

    // d16_4: 既有全宽锚点 (不经 Deref 无宽度 Store): IndexStore / MemberStore 带 ty。
    Big iarr[2]; iarr[0].x = 0; iarr[0].y = 0; iarr[1].x = 55;
    iarr[0] = bsrc;
    printf("d16_4a=%ld %ld | canary=%ld\n", iarr[0].x, iarr[0].y, iarr[1].x);
    Outer o; o.sub.x = 0; o.sub.y = 0; o.tail = 777;
    o.sub = bsrc;
    printf("d16_4b=%ld %ld | tail=%ld\n", o.sub.x, o.sub.y, o.tail);
    return 0;
}
