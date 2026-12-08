/* `prune_dead_locals` 必须看见 `typedef` 类型里的 VLA 维度名。
 *
 * 根因：`collect_vla_dim_names_items` 只收 `BlockItem::Decl(Decl::Var)` 的 `ty`，
 * 而 `typedef struct { char val[size]; } block;` 的维度住在 `Decl::Typedef.ty` 上，
 * `walk_block_ref` 也不看 Typedef。于是 `size` 在语句树上「零引用」，声明被判死删掉；
 * 嵌套函数 `block retframe_block() { return *(block*)0; }` 仍要按 `size` 算帧尺寸 ⇒
 * `E1134: frame slot for 'size' was never planned`。
 *
 * 修复前：`-O1/-O2/-O3` 全部编译失败（gcc-torture compile/20010605-1.c 的形态）。
 * 通过: exit 0（期望值取自 gcc 参照）
 */
int main(int argc, char **argv)
{
    int size = 10;

    typedef struct {
        char val[size];
    } block;
    block retframe_block()
    {
        return *(block *)0;
    }

    /* 嵌套函数只被声明、不被调用：这里只要求编译期帧规划不崩，且 size 仍然真实存在。 */
    (void)retframe_block;
    if (argc > 100) return (int)(retframe_block().val[0]);
    return 0;
}
