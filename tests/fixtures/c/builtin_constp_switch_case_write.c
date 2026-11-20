/* `__builtin_constant_p(<内联临时量>)` 的实参若被 **switch 臂里的写**改过，必须答 0。
 *
 * 形状取自 drivers/net/wireless/realtek/rtw89/fw.c 的 `__rtw89_fw_download_hdr`：
 *     switch (fw_suit->hdr_ver) {
 *     case 1: truncated = __rtw89_fw_download_tweak_hdr_v1(...); break;
 *     ...
 * 被内联进 `case 1` 的那个体里有 `dst_sec_idx++`（循环计数器），而
 * include/linux/bitfield.h 的守卫是
 *     if (__builtin_constant_p(v) && (v & ~field_mask(field)))
 *             __field_overflow();
 *
 * ipa_modref 的 `scan_stmt` 以前只扫 switch 的选择子与 prelude，不扫 case 体 ⇒
 * `dst_sec_idx++` 不进 `object_writes` ⇒ 那个内联临时量被当成「值恒为声明初值」而入
 * proven 表 ⇒ `__builtin_constant_p` 被折成 1 ⇒ 死支里的 `__field_overflow()` 成为
 * 真引用（链接期 undefined reference）。gcc/clang 对这种实参恒答 0，整条 `if` 消失。
 *
 * 本夹具只到目标文件：`__field_overflow` 故意只有声明，正确产物里不该出现它的引用。
 */

extern void __field_overflow(void); /* 只有声明，没有定义（与 bitfield.h 的桩同形） */

#define HDR_MASK_MID 0xff00u
#define HDR_MASK_LO 0xffu

static __attribute__((always_inline)) inline unsigned probe_enc(unsigned v, unsigned field)
{
	unsigned mask = field / (field & (0u - field)); /* field_mask() 的等价形 */

	if (__builtin_constant_p(v) && (v & ~mask))
		__field_overflow();
	return v & mask;
}

static __attribute__((always_inline)) inline void probe_fill(unsigned *dst, int n, unsigned field)
{
	unsigned sec_idx = 0;
	int i;

	for (i = 0; i < n; i++) {
		*dst |= probe_enc(sec_idx, field);
		sec_idx++;
	}
}

int probe_hdr(int which, unsigned *out, int n)
{
	switch (which) {
	case 0:
		probe_fill(out, n, HDR_MASK_MID);
		return 0;
	case 1:
		probe_fill(out, n, HDR_MASK_LO);
		return 1;
	default:
		return -1;
	}
}
