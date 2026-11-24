// CC1 站（gcc/attribs.h:142-168 的形状）: 同名的两枚
//   template <typename T> bool canon (const char *&s, T &l);   // 2 形参模板
//   tree canon (tree);                                        // 1 形参非模板
// 调用 `canon (s, len)` 的实参个数与**非模板**那一族不符 ⇒ [over.match.viable]/1
// 把非模板候选整体排除, 推导成功的模板必须胜出。修前 native 把「同名非模板全非
// 同元数」当成判不出而交回 sema, 调用点只剩 1 形参的非模板 ⇒
// `invalid conversion from 'char *' to 'tree_node *' in call argument`
// (c-convert 的错误首错)。
#include <stdio.h>

struct tree_node
{
  int kind;
};

typedef struct tree_node *tree;

static int canon_hits;

template <typename T>
inline bool canon (const char *&s, T &l)
{
  if (l > 4 && s[0] == '_' && s[1] == '_' && s[l - 1] == '_' && s[l - 2] == '_')
    {
      s += 2;
      l -= 4;
      ++canon_hits;
      return true;
    }
  return false;
}

inline tree canon (tree attr_name)
{
  return attr_name;
}

static tree make_node (int k)
{
  static struct tree_node n;
  n.kind = k;
  return &n;
}

int main ()
{
  const char *s = "__attr__";
  unsigned long l = 8;
  int stripped = canon (s, l) ? 1 : 0;
  printf ("%d %lu %s %d\n", stripped, l, s, canon_hits);
  printf ("%d\n", canon (make_node (7))->kind);
  return 0;
}
