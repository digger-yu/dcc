/*
 * __builtin_object_size / __builtin_dynamic_object_size 语义矩阵。
 *
 * 期望值与 GCC 13.3 -O2 实测一致（`gcc -O2` 与本夹具的 dcc 产物 stdout 逐字节对照）：
 *   - type & 2 == 0（mode 0/1，"最大已知大小"）未知 → (size_t)-1；
 *   - type & 2 != 0（mode 2/3，"最小已知大小"）未知 → 0；
 *   - 完整数组：mode 0/1 都是数组总大小（退化到 &a[0] 后最近包围子对象仍是数组）；
 *   - 结构体数组成员：mode 0 给整个结构体、mode 1 给整个数组（不是元素大小）；
 *   - 外部不完整数组 / 函数形参指针：未知；
 *   - 字符串字面量：含结尾 NUL；
 *   - 指针算术：按偏移扣减。
 *
 * 内核 FORTIFY 的 `if (p_size != SIZE_MAX && p_size < size)` 依赖第一、二条：
 * 未知答 0 会把 `memset(extern_array, …)` 误判为越界（clear_bss → triple fault）。
 */
#include <stdio.h>

extern char ext_arr[];
char g_arr[16];
char g_str[] = "hello";
struct S {
	char a[8];
	int b;
};
struct S g_s;
struct F {
	int n;
	char fam[];
};
struct F g_f;
struct N {
	int x;
	struct {
		char a[8];
		int b;
	} in;
};
struct N g_n;
union U {
	char a[8];
	int b;
};
union U g_u;

#define P(name, expr)                                                          \
	printf("%-20s O=%zu,%zu,%zu,%zu D=%zu,%zu,%zu,%zu\n", name,             \
	       __builtin_object_size(expr, 0), __builtin_object_size(expr, 1),   \
	       __builtin_object_size(expr, 2), __builtin_object_size(expr, 3),   \
	       __builtin_dynamic_object_size(expr, 0),                            \
	       __builtin_dynamic_object_size(expr, 1),                            \
	       __builtin_dynamic_object_size(expr, 2),                            \
	       __builtin_dynamic_object_size(expr, 3))

/* noipa: 让 gcc 不要做 IPA 常量传播，形参指针才是真正的"未知"
 * （否则 gcc 会把 `param_ptr(g_arr)` 内联后答 16，那测的是 gcc 的 IPA 能力，
 * 不是 __builtin_object_size 的语义）。 */
static void param_ptr(char *q) __attribute__((noipa));
static void param_struct(struct S *p) __attribute__((noipa));

static void param_ptr(char *q)
{
	P("param char*", q);
	P("param char*+1", q + 1);
	P("&param[2]", &q[2]);
}

static void param_struct(struct S *p)
{
	P("param S*", p);
	P("p->a", p->a);
	P("&p->a[0]", &p->a[0]);
	P("&p->a[2]", &p->a[2]);
	P("&p->b", &p->b);
	P("&p->a", &p->a);
}

int main(void)
{
	char l_arr[16];
	struct S l_s;

	P("extern char[]", ext_arr);
	P("&extern[0]", &ext_arr[0]);
	P("global char[16]", g_arr);
	P("&global[2]", &g_arr[2]);
	P("global+2", g_arr + 2);
	P("2+global", 2 + g_arr);
	P("cast global", (char *)g_arr);
	P("local char[16]", l_arr);
	P("&local[3]", &l_arr[3]);
	P("local+3", l_arr + 3);
	P("&g_s", &g_s);
	P("g_s.a", g_s.a);
	P("&g_s.a", &g_s.a);
	P("&g_s.a[2]", &g_s.a[2]);
	P("&g_s.b", &g_s.b);
	P("l_s.a", l_s.a);
	P("&l_s.b", &l_s.b);
	P("(char*)&g_s", (char *)&g_s);
	P("(char*)&g_s+4", (char *)&g_s + 4);
	P("g_n.in", &g_n.in);
	P("g_n.in.a", g_n.in.a);
	P("&g_n.in.a[2]", &g_n.in.a[2]);
	P("&g_n.in.b", &g_n.in.b);
	P("g_u.a", g_u.a);
	P("&g_u.a[1]", &g_u.a[1]);
	P("&g_u.b", &g_u.b);
	P("g_f.fam", g_f.fam);
	P("g_str", g_str);
	P("string lit", "abcd");
	P("&string lit[2]", &"abcd"[2]);
	param_ptr(g_arr);
	param_struct(&g_s);

	/* 反向护栏：未知对象的 mode 0/1 必须是 SIZE_MAX（不是 0）——内核 FORTIFY
	 * 的 `p_size != SIZE_MAX` 判据靠它折掉检查；mode 2/3 的未知才是 0。 */
	if (__builtin_object_size(ext_arr, 0) != (size_t)-1)
		return 1;
	if (__builtin_object_size(ext_arr, 1) != (size_t)-1)
		return 2;
	if (__builtin_dynamic_object_size(ext_arr, 0) != (size_t)-1)
		return 3;
	if (__builtin_object_size(ext_arr, 2) != 0)
		return 4;
	if (__builtin_object_size(ext_arr, 3) != 0)
		return 5;
	/* 成员子对象：数组成员是整数组（8），整体是结构体（12）。 */
	if (__builtin_object_size(g_s.a, 1) != 8)
		return 6;
	if (__builtin_object_size(g_s.a, 0) != 12)
		return 7;
	return 0;
}
