// CC1 站 (第 18 轮续 6): 函数模板调用「显式模板实参 + 尾部待推导形参」。
//
// 两形都取自 cc1 的 C 前端 TU:
//  (1) `as_a <scalar_float_mode> (mode_to_inner (…))` —— 实参是带
//      `operator machine_mode ()` 的封装类, 形参 `machine_mode` 不含模板形参,
//      [over.best.ics]/1 的用户定义转换序列让这枚候选可行。修前 D279 的
//      「类族名不同 => 确定不可行」否决忽略了转换函数, 显式实参表被误剪。
//      (gcc/c/c-typeck.cc 的 FLOAT_MODE_FORMAT, gcc/machmode.h:389)
//  (2) `safe_dyn_cast <gswitch *> (*gsi_last_bb (bb))` —— 实参是类类型的
//      `operator*` 调用, 被推导的 `U` 只能从它的返回类型得到。
//      (gcc/c/gimple-parser.cc:346, gcc/is-a.h:292)
#include <stdio.h>

enum machine_mode { M0 = 3, M1 = 5, M2 = 9 };

/* 与 machmode.h 同形的两个封装类: 都带 `operator machine_mode ()`。  */
class scalar_mode
{
public:
  scalar_mode () : m_mode (M0) {}
  static scalar_mode from_int (machine_mode m)
  {
    scalar_mode s;
    s.m_mode = m;
    return s;
  }
  operator machine_mode () const { return m_mode; }
  machine_mode mode () const { return m_mode; }

private:
  machine_mode m_mode;
};

class scalar_float_mode
{
public:
  scalar_float_mode () : m_mode (M0) {}
  static scalar_float_mode from_int (machine_mode m)
  {
    scalar_float_mode s;
    s.m_mode = m;
    return s;
  }
  operator machine_mode () const { return m_mode; }
  machine_mode mode () const { return m_mode; }

private:
  machine_mode m_mode;
};

/* 同名的第二枚候选 (machmode.h:396): `U` 只能从 `opt_mode<U>` 推出。  */
template <typename T> class opt_mode
{
public:
  opt_mode () : m_mode (M0) {}
  opt_mode (machine_mode m) : m_mode (m) {}
  machine_mode else_void () const { return m_mode; }

private:
  machine_mode m_mode;
};

/* 真实形状: 非依赖形参 + 只出现在第二枚候选里的推导形参。  */
template <typename T> inline T as_a (machine_mode m)
{
  return T::from_int (m);
}

template <typename T, typename U> inline T as_a (const opt_mode<U> &m)
{
  return as_a<T> (m.else_void ());
}

/* (2) 的现场: `gimple_stmt_iterator::operator*` 返回 `gimple *`。  */
struct gimple
{
  int tag;
};

struct gswitch
{
  int tag;
};

struct iterator
{
  gimple *ptr;
  gimple *operator * () const { return ptr; }
};

iterator last (gimple *p)
{
  iterator it;
  it.ptr = p;
  return it;
}

template <typename T, typename U> inline T safe_dyn_cast (U *p)
{
  return p ? reinterpret_cast<T> (p) : 0;
}

int
main ()
{
  machine_mode m = M1;
  /* (1) 显式 T, 实参经 operator machine_mode () 绑定到非依赖形参。  */
  scalar_mode s = as_a<scalar_mode> (m);
  scalar_float_mode f = as_a<scalar_float_mode> (s);
  printf ("%d %d\n", (int) s.mode (), (int) f.mode ());
  /* 对照: 实参直接是 opt_mode<machine_mode>, 走第二枚候选 (U 被推导)。  */
  opt_mode<machine_mode> om (M2);
  scalar_float_mode g = as_a<scalar_float_mode> (om);
  printf ("%d\n", (int) g.mode ());
  /* (2) 显式 T, U 只能从 `*iterator` 的返回类型 (gimple *) 推出。  */
  gimple gi;
  gi.tag = 7;
  gswitch *sw = safe_dyn_cast<gswitch *> (*last (&gi));
  printf ("%d\n", sw != 0 && reinterpret_cast<void *> (sw)
                      == reinterpret_cast<void *> (&gi));
  return 0;
}
