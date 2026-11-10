/* D94 —— 下标运算的**非法形**（拒绝件）。
   本夹具不为了跑，只为了「dcc 与 gcc 都必须拒绝，而且理由同侧」。
   tests/integration/c_lang.rs 里的 `c_subscript_type_errors_are_rejected` 逐条点名
   四句判据原文，并且拿同一份源喂 gcc，比较两边的退出码（单向绿不算绿：只测 dcc
   报错，测不出「gcc 其实收这个形」那一侧的过度拒绝）。

   站上之前这四形全被 dcc 编过：基数是标量那一形（本站的起点）`rc=0` 且产物运行时
   SIGSEGV —— 属于「产出坏 .o」那条红线。`void *` 基数那一形 dcc 静默交一个按错元素
   尺寸算出来的值（实测 16266312 那种数量级），gcc 是 error。 */

struct S {
  int f;
};

void f(void)
{
}

/* 1. 基数是标量：gcc “subscripted value is neither array nor pointer nor vector”。
   台账原文那一形 `(p + 1)[i]` 在这里（p 是 int，加法结果还是 int）。 */
int bad_scalar_base(void)
{
  int p = 1;
  int i = 2;
  return (p + 1)[i];
}

/* 2. 基数是浮点：同一句判据。 */
double bad_double_base(double d, int i)
{
  return d[i];
}

/* 3. 基数是结构体对象：同一句判据。 */
int bad_struct_base(struct S s, int i)
{
  return s[i];
}

/* 4. 基数是函数设计器（不是指针）：同一句判据。 */
int bad_func_base(int i)
{
  return f[i];
}

/* 5. 两侧都是指针：没有整数一侧 —— gcc “array subscript is not an integer”。 */
int bad_both_pointers(int *a, int *b)
{
  return a[b];
}

/* 6. 索引是浮点：同一句判据。 */
int bad_float_index(int *p, double d)
{
  return p[d];
}

/* 7. 基数是 `void *`、元素类型不完整 —— gcc “invalid use of void expression”。
   🔴 `D1003` 改钉留痕（实测 `.work_tmp/st_d1003/ab_host_*.jsonl` 四档同判）：原来那一形
   `return vp[i];` 是**要值**的一形，宿主答的是 «void value not ignored as it ought to be»
   （另加一句 «dereferencing ‘void *’ pointer» warning，台账 `D1003` 站新立的 ⚪ `D1017`），
   那句现在由**建树期**发出；dcc 一有建树期的硬错就不再进 lower 期 ⇒ 本枚留在原形会吞掉
   其余七形的 lower 期句子。故本形改成**只求值不要值**的赋值形：宿主同样拒、句子与 lower 期
   一致（`vp[i] = 1` ⇒ warning 1:27 + error 1:31）；要值那一形由 🟢 `D1003` 的腿钉住。 */
void bad_void_pointer(void *vp, int i)
{
  vp[i] = 1;
}

/* 8. 基数是函数指针：不是对象指针 —— gcc “subscripted value is pointer to function”。
   这一形原先 dcc 也照收（判据只看「是指针」就会放过它）。 */
int bad_function_pointer(void (*fp)(void))
{
  return fp[0];
}
