/* `IS_ENABLED(关掉的 bool 配置)` / `IS_BUILTIN(=m 的配置)` 守住的整段代码必须消失，
 * 即使守门条件写在一次 `if (!helper(...))` 里、被 helper 的另一个 `if` 再包一层。
 *
 * 现场：drivers/char/tpm/tpm-chip.c
 *     static int tpm_add_hwrng(struct tpm_chip *chip)
 *     {
 *             if (!tpm_is_hwrng_enabled(chip))
 *                     return 0;
 *             ...
 *             return hwrng_register(&chip->hwrng);   // CONFIG_HW_RANDOM=m，只在模块里
 *     }
 *     static bool tpm_is_hwrng_enabled(struct tpm_chip *chip)
 *     {
 *             if (!IS_ENABLED(CONFIG_HW_RANDOM_TPM))   // 该 bool 未打开 ⇒ 恒真
 *                     return false;
 *             ...
 *     }
 * 不展开 `if (!helper())` 这个调用点，dcc 就看不到 helper 恒返 0，`return 0;` 之后
 * 那段继续引用 `hwrng_register` ⇒ 最终链接 undefined reference。
 *
 * 宏链逐字照抄 include/linux/kconfig.h（含 `__or` 的 `__ARG_PLACEHOLDER_##x` 令牌
 * 粘贴），判据用内核真实宏，不是自己写 `if (0)` 糊过去。
 *
 * 反向对照：`CONFIG_LIVE_FEATURE` 真的开着，`live_keep()` 的尾部引用必须留着。
 */

#define __ARG_PLACEHOLDER_1 0,
#define __take_second_arg(__ignored, val, ...) val

#define __and(x, y) ___and(x, y)
#define ___and(x, y) ____and(__ARG_PLACEHOLDER_##x, y)
#define ____and(arg1_or_junk, y) __take_second_arg(arg1_or_junk y, 0)

#define __or(x, y) ___or(x, y)
#define ___or(x, y) ____or(__ARG_PLACEHOLDER_##x, y)
#define ____or(arg1_or_junk, y) __take_second_arg(arg1_or_junk 1, y)

#define __is_defined(x) ___is_defined(x)
#define ___is_defined(val) ____is_defined(__ARG_PLACEHOLDER_##val)
#define ____is_defined(arg1_or_junk) __take_second_arg(arg1_or_junk 1, 0)

#define IS_BUILTIN(option) __is_defined(option)
#define IS_MODULE(option) __is_defined(option##_MODULE)
#define IS_ENABLED(option) __or(IS_BUILTIN(option), IS_MODULE(option))

/* CONFIG_HW_RANDOM=m：autoconf.h 只定义 CONFIG_HW_RANDOM_MODULE。 */
#define CONFIG_HW_RANDOM_MODULE 1
/* CONFIG_HW_RANDOM_TPM 是未打开的 bool（.config 里不存在这个名字）。 */
#define CONFIG_LIVE_FEATURE 1

/* 死分支后的陷阱：一律只声明不定义（同一 TU 内定义的符号不发外部重定位）。 */
extern int trap_hwrng_register(int *p);
extern int live_touch(int *p);

static int tpm_is_hwrng_enabled(int *chip)
{
	if (!IS_ENABLED(CONFIG_HW_RANDOM_TPM))
		return 0;
	if (*chip)
		return 0;
	return 1;
}

static int tpm_add_hwrng(int *chip)
{
	if (!tpm_is_hwrng_enabled(chip))
		return 0;
	return trap_hwrng_register(chip);
}

/* 第二种形状：CONFIG_HW_RANDOM=m ⇒ IS_BUILTIN 为 0（IS_ENABLED 会是 1，别混）。 */
static int random_is_builtin(int *chip)
{
	if (!IS_BUILTIN(CONFIG_HW_RANDOM))
		return 0;
	if (*chip)
		return 0;
	return 1;
}

static int random_add(int *chip)
{
	if (!random_is_builtin(chip))
		return 0;
	return trap_hwrng_register(chip);
}

/* 反向对照：配置项真的开着。 */
static int live_gate(void)
{
	if (!IS_ENABLED(CONFIG_LIVE_FEATURE))
		return 0;
	return 1;
}

int live_keep(int *chip)
{
	if (!live_gate())
		return 0;
	return live_touch(chip);
}

int tpm_chip_register(int *chip)
{
	return tpm_add_hwrng(chip) + random_add(chip);
}
