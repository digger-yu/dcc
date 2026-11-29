// D377 站第二根（守护禁线不 regress 而照出的那一条）：一条聚合的 brace 初值按声明序逐个
// 成员初始化，而 **union 是这条规则里唯一的例外** —— [dcl.init.aggr]/1 只初始化它的
// **首个命名成员**。修前 dcc 的局部聚合就地物化整条轴遇到 union 一律「不认领」，
// 于是 `gcc/gengtype-state.cc:1445` 的
//     struct type loctype = { TYPE_SCALAR, 0, 0, 0, GC_UNUSED, {0} };
// 在上一站新立的红线出口上被响亮拒绝（generator 门禁 7 → 6 枚，一枚原本可编的 TU 被本站
// 自己弄红）。处置不是放宽那条出口，而是补上真正缺的语义。
//
// 判据只此一份：`lower_ir::agg_place_slots` 决定「这个类在本条轴上要占哪几个初始化槽」
// （struct = 全部字段，union = 首个字段），纯度检查 / 形状检查 / 发射三处共用它，
// 不再各写一遍 `for f in abi.fields`。
//
// 首成员铺不满联合体本体时，本体里那段没被覆盖的字节在 [dcl.init.aggr]/1 里是
// **unspecified**（实测 g++ 在同一份脏栈上留下 0x5A 与 0 的混合值），所以「尾巴到底是
// 什么」不能作为判据 —— 拿规范没规定的值当证据正是假绿的另一种形态。本站对那段字节选择
// 逐字节清零（`agg_place_union_tail`：确定性优先于留栈垃圾），而夹具钉的是**有规范凭据**
// 的两件事：首成员拿到自己的那一枚初始化子，以及联合体后面的成员各归各位。
//
// 每枚构造函数体/字段值都用**不同**的量：只有「首个命名成员被写、其余槽各归各位」
// 才同时得到下面的读数；把 union 当 struct 逐成员写会在重叠存储上互相盖掉。
#include <cstdio>

// A: 台账那一形（gengtype-state.cc 的 `struct type`）—— 指针铺满 8 字节的联合体。
struct A {
  int kind;
  int length;
  union {
    const char* param_name;
    int* user_data;
  } u;
};

// B: union 夹在两个标量成员之间 —— 后面的成员必须继续按声明序拿到它自己的那一枚初始化子。
struct B {
  int x;
  union {
    long l;
    int a;
  } u;
  int y;
};

// C: 顶层就是 union 的数组 —— 逐元素都只写首个命名成员。
struct C {
  union {
    long l;
    int a;
  } u;
};

// D: 联合体成员自己是聚合（数组首成员铺满本体）—— 递归下传而不是只写一层。
struct D {
  union {
    int b[2];
    long l;
  } u;
};

// E: 未被初值覆盖的尾部仍要补零（[dcl.init.aggr]/8 的 union 一侧）。
struct E {
  int k;
  union {
    long l;
    int a;
  } u;
  int tail;
};

int main() {
  A a = {5, 7, {0}};
  printf("A %d %d %d\n", a.kind, a.length, (int)(long)a.u.param_name);

  B b = {1, {7}, 2};
  printf("B %d %d %d\n", b.x, (int)b.u.l, b.y);

  B b2 = {3, {112233445566L}, 4};
  printf("C %d %d %d\n", b2.x, (int)(b2.u.l >> 32), b2.y);

  // 联合体那一层多写一对花括号: `{{9}}` 而不是 `{9}` —— 后者是 brace elision
  // ([dcl.init.aggr]/14 的 union 一侧「标量子句直接初始化首个成员」) 那条**单独登记**的轴,
  // 本站不认领（`agg_place_elem_ok` 仍要求聚合位置配列表）。
  C arr[2] = {{{9}}, {{-4}}};
  printf("D %d %d %d\n", arr[0].u.a, arr[1].u.a, (int)(arr[1].u.l >> 32));

  D d = {{{6, 7}}};
  printf("E %d %d\n", d.u.b[0], d.u.b[1]);

  E e = {1, {2}};
  printf("F %d %d %d\n", e.k, (int)e.u.l, e.tail);

  // G: 首成员只占联合体本体一部分的那一形 —— 台账那一形 `struct type` 正是这一格
  // （联合体本体 48 字节而首成员 `type_p` 只 8 字节）。本站**认领**这一形的判据只有
  // 「首个命名成员拿到它自己的那一枚初始化子」，因为本体里未被首成员覆盖的那些字节在
  // [dcl.init.aggr]/1 里是 **unspecified**（实测 g++ 在同一份脏栈上留下 0x5A 与 0 混合，
  // 所以读尾巴的字节会拿「规范没规定的值」当判据 —— 那是假绿的另一种形态，本站不写）。
  // 本站对那段字节选择清零（`agg_place_union_tail`：确定性 > 留栈垃圾），而这里钉的是
  // **首成员的值**与**后面那个槽各归各位**这两件有规范凭据的事。
  union G {
    int small;
    char all[16];
  };
  struct H {
    int k;
    union G g;
    int tail;
  };
  H h = {3, {4}, 5};
  printf("G %d %d %d\n", h.k, h.g.small, h.tail);
  H h2 = {6, {7}, 8};
  printf("H %d %d %d\n", h2.k, h2.g.small, h2.tail);

  return 0;
}
