// 缺陷 D108：opaque-enum-declaration（`enum Name : underlying;`，无枚举体）的
// 底层类型收集把终止条件写成「只认 `{`」，于是越过分号 `;` 把**下一条声明**整段
// 吞进底层类型文本，直到撞上某个 `{` 才停。GCC `gcc/coretypes.h:103` 的
// `enum tree_index : unsigned;` 因此吞掉紧随的 `namespace pp_markup { class
// element; }`（把它当成枚举体、`element` 误成枚举量），使类 tag `pp_markup::element`
// 彻底不登记；下游 `gcc/coretypes.h:173` 的 `typedef pp_markup::element pp_element;`
// 在 `sema convert_type` 只剩 Field/EnumConstant 候选、报 `unknown class type:
// pp_markup::element`（GCC generator 探针 24 TU 墙，症状在 sema、根因在 parser）。
//
// 修法（`parser.rs::parse_enum_decl` 单一真源）：底层类型收集循环同时以 `;` 收尾；
// 停在 `;` 且无 `{` 枚举体即判定为 opaque 枚举前置声明，消费 `;` 后返回空枚举量的
// `CppDecl::Enum`（只登记枚举名 + 底层类型，不引入任何枚举量），后续声明独立保留。
// 收口经 CodeReview 复审后从「只在带 `:` 分支 return」上提到主流程，一并覆盖三种合法
// opaque 形态：`enum X : T;`、`enum class X;`（无底层、隐式 int）、`enum class X : T;`；
// 非法的裸 `enum X;`（非 scoped 且无底层）仍保持干净硬错、不静默接受。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（值逐行核对）：
// ① opaque `enum kind : unsigned;` 之后紧跟一个命名空间内的类 `markup::element`
//    （复刻 tree_index / pp_markup 相邻触发点）——旧 parser 会把它吞成枚举体；
// ② `typedef markup::element elem_ref;` 复刻 `typedef pp_markup::element pp_element;`
//    的限定名别名，并以引用形参经它调用成员函数（强制类 tag 真实解析，不走
//    「失败即吞成 Dependent 别名」的懒路径）；
// ③ 独立普通枚举 `other_code` 提供一个确定取值作旁证；
// ④ 类按值构造 + 限定成员调用，输出固定整数（旧 parser 下整个 TU 编不过 →
//    dcc 与 g++ stdout/退出码不一致，夹具翻红）；
// ⑤ (M-1) 无底层类型的 scoped opaque-enum-declaration `enum class Mark;`（C++11 合法、
//    g++ 接受、隐式底层 int）——旧修法只在带 `:` 分支收口、遗漏它，会落到「必须有 `{`」
//    硬错并吞掉紧随的 `after_mark()` 声明；故在其后紧放一个必须存活的函数声明，随后
//    给出真正定义 `enum class Mark { On = 8 };`，用 `Mark::On` + `after_mark()` 得确定值。
#include <cstdio>

// ① opaque-enum-declaration（无体）：触发点，必须停在 `;` 而不吞后续声明。
enum kind : unsigned;

namespace markup {
class element {
  public:
    int v;
    int pick() const { return v * 2 + 1; }
};
}

// ② 复刻 `typedef pp_markup::element pp_element;` 的限定名别名。
typedef markup::element elem_ref;

// 经别名以引用形参调用成员（强制 `markup::element` 类 tag 真实解析）。
int use_elem(elem_ref& e) { return e.pick(); }

// ③ 独立普通枚举，提供确定取值旁证（与 opaque 枚举互不相干）。
enum other_code { OC_BASE = 3, OC = OC_BASE + 4 };

// ⑤ 无底层类型的 scoped opaque-enum-declaration（M-1 上提收口的形态）：旧 parser
//    会在此硬错并吞掉紧随的 `after_mark()` 声明。紧随其后放一个必须存活的函数声明。
enum class Mark;
int after_mark(); // opaque `enum class Mark;` 若吞本行 → 声明丢失、TU 编不过
enum class Mark { On = 8 };
int after_mark() { return 3; }

int main() {
    // ④ 类按值构造 + 限定成员调用：只有类 tag 未被吞才能编译并得到确定值。
    markup::element m;
    m.v = 20;
    int a = use_elem(m); // 20 * 2 + 1 = 41
    int b = (int)OC;     // 3 + 4 = 7
    int c = (int)Mark::On + after_mark(); // 8 + 3 = 11（⑤ 存活旁证）
    printf("a=%d b=%d c=%d\n", a, b, c);
    return (a == 41 && b == 7 && c == 11) ? 0 : 1;
}
