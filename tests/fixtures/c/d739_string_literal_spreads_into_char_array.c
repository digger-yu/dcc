// D739 收本：**一枚字符串字面量摊开成它所要建的那个 char 数组**。
// 尺 = 跑值（红线是静默错值：两侧都 rc=0 落产物，只有跑出来才知道窄了一格）。
// 两格独立：①省略边界时**大小**按摊开算（不是条目数）；②明写边界时**内容**照样摊开。
#include <stdio.h>

char *a1 = (char[]){"xy"};   // 省略边界：大小 3（含收尾 0），内容 "xy"
char *a2 = (char[]){"x"};    // 一枚字符也是 2
char *a3 = (char[4]){"xy"};  // 明写边界：大小 4 不许被改写，内容仍要摊 + 补零
char *a4 = (char[]){"abc"};  // 摊开最长那一形（修前本站大小算成 1 ⇒ 写界内也越界 rc=139）
char sq[] = "xy";            // 具名声明符那一臂：本来就对，改读同一座后不许退化
char m[] = {'a', 'b', 0};    // 控制：逐枚元素的形

int main(void) {
    printf("a1 %s %d\n", a1, (int)sizeof((char[]){"xy"}));
    printf("a2 %s %d\n", a2, (int)sizeof((char[]){"x"}));
    a3[2] = 'Z';
    printf("a3 %s %d\n", a3, (int)sizeof((char[4]){"xy"}));
    a4[2] = '!';   // 写在界内：`(char[]){"abc"}` 的大小是 4，末位是收尾 0
    printf("a4 %s\n", a4);
    printf("sq %s %d\n", sq, (int)sizeof sq);
    printf("m %s %d\n", m, (int)sizeof m);
    {
        char *b = (char[]){"xy"};   // 块作用域同一格
        b[0] = 'Z';
        printf("b %s\n", b);
    }
    return 0;
}
