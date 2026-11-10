/* D796: `static_assert` 这一枚拼法只在 C23 是断言。本夹具站 C23 的**收**侧与值面：
   三个位置的断言 + C23 允许的无消息形 + 宏里换回 `_Static_assert` 的那一形，
   再加一枚「拼法相似」的标识符，证明模式旗没有波及别的名字。
   非 C23 档（gnu11/gnu17）里 `static_assert` 是普通标识符 —— 那一面在
   `tests/integration/c_lang.rs::d796_static_assert_spelling_reads_the_mode_flag` 里逐形量 rc 与产物。 */
#include <stdio.h>

static_assert(sizeof(int) == 4, "int-is-4");
static_assert(1);

struct S {
    static_assert(2 > 1, "in-member");
    int a;
};

void body(void)
{
    static_assert(__alignof__(long) == 8, "in-block");
}

#define CHECK(x) _Static_assert(x, #x)
CHECK(3 > 2);

int static_assert_like = 2;

int main(void)
{
    printf("%d %d %d\n", (int)sizeof(struct S), static_assert_like, (int)_Alignof(struct S));
    return 0;
}
