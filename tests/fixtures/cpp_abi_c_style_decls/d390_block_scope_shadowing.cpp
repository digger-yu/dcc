// 缺陷 D390：块作用域同名局部曾复用全局符号（内层 `int gv = 100` 把全局 `gv`
// 的栈槽改写成内层槽位，作用域退出后全局读到 100）。根因是 codegen 的 `var_map`
// 按**名字**建平坦表，而 C++ 允许内层重声明外层/全局同名对象。
//
// 修法：自动存储期对象的槽名逐符号唯一（`name#symbol-id`），声明与全部引用走
// 同一个 `local_slot_name`。本站钉住五个方向 —— 全局被块遮蔽、函数局部被内层块
// 遮蔽、多层嵌套、for 初始化变量在循环后仍可见、形参被内层块遮蔽后仍可取回。
// 变参伪形参 `...` 必须逐字保留（它不是可寻址对象，加了后缀就不被认成变参）。
#include <cstdio>

int gv = 4;
int gx = 30;

int read_gv() { return gv; }

int shadow_param(int p) {
  int r = p;
  { int p = 100; (void)p; }
  return r + p;  // 形参 p 仍是 3: 3 + 3
}

int main() {
  printf("global=%d\n", gv);
  { int gv = 100; printf("block_shadow=%d\n", gv); }
  printf("global_after=%d\n", gv);

  int gv_local = 7;
  { int gv_local = 8; printf("outer_shadow=%d\n", gv_local); }
  printf("outer_after=%d\n", gv_local);

  int x = 1;
  {
    int x = 2;
    printf("lvl1=%d\n", x);
    { int x = 3; printf("lvl2=%d\n", x); }
    printf("lvl1_after=%d\n", x);
  }
  printf("lvl0=%d\n", x);

  for (int x = 5; x < 6; x++) printf("loop=%d\n", x);
  printf("loop_after=%d\n", x);

  printf("fn=%d\n", read_gv());
  printf("param=%d\n", shadow_param(3));
  printf("sum=%d\n", gv + gx + x);
  return 0;
}
