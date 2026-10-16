// D92 交叉夹具：非局部对象 `++`/`--` 族（`buf[i]` / `(*p)` 形态的自增 / 自减）。
// 每个观察函数 printf 出「旧值 / 新值 / 基数求值次数」，dcc 与 g++ 必须逐值一致。
//
// 覆盖 D92 放行的四类内存左值：
//   * postfix / prefix 下标（`gbuf[i]++` / `++gbuf[i]`）；
//   * postfix / prefix 解引用（`(*r)++` / `++(*r)`）；
//   * 指针数组元素（`p[0]++` / `--p[2]`，验证 ±1 按 sizeof(S) 缩放）；
//   * 基数是「返回指针的调用」（`(*get_ptr_slot())++`）—— 求值次数必须为 1，
//     否则就是把「地址材料只求一次」退回成 D91 的同型翻倍（静默错值红线）。
//
// 刻意不覆盖的正交缺口（放开只会把干净拒绝升级成静默错值，或属别的 D 号）：
//   * `buf[i] += 5` / `gbuf[i++] += 5`：复合赋值左侧求值两遍 = §0.3 D91；
//   * `f(i)++`（返回引用的调用自增）：比本站更上游 = §0.3 D75 一线；
//   * 元素是聚合（`struct`/`union`/数组）的 `++`：g++ 本身即拒绝，本站判据
//     `mem_lvalue_incdec_form` 对聚合一律退回原「干净拒绝」（由 d92 单测钉，不在
//     这份 g++ 交叉夹具里，因 g++ 不收该程序无法对照）。
#include <cstdio>

struct S {
  int v;
};

static int gbuf[8] = {10, 11, 12, 13, 14, 15, 16, 17};
static int gcalls = 0;

// 返回指向 gbuf[3] 的指针，每次调用累加 gcalls —— 用于钉「基数只求一次」。
static int *get_ptr_slot() {
  gcalls += 1;
  return &gbuf[3];
}

static void f_postfix_index() {
  int old = gbuf[1]++;
  printf("postfix_index %d %d\n", old, gbuf[1]);
}

static void f_prefix_index() {
  int newv = ++gbuf[1];
  printf("prefix_index %d %d\n", newv, gbuf[1]);
}

static void f_postfix_deref() {
  int x = 50;
  int *r = &x;
  int old = (*r)++;
  printf("postfix_deref %d %d\n", old, x);
}

static void f_prefix_deref() {
  int x = 50;
  int *r = &x;
  int newv = ++(*r);
  printf("prefix_deref %d %d\n", newv, x);
}

static void f_ptrarr() {
  S a[3] = {{10}, {20}, {30}};
  S *p[3] = {&a[0], &a[1], &a[2]};
  S *saved = p[0]++; // 旧 p[0]=&a[0](10)，之后 p[0]=&a[1](20)
  S *back = --p[2];  // 旧 p[2]=&a[2](30) 先减成 &a[1](20)，back 取减后新值
  printf("ptrarr %d %d %d\n", saved->v, p[0]->v, back->v);
}

static void f_deref_base_postfix_once() {
  gcalls = 0;
  int old = (*get_ptr_slot())++;
  printf("deref_base_postfix %d %d %d\n", gcalls, old, gbuf[3]);
}

static void f_deref_base_prefix_once() {
  gcalls = 0;
  int newv = ++(*get_ptr_slot());
  printf("deref_base_prefix %d %d\n", gcalls, newv);
}

// 下标本身含副作用时，基数地址与下标各只求一次：`c[i++]++` 里 `i` 每形只加一次。
// 若降级把基数 (arr/idx) 降两遍 (D91 同型缺陷)，`i++` 会触发两次 ⇒ 静默错值。
static void f_index_side_effect() {
  int c[4] = {7, 8, 9, 10};
  int i = 0;
  int a = c[i++]++; // c[0]: 旧 7→8; i→1; a=7
  int b = c[i++]++; // c[1]: 旧 8→9; i→2; b=8
  printf("index_side_effect %d %d %d %d %d\n", a, b, i, c[0], c[1]);
}

int main() {
  f_postfix_index();
  f_prefix_index();
  f_postfix_deref();
  f_prefix_deref();
  f_ptrarr();
  f_deref_base_postfix_once();
  f_deref_base_prefix_once();
  f_index_side_effect();
  return 0;
}
