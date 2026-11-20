/* 反向护栏：无人引用的 `static __always_inline` 仍按「定义即内联体」丢弃；
 * `extern __always_inline`（FORTIFY 的 `__FORTIFY_INLINE`，带 `__gnu_inline`）
 * 即使本 TU 里有非 inline 原型也只内联、不发射独立副本。 */
static __attribute__((always_inline)) inline int alw_static_unused(int x)
{
	return x + 1;
}

unsigned long alw_fortify_never_emitted(const char *s);

extern __attribute__((always_inline)) inline unsigned long
alw_fortify_never_emitted(const char *s)
{
	return __builtin_strlen(s);
}

int alw_static_keep(int x)
{
	return x;
}

int main(void)
{
	return alw_static_keep(0);
}
