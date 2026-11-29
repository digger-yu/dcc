// D134: `enum X : <整型 typedef 别名>` 的底层整数必须解析到别名的**具体**宽度, 而非
// 退化成默认 `signed int`（静默错值类, 红线优先）。
//
// 现场: `src/cpp/sema.rs` `type_name_to_cxx_type` 具名分支过去**只认 Class 符号**,
// 于是 `typedef unsigned char u8; enum EA : u8 {..};` 里底层名 `u8` 落
// `Err("unknown type name")` → `enum_underlying_type` 回退 `Integer{32, signed}`。
// 结果 `sizeof(EA)` 与字段布局被错折成 4 字节 signed（真值 1 字节 unsigned），且**不报
// 任何错** —— 正是本站最高红线「零静默错值」。修法: 具名分支补 `TypeAlias` 解析臂,
// 返回其 `.ty`（pass2 `convert_type` 折叠出的具体宽度, 单一真源）。
//
// 观察点（每个都足以单独咬住「退化 4 字节 int」）:
//  - d14_1..4: 四种底层别名（u8/i16/u64/myint）→ sizeof 1/2/8/4（退化时全是 4）。
//  - d14_5:    {EA e; u8 tail;} → sizeof=2（枚举退化成 int 时=8）。
//  - d14_6:    同上 offsetof(tail)=1（退化时=4）。
//  - d14_7:    枚举量按底层往返赋值读出（A1=1、tail=200）。
// 全部与 g++ -std=c++17 逐值一致。
#include <cstdio>

typedef unsigned char u8;
typedef signed short  i16;
typedef unsigned long u64;
typedef int           myint;

enum EA : u8    { A0, A1 };
enum EB : i16   { B0, B1 };
enum EC : u64   { C0, C1 };
enum ED : myint { D0, D1 };

// 具名枚举作数据成员: 底层宽度决定聚合尺寸与后续成员偏移。
struct Holder {
    EA   e;
    u8   tail;
};

int main() {
    printf("d14_1=%d\n", (int)sizeof(EA));
    printf("d14_2=%d\n", (int)sizeof(EB));
    printf("d14_3=%d\n", (int)sizeof(EC));
    printf("d14_4=%d\n", (int)sizeof(ED));
    printf("d14_5=%d\n", (int)sizeof(Holder));
    printf("d14_6=%d\n", (int)__builtin_offsetof(Holder, tail));
    Holder h;
    h.e = A1;
    h.tail = 200;
    printf("d14_7=%d %d\n", (int)h.e, (int)h.tail);
    return 0;
}
