/*
 * __builtin_memmove 必须支持重叠区间（等价 memmove，而非 memcpy）。
 *
 * 内核 FORTIFY 的 `memmove()` 宏最终展开成 `__builtin_memmove`。dcc 曾把它
 * 和 `__builtin_memcpy` 共用一条正向 `rep movsb`：当 dst > src 且区间重叠时，
 * 源头部被反复写进目标 —— 实测 `mm/memblock.c` 的
 * `memmove(rgn + 1, rgn, …)` 把同一个 region 复制成 4 份，触发
 * `BUG_ON(this->base + this->size > next->base)` 卡死启动。
 *
 * 反向拷贝用 `std; rep movsb; cld`，所以最后再跑一次正向 memcpy，
 * 确认 DF 已被清回 0（否则后续所有 rep/stos 都会反向写）。
 */
#include <string.h>

int main(void)
{
	char a[32];
	char pad[8];
	int i;

	/* 1) dst > src 且重叠：必须反向拷。 */
	for (i = 0; i < 32; i++)
		a[i] = (char)('A' + (i % 26));
	if (__builtin_memmove(a + 2, a, 8) != a + 2)
		return 1;
	if (__builtin_memcmp(a, "ABABCDEF", 8) != 0)
		return 2;

	/* 2) dst < src 且重叠：正向拷。 */
	for (i = 0; i < 32; i++)
		a[i] = (char)('A' + (i % 26));
	if (__builtin_memmove(a, a + 2, 8) != a)
		return 3;
	if (__builtin_memcmp(a, "CDEFGHIJ", 8) != 0)
		return 4;

	/* 3) 不重叠：正向拷。 */
	for (i = 0; i < 32; i++)
		a[i] = (char)('A' + (i % 26));
	if (__builtin_memmove(a, a + 16, 8) != a)
		return 5;
	if (__builtin_memcmp(a, "QRSTUVWX", 8) != 0)
		return 6;

	/* 4) n == 0：不动。 */
	for (i = 0; i < 8; i++)
		pad[i] = (char)('a' + i);
	if (__builtin_memmove(pad, pad, 0) != pad)
		return 7;
	if (__builtin_memcmp(pad, "abcdefgh", 8) != 0)
		return 8;

	/* 5) 反向拷贝之后 DF 必须已清零：正向 memcpy 不能反过来写。 */
	for (i = 0; i < 8; i++)
		pad[i] = (char)('0' + i);
	__builtin_memcpy(pad, "12345678", 8);
	if (__builtin_memcmp(pad, "12345678", 8) != 0)
		return 9;

	return 0;
}
