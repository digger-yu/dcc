// D117 交叉夹具（g++ 逐值）—— 顶层具名枚举被**按模板锚点合成的实例类**先行引用时，
// 前向登记（`register_enums_deep`）必须给出与第二遍完整登记**逐值一致**的底层整数类型
// 与枚举量。这不是凑一个 enum 用例，而是本站根因在语料里的**第一现场**：
//
//   GCC `gcc/mem-stats-traits.h:25` 的 `enum mem_alloc_origin {...}` 是一个**无 namespace
//   包裹的全局普通 enum**；`gcc/hash-table.h:383` 的 `template<...> class hash_table` 用
//   它作构造函数默认实参 (`mem_alloc_origin origin = HASH_TABLE_ORIGIN`) 与成员类型。
//   native Step 0 把 `hash_table<...>` 连同其依赖 (std::pair/tree 链) 合成实例类，按
//   **最外层模板依赖锚点**排到 `all_decls` 很靠前的位置（实测 #130），而枚举声明本身排到
//   #4042 —— 第二遍 `build_decl` 处理那个实例类时 `convert_type("mem_alloc_origin")` 查不到
//   枚举止步。修法是在类/别名前向遍之后补一枚枚举**类型**的前向登记（镜像 D73/D99），
//   使实例类字段/默认实参在完整登记前就能解析成正确的底层整数。
//
// 本夹具逐值钉死修法的**红线**：前向登记出来的枚举，其 `sizeof`（底层宽度择路）与每个
// 枚举量的整数值，都必须与 g++ 完全一致 —— 若前向遍把底层类型算错（例如把默认 int 当成
// char，或把带显式底层类型的 enum 漏了底层），这里会以**静默错值**现形（而非干净拒绝）。
#include <cstdio>
using std::printf;

// 复刻 mem-stats-traits.h: 无显式底层类型 → 默认 int。
enum mem_alloc_origin {
    HASH_TABLE_ORIGIN,   // 0
    HASH_MAP_ORIGIN,     // 1
    HASH_SET_ORIGIN,     // 2
    VEC_ORIGIN,          // 3
    BITMAP_ORIGIN,       // 4
    GGC_ORIGIN,          // 5
    ALLOC_POOL_ORIGIN,   // 6
    MEM_ALLOC_ORIGIN_LENGTH  // 7
};

// 对照: 带**显式底层类型**的具名 enum（前向遍必须用同一 enum_underlying_type 折叠，
// 否则 sizeof 会错择 4 而不是 1）。
enum small_origin : unsigned char { SO_A, SO_B = 200 };

// 复刻 mem_location: 以 mem_alloc_origin 作成员 + ctor 形参 + 拷贝 ctor。
struct mem_location {
    mem_location() : m_filename(nullptr), m_line(0), m_origin(HASH_TABLE_ORIGIN), m_ggc(false) {}
    mem_location(mem_alloc_origin origin, bool ggc, const char* filename, int line)
        : m_filename(filename), m_line(line), m_origin(origin), m_ggc(ggc) {}
    mem_location(const mem_location& other)
        : m_filename(other.m_filename), m_line(other.m_line),
          m_origin(other.m_origin), m_ggc(other.m_ggc) {}
    const char* m_filename;
    int m_line;
    mem_alloc_origin m_origin;
    bool m_ggc;
};

// 让**模板实例化体**在类型位置与求值位置都消费 `mem_alloc_origin`：函数模板被实例化时，
// 其体内 `mem_alloc_origin` 的出现正是「先于枚举完整登记被解析」的那条消费路径的夹具化
// 形状。刻意用**函数模板**而非「带 ctor 的类模板」—— 后者的实例 ctor 符号发射是**另一族
// 根因**（与本站枚举前向登记无关），不并入本夹具（见 §0.3 单站单根因）。
template <typename T>
int template_uses_enum(T seed) {
    mem_alloc_origin o = GGC_ORIGIN;   // 模板体内解析枚举止步 → 前向登记保证其可见
    return (int)o + (int)seed;
}

int main() {
    // (1) 枚举底层宽度: 默认 int = 4 (g++ 同)。前向算错会静默变 1/8。
    printf("d17_1 %d\n", (int)sizeof(mem_alloc_origin));   // 4
    printf("d17_2 %d\n", (int)sizeof(small_origin));       // 1

    // (2) 每个枚举量的整数值逐值对齐 (默认从 0 递增 + 显式 200)。
    printf("d17_3 %d %d\n", (int)HASH_TABLE_ORIGIN, (int)MEM_ALLOC_ORIGIN_LENGTH);  // 0 7
    printf("d17_4 %d %d\n", (int)GGC_ORIGIN, (int)BITMAP_ORIGIN);                     // 5 4
    printf("d17_5 %d %d\n", (int)SO_A, (int)SO_B);                                     // 0 200

    // (3) 枚举作类成员经 ctor / 拷贝 ctor 往返（走 mem_alloc_origin 类型解析那条路）。
    mem_location loc(GGC_ORIGIN, true, "genconditions.cc", 42);
    mem_location copy(loc);
    printf("d17_6 %d %d %d\n", (int)loc.m_origin, (int)copy.m_origin, copy.m_line);   // 5 5 42

    // (4) 函数模板实例化体内解析并求值枚举（本站消费路径的夹具化形状，规避类模板 ctor 族）。
    printf("d17_7 %d\n", template_uses_enum<int>(BITMAP_ORIGIN));    // 5 + 4 = 9
    printf("d17_8 %d\n", template_uses_enum<char>(HASH_MAP_ORIGIN)); // 5 + 1 = 6

    // (5) 枚举参与算术（隐式转 int），逐值对齐。
    printf("d17_9 %d\n", (int)GGC_ORIGIN + (int)HASH_MAP_ORIGIN * 10);  // 5 + 10 = 15
    return 0;
}
