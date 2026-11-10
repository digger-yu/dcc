// D358: `alignof` / GNU `__alignof__` 在 C++ 前端**根本没有解析臂**，于是任何用它写的
// `static_assert` 整条语句降级 `OpaqueStmt`。
//
// 起点是 `D355` 站之后 GCC 生成器组件的 top-1（`--component=generator` 实测 26 枚失败里
// **12 枚**的第一条错误同文）：
// ```
// unsupported statement kind: OpaqueStmt(" (alignof (vec_stdlayout) == alignof (vec), \"\");\n  return")
// ```
// 原文 `gcc/vec.h:1391-1392`（`vec_base<T,A,vl_embed>::embedded_size` 的布局自检）：
// ```cpp
//   static_assert (sizeof (vec_stdlayout) == sizeof (vec), "");
//   static_assert (alignof (vec_stdlayout) == alignof (vec), "");
// ```
// 上一行一直是绿的、只有这一行红 —— 根因不在 `static_assert`，而在**词法器认得这枚关键字、
// 表达式解析器没有对应的臂**（`src/cpp/lexer.rs` 早把 `alignof`/`_Alignof`/`__alignof`/
// `__alignof__` 统一成 `TokKind::KwAlignof`，C 前端 `src/parser.rs` 有消费点，C++ 前端没有），
// 所以 `return __alignof__ (U);` 这种非 `static_assert` 的用法同样崩，症状只是那条墙在
// `static_assert` 上被踩到。
//
// 修法：**与 `sizeof` 共用同一条实参文法**（括号里可能是 type-id 也可能是表达式，二义判定
// 也共用 M54 那份「先按类型试、不吃 `)` 就回滚按表达式」的机器），只在产出的节点上分岔
// （`sizeor_align`）—— 本文件的 sizeof 判据已经有过「十几处同一句话的抄本」的账（`D342`），
// 不再加第二份。真值分三层，各层只问自己那一处真源：
//   * **形状**（标量/指针/数组/引用/复数）：`cpp_const_eval::alignof_mangle_type_with`，
//     与 parse 期、链接期同表；
//   * **类**：布局层 `ClassAbi::align`（`IrLowerer::align_of_cxx_type`）—— 与尺寸一样，
//     这里不立第二张宽度表；
//   * **求值**：sema 把 `alignof` 当场折成字面量（结果是编译期常量），不新增
//     `HirExprKind::AlignOf` 那种「发射期再算一次」的第二真源。
// 三条与尺寸**不能互相代替**的形状，逐条实测过 g++：引用的对齐是**所指类型**的对齐
// （[expr.alignof]/3，`alignof(int&)` = 4，而引用对象作字段占 8 是布局层另一件事）、
// `_Complex T` 的对齐是内型的对齐（`_Complex long double` 尺寸 32 而对齐 16）、
// 数组层取元素对齐（`alignof(int[4])` = 4 不是 16）。
//
// 判据（§5：双向 + 自己 printf 出全部观察值）：形状 1 复现 GCC 的那两条 `static_assert`
// （局部 struct + typedef + 布局自检），并且**断言真的被检查** —— 假条件会被拒
// （反向件第 1 形）。其余形状钉 `alignof` 的四类落点：模板形参（单态化必须代入 `T`，
// 漏了就只能折不出）、数组边界、全局 const 初值、运行期表达式；值全部由 g++ 现场对照。
//
// 形状 8 用 `alignas(32)` 的**字段**形而不是 `struct X { char c; } __attribute__((aligned(32)));`
// 或 `struct alignas(32) X { char c; };`：后两形（属性贴在类定义尾、`alignas` 贴在类定义头）
// 本站实测**都**在本机降级成 `unsupported opaque declaration`，与 `alignof` 无关（`D256` 那站
// 只把 `alignas` 接在**字段**上），把它们塞进本夹具只会让门禁红在无关的轴上。
//
// 本站刻意**不收**的一形（登记为 `D359`）：`alignof (int[4])` / `sizeof (int[4])` 这种
// **数组 type-id**。实测两者同红 ⇒ 缺口在 `sizeof` 那侧早已存在（M54 那条「类型解析成功
// 且正好吃到 `)`」的判据对 `int[4]` 折不出），不是本站引入；全树统计显示 GCC 用的
// `sizeof (name[0])` 367 处全是**表达式**形（下标），没有数组 type-id 形，因此不在本站修。
#include <cstdio>
#include <cstddef>

// 形状 1: GCC `vec.h` 的布局自检 —— 局部 struct + typedef + 两条 static_assert。
struct payload {
    char tag;
    double value;
};

struct wide {
    long double ld;
};

struct holder { char c; alignas(32) char buf[4]; };

class layout_probe {
  public:
    static int probe() {
        static_assert(__alignof__(payload) == 8, "payload alignment");
        static_assert(alignof(wide) == 16, "long double struct alignment");
        static_assert(alignof(char) == 1, "char alignment");
        return (int)alignof(payload) + (int)alignof(wide);
    }
};

// 形状 2: 模板形参 —— 单态化必须把 `alignof(T)` 里的 `T` 代进去。
template<typename T>
struct align_of {
    static int value() { return (int)alignof(T); }
};

// 形状 3: 数组边界（编译期常量当维度）。
int slot_array[__alignof__(long double)];

// 形状 4: 全局 const 初值（链接期折叠那一条路）。
const unsigned long slot_align = alignof(wide);

int main() {
    printf("P %d\n", layout_probe::probe());
    printf("T %d %d %d %d\n",
           align_of<char>::value(),
           align_of<int>::value(),
           align_of<long double>::value(),
           align_of<payload>::value());

    int n = (int)(sizeof(slot_array) / sizeof(slot_array[0]));
    printf("A %d %lu\n", n, slot_align);

    // 形状 5: 运行期表达式（`alignof` 的实参是不求值操作数）
    payload p;
    printf("E %d %d\n", (int)__alignof__(p), (int)alignof(p));

    // 形状 6: 引用形参取所指类型的对齐（[expr.alignof]/3），与「引用对象占 8 字节」不同事
    int x = 0;
    int &rx = x;
    printf("R %d\n", (int)alignof(rx));

    // 形状 7（**本站不收**，登记为 `D359`）：数组 type-id `alignof(int[4])` 走不通 ——
    // M54 那条「类型解析成功且正好吃到 `)`」的判据对 `int[4]` 折不出，`sizeof(int[4])`
    // 同红（预存在，非本站引入）。这里改用**变量**的数组形来钉同一事实：
    // 数组的对齐是元素的对齐（`alignof(ai)` = alignof(int) = 4）。
    int ai[4];
    printf("Y %d\n", (int)alignof(ai));

    // 形状 8: 空类 1、union 取最大字段对齐、带 alignas 字段的类取那条对齐要求
    // （这一形同时证明 `alignof` 的**类**那一格问的是布局层 `ClassAbi::align`，
    // 而不是「尺寸表再抄一遍」：alignas 只进布局表。）
    struct empty {};
    union big { char c[9]; long l; };
    printf("U %d %d\n", (int)alignof(empty), (int)alignof(big));
    printf("G %d %d\n", (int)alignof(holder), (int)sizeof(holder));
    return 0;
}
