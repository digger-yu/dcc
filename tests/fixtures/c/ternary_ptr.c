
/* 🔴 `D1005` 收口留痕（按宿主实测量）：原写法
   `int *pick(int cond, int *a, int *b) { return *(cond ? a : &(*b)); }`
   里 `&(*b)` 是 `int *` ⇒ 三元结果 `int *` ⇒ 解引用得 `int`；
   gcc 对「`int *` 函数返回 `int`」交 «makes pointer from integer without a cast»
   （`-std=gnu23` `rc=1`、`-std=gnu89` warning）⇒ 原夹具本身是坏 C，
   dcc 只是从前不问 `ic_return` 才收得下。本夹具测的是「三元表达式的指针分支
   可被解引用」，把返回类型改成 `int` 后形状一字未动，两侧都合法。 */
int pick(int cond, int *a, int *b) {
	return *(cond ? a : &(*b));
}
