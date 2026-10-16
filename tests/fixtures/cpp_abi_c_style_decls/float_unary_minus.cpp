// D52: 浮点一元负号 (`-d` / `-0.25` / `-ld`) 的结果必须保持浮点类型。
//
// 缺陷形状: SSA→AST 重建把 `InstKind::Un` 的结果类型硬写成 `Type::Int`, 于是后端
// 浮点取负分支算在 `%xmm0` 的正确值被消费端补插的 `cvtsi2sd %eax,%xmm0` 覆盖成
// 「无关整数寄存器内容转 double」——不报错、不崩, 只给错值 (实测 0.0 /
// -2147483648.0 / 21.0 等不定形态)。C 前端不经该重建, 同样的 C 代码一直正确。
//
// 本夹具的取舍:
// - 每条 printf 的期望值都**不能**与错值巧合 (刻意不用 `(int)(-0.5)` 这类两侧同为
//   0 的判定, 它什么都证明不了);
// - `lnot_i` / `lnot_ptr` 两条钉住反向护栏: 逻辑非的结果类型必须仍是 int, 否则会插入
//   cvtsd2si 把已算好的 0/1 盖掉 (与 infer_binop_type 里关系运算保持 int 同一条教训)。
//   **注意: 这里刻意不用 `!double`** —— 本站隔离矩阵实测 `!` 作用于浮点操作数时判零读的是
//   **整数 lane** (值已正确载入 %xmm0 却无人使用, 紧跟的 `test %rax,%rax` 用的是陈旧整数
//   寄存器), 于是结果随上下文变化: printf 实参位置恒得 0, `if (!非零浮点)` 反而恒真而
//   **蒙对** `if (!0.0)`。那是与 D52 正交的另一个静默错值缺口 (登记为 D53, 且 C 侧同样
//   命中), 用它会让本夹具长期红;
// - `sub` 用二元减法造负值, 与 D51 期夹具的绕行形态同源, 用于确认两缺陷正交。
#include <cstdio>

static double gs = 0.5;

static double
neg_of (double v)
{
  return -v;
}

int
main (void)
{
  double d = 0.5;
  float f = 0.5f;
  long double ld = 0.5L;
  int n = 5;
  int zero = 0;
  int *pz = &zero;

  /* 1) 赋值取负: 最干净的原始复现 */
  d = 0.5;
  d = -d;
  printf ("d_assign=%f\n", d);

  /* 2) 取负直接作实参 (变量) */
  d = 0.5;
  printf ("d_arg=%f\n", -d);

  /* 3) 取负字面量 (常量折叠那一侧) */
  printf ("lit=%f\n", -0.25);

  /* 4) 嵌套取负 */
  d = 0.5;
  printf ("dbl_neg=%f\n", -(-d));

  /* 5) 取负参与二元运算 */
  d = 0.5;
  printf ("sum=%f\n", (-d) + 3.0);

  /* 6) 取负参与比较 (判定性: 结果类型错则恒假) */
  d = 0.5;
  printf ("cmp=%d\n", (-d) < 0.0 ? 1 : 0);

  /* 7) 取负结果再转整型 (放大到非平凡值, 避开 (int)(-0.5)=0 的巧合) */
  d = 0.5;
  printf ("cast=%d\n", (int) ((-d) * 4.0));

  /* 8) float 取负 */
  f = 0.5f;
  f = -f;
  printf ("flt=%f\n", (double) f);

  /* 9) long double 取负 (x87 那一侧的约定) */
  ld = 0.5L;
  ld = -ld;
  printf ("ld=%.1Lf\n", ld);

  /* 10) 全局对象取负: 读侧与写侧两条路径 */
  printf ("g_arg=%f\n", -gs);
  gs = -gs;
  printf ("g_assign=%f\n", gs);

  /* 11) 经函数返回 */
  printf ("ret=%f\n", neg_of (2.5));

  /* 12) 一元正号 (不经 Un 指令, 保持正确) */
  d = 0.5;
  printf ("plus=%f\n", +d);

  /* 13) 反向护栏: 逻辑非的结果必须是 int 0/1 (整型与指针操作数; 浮点操作数属 D53) */
  printf ("lnot_i=%d\n", !zero);
  printf ("lnot_ptr=%d\n", !pz);

  /* 14) 整型一元负与按位取反 (不得被浮点分支带偏) */
  n = 5;
  n = -n;
  printf ("int_neg=%d\n", n);
  printf ("bitnot=%d\n", ~5);

  /* 15) 二元减法造负值 (与一元负正交的对照) */
  d = 0.0 - 0.5;
  printf ("sub=%f\n", d);

  return 0;
}
