// D1087 [stmt.return]/2 + [except.ctor]/3: **正常路径**不许落进 EH 落地垫区。
//
// 缺陷形状 (GCC `gcc/diagnostic-color.cc` 的
// `diagnostic_color_dict::diagnostic_color_dict` 实测):
//   构造函数体 = `m_entries.reserve (n); for (…) m_entries.push_back (entry (…));`
//   —— 循环体里有一枚**需要析构的作用域临时量** ⇒ 这个构造函数**有 EH 清理链**
//   ⇒ 也就有落地垫区。
//
// 修前的洞 (两处相撞):
//   1. 语句列表降级是**平铺**的: 每条语句降进 `current_bb`, 直到某条语句把终结符
//      定下来为止。于是**最后一条语句**降完之后, `current_bb` 的终结符仍是
//      `unique_bb` 给的默认 `Unreachable`; `finish()` 原来**只**给 `entry` 补
//      `Jump(return)` ⇒ 循环的正常出口 `for_end` 是个「有入边、没有出边」的洞。
//   2. 落地垫区是**平铺在函数体末尾**发射的 (`rebuild_eh_blocks`), 而重建阶段遇到
//      `Unreachable` 终结符**不发任何跳转** ⇒ 正常路径顺着发射顺序**落进落地垫**,
//      跑一遍清理后跳进 `_Unwind_Resume` —— 而此时**根本没有异常在飞** ⇒ unwinder
//      拿到垃圾异常对象 ⇒ 段错误。
//
// 取证: `xgcc --version` 崩在 `_Unwind_Resume+282` (`cmpq $0x0,0x10(%r12)`,
// `%r12` = 0x25), 栈上一帧是 `diagnostic_color_dict_ctor_complete_PKCcolor_defaultm`;
// `gdb` 的 `catch throw` **一次都没命中** ⇒ 证明走的是正常路径, 不是异常路径。
//
// 本夹具把同一形状缩到最小: 一个构造函数, 循环体里构造一枚需要析构的临时量。
// 观察点是**程序能跑完并给出正确读数** (修前: 正常路径进 `_Unwind_Resume` ⇒
// 未定义行为, 典型表现是段错误或读出垃圾)。
//
// g++ 15 -std=c++17 实测读数: `ctor-ok 7`
#include <cstdio>

struct Res {
  int id;
  Res(int i) : id(i) { }
  ~Res() { id = -1; }
};

struct Vec {
  int *p_;
  int n_;
  Vec() : p_(0), n_(0) { }
  ~Vec() { }
  void reserve(unsigned long n) { (void)n; }
  void push_back(const Res &r) { n_ += r.id; }
};

struct Dict {
  Vec m_entries;
  Dict(const int *defs, unsigned long n);
  int total() const { return m_entries.n_; }
};

Dict::Dict(const int *defs, unsigned long n)
{
  m_entries.reserve(n);
  for (unsigned long i = 0; i < n; i++)
    m_entries.push_back (Res (defs[i]));
}

static const int k_defs[3] = { 3, 1, 3 };

int main()
{
  Dict d (k_defs, 3);
  printf ("ctor-ok %d\n", d.total ());
  return 0;
}
