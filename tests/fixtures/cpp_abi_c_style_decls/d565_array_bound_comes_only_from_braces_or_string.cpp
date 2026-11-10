// D565: 省略的最外层数组边界**只由**顶层裸花括号列表或同编码字符串字面量推出
// ([dcl.array]/1)。本夹具全是正向格（每一格都真跑起来），每格把推出来的边界读成数字，
// 所以「猜出来的尺寸」与「推出来的尺寸」落在不同读数上、不会读成侥幸。
//
// 修前实测（g++ 全拒、dcc `rc=0` 且写产物，`/root/dcc/.work_tmp/st_d669/b/`）：
//   `int r = 7; int main(){ int a[] = r; }`      交 `initializer fails to determine size of 'a'`
//   `int r = 7; int main(){ char s[] = r; }`     同上
//   `int r = 7; int main(){ int a[] = (r); }`    同上（圆括号那一形）
//   `struct P{int x,y;}; P p[] = P{1,2};`        同上（函数式转换那一形：交的是**一枚表达式**，
//                                                不是 braced-init-list，按列表数子句会推成两元素）
// 而块作用域那一臂修前不是「不补边界」，是 `unwrap_or(0)` **猜**出一枚零元素数组。
//
// 反向件（不进本页，都已在 g++ 上量过）：上面四形；另 `char s[] = L"ab"` /
// `wchar_t w[] = "ab"` 是**编码配对**那一问（另一座已在手，`D65`/`D66`）。
//
// 真值（`-std=c++14` 与 `-std=c++17` 逐字同，g++ 与 dcc 两侧同）：
// (ga 12 9) (gs 4 0) (gm 16 4) (gq 16 4) (gp 16 b) (pack 474)
// (local 12 7) (lstr 3 i) (static_local c) (esc 4 10)

#include <cstdio>

struct P {
  int x, y;
};

// 1) 全局：裸花括号列表推出 3
int ga[] = {7, 8, 9};

// 2) 全局：字符串字面量推出 4（含结尾零码元，[lex.string]/14）
char gs[] = "abc";

// 3) 全局：多维、外层省略 + 内层已知 → 2 行
int gm[][2] = {{1, 2}, {3, 4}};

// 4) 全局：结构体数组，列表元素是**嵌套列表**
struct P gq[] = {{1, 2}, {3, 4}};

// 5) 全局：指针数组由字符串字面量列表初始化
char *gp[] = {"a", "bc"};

// 6) 模板参数包：边界要**摊平之后**才数得出（[dcl.init.aggr]/1 的时机那一半）
template <class... T>
int pack_at (int k, T... a) {
  int arr[] = {0, (k + (int)a)...};
  return arr[0] * 1000 + arr[1] * 100 + arr[2] * 10 + arr[sizeof...(T) + 1 - 2];
}

int main () {
  // 1..5：每格把「推出来的边界」与「按边界取到的值」一起读出来
  printf ("(ga %d %d) ", (int)sizeof ga, ga[2]);
  printf ("(gs %d %d) ", (int)sizeof gs, (int)gs[3]);
  printf ("(gm %d %d) ", (int)sizeof gm, gm[1][1]);
  printf ("(gq %d %d) ", (int)sizeof gq, gq[1].y);
  printf ("(gp %d %c) ", (int)sizeof gp, *gp[1]);

  // 6：参数包摊平后 arr 有 1 + sizeof...(T) = 4 个元素，全部取一遍
  printf ("(pack %d) ", pack_at (3, 1, 4));

  // 7) 块作用域：裸列表与字符串各自的推导
  int la[] = {5, 6, 7};
  char ls[] = "hi";
  static const char msg[] = "abc";
  printf ("(local %d %d) ", (int)sizeof la, la[2]);
  printf ("(lstr %d %c) ", (int)sizeof ls, ls[1]);
  printf ("(static_local %c) ", msg[2]);

  // 8) 块作用域的**转义**字符串：边界按解码后的码元数 + 零（`"a\nb"` 是 4 不是 5）
  char esc[] = "a\nb";
  printf ("(esc %d %d)\n", (int)sizeof esc, (int)esc[1]);
  return 0;
}
