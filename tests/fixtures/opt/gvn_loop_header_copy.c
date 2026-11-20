/*
 * AST-GVN 循环头作废：拷贝传播不得穿进循环条件。
 *
 * 现场（`lib/raid6/mktables` 空转 15 小时）：
 *   `gfpow()` 里 `gfmul(a, a)` 内联后，两个形参从**同一个实参**拷贝而来，
 *   `ast_gvn` 因此登记 `copies[b] = a`，并把它搬进 gfmul 的 `while (b)`
 *   ⇒ `while (a)`。循环体里 `a` 与 `b` 各自被改写，第二轮起两者不再相等，
 *   `b` 归零后条件仍读非零的 `a` ⇒ 死循环。
 *
 * 本夹具用 GF(2^8) 的乘法/幂表把这个形状钉住：只要能编出来并**在时限内**
 * 退出且自校验通过，就说明循环头没有被错误代换。
 */

#include <stdint.h>

static uint8_t gfmul(uint8_t a, uint8_t b)
{
	uint8_t v = 0;

	while (b) {
		if (b & 1)
			v ^= a;
		a = (a << 1) ^ (a & 0x80 ? 0x1d : 0);
		b >>= 1;
	}

	return v;
}

static uint8_t gfpow(uint8_t a, int b)
{
	uint8_t v = 1;

	b %= 255;
	if (b < 0)
		b += 255;

	while (b) {
		if (b & 1)
			v = gfmul(v, a);
		a = gfmul(a, a);
		b >>= 1;
	}

	return v;
}

int main(void)
{
	int i;

	/* 已知值：GF(2^8)（多项式 0x11d）里 3*7 = 9，3^254 * 3 = 1。 */
	if (gfmul(3, 7) != 9)
		return 1;
	if (gfmul(2, 0x80) != 0x1d)
		return 2;

	/* 逆元恒等式：x^-1 == x^254，逐项校验 1..254。 */
	for (i = 1; i < 255; i++) {
		uint8_t inv = gfpow((uint8_t)i, 254);

		if (gfmul(inv, (uint8_t)i) != 1)
			return 3;
	}

	/* 2 的幂表与乘表必须互相印证。 */
	for (i = 0; i < 8; i++) {
		if (gfmul(1 << i, 2) != (i == 7 ? 0x1d : (1 << (i + 1))))
			return 4;
	}

	return 0;
}
