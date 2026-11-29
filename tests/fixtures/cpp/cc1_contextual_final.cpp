// 第 18 轮（续 16）：**上下文关键字 `final` / `override` 作声明符名**。
//
// 真源：`gcc/output.h:70` 的
//   `extern void final (rtx_insn *, FILE *, int);`
// —— 一枚自由函数就叫 `final`。[lex.key]/1 把它与 `override` 一起列为
// 「有特别含义的**标识符**」：只有类头的 `final` 与 virt-specifier 位置
// （成员函数声明符的 `params` 之后，[class.virtual]/2 的 `virt-specifier-seq`）
// 才是关键字，其余任何声明符名位置 / 表达式位置都是普通标识符。
//
// 修前 dcc 的「函数 vs 变量」前瞻只认 `TokKind::Ident`，`CppTok::Kw(Final)`
// 在名字位被判成「既不是函数也不是变量」⇒ 整条声明降级 `CppDecl::Opaque`
// ⇒ sema 硬报 `unsupported opaque declaration:  void final (…)`。
//
// 夹具同时钉住两半（缺一即误伤）：
//   (1) 名字位：`void final (…)` / `void *final (int)`（含 `*` 层）/ 成员位
//       的同名声明都必须解析成**函数**并真的能调用；
//   (2) virt-specifier 位：`int kind () final;` 里的 `final` 仍是关键字
//       （`MemberFn::is_final`），不得被本修法改成「名字 `(params)` 的怪函数」。
//
// `final` 的自由函数与 `final (int)` 是**重载** —— 两者都在名字位写同一个
// 上下文关键字，链接名不同（[over]/[basic.link]），调用点按元数选中。
//
// 类头的 `final` 也必须是关键字：`int_range` 的名字之后、基类子句之前。
// `RESIZABLE = false` 的默认实参必须生效，`int_range<4>::capacity()` 才是 4。
//
// 对照输出（g++ 与 dcc 必须逐字节一致）：`42 7 12`

#include <stdio.h>

struct rtx_insn { int insn_id; };

static int calls = 0;

extern void final (rtx_insn *, FILE *, int);
extern void final_start_function (rtx_insn *, FILE *, int);

void final_start_function (rtx_insn *i, FILE *, int n) { (void) i; calls += n; }
void final (rtx_insn *i, FILE *f, int n) { final_start_function (i, f, n); calls += i->insn_id; }
void *final (int v) { static int slot; slot = v; return &slot; }

/* (2) 控制形：`final` 在 virt-specifier 位仍是关键字（只声明，不取地址/不实例化，
   避免产物里出现 vtable / EH 表）。 */
struct base { virtual int kind (); };
struct derived : base { int kind () final; };

struct range_base { int base_value; };
template<unsigned N, bool RESIZABLE = false>
class int_range final : public range_base
{
public:
  int value;
  int capacity () const { return RESIZABLE ? N + 1 : N; }
};

int main () {
  rtx_insn i;
  i.insn_id = 41;
  final (&i, 0, 1);
  int *p = (int *) final (7);
  int_range<4> range;
  range.base_value = 3;
  range.value = 5;
  printf ("%d %d %d\n", calls, *p, range.capacity () + range.base_value + range.value);
  return 0;
}
