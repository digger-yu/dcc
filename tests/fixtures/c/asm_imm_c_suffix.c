/* asm 立即数里的 C 整型后缀（`1U` / `0x2UL` / `3ULL`）。
 *
 * 现场：arch/x86/include/asm/qspinlock_paravirt.h 的 PV_UNLOCK_ASM
 *     "mov $" __stringify(_Q_LOCKED_VAL) ",%eax\n\t"
 * 而 include/asm-generic/qspinlock_types.h 里
 *     #define _Q_LOCKED_VAL (1U << _Q_LOCKED_OFFSET)   其中 _Q_LOCKED_OFFSET = 0
 * 经 stringify 后内联汇编里是字面文本 `mov $(1U << 0),%eax`。GAS 把它折成常量 1，
 * 不发重定位；dcc 曾把 `(1U << 0)` 整串当成符号名，产物里出现
 *     U (1U << 0)
 * 最终链接报 `undefined reference to '(1U << 0)'`。
 *
 * 反向对照：`$sym` 形式（符号地址立即数）必须仍走重定位，不能被本条折成数值。
 */

extern int asm_sym_imm_target;

int asm_imm_u_suffix_shift(void)
{
	int v = 0;
	__asm__ volatile("mov $(1U << 0), %%eax" : "=a"(v) : :);
	return v;
}

unsigned long asm_imm_ul_suffix_hex(void)
{
	unsigned long v = 0;
	__asm__ volatile("mov $(0x2UL), %%eax" : "=a"(v) : :);
	return v;
}

unsigned long long asm_imm_ull_suffix_dec(void)
{
	unsigned long long v = 0;
	__asm__ volatile("mov $(3ULL), %%eax" : "=a"(v) : :);
	return v;
}

/* 符号立即数：必须留下一条指向 asm_sym_imm_target 的重定位。 */
unsigned long asm_imm_symbol_kept(void)
{
	unsigned long v = 0;
	__asm__ volatile("mov $asm_sym_imm_target, %%eax" : "=a"(v) : :);
	return v;
}
