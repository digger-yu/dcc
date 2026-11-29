// 缺陷 D109：模板**非类型形参的默认值**（NTTP default）此前只经
// `parse_template_decl` → `parse_non_type_value` 收集，而后者只认编译期**字面量**
// （`true` / `false` / `[-]整数`）。[temp.arg.nontype] 允许非类型形参默认值是
// **依赖 / 限定常量表达式**，GCC `gcc/coretypes.h:175-181` 的 `bitmap_view` 前置声明
// 正是这形状：
//     template<typename T> struct array_traits;
//     template<typename T, typename Traits = array_traits<T>,
//              bool has_constant_size = Traits::has_constant_size> class bitmap_view;
// 第三个形参的默认 `Traits::has_constant_size` 是限定名，`parse_non_type_value` 落
// `Err("non-type template argument")`，整条模板声明沿顶层容错冒泡降级成
// `CppDecl::Opaque`，sema 随即硬报 `unsupported opaque declaration`，阻塞**整个 TU**
// （GCC generator 探针里 `bitmap_view` 曾以 24/34 的频次位列 top-1 阻塞）。
//
// 修法（`parser.rs::parse_template_decl` 非类型默认支，单一真源、非窄门控）：默认值是
// 字面量时保留 `parse_non_type_value` 快路（D59 真源，零回归）；否则复用模板**实参**
// 位置的同款真源 `parse_nt_expr_template_arg`（内部 `parse_expr` + `nttp_angle_stop`
// 令 `>` 收尾：可当场求值→`NonType`；含模板形参的依赖式→按结构保留 `NtExpr` /
// `TplMember` 交单态化 `fold_args`；非合法常量表达式→保持干净硬错）。绝不伪造字面量值
// （守零静默错值红线）。判据由新增谓词 `at_non_type_literal()` 给出。
//
// 正交触发点（本站**不**并入、另登记 follow-up）：① 尾 `>>` 未分裂（当 template-id 是
// 最后一个形参默认 `... = array_traits<T>>` 时词法把 `>>` 认成一个 Shr token）——真实
// `bitmap_view` 里 `array_traits<T>` 后跟 `,` 而非 `>`，不在关键路径；② 在实例化点
// **省略实参**、真正把依赖 NTTP 默认折叠成值时，折叠层报 `..._tm_..._has_constant_size
// is not a value`（干净硬错、非静默错值；真实 generator 语料只前置声明 `bitmap_view`、
// 从不实例化，不在关键路径）。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（值逐行核对）：
// ① 复刻 `coretypes.h` 的 `array_traits` 单参前置 + 三参 `bitmap_view` 前置（含限定名
//    NTTP 默认 `Traits::has_constant_size`）——旧 parser 会把它降级 Opaque、整个 TU
//    编不过（dcc 产不出 .o）→ dcc 与 g++ 分叉、夹具翻红；
// ② 定义态 traits（`sized_traits` / `grow_traits` 各带 `has_constant_size`）+ 依赖默认
//    `view` 模板（同样含 `bool constant = Traits::has_constant_size` 触发点），以**全显式
//    实参**实例化 `view<...>::kind`，产出确定整数（`40 + (int)constant`）作强 oracle，
//    同时证明非字面量 NTTP 默认在解析期按结构正确保留、显式代入时值折叠无误；
// ③ 命名空间内类 + 默认构造 + 字段赋值 + 自由函数调 const 成员，提供第三枚独立确定值。
// 注：刻意不使用「顶层 struct + 花括号初始化 + const 成员函数」形态——那是 dcc 后端
// 一条与 D109 parser 修法**正交**的既有代码生成分支（构造符号 `X_ctor_complete` 未
// emit，链接期 `undefined reference`），与本站无关，故夹具绕开它以保持红/绿信号纯粹。
#include <cstdio>

// ① D109 触发点：`coretypes.h` 真实形状，含限定名非类型形参默认（翻牙锚）。
template<typename T> struct array_traits;
template<typename T, typename Traits = array_traits<T>,
	 bool has_constant_size = Traits::has_constant_size>
class bitmap_view;

// ② 定义态 traits + 依赖默认 `view`（第二个触发点），全显式实参折叠出确定值。
template<typename T> struct sized_traits { static const bool has_constant_size = true; };
template<typename T> struct grow_traits  { static const bool has_constant_size = false; };
template<typename T, typename Traits = sized_traits<T>, bool constant = Traits::has_constant_size>
struct view { static const int kind = 40 + (int)constant; };

// ③ 命名空间内类（已验证可链接的形态）：默认构造 + 字段赋值 + const 成员。
namespace ns {
struct elem {
    int v;
    int pick() const { return v * 2 + 1; }
};
}
static int use_elem(ns::elem& e) { return e.pick(); }

int main() {
    int a = view<int, sized_traits<int>, true>::kind;   // 40 + 1 = 41
    int b = view<char, grow_traits<char>, false>::kind;  // 40 + 0 = 40
    ns::elem m; m.v = 20;
    int c = use_elem(m);                                 // 20 * 2 + 1 = 41
    printf("a=%d b=%d c=%d\n", a, b, c);
    return (a == 41 && b == 40 && c == 41) ? 0 : 1;
}
