/* `builtin_field_mask_multi_value.c` 的运行期对照：折掉守卫不能改变结果。
 *
 * 同一形状（掩码在两条分支里各赋一个常量、汇合后才用），但把陷阱桩定义成计数器，
 * 于是两道判据都看得见：
 *   - `probe_enc()` 的结果必须与掩码/乘数语义一致（gcc 同题同值）；
 *   - 守卫一次都不能真的执行（`probe_trap_hits == 0`）——gcc/clang 把整条 `if` 消掉。
 */

#define M8 0xffu
#define M8_SHIFTED 0xff00u

static int probe_trap_hits;

void __bad_mask(void)
{
	probe_trap_hits++;
}

static __attribute__((always_inline)) inline unsigned long probe_fmul(unsigned long field)
{
	if ((field | (field - 1)) & ((field | (field - 1)) + 1))
		__bad_mask();
	return field & (0ul - field);
}

static __attribute__((always_inline)) inline unsigned long probe_fmask(unsigned long field)
{
	return field / probe_fmul(field);
}

static __attribute__((always_inline)) inline unsigned short probe_enc(unsigned short v,
								    unsigned short field)
{
	if (__builtin_constant_p(v) && (v & ~probe_fmask(field)))
		__bad_mask();
	return (unsigned short)((v & probe_fmask(field)) * probe_fmul(field));
}

unsigned short probe_out;

int probe_cfg(int high, unsigned short val)
{
	unsigned short mask;

	if (high)
		mask = M8_SHIFTED;
	else
		mask = M8;

	probe_out = probe_enc(val, mask);
	return probe_out;
}

int main(void)
{
	/* field = 0xff00：mask = 0xff，multiplier = 0x100 */
	if (probe_cfg(1, 0x1234) != 0x3400)
		return 1;
	/* field = 0xff：mask = 0xff，multiplier = 1 */
	if (probe_cfg(0, 0x1234) != 0x34)
		return 2;
	if (probe_trap_hits != 0)
		return 3;
	return 0;
}
