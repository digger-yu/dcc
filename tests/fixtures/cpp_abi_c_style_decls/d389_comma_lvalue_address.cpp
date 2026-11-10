// 缺陷 D389：对**逗号式的结果**取址被 lower_ir 的取址认形表挡住
// （`address of complex expression`）。[expr.comma]/1 规定逗号式的类型与
// 值类别都由**右子式**决定：右子式是 glvalue 时整条式子就是 glvalue，
// `&(0, s)` 合法（g++ 收）。
//
// 修法：`lower_address_of` 补 `Comma` 臂 —— 先求值左子式（副作用不能丢），
// 再对右子式取地址；右子式不是左值时仍落到同一条硬错。本站钉住：全局对象、
// 自增副作用、数组元素、解引用、复合赋值 + 字段五种右子式形态。
#include <cstdio>

struct S {
  int x;
  int y;
};

S s = {1, 2};

int main() {
  S *q = &(0, s);
  q->x = 4;
  int k = 0;
  int a[3] = {1, 2, 3};
  int *p = &(k++, a[1]);
  *p = 9;
  int x = 3;
  int *xp = &x;
  int *dq = &(0, *xp);
  *dq = 5;
  int *fy = &(k += 2, s.y);
  *fy = 8;
  printf("s=%d %d k=%d a1=%d x=%d\n", s.x, s.y, k, a[1], x);
  return 0;
}
