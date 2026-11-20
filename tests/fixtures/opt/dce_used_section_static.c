/*
 * 反向护栏：`__used` + section 必须保留（内核内置 `__earlycon_table`、
 * `__initcall`/`__exitcall` 表项的形态：表项本身带 `__used`，节靠这个属性保活）。
 *
 * 只去掉 section 硬根、保留 `used` 判据以后，本文件的节与符号都必须还在；
 * 若这里变红，说明判据改过头，内置内核的 initcall 会被整体删掉。
 */
static const int kept_used __attribute__((used, section("__earlycon_table"))) = 7;

int dce_used_section_probe(void) { return 0; }
