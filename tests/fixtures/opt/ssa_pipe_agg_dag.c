/* 诊断转储的聚合类型有界性：`ivtv-mailbox.c` 的最小触发形状。
 *
 * 内核里 `struct ivtv` 一类具名聚合是**共享 DAG**：上层结构体的字段表里含有指向
 * 别的聚合的指针，而那些聚合的字段表又被许多上层类型共享。派生 `Debug` 把它当
 * 树逐层展开，宽度按层数相乘。实测 `ivtv-mailbox.c::ivtv_mailbox_cache_invalidate`
 * （`for (i = 0; i < 256; i++) itv->api_cache[i].last_jiffies = 0;`）被接受后，
 * 一次 `format!("{:?}", kind)` 就要 10 GiB —— 整个 TU 被 OOM killer 杀掉。
 *
 * 这里把同一形状缩到十几行：`struct l16` 是 2^16 个 `int` 的宽度，而 `struct dev`
 * 只通过指针引用它（不真的实例化），因此夹具本身的体积/内存都很小。只要 `dev`
 * 出现在被流水循环的某个指令类型里，无界 Debug 就会展开整棵 DAG。
 *
 * `l0..l16` 的分层故意保持「每层两个同型字段」：派生 Debug 的输出正比于 2^层数，
 * 修复后每个聚合只打 `<N fields>` 摘要，转储大小与层数无关。
 */
struct cache {
	unsigned long last_jiffies;
	unsigned char data[64];
};
struct l0 { int v; };
struct l1 { struct l0 a, b; };
struct l2 { struct l1 a, b; };
struct l3 { struct l2 a, b; };
struct l4 { struct l3 a, b; };
struct l5 { struct l4 a, b; };
struct l6 { struct l5 a, b; };
struct l7 { struct l6 a, b; };
struct l8 { struct l7 a, b; };
struct l9 { struct l8 a, b; };
struct l10 { struct l9 a, b; };
struct l11 { struct l10 a, b; };
struct l12 { struct l11 a, b; };
struct l13 { struct l12 a, b; };
struct l14 { struct l13 a, b; };
struct l15 { struct l14 a, b; };
struct l16 { struct l15 a, b; };

struct dev {
	struct l16 *big;
	struct cache api_cache[256];
};

static struct dev d;

/* 与 ivtv_mailbox_cache_invalidate 同形：trip=256 的常量上界 + 成员/下标寻址，
 * 会接受它（nodes=9），而节点类型里带着 `struct dev` 这棵 DAG。 */
void invalidate(void)
{
	for (int i = 0; i < 256; i++)
		d.api_cache[i].last_jiffies =
			d.api_cache[i].last_jiffies + d.api_cache[i].data[i & 63];
}

int main(void)
{
	d.api_cache[3].last_jiffies = 7;
	invalidate();
	/* data[] is zero-initialised; the loop's self-read preserves 7. */
	return d.api_cache[3].last_jiffies == 7 ? 0 : 1;
}
