// D744 收本：语句表达式 `({ ... })` 的主用途在**块作用域** —— gcc 全收且跑值。
// 本站那一问的门槛是「在不在函数体内」，撤窄一分就把这一整族判死（腿 L5 咬这一格）。
// 尺 = 跑值（stdout + 退出码），沿用 `D743` 站那把。
#include <stdio.h>

int add(int a, int b) { return a + b; }

int main(void) {
    int v = ({ 1; });
    int w = ({ int t = 2; t + 1; });
    int arr[2] = { ({ 4; }), ({ 5; }) };
    int s = add(({ 6; }), 7);
    struct T { int a; }; struct T t = { ({ 8; }) };
    int nested = ({ ({ ({ 10; }); }); });
    int *p = &(int){ ({ 9; }) };
    printf("v %d\nw %d\narr %d %d\ns %d\nt %d\nnested %d\np %d\n",
           v, w, arr[0], arr[1], s, t.a, nested, *p);
    return 0;
}
