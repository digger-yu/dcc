/* `field_mask()`/`field_multiplier()` 的守卫在「掩码是两条分支各赋一个常量」时必须折掉。
 *
 * 形状取自 drivers/net/ethernet/intel/ice/ice_common.c 的
 * `ice_fill_tx_timer_and_fc_thresh()`：
 *     if (hw->mac_type == ICE_MAC_E830) { …; fc_thres_m = E830_…_M; }
 *     else                               { …; fc_thres_m = E800_…_M; }
 *     cmd->fc_refresh_threshold = le16_encode_bits(val, fc_thres_m);
 * 内联后的 `field_multiplier(field)` 带有
 *     if ((field | (field - 1)) & ((field | (field - 1)) + 1))
 *             __bad_mask();
 * gcc 的 jump threading 会把汇合点之后的尾块复制到两条边上，掩码在副本里是常量、
 * 守卫折成 0；dcc 不复制控制流 ⇒ 守卫留在产物里 ⇒ `__bad_mask` 成为链接期未定义引用
 * （全树只有 `__compilytime_error` 声明）。
 *
 * 本夹具只到目标文件：`__bad_mask` 故意只有声明，正确产物里不该出现它的引用。
 */

extern void __bad_mask(void); /* 只有声明，没有定义（与 bitfield.h 的桩同形） */

#define M8 0xffu
#define M8_SHIFTED 0xff00u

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
