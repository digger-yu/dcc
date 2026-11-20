/*
 * 函数侧的同一条判据：`section` 不是 DCE 硬根，`used` 才是。
 *
 * 内核 `__init` 就是 `__section(".init.text")`。旧判据把“非 inline 的 section 函数”
 * 无条件当根，于是模块里没人引用的 `static __init` 助手照样发射；8250_ingenic 的
 * earlycon setup 函数就是这么把 fdt_* 引用带进 `.init.text` 的。
 *
 * 判据：`dead_setup`（未引用、无 used）删除；`live_setup`（地址被全局变量取走）与
 * `used_setup`（带 used）保留；`.dce_init_probe` 节仍在。
 * 对 `live_setup` 用取地址而不是直接调用：dcc 目前对只被调用一次的 static 函数
 * 仍会内联（`noinline` 在这个形状下不生效），内联后独立副本本来就该删；取地址
 * 才能稳定地检查“被引用 ⇒ 保留”。
 */
static __attribute__((noinline, section(".dce_init_probe"))) int dead_setup(void)
{
	return 1;
}

static __attribute__((noinline, section(".dce_init_probe"))) int live_setup(void)
{
	return 2;
}

static __attribute__((used, noinline, section(".dce_init_probe"))) int used_setup(void)
{
	return 3;
}

int (*const live_setup_ref)(void) = live_setup;

int dce_section_call(void) { return 0; }
