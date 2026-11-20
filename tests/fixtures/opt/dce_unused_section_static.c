/*
 * 未引用的 static 数据：`section` 属性本身不构成保留理由（与 gcc/clang 对齐）。
 *
 * 现场（内核 allmodconfig + dcc，8250_ingenic.ko）：模块下
 * `OF_EARLYCON_DECLARE()` 的六个表项是 `__maybe_unused + __section("__earlycon_table")`，
 * gcc 把它们整张表删掉；dcc 旧判据把 `section.is_some()` 当硬根，表项保活 ⇒
 * 初始化器里的 `static __init` setup 函数保活 ⇒ 其中的 `initial_boot_params` /
 * `fdt_path_offset` / `fdt_getprop` 进入 `.init.text`，链接期 undefined reference。
 *
 * 判据：`__earlycon_table` 节不存在，`dead_plain` / `dead_unused` 两个符号都不存在，
 * 而同文件普通函数 `dce_section_probe` 仍然发射（证明不是把整份产物删空）。
 */
static const int dead_plain __attribute__((section("__earlycon_table"))) = 1;
static const int dead_unused __attribute__((unused, section("__earlycon_table"))) = 2;

int dce_section_probe(void) { return 0; }
