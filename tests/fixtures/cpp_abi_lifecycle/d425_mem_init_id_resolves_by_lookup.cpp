// D425 [class.base.init]/9-10: mem-initializer-id 是**名字**，要按查找规则决议成「哪个子
// 对象」；不是拿去和基类符号名、字段名逐串比对的字符串。
//
// 修前 `build_ctor_initializers` 在函数开头建一张按拼写索引的 `init_map`
// （键 = `ctor_init_key` 取的末段），四格（委托 / 虚基 / 直基 / 字段）各自 `get(&符号名)`。
// 同一条规则于是坏成五样，全部实测（/tmp/d425/e*.cpp）：
//   * 依赖基类 `template <typename storage> struct G : storage { G(long x): storage(x) }`
//     —— 实例类名是 `__dcc_template_…`，比不中 ⇒ 整条子句被**静默丢弃**、基类退回默认构造。
//     `gcc/wide-int.h` 那一族即此形：`wi::fits_uhwi_p` g++ 1 / dcc 0。
//   * typedef 别名（`typedef B alias; struct D : alias { D(long x): alias(x) }`）同形同坏。
//   * 字段名遮蔽同名基类（`struct D : B { long B; D(): B(3) }`）—— 直基格与字段格**都**比中，
//     同一个子对象被初始化两次：g++ `base.v=7 member.B=3`，dcc `base.v=3 member.B=3`。
//   * id 谁也不是（`: qq(3)`）/ 是成员函数 / 是一枚不是基类的类 ⇒ 静默收下，g++ 三条都硬错。
//   * 同一个子对象写两遍 ⇒ `insert` 覆盖，后一条顶掉前一条，g++ 硬错。
// 落地按「一条判据、两处代入」：sema 侧 `plan_ctor_init_ids` 是唯一决议点（类作用域的名字
// 查找先于类型 ⇒ 字段赢；否则按名解析成类，与 D179 基类子句共用 `resolve_base_class`，
// 直基⇒基类子句 / 本类⇒委托 / 其余硬错）；实例化侧 `substitute_init_id` 把 id 里的依赖名
// 代入实参（与 D179 的 `BaseSpec::name` 同一条 [temp.dep.type]/9，只是 id 没有
// `template_args` 那个结构化位置，所以类模板实参要摊成注册表的登记名）。
//
// 反向件（防修法过宽）：`F` 格 —— 依赖基类的**空**实参表 `: storage()` 仍是值初始化那一支
// （D408），本站不许把它挪成构造决议；`H` 格 —— 委托构造的 id 仍走同一次决议（改名之后
// 那条圈只剩这一处判据）；`B` 格 —— 基类必须**没**被 `Bh(3)` 初始化（修前正是它被多写一次）。
//
// 本站**没有**修的两件，形状与判据都在 docs/reference/cpp_native_gcc_ledger_local.md 的 D425 站里逐条记下：
//   * 基类的**成员模板**构造与一枚普通默认构造同存在时，实参表被 0 元那枚收下而参数被丢
//     （e22/e24/e25 交 0 而 g++ 5；e23 去掉默认构造就同值 ⇒ 是候选表 + 元数闸门，不是决议）；
//   * 成员/形参遮蔽模板形参（g++ permerror）与 `: S::a(5)` 这种限定字段 id（g++ 拒）dcc 照收。
#include <cstdio>

struct B { long v; B() : v(0) {} B(long x) : v(x) {} };

// A 格: 依赖基类（模板形参名当 id）—— 修前整条子句静默丢弃
template <typename storage> struct Gdep : storage { Gdep(long x) : storage(x) {} };

// B 格: 字段名遮蔽同名基类 —— 初始化的是字段，基类走默认构造（g++ 7/3）
struct Bh { long v; Bh() : v(7) {} Bh(long x) : v(x) {} };
struct Dhide : Bh {
    long Bh;
    Dhide() : Bh(3) { printf("B %ld %ld\n", v, Bh); }
};

// C 格: 类内 typedef 别名当 id；D 格: 文件级别名当 id
struct Dtd : B { typedef B base_t; Dtd(long x) : base_t(x) {} };
typedef B alias_t;
struct Dal : alias_t { Dal(long x) : alias_t(x) {} };

