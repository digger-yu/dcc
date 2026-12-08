/* `__builtin_constant_p`：语法查询，实参不求值。
 *
 * 「常量初值、从未被写、地址未逃逸」的源码局部是**档位相关**的：-O0 不做
 * 过程间常量证明，答 0；-O1 起答 1（gcc 亦然，见 execute/builtin-constant.c
 * 的 `int size = sizeof(int)`）。所以这一支按 __OPTIMIZE__ 分别断言，其余
 * 断言在任何档位都必须一致；volatile 对象的读取永远不是常量。 */
int main(void) {
	int x = 1;
	volatile int v = 3;

	if (__builtin_constant_p(42) != 1)
		return 1;
#ifdef __OPTIMIZE__
	if (__builtin_constant_p(x) != 1)
		return 2;
#else
	if (__builtin_constant_p(x) != 0)
		return 2;
#endif
	if (__builtin_constant_p(((__int128)1 << 100) / 3) != 1)
		return 3;
	if (__builtin_constant_p(v) != 0)
		return 4;
	if (__builtin_constant_p(v + 0) != 0)
		return 5;
	return 0;
}
