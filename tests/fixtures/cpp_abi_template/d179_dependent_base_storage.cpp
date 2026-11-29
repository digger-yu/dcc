// 缺陷 D179：**依赖基类**（基类名是当前模板的类型形参）在定义期被 sema 当普通类名
// 解析，直接 `base class 'storage' not found` 硬拒；而两条实例化路径又都对基类子句
// `clone()` 不做实参代入，于是即使放过定义期，实例类也会**没有基类子对象**。
//
// 这不是假想的形状，GCC 树里的真源是 `gcc/wide-int.h:775`：
//   template <typename storage> class generic_wide_int : public storage { ... };
// `storage` 是模板类型形参 ([temp.dep.type]/9 的依赖基类)。这一条错误挡住
// generator 层 24/26 与 gcc/cp 37/41 只 TU（`tree.h → wide-int.h` 全树吃到），
// 是当时单点收益最大的修复。
//
// 修法分两处，缺一不可：
//   ① `Sema::is_dependent_base_name` + `parse_base_specs`：定义期命中本层形参名的
//      基类**跳过**（不报错也不排版），模板源类本来就不会被实例化；
//   ② `template.rs::substitute_base_specs`：实例化时把实参代进 `BaseSpec::name`，
//      `generic_wide_int<hp_width>` 的基类就是 `hp_width`。两条实例化路径共用这一份，
//      免得「一条改了另一条没改」。
//
// 只修 ① 会把硬错变成**静默错布局**（实例里没有基类，成员访问/`sizeof` 却按继承算），
// 踩本仓红线，所以本夹具把布局与取值都做成可逐值观测的量尺：
//   • `sizeof(box<two>)` 必须等于基类尺寸（基类子对象真的在里面）；
//   • `offsetof(box<two>, tag)` 必须等于基类尾部（继承来的字段偏移）；
//   • 两个**不同** storage 的实例各按自己的基类排版（基类名没代入时，两者会同出一
//     个类型或都没有基类）；
//   • 经由派生成员函数读写继承字段，值必须落进基类对象里。
#include <cstdio>
#include <cstddef>

template <typename storage>
struct gw : public storage {
  long raw() const { return this->val; }
  void put(long v) { this->val = v; }
  int delta() const { return (int)((const char*)&this->val - (const char*)this); }
};

// 两种截然不同的 storage：`one` 让 `val` 落在偏移 0，`two` 让 `val` 落在偏移 8。
// 若基类名没被代入，两个实例要么同出一个类型、要么都没有基类 —— 两条量尺都会分叉。
struct one {
  long val;
};

struct two {
  int tag;
  long val;
  short tail;
};

// 二级依赖基类（GCC 里的真实链：`wide_int_ref : generic_wide_int<...>`）。
// 内层 `mid<storage>` 的基类是形参，外层的基类是**实例化后的模板-id** —— 两跳都要
// 把名字代对。
template <typename storage>
struct mid : public storage {
  long via_base() const { return this->val; }
};

template <typename storage>
struct top : public mid<storage> {
  long twice() const { return this->via_base() * 2; }
};

int main() {
    gw<one> a;
    gw<two> b;
    a.put(11);
    b.put(22);
    // 继承字段必须真的存在且各自落在自己基类的位置上。
    long av = a.raw(), bv = b.raw();
    unsigned long sa = (unsigned long)sizeof(gw<one>);
    unsigned long sb = (unsigned long)sizeof(gw<two>);
    unsigned long ob = (unsigned long)offsetof(gw<two>, val);
    int da = a.delta(), db = b.delta();
    top<two> t;
    t.val = 5;
    long tv = t.twice();
    printf("av=%ld bv=%ld sizeof_a=%lu sizeof_b=%lu off_b=%lu delta_a=%d delta_b=%d twice=%ld\n",
           av, bv, sa, sb, ob, da, db, tv);
    bool ok = (av == 11) && (bv == 22) && (sa == sizeof(one)) && (sb == sizeof(two)) &&
              (ob == offsetof(two, val)) && (da == offsetof(one, val)) &&
              (db == (int)offsetof(two, val)) && (tv == 10);
    return ok ? 0 : 1;
}