// E 格: 限定 id（`ns::Nb`）
namespace ns { struct Nb { long v; Nb() : v(0) {} Nb(long x) : v(x) {} }; }
struct Dq : ns::Nb { Dq(long x) : ns::Nb(x) {} };

// F 格: 从基类继承来的 typedef 当 id（查找要走进基类作用域才答得出）
struct Tag { typedef B base_t; };
struct Dih : B, Tag { Dih(long x) : base_t(x) {} };

// G 格: 依赖基类的空实参表 —— 值初始化那一支（反向件，本站不许挪）
struct Bd { long v; Bd() : v(7) {} };
template <typename storage> struct Gempty : storage { Gempty() : storage() {} };

// H 格: 委托构造的 id 走同一次决议
struct Del { int a; Del() : a(1) {} Del(int) : Del() {} };

// I 格: 依赖基类 + 基类没有默认构造（实参必须被基类的那枚带参构造收下）
struct Bt { long v; Bt(long x) : v(x) {} };
template <typename storage> struct Gbt : storage { Gbt(long x) : storage(x) {} };

// K 格: 依赖基类的**实参本身是一枚类模板特化** —— 真源 `gcc/wide-int.h` 的形状
// (`generic_wide_int<wide_int_ref_storage<false, true> >`)。基类子句有 `BaseSpec::template_args`
// 那个结构化位置去承载特化，而 mem-initializer-id 只是一个字符串，所以这一格钉的是
// 「代入时特化必须摊成登记名」那一支 (变异读数 M1 只有这一格有牙)。
template <typename T> struct Box { long v; Box() : v(0) {} Box(long x) : v(x) {} };
template <typename storage> struct Kdep : storage { Kdep(long x) : storage(x) {} };

// J 格: 虚基类子句仍按同一份决议取（虚基那一圈改的是查表方式，不是规则）
struct Vv { long v; Vv() : v(0) {} Vv(long x) : v(x) {} };
struct DV : virtual Vv { DV(long x) : Vv(x) { v = v + 1; } };

// L 格: 类外定义的构造 + 类内 typedef 别名当 id —— 修前这一格静默丢弃 (g++ 19)。
// 记下它的变异读数: **M6 (整条类作用域的类型圈删掉) 在这一格无牙** —— 类外定义那条路上
// `resolve_base_class` 的按名兜底也能答出 `base_t`。有牙的是下面 M 格那一形。
struct Dout : B { typedef B base_t; Dout(long x); };
Dout::Dout(long x) : base_t(x) {}

// M 格: 类内的 typedef 别名与一条**全局同名**别名同时存在时，id 必须落在类作用域
// 那一枚 ([basic.lookup.qual]/1: 内层名字遮住外层同名)。这条是「类作用域先查」那圈的
// 牙齿候选 —— 全局那枚故意做成「初始化了会把值加 100」的形状，这样选错支的读数一眼可辨。
struct BX { long x; BX() : x(0) {} BX(long v) : x(v + 100) {} };
typedef BX base_t;
struct B1 { long v; B1() : v(0) {} B1(long x) : v(x) {} };
struct Dm : B1 { typedef B1 base_t; Dm(long x); };
Dm::Dm(long x) : base_t(x) {}

int main() {
    Gdep<B> ga(9);
    printf("A %ld\n", ga.v);
    Dhide dh;
    Dtd td(11);
    printf("C %ld\n", td.v);
    Dal al(12);
    printf("D %ld\n", al.v);
    Dq qq(13);
    printf("E %ld\n", qq.v);
    Dih ih(14);
    printf("F %ld\n", ih.v);
    Gempty<Bd> ge;
    printf("G %ld\n", ge.v);
    Del dl(5);
    printf("H %d\n", dl.a);
    Gbt<Bt> gb(15);
    printf("I %ld\n", gb.v);
    DV dv(16);
    printf("J %ld\n", dv.v);
    Kdep<Box<long>> kd(18);
    printf("K %ld\n", kd.v);
    Dout lo(19);
    printf("L %ld\n", lo.v);
    Dm mm(21);
    printf("M %ld %ld\n", mm.v, sizeof(mm));
    return 0;
}
