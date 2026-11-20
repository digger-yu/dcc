/* include/linux/bitfield.h 的 u8 编码链（真树形状）
 *
 * u8_encode_bits() 的 field_mask() 是「192 / 64」这种常量除法。开启覆盖率插桩
 * （-fsanitize-coverage=trace-pc / trace-cmp）后，插桩点曾挡住常量求值器，
 * 使 `if (__builtin_constant_p(v) && (v & ~field_mask(field)))` 折不成常量，
 * 把只有声明没有定义的 __field_overflow 留进 .o。
 *
 * 判据：这两条「装得下」的调用不得在产物里留下任何 trap 引用
 * （反向对照「越界必须留」由 bitfield_const_encode_traps.c 负责）。 */
typedef unsigned char u8;
typedef unsigned long long u64;

extern void trap_bad_mask(void);
extern void trap_field_overflow(void);

static __attribute__((always_inline)) inline u64 field_multiplier(u64 field)
{
	if ((field | (field - 1)) & ((field | (field - 1)) + 1))
		trap_bad_mask();
	return field & -field;
}

static __attribute__((always_inline)) inline u64 field_mask(u64 field)
{
	return field / field_multiplier(field);
}

static __attribute__((always_inline)) inline u8 u8_encode_bits(u8 v, u8 field)
{
	if (__builtin_constant_p(v) && (v & ~field_mask(field)))
		trap_field_overflow();
	return (u8)((v & field_mask(field)) * field_multiplier(field));
}

/* GENMASK(7, 6) = 192：field_mask(192) = 3，1/2 都装得下 */
u8 c1_u8_fits(void)
{
	return u8_encode_bits(1, 192);
}

u8 c2_u8_fits(void)
{
	return u8_encode_bits(2, 192);
}
