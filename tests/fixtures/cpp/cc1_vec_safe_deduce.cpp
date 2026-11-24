// CC1 站 (第 18 轮续 7): gcc/vec.h 的 `vec_safe_push` / `vec_safe_reserve` 形状。
//
// 三只 C 前端 TU 的首错同属这一族, 缺口有三处叠在同一个调用上:
//
//  (1) 类模板的第三个形参带**依赖默认实参** (`typename A::default_layout`),
//      函数模板形参是 `vec<T, A, vl_embed> *&v`, 而使用点只写 `vec<c_token, va_gc>`。
//      [temp.arg]/9 要求实参侧先补齐默认再当作同一个类比较。
//  (2) 被推导形参 `T` 在同一个调用里绑定两次: vector 元素来自
//      `typedef struct c_goto_bindings *c_goto_bindings_p` (typedef 目标带着
//      elaborated tag `struct `), 实参 `g` 的声明类型是裸 `c_goto_bindings *`。
//      [dcl.type.elab]/[temp.type]/1: tag 只是语法修饰, 两次绑定是同一个类型;
//      修前 `fold_arg` 的保底分支把**原拼写**带回实参表, 逐字相等判成「推导
//      冲突」⇒ 候选全灭 (c/c-decl.cc:4137 的 `vec_safe_push (label_vars->gotos, g)`)。
//  (3) 尾部形参 `bool exact = false` 的默认实参是 bool 字面量, 在表达式层是
//      `Cast(Bool, IntLit(0))`。修前 D111 的「安全叶子」只认 Int/Float/Str
//      字面量, 少给实参的调用被判「省略处没有默认」⇒ 候选全灭 (c/c-parser.cc
//      与 c-family/c-common.cc 的 `vec_safe_reserve (…, 1)`)。
//
// `g_last_exact` / `g_last_nelems` 让缺省实参的**值**成为可观察输出: 缺省调用
// 必须传 false, 只有显式 `true` 才是 true。
#include <stdio.h>

struct vl_embed { };
struct vl_ptr { };

template<typename, typename, typename> struct vec;

struct va_heap { typedef vl_ptr default_layout; };

/* 与 gcc/vec.h:282 的 `va_heap` 同形: 分配器是**类内静态函数模板**,
   `T` 只出现在形参 `vec<T, va_gc, vl_embed> *&` 里。  */
struct va_gc
{
  typedef vl_embed default_layout;

  template<typename T>
  static void reserve (vec<T, va_gc, vl_embed> *&v, unsigned nelems, bool exact);
};

template<typename T, typename A = va_heap, typename L = typename A::default_layout>
struct vec { };

/* 可嵌入布局的那一支 (vec_safe_* 只接受它)。容量/记账从简, 只保留
   「够不够 / 扩充多少 / exact 取什么」这三件与本族有关的事。  */
template<typename T, typename A>
struct vec<T, A, vl_embed>
{
  T base[8];
  unsigned num;
  unsigned alloc;
};

static int g_last_exact = -1;
static unsigned g_last_nelems = 0;

template<typename T>
void
va_gc::reserve (vec<T, va_gc, vl_embed> *&v, unsigned nelems, bool exact)
{
  g_last_exact = exact ? 1 : 0;
  g_last_nelems = nelems;
  v->alloc = v->num + nelems;
}

template<typename T, typename A>
inline bool
vec_safe_space (const vec<T, A, vl_embed> *v, unsigned nelems)
{
  return v ? v->alloc >= v->num + nelems : nelems == 0;
}

template<typename T, typename A>
inline unsigned
vec_safe_length (const vec<T, A, vl_embed> *v)
{
  return v ? v->num : 0;
}

/* (1) + (3): 实参侧的 template-id 省略了第三个实参; 尾部 `bool exact`
   带缺省值, 调用点常常只给两个实参。  */
template<typename T, typename A>
inline bool
vec_safe_reserve (vec<T, A, vl_embed> *&v, unsigned nelems, bool exact = false)
{
  bool extend = nelems ? !vec_safe_space (v, nelems) : false;
  if (extend)
    A::reserve (v, nelems, exact);
  return extend;
}

/* (2): `T` 既要从 vector 元素推出, 也要从 `const T &obj` 推出。  */
template<typename T, typename A>
inline T *
vec_safe_push (vec<T, A, vl_embed> *&v, const T &obj)
{
  vec_safe_reserve (v, 1);
  v->base[v->num] = obj;
  v->num++;
  return &v->base[v->num - 1];
}

struct c_token
{
  int t;
};

/* (2) 的现场: typedef 目标写成 elaborated `struct c_goto_bindings`。  */
struct c_goto_bindings
{
  int id;
};
typedef struct c_goto_bindings *c_goto_bindings_p;

struct label_vars
{
  vec<c_goto_bindings_p, va_gc> *gotos;
};

struct parser_state
{
  vec<c_token, va_gc> *tokens;
};

static vec<c_goto_bindings_p, va_gc> g_gotos;
static vec<c_token, va_gc> g_tokens;

int
main ()
{
  label_vars lv;
  lv.gotos = &g_gotos;
  g_gotos.num = 0;
  g_gotos.alloc = 0;

  c_goto_bindings g1;
  g1.id = 11;
  c_goto_bindings *g = &g1;
  /* (2) `T` 一次来自 vector 元素 (typedef 目标带 `struct`), 一次来自 `g` 的裸名。  */
  vec_safe_push (lv.gotos, g);
  c_goto_bindings g2;
  g2.id = 22;
  vec_safe_push (lv.gotos, &g2);
  printf ("gotos %u %d %d exact=%d\n", vec_safe_length (lv.gotos),
          g_gotos.base[0]->id, g_gotos.base[1]->id, g_last_exact);

  parser_state ps;
  ps.tokens = &g_tokens;
  g_tokens.num = 0;
  g_tokens.alloc = 0;

  /* (3) 只给两个实参: 省略的 `bool exact` 必须补齐成 false。  */
  bool e1 = vec_safe_reserve (ps.tokens, 1);
  printf ("reserve %d exact=%d nelems=%u\n", (int) e1, g_last_exact,
          g_last_nelems);
  /* 对照: 显式 `true` 走同一条推导路, 但 exact 必须原样传下去。  */
  bool e2 = vec_safe_reserve (ps.tokens, 4, true);
  printf ("reserve2 %d exact=%d nelems=%u\n", (int) e2, g_last_exact,
          g_last_nelems);
  printf ("space %d\n", (int) vec_safe_space (ps.tokens, 1));
  return 0;
}
