/* 同 TU 内「空体 void 函数」的调用必须被就地吸收（否则实参里那两个「只有声明、没有
 * 定义」的外部数组会留下链接期引用，见 docs/guides/kernel_build_guide.md 第 4 条）。
 * 同时钉住两条不许过头：
 *   1. 被调者有真实体时，调用必须留着；
 *   2. 实参自己有可观察副作用（这里是一次真函数调用）时，即使被调者是空体，
 *      整个调用也必须留着 —— 吸收它就把那次调用丢了。
 * 期望值取 gcc -O2 实测。 */
extern int probe_only_declared[], probe_only_declared_end[];

void empty_shell(int *a, int *b)
{
}

void __attribute__((noinline)) real_body(int *a, int *b)
{
	*a = *b + 1;
}

int * __attribute__((noinline)) make_arg(int *p)
{
	return p + 1;
}

int sink;
int counter;

/* 1) 该被吸收：两个实参都是纯读（外部数组名 = 地址常量） */
void absorbed(void)
{
	empty_shell(probe_only_declared, probe_only_declared_end);
}

/* 2) 不该被吸收：被调者有真实体 */
void kept_real_body(void)
{
	real_body(&sink, probe_only_declared);
}

/* 3) 不该被吸收：实参本身是一次真调用 */
void kept_side_effect_arg(void)
{
	empty_shell(make_arg(&counter), probe_only_declared);
}

/* 4) 该被吸收，但只有在**死分支折掉、体变空之后**才看得出来。
 * 体在编译期恒假的分支里带一个 static 局部（照抄内核 pr_info 展开出的
 * `({ static const struct pi_entry _entry … })` 形状）：内联器在死分支折叠**之前**
 * 扫体，判「体不可整体搬移」，只能靠空体吸收的第二跳。现场是
 * arch/x86/kernel/alternative.c 的 `__apply_fineibt`（!CONFIG_FINEIBT 那份定义），
 * 实参 `__cfi_sites`/`__cfi_sites_end` 只在 CONFIG_FINEIBT 的链接脚本段里定义。 */
extern int probe_dead_declared[], probe_dead_declared_end[];

void dead_branch_shell(int *a, int *b)
{
	if (0 && *a)
		({ static int seen; seen++; });
}

void absorbed_after_dead_branch_fold(void)
{
	dead_branch_shell(probe_dead_declared, probe_dead_declared_end);
}
