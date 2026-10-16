// D80: 下标 / 解引用 / arrow 成员的**基数**要的都是「那个指针表达式的值」, 而
// `src/semantics.rs::lvalue_address` 给的是「那个 lvalue 所在的地址」—— 两者只在
// 基数是恒等表达式 (id-expression, 可穿透 Cast) 或非 lvalue 的指针 rvalue 时重合。
// 旧实现拿**语法类别**猜这件事 (`Expr::Index` 臂里只在 `arr` 是 `Expr::Member` 且
// 指针类型时补一次加载), 于是同族的其余算子全把偏移加在「存放指针的那个位置」上:
//   * 纯 C `(*gpp)[i]`: g++ `102`, dcc `4214832` (读) / `(*gpp)[i]=v` 直接段错误 (写);
//   * 纯 C `(gpp[0])[i]`、`((int *)(*gpp))[i]`、`(**&gpp)[i]`: 同为静默错值;
//   * C++ native 把 lvalue→rvalue 统一降级成 `Deref(AddrOf(x))` 链, 面积比登记时
//     大得多: 具名全局 `gp[i]` (重建为 `Index{Deref{AddrOf{gp}}}`) g++ `102` /
//     dcc `4210760`, `ghp->p[i]` 把结构体首地址当数组基址读出 `300`,
//     `ghp->pp2[i]` 段错误, `gp[i]=v` 写错位置 (g++ 555 / dcc 101)。
// 修法 (单一真源, 三个消费点共用一张判据表):
//   * 新增 `value_address(resolver, expr)` = 「取 expr 的值」的描述符, 内部用纯函数
//     `needs_load_for_value(expr, desc)` 决定是否补 `AddressBase::PointerValue` 一跳;
//   * `Expr::Index` 的基数、`Expr::Deref` 的 `e`、`Expr::Member{is_arrow:true}` 的
//     `base` 三处一律改调它 —— 后端对 `ExprAddr` 的承诺本就是「递归物化子描述符
//     即得指针值」(见 `codegen/x86_64/mem/access.rs`)。
//   * 判据只看「基数是不是恒等表达式」, **不看描述符的臂型**: `ghp->p` (字段偏移 0)
//     与 `gp` 产出逐字相同的 `GlobalSymbolLoad + Constant(0)`, 前者是子对象地址、
//     后者是指针值本身; `gpp[0]` 的 `PointerValue` 臂说的也只是「元素所在的地址」。
//     直测见 `semantics::tests::d80_*` (9 条)。
//
// 刻意不覆盖的正交缺口 (各自独立登记):
//   * 基数是**标量**的 `(*(p + 1))[i]` (p 为 `int *`): g++ 报 "subscripted value is
//     neither array nor pointer nor vector", dcc 仍编过并给出值 —— 本站不收紧接受面,
//     否则会把今天能编的程序变成拒绝 (§0.3 D94)。
//   * `int (*row)[3]` **形参**: C 前端把声明符解成「3 个 int* 的数组」(AST 里该
//     Ident 的 ty 是 `Array(Ptr(Int), 3)`), 于是 `(*row)[j]` 走「栈上数组」臂拿
//     `lea` 当基址 (g++ 1 / dcc 11); 同一类型的具名全局正确, C++ native 对该形参
//     给的是干净拒绝 (§0.3 D95)。
//   * 引用基数 / `obj[i]` 走 `operator[]`: §0.3 D79 的引用族与运算符重载族, 由各自
//     的臂接手。
#include <cstdio>
struct H
{
  int *p;
  int arr[4];
  int *pp2;
};
int ga[4];
int *gp;
int **gpp;
int gb[2][3];
H gh;
H *ghp;

// ---- 基数已经「就是值」的一类: 改动前后都必须与 g++ 一致 (回归护栏) ----
int o_glob_array(int i)
{
  return ga[i];
}
int o_glob_ptr(int i)
{
  return gp[i];
}
int o_local_ptr(int i)
{
  int *lp = ga;
  return lp[i];
}
int o_param_ptr(const int *p, int i)
{
  return p[i];
}
int o_member_array(int i)
{
  return gh.arr[i];
}
int o_arrow_array(int i)
{
  return ghp->arr[i];
}
int o_glob_2d(int i, int j)
{
  return gb[i][j];
}
int o_decay_row(int j)
{
  return (gb[1])[j];
}
int o_local_member_ptr(int i)
{
  H lh;
  lh.p = ga;
  return lh.p[i];
}
// 非 lvalue 的指针 rvalue 基数: 物化表达式即得值, 补加载就是二次解引用。
int o_rvalue_base(const int *p, int i)
{
  return (p + 1)[i];
}

