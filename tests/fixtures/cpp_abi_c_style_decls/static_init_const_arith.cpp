// 缺陷 (libcpp probe: `traditional` 越过 D35 后与 `pch` **同形**的 2-TU 簇首错
// `global object 'LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES' has a static
//  initializer that is not representable at link time ... refusing to silently
//  zero-initialize it`):
//
// line-map.h:313 有命名空间作用域的常量对象:
//     typedef uint64_t location_t;
//     const location_t LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES
//       = location_t (0x50000000) << 31;      // 函数式 cast + 移位
// 这是**全局对象静态初值**（`native.rs::cpp_static_initializer` 折成链接期常量,
// 而非运行期 `.init_array` 动态初始化）。`cpp_static_initializer` 早已能剥掉
// `location_t(...)`（标量 typedef 别名的函数式 cast, `Call` 臂）折内层字面量,
// 但**整个初值的顶层算子是 `<<`**——`BinOp(Shl, Call(location_t,0x50000000), 31)`。
// 因为左侧是 Call（非字面量）, parser 的常量折叠无法把 `<< 31` 折成字面量, 于是
// 它以 `BinOp(Shl, ...)` 形态送到 `cpp_static_initializer`, 而那里**只有 `Add`
// (指针算术) 一个二元分支**, 其余 `BinOp` 落 `_ => None` → 报「静态初值不可链接
// 表示」。同一文件里 `LINE_MAP_MAX_LOCATION_WITH_COLS`（`location_t(0x60000000)
// << 31`）、`LINE_MAP_MAX_COLUMN_NUMBER`（`(1U << 31) - 1`）等全是同一形状。
//
// 修法（`src/cpp/native.rs`, 纯静态初值折叠层, 不碰类型/布局/后端）:
//   1. 新增 `const_init_int(e, symbols) -> Option<i128>`: 把一个初始化式折成链接期
//      整型常量, 覆盖整字面量、标量别名函数式 cast、`Cast`/`StaticCast`、一元负、
//      整数二元算术（递归）。与 `cpp_static_initializer` 的标量 `Call` 臂同源。
//   2. 新增 `apply_const_binop(op, l, r)`: 对两个整常量施加 Add/Sub/Mul/Div/Mod/
//      Shl/Shr/And/Or/Xor（wrapping 语义, 移位量限 [0,128)），非算术类返回 None。
//   3. `cpp_static_initializer` 新增一条 `BinOp` 臂（`guard !Add` 让指针算术 `arr+k`
//      仍由原专门分支先占）：两侧各 `const_init_int` 折成整数后 `apply_const_binop`
//      求值, 产 `ast::Expr::Int` 链接期常量初值。
//
// 注: 本夹具只用**位宽 < 2^63 的字面量**参与移位/或运算（与 libcpp 真实常量同形）。
// `>= 2^63` 的十六进制字面量（如 `0xFFFFFFFFFFFFFFFF`）在 parser `IntLit` 存储处
// 已被截成 0，是与本缺口正交的另一处问题, 故此处不覆盖, 以免交叉验证误判。
#include <cstdio>

typedef unsigned long long location_t;

// 与 line-map.h 逐字同形的三个常量。
const location_t LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES = location_t(0x50000000) << 31;
const location_t LINE_MAP_MAX_LOCATION_WITH_COLS = location_t(0x60000000) << 31;
const unsigned int LINE_MAP_MAX_COLUMN_NUMBER = (1U << 18) - 1;

// 复合: 移位 + 或 + 加。
const location_t COMBO = (location_t(3) << 10) | 7;
const location_t SUM = (location_t(1) << 16) + (location_t(2) << 8);

int main() {
    printf("packed=%llu\n", (unsigned long long)LINE_MAP_MAX_LOCATION_WITH_PACKED_RANGES);
    printf("cols=%llu\n", (unsigned long long)LINE_MAP_MAX_LOCATION_WITH_COLS);
    printf("colnum=%u\n", LINE_MAP_MAX_COLUMN_NUMBER);
    printf("combo=%llu\n", (unsigned long long)COMBO);
    printf("sum=%llu\n", (unsigned long long)SUM);
    return 0;
}
