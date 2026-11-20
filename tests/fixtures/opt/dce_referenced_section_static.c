/*
 * 反向护栏：被引用的 static + section 必须保留。
 *
 * 取地址（而不是按值读）是为了让引用在 -O2 下真实存在：gcc 会把
 * `return x;` 常量折叠掉，取地址不会。dcc 旧判据靠 section 保活，
 * 新判据靠“真的有人引用”保活，本用例证明新判据没有把这一类误删。
 */
static const int kept_referenced __attribute__((section("__earlycon_table"))) = 3;

const int *dce_referenced_section_addr(void) { return &kept_referenced; }
