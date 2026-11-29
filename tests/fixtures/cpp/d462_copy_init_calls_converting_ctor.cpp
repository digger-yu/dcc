// D462: 拷贝初始化 (`T x = y;`) 交进**另一枚类**的目标时，必须真的调用目标类那枚
// 单参转换构造函数。修前 sema 的入口有一条「源本身也是类 ⇒ 这条轴不认领」的一刀切回退，
// 调用方于是 `return Ok(src)` 把源对象**按位拷贝**进目标存储：编译 rc=0、链接 rc=0、
// 值随机 (实测 `box q = t;` g++ 9 / dcc 248；`objdump` 里 `main` 一条调用都不发，
// 而那枚 `box_ctor_complete_RKCtag` 就躺在同一个 `.o` 里)。
//
// 同一张表管着的另外三条既有来路必须一字不动，各给一格：标量→类 (`D372`)、
// 同类拷贝、派生→基拷贝。每格一个互不相同的值。
struct tag {};

struct box {
  unsigned len;
  box() : len(0) {}
  box(int n) : len(n + 1u) {}
  box(const tag& x) : len(9u) { (void)&x; }
};

struct B { int k; B() : k(1) {} };
struct D : B { int j; D() : j(2) {} };

int main() {
  tag t;
  box a = t;        // 9   ← 本条的格: 另类类 → 类目标
  box b = 4;        // 5   ← D372 的既有格
  box c = a;        // 9   ← 同类拷贝初始化
  D d;
  B e = d;          // 1   ← 派生 → 基拷贝初始化
  return (int)(a.len + b.len + c.len + (unsigned)e.k + d.j);   // 9+5+9+1+2 = 26
}
