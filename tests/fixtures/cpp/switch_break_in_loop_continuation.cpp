// §5.11 / §4.4 版本化夹具 (原 /tmp/dcctest/brk.cpp)。
//
// `for { switch { case 1: have = 1; break; } if (have && i == 3) break; }`：
// switch 臂里的 `break` 只能结束 switch，switch 之后那条 `break` 才结束 for。
// SSA→AST 重建曾把 switch 之后的续体内联进 case 体，于是 for 的出口永远到不了，
// 程序死循环。
//
// 期望: g++ 与 dcc 产物都输出 `1 3\n`，退出码 0。
// 运行期 1 = 第一轮打印的 i；3 = 跳出 for 时的 i。

#include <cstdio>

int main ()
{
  int have = 0;
  int i;

  for (i = 1; i <= 4; i += 2)
    {
      switch (i)
	{
	case 1:
	  have = 1;
	  break;
	}
      if (have && i == 3)
	break;
      printf ("%d ", i);
    }
  printf ("%d\n", i);
  return 0;
}
