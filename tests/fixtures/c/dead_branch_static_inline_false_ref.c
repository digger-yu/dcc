/* fs/erofs/inode.c 的死分支形状（去掉头文件依赖）
 *
 * `erofs_ishare_fill_inode()` 在 CONFIG_EROFS_FS_PAGE_CACHE_SHARE=n 时是
 * `static inline bool … { return false; }`，于是 `f(inode) ? &ishare : &file`
 * 的真臂是死代码，gcc/clang 不产生 erofs_ishare_fops 的重定位。
 *
 * 开启覆盖率插桩后，函数体变成「guard + return」，曾让常量桩折叠失效，
 * 死臂里的外部对象被留成未定义引用（erofs.ko 的 U erofs_ishare_fops）。 */
struct inode;
struct file_operations;

extern const struct file_operations erofs_file_ops;
extern const struct file_operations erofs_ishare_ops;

static inline _Bool erofs_ishare_fill_inode(struct inode *inode)
{
	(void)inode;
	return 0;
}

const struct file_operations *erofs_pick_fops(struct inode *inode)
{
	return erofs_ishare_fill_inode(inode) ? &erofs_ishare_ops
					     : &erofs_file_ops;
}
