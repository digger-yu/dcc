#include <stdio.h>
/* D785：`__alignof__(对象)` 要答**声明写下的那一枚**（修前答类型的）。
 * 本只打印查询值——地址那一半归 🔴 `D786`、尺寸那一半归 🔴 `D787`，本站不冒充。 */
_Alignas(32) char b;                  /* 抬 */
_Alignas(8) int arr[3];               /* 数组：8 而不是元素的 4 */
_Alignas(long double) char c;         /* 类型形 */
__attribute__((aligned(64))) char g;  /* 属性抬 */
__attribute__((aligned(1))) int x;    /* 属性降：gcc 答 1（尺寸仍是 4） */
int plain;                            /* 没写声明：答类型的 4 */
_Alignas(__alignof__(b)) char fed;    /* 查询值喂回说明符 */
_Thread_local _Alignas(16) char t;    /* TLS */
void h(void) {
    _Alignas(64) char loc;            /* 块作用域 */
    static _Alignas(32) int st;       /* 块作用域 static */
    printf("%d %d\n", __alignof__(loc), __alignof__(st));
}
int main(void) {
    h();
    printf("%d %d %d %d %d %d %d %d\n", __alignof__(b), __alignof__(arr), __alignof__(c),
           __alignof__(g), __alignof__(x), __alignof__(plain), __alignof__(fed),
           __alignof__(t));
    return 0;
}
