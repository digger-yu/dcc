/* 反向护栏：`__builtin_constant_p()` 的语义边界。
 *
 *  - 实参是**被 switch 臂里的写改过的内联临时量**（循环计数器 `idx++`）⇒ 0；
 *  - 实参是整型常量表达式 ⇒ 1；
 *  - 实参是运行时形参 ⇒ 0。
 *
 * 判定结果必须能在运行期看见：守卫写成 bitfield.h 的样子，
 * 一旦把运行期计数器误判成常量，`idx & ~mask` 非零就会调用 `__field_overflow()`；
 * 正确产物里该调用永不发生（gcc/clang 把整条 `if` 消掉）。
 *
 * 形状来源同 `builtin_constp_switch_case_write.c`：realtek rtw89 的
 * `switch (hdr_ver) { case 1: ...v1(...) }` 内联出带 `dst_sec_idx++` 的循环。
 */

#define HDR_MASK_BIT 1u

static int trap_hits;

void __field_overflow(void)
{
	trap_hits++;
}

static __attribute__((always_inline)) inline unsigned probe_enc(unsigned v, unsigned field)
{
	unsigned mask = field / (field & (0u - field));

	if (__builtin_constant_p(v) && (v & ~mask))
		__field_overflow();
	return v & mask;
}

static __attribute__((always_inline)) inline void probe_fill(unsigned *dst, int n, unsigned field)
{
	unsigned idx = 0;
	int i;

	for (i = 0; i < n; i++) {
		*dst |= probe_enc(idx, field);
		idx++;
	}
}

int probe_hdr(int which, unsigned *out, int n)
{
	switch (which) {
	case 0:
		probe_fill(out, n, HDR_MASK_BIT);
		return 0;
	default:
		return -1;
	}
}

int probe_runtime_param(int runtime)
{
	return __builtin_constant_p(runtime);
}

int main(int argc, char **argv)
{
	unsigned out = 0;
	unsigned expect = (0u & 1u) | (1u & 1u) | (2u & 1u) | (3u & 1u);

	(void)argv;
	if (__builtin_constant_p(1234u) != 1)
		return 1;
	if (probe_hdr(0, &out, 4) != 0)
		return 2;
	if (trap_hits != 0)
		return 3; /* 运行期计数器被误判成常量 */
	if (out != expect)
		return 4;
	if (__builtin_constant_p(out) != 0)
		return 5; /* 运行期局部 ⇒ 0 */
	if (probe_runtime_param(argc) != 0)
		return 6; /* 运行期形参 ⇒ 0 */
	return 0;
}
