/* 静态可定址的指针比较折叠：同一基对象 + 已知字节偏移 ->
   地址相等/不等可在编译期判定，link_error 引用必须消失
   （tree-ssa/pr15791-1.c 与 pr15791-2.c 的 dg-do link 判据）。 */
extern void link_error(void);

int gb[2];
struct S { int b[2]; };
struct S gx;
struct E {};

static void array_decay(void)
{
    if (&gb[1] != &gb[1]) link_error();
    if (&gb[0] != gb) link_error();
    if (gb == &gb[2]) link_error();
    if (gb != gb) link_error();
    if (&gb[1] == &gb[0]) link_error();
}

static void struct_member(void)
{
    if (&gx.b[1] == &gx.b[0]) link_error();
    if (gx.b != &gx.b[0]) link_error();
    if (&gx.b[1] == gx.b) link_error();
    if (&gx.b[0] != gx.b) link_error();
}

static void zero_size_elements(void)
{
    struct E eb[2];
    /* 空 struct 元素尺寸为 0，不同下标落在同一偏移 => 地址相等。 */
    if (&eb[0] != &eb[1]) link_error();
}

int main(void)
{
    array_decay();
    struct_member();
    zero_size_elements();
    return 0;
}