// ---- D80 正主: 基数是「存放指针的那个对象」, 必须先加载 ----
int o_deref_ptr(int i)
{
  return (*gpp)[i];
}
int o_deref_add_index(int i)
{
  return (gpp[0])[i];
}
int o_double_deref(int i)
{
  return (**&gpp)[i];
}
int o_star_star(int i)
{
  (void)i;
  return **gpp;
}
int o_member_ptr(int i)
{
  return gh.p[i];
}
int o_arrow_ptr_first_field(int i)
{
  return ghp->p[i];
}
int o_arrow_ptr_later_field(int i)
{
  return ghp->pp2[i];
}
int o_cast_ident_ptr(int i)
{
  return ((int *)gp)[i];
}
int o_cast_deref_ptr(int i)
{
  return ((int *)(*gpp))[i];
}
int o_local_deref_ptr(int i)
{
  int *lp = ga;
  int **lpp = &lp;
  return (*lpp)[i];
}
// &E1[E2] 用的是元素地址, 不是基数的值: 补加载只发生在「取基数」那一跳。
int o_addr_of_ptr_elem(int i)
{
  return (int)((long)&gp[i] - (long)ga == (long)i * 4 ? 1 : 0);
}
int o_addr_of_deref_elem(int i)
{
  return (int)((long)&(*gpp)[i] - (long)ga == (long)i * 4 ? 1 : 0);
}

// ---- 写侧: 偏移落在存放指针的位置上就是越界写 (改动前段错误) ----
int w_ptr(int i, int v)
{
  gp[i] = v;
  return ga[i];
}
int w_deref_ptr(int i, int v)
{
  (*gpp)[i] = v;
  return ga[i];
}
int w_member_ptr(int i, int v)
{
  gh.p[i] = v;
  return gh.arr[i];
}
int w_arrow_ptr(int i, int v)
{
  ghp->p[i] = v;
  return ga[i];
}
int w_arrow_later_field(int i, int v)
{
  ghp->pp2[i] = v;
  return ga[i];
}

int call_count;
const int *sink_returner(int v)
{
  call_count++;
  return &ga[v];
}
int o_call_base(int i)
{
  return sink_returner(0)[i];
}

void setup()
{
  for (int i = 0; i < 4; i++)
  {
    ga[i] = 100 + i;
    gh.arr[i] = 300 + i;
  }
  for (int i = 0; i < 2; i++)
    for (int j = 0; j < 3; j++)
      gb[i][j] = i * 10 + j;
  gp = ga;
  gpp = &gp;
  gh.p = ga;
  gh.pp2 = ga;
  ghp = &gh;
}

int main()
{
  setup();
  printf("glob_array %d\n", o_glob_array(2));
  printf("glob_ptr %d\n", o_glob_ptr(2));
  printf("local_ptr %d\n", o_local_ptr(2));
  printf("param_ptr %d\n", o_param_ptr(ga, 2));
  printf("member_array %d\n", o_member_array(2));
  printf("arrow_array %d\n", o_arrow_array(2));
  printf("glob_2d %d\n", o_glob_2d(1, 2));
  printf("decay_row %d\n", o_decay_row(2));
  printf("local_member_ptr %d\n", o_local_member_ptr(2));
  printf("rvalue_base %d\n", o_rvalue_base(ga, 2));
  printf("deref_ptr %d\n", o_deref_ptr(2));
  printf("deref_add_index %d\n", o_deref_add_index(2));
  printf("double_deref %d\n", o_double_deref(2));
  printf("star_star %d\n", o_star_star(2));
  printf("member_ptr %d\n", o_member_ptr(2));
  printf("arrow_ptr_first_field %d\n", o_arrow_ptr_first_field(2));
  printf("arrow_ptr_later_field %d\n", o_arrow_ptr_later_field(2));
  printf("cast_ident_ptr %d\n", o_cast_ident_ptr(2));
  printf("cast_deref_ptr %d\n", o_cast_deref_ptr(2));
  printf("local_deref_ptr %d\n", o_local_deref_ptr(2));
  printf("addr_of_ptr_elem %d\n", o_addr_of_ptr_elem(2));
  printf("addr_of_deref_elem %d\n", o_addr_of_deref_elem(2));
  printf("call_base %d\n", o_call_base(2));
  printf("call_count %d\n", call_count);
  setup();
  printf("w_ptr %d\n", w_ptr(1, 555));
  printf("w_deref_ptr %d\n", w_deref_ptr(2, 777));
  printf("w_member_ptr %d\n", w_member_ptr(3, 888));
  printf("w_arrow_ptr %d\n", w_arrow_ptr(2, 666));
  printf("w_arrow_later_field %d\n", w_arrow_later_field(1, 999));
  return 0;
}
