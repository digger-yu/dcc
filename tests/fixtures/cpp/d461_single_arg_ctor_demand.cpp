// D461: **单枚实参**的初始化也要把构造需求交进通道 —— 只要那枚实参不是被构造的类自己。
//
// 修前 `ensure_ctor_for_init` 的排除判据是「单枚实参且它是类 ⇒ 放过」，把两条不同的轴
// 并成了一句：拷贝/移动那条轴 ([over.match.copy]/1，形参就是被构造的那枚类) 与
// 「另类类 → 类目标」那条轴 ([dcl.init]/16 + [over.match.ctor]/2，要的是一枚**转换构造**)。
// 后果是后一形的需求从不登记 ⇒ 构造模板的特化从未物化 ⇒ sema 那张只看已登记符号的
// 候选表里根本没有它：直接初始化报 `no matching function …`，拷贝初始化报
// `conversion from 'tag' to non-scalar type …`（generator 24 枚 TU 的共同首错）。
//
// 判据修正后按「实参剥到底是不是宿主类自己」问，于是同类那一格 (d) 仍在排除面里 ——
// 那一形若也发需求，物化出的 `cp::ctor<cp>` 会撞上用户拷贝构造，实测
// `redefinition of 'cp'`（`D438` 记过同一格）。每格一个互不相同的值。
struct tag {};
struct other {};

template<typename S> struct GW {
  unsigned len;
  GW() : len(0) {}
  GW(const GW& o) : len(o.len + 100u) {}
  template<typename T> GW(const T& x) : len(1u) { (void)&x; }
};

// 非模板类里的同一形：走源 AST 那条注册路径。
struct PL {
  unsigned len;
  PL() : len(0) {}
  template<typename T> PL(const T& x) : len(3u) { (void)&x; }
};

int main() {
  tag t;
  other o;
  unsigned s = 5;
  GW<tag> a(t);      // 1    ← 本条核心：单枚**另类类**实参的直接初始化
  GW<tag> bq = t;    // 1    ← 同一形的拷贝初始化 (D462 从拒绝走向)
  PL c(o);           // 3    ← 非模板类同形
  PL f(s);           // 3    ← 标量单枚实参 (D413 那一格，既有来路)
  GW<tag> d(a);      // 101  ← 同类左值：必须走用户拷贝构造，不许被成员模板抢走
  GW<tag> e;         // 0    ← 默认构造照旧
  return (int)(a.len + bq.len + c.len + f.len + d.len + e.len);   // 1+1+3+3+101+0 = 109
}
