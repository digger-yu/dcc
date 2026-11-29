/* Test: <stdnoreturn.h> noreturn macro and <stdalign.h> macros */
/* 🔴 `D801` 改钉：gcc 只在显式 `#include <stdnoreturn.h>` / `<stdalign.h>` 时定义这三枚宏；
 * 本站不再把它们当模式默认注入 ⇒ 绿件按真实用法在这里自己定义，继续测宏展开那一轴。 */
#define noreturn _Noreturn
#define alignas _Alignas
#define alignof _Alignof

/* noreturn should expand to _Noreturn */
noreturn void foo(void) { while(1) {} }

/* alignas/alignof should work via macro in C11 mode */
#if defined(__STDC_VERSION__) && __STDC_VERSION__ >= 201112
/* alignof test */
int a = _Alignof(int);

/* alignas test */
alignas(16) int x;
#endif

int main(void) { return 0; }
