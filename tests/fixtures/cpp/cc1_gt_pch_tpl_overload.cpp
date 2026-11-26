// 第 18 轮（续 27）：块作用域 `extern` 函数声明是重载集的一部分
//
// [basic.scope.pdecl]/7 + [basic.link]/6：块作用域里的函数声明声明的是**最内层
// 命名空间作用域**的同一函数。`gcc/vec.h:1466-1500` 的 3 参模板正是靠这条声明
// 引出元素类型的重载：
//
//   template <typename T, typename A>
//   void gt_pch_nx (vec<T, A, vl_embed> *v, gt_pointer_operator op, void *cookie)
//   {
//     extern void gt_pch_nx (T *, gt_pointer_operator, void *);   // ← 唯一来源
//     for (unsigned i = 0; i < v->length (); i++)
//       gt_pch_nx (&((*v)[i]), op, cookie);
//   }
//
// dcc 修前把这条 `extern` 整条吞成 no-op，名字不进任何作用域 —— 实例体
// （T = c_token）里只剩 `gcc/ggc.h:358` 的 `gt_pch_nx (bool)` 一枚候选，
// 报
//   too many arguments to function 'gt_pch_nx' (3 of 1 parameters supplied)
//   [candidate parameters: (bool)]
// （`c/c-decl.cc` 首错，使用点
// `__dcc_tplfn_gt_pch_nx_535_c_token_va_gc`）。
//
// 使用点必须排在 `gt_pch_nx (c_token *, …)` 的命名空间作用域**声明之前** ——
// `build/gcc/gt-c-c-decl.h` 就是「先发 vec 的 pch 函数、后发 c_token 的重载」，
// 否则那些模板体里的 `extern` 声明是多余的，夹具也就测不到这条缺口。
#include <stdio.h>

typedef void (*gt_pointer_operator) (void *, void *, void *);

struct vl_embed { };
struct va_gc { typedef vl_embed default_layout; };

template <typename T, typename A, typename L = typename A::default_layout>
struct vec;

template <typename T, typename A>
struct vec<T, A, vl_embed>
{
  T *q;
  unsigned m_num;
  unsigned length () const { return m_num; }
  T &operator[] (unsigned i) { return q[i]; }
};

// ggc.h 的普通内联重载：修前是唯一候选（1 形参）。
inline void gt_pch_nx (bool) { }

// vec.h 的 3 参模板：体内那条 `extern` 声明给出 T* 的重载。
template <typename T, typename A>
void gt_pch_nx (vec<T, A, vl_embed> *v, gt_pointer_operator op, void *cookie)
{
  extern void gt_pch_nx (T *, gt_pointer_operator, void *);
  for (unsigned i = 0; i < v->length (); i++)
    gt_pch_nx (&((*v)[i]), op, cookie);
}

struct c_token
{
  int value;
  int *link;
};

static int walked;

// 使用点：此刻命名空间作用域还没有 `gt_pch_nx (c_token *, …)` 的声明。
static void walk_tokens (vec<c_token, va_gc> *x, gt_pointer_operator op,
                         void *cookie)
{
  gt_pch_nx (x, op, cookie);
}

// 与 gt-c-c-decl.h 同形：非模板重载的定义排在 vec 那一族**之后**。
void gt_pch_nx (c_token *x, gt_pointer_operator op, void *cookie)
{
  walked++;
  gt_pch_nx (true); // ggc.h 的 1 参重载仍可选中
  op (&x->link, 0, cookie);
}

static void bump_link (void *slot, void *base, void *cookie)
{
  (void) base;
  (void) cookie;
  *(*(int **) slot) += 100;
}

int main ()
{
  c_token toks[3];
  int extra[3];
  for (int i = 0; i < 3; i++)
    {
      toks[i].value = i + 1;
      extra[i] = 10 * (i + 1);
      toks[i].link = &extra[i];
    }
  vec<c_token, va_gc> v;
  v.q = toks;
  v.m_num = 3;
  walk_tokens (&v, bump_link, 0);
  printf ("%d %d %d %d\n", walked, extra[0], extra[1], extra[2]);
  return (walked == 3 && extra[0] == 110 && extra[1] == 120 && extra[2] == 130)
             ? 0
             : 1;
}
