/* 非 static 的 `always_inline` 定义 + 本 TU 里的非 inline 原型 ⇒ 它同时提供外部定义：
 * 本 TU 的调用点必须内联，但 out-of-line 副本仍要发射（gcc 发 `T`）。
 * 内核同形：mm/page_alloc.c 的 get_pfnblock_migratetype（原型在 pageblock-flags.h）、
 * arch/x86/kernel/tsc.c 的 cyc2ns_read_begin/end（arch/x86/include/asm/timer.h）、
 * kernel/entry/common.c 的 exit_to_user_mode_loop（irq-entry-common.h）、
 * arch/x86/kernel/traps.c 的 is_valid_bugaddr（linux/bug.h）。 */
int alw_ext_provider(int x);

__attribute__((always_inline)) inline int alw_ext_provider(int x)
{
	return x * 2 + 1;
}

int alw_ext_user(int x)
{
	return alw_ext_provider(x);
}

int main(void)
{
	return alw_ext_user(20) == 41 && alw_ext_user(0) == 1 ? 0 : 1;
}
