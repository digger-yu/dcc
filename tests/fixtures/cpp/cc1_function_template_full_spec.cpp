#include <stdio.h>

struct vrange { int kind; };
struct irange : vrange { int value; };
struct prange : vrange { int value; };

template <typename T>
inline bool is_a (vrange &v)
{
  return v.kind == 9;
}

template <typename T>
inline bool is_a (const vrange &v)
{
  const T &derived = static_cast<const T &> (v);
  return is_a <T> (const_cast<T &> (derived));
}

template <>
inline bool is_a <irange> (vrange &v);

template <>
inline bool
is_a <irange> (vrange &v)
{
  return v.kind == 1;
}

template <typename T>
int pick (T x)
{
  return 1;
}

template <>
int pick <int> (int x)
{
  return x + 10;
}

int main ()
{
  irange i;
  prange p;
  i.kind = 1;
  i.value = 0;
  p.kind = 2;
  p.value = 0;
  vrange &vi = i;
  vrange &vp = p;
  const vrange &ci = i;
  const vrange &cp = p;
  int r1 = is_a <irange> (vi);
  int r2 = is_a <prange> (vp);
  int r3 = is_a <irange> (ci);
  int r4 = is_a <prange> (cp);
  int r5 = pick (5);
  int r6 = pick (5L);
  printf ("%d %d %d %d %d %d\n", r1, r2, r3, r4, r5, r6);
  return 0;
}
