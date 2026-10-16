// 缺陷 (libcpp probe top-1, D11 家族 / 括号表达式 vs C 风格 cast 消歧):
//
// `src/cpp/parser.rs` 的 `parse_primary` 在遇到 `(` 时先试解析「C 风格转换
// `(T)expr`」再回退「括号表达式 `(expr)`」。旧消歧只要 `(` 后不是 `!`/字面量/
// 一元运算符等**表达式标志**, 就无条件调 `parse_mangle_type` 把括号内容当 type-id。
// 于是当括号里是一个**值** (局部/形参/全局/成员变量) 时 —— 例如
// `int y = (x);`、`return (m);`、libcpp `include/rich-location.h` 的
// `m_extra = XNEWVEC (T, m_alloc)` 展开出的 `((T *) xmalloc (sizeof (T) * (m_alloc)))`
// 里的 `(m_alloc)` —— 裸标识符被解析成未知类型 `Class("x")`, 判定为 cast 后再
// 去取操作数却面对 `;`/`)`, `parse_unary` 失败, **整条语句**冒泡到 `parse_body`
// 的语句级容错、降级成 `OpaqueStmt` → native 后端报
// `unsupported statement kind: OpaqueStmt(...)` (16 个 libcpp TU 里 12 个卡在这里)。
//
// 修法: 与既有的 `typeid` 同形消歧 (`typeid_arg_is_type_id`) 同构 —— 按
// [basic.type.ident], 只有当 `(` 后紧跟的裸标识符**是已知类型名**时才可能是
// type-id (cast); 否则必是括号表达式。`is_known_type_name` 覆盖内置说明符、
// `struct/class/enum/union` 标签名、`typedef`/`using` 别名、命名空间, 以及
// `template<class T>`/`typename T` 的模板形参, 故 `(T)e` 这类 cast 不受影响;
// 首 token 是 `const`/`unsigned`/`struct X`/指针 `T*` 的 cast 也不落入该分支。
#include <cstdio>
#include <cstdlib>

// (A) 自由函数作用域: 局部 / 全局 / 形参的裸括号表达式, 以及与 cast 的对比。
int g_global = 7;

int use_paren_and_cast(long p) {
  int local = (int)p;             // (int) 已知内置类型名 → cast, 不受消歧影响
  int q = (local);                // (local) 值 → 括号表达式
  return (q) + (int)(local);      // 混合: 裸值括号 + 已知类型 cast
}

// (B) 成员函数体内对数据成员的裸括号 (含 const 限定成员)。
struct Box {
  int m;
  Box(int v) : m(v) {}
  int get_paren() const { return (m); }             // return (m);
  int doubled() const { int y = (m) * 2; return y; } // (m)*2 = m*2 (二元乘, 非 cast)
};

// (C) 忠实复刻 libcpp rich-location.h 的 semi_embedded_vec: 类模板成员体内
// 同时出现「裸成员括号 (m_alloc)」「含下标的括号表达式 (m_embedded[i])」
// 与「cast 到模板形参指针类型 (T*)」。
template <typename T, int NUM_EMBEDDED>
class semi_vec {
 public:
  semi_vec() : m_num(0), m_alloc(0), m_extra(0) {}
  void set(int i, T v) { m_embedded[i] = v; if (i >= m_num) m_num = i + 1; }
  int num() const { return (m_num); }
  T get(int i) const { return (m_embedded[i]); }
  // (T*)malloc(sizeof (T) * (m_alloc)): 指针 cast + sizeof + 裸成员括号混用。
  T* reserve() {
    m_alloc = NUM_EMBEDDED;
    m_extra = (T*)malloc(sizeof(T) * (m_alloc));
    return m_extra;
  }

 private:
  int m_num;
  T m_embedded[NUM_EMBEDDED];
  int m_alloc;
  T* m_extra;
};

int main() {
  int x = 40;
  printf("paren_local=%d\n", (x) + 2);        // 42
  printf("paren_global=%d\n", (g_global) * 3); // 21
  printf("paren_cast_mix=%d\n", use_paren_and_cast(5)); // local=5,q=5 -> 5+5=10

  Box b(21);
  printf("box_get=%d box_doubled=%d\n", b.get_paren(), b.doubled()); // 21, 42

  semi_vec<int, 4> a;
  a.set(0, 10);
  a.set(1, 20);
  a.set(3, 40);
  printf("num=%d get0=%d get3=%d\n", a.num(), a.get(0), a.get(3)); // 4, 10, 40
  int* p = a.reserve();
  p[1] = 99;
  printf("reserved=%d\n", p[1]); // 99

  return 0;
}
