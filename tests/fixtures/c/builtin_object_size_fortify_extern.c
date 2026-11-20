/*
 * 脱离内核头文件的 FORTIFY memset 判据夹具（内核 arch/x86/kernel/head64.c
 * 的 clear_bss() 形状）。
 *
 * include/linux/fortify-string.h 的 fortify_memset_chk() 只做一件事：
 *
 *     if (p_size != SIZE_MAX && p_size < size)
 *             fortify_panic(...);
 *
 * 对 `extern char buf[];` 这种"对象大小未知"的目标，p_size 必须是 SIZE_MAX，
 * 检查才折得掉。dcc 曾把未知答成 0，于是 0 != SIZE_MAX && 0 < size 恒真，
 * 死分支里的 panic 桩被发出 —— 内核里就是 clear_bss() 在 IDT 建立前
 * __fortify_panic → WARN → BUG → triple fault。
 */
typedef __SIZE_TYPE__ size_word;

extern char ext_buf[];
extern void fortify_panic_stub(void);

#define SIZE_MAX_W ((size_word)-1)

static int fortify_memset_chk(size_word size, size_word p_size, size_word p_size_field)
{
	(void)p_size_field;
	if (p_size != SIZE_MAX_W && p_size < size)
		return 1;
	return 0;
}

void clear_bss_like(size_word n)
{
	if (fortify_memset_chk(n, __builtin_object_size(ext_buf, 0),
			       __builtin_object_size(ext_buf, 1)))
		fortify_panic_stub();
}
