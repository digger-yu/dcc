/*
 * 极简 UBSan runtime + 用例：handler 照抄内核 lib/ubsan.c 的关键解引用逻辑
 * （读 data->location.file_name / line，以及 data->lhs_type->type_name /
 * type_info）。如果 dcc 再把第一个实参写成 0，这里会直接解引用空指针崩溃；
 * 合法移位则一次都不该调用 handler。
 */
extern int printf(const char *, ...);

struct source_location {
	const char *file_name;
	unsigned int line;
	unsigned int column;
};

struct type_descriptor {
	unsigned short type_kind;
	unsigned short type_info;
	char type_name[];
};

struct shift_out_of_bounds_data {
	struct source_location location;
	struct type_descriptor *lhs_type;
	struct type_descriptor *rhs_type;
};

static volatile int seen;
static volatile int bad;

static int str_is(const char *s, const char *want)
{
	int i = 0;
	int quoted;

	if (!s)
		return 0;
	/* clang/dcc 的 type_name 不带引号；GCC 的带单引号，两者都接受。 */
	quoted = (s[0] == '\'');
	if (quoted)
		s++;
	while (want[i]) {
		if (s[i] != want[i])
			return 0;
		i++;
	}
	return quoted ? (s[i] == '\'') : (s[i] == 0);
}

__attribute__((no_sanitize("undefined")))
void __ubsan_handle_shift_out_of_bounds(void *data, void *lhs, void *rhs)
{
	struct shift_out_of_bounds_data *d = data;

	if (!d) {
		bad = 1;
		return;
	}
	if (!d->location.file_name || d->location.line == 0) {
		bad = 2;
		return;
	}
	if (!d->lhs_type || !d->rhs_type) {
		bad = 3;
		return;
	}
	if (d->lhs_type->type_kind != 0 || d->rhs_type->type_kind != 0) {
		bad = 4;
		return;
	}
	if (!str_is(d->lhs_type->type_name, "unsigned int")) {
		bad = 5;
		return;
	}
	if (!str_is(d->rhs_type->type_name, "unsigned int")) {
		bad = 6;
		return;
	}
	/* handler 的 (data, lhs, rhs) 三个实参顺序必须正确。 */
	if ((unsigned long)lhs != 1ul) {
		bad = 7;
		return;
	}
	if ((unsigned long)rhs != 40ul) {
		bad = 8;
		return;
	}
	printf("UBSAN: shift out of bounds at %s:%u:%u lhs=%s rhs=%s\n",
	       d->location.file_name, d->location.line, d->location.column,
	       d->lhs_type->type_name, d->rhs_type->type_name);
	seen = (int)d->location.line;
}

__attribute__((noinline))
unsigned int ubsan_shift_apply(unsigned int x, unsigned int n)
{
	return x << n;
}

static volatile unsigned int v_one = 1;
static volatile unsigned int v_three = 3;
static volatile unsigned int v_shift1 = 1;
static volatile unsigned int v_shift40 = 40;

int main(void)
{
	unsigned int r;
	int before;

	before = seen;
	r = ubsan_shift_apply(v_three, v_shift1);
	if (seen != before)
		return 1; /* 合法移位不得报告 */
	if (r != 6)
		return 2;

	r = ubsan_shift_apply(v_one, v_shift40);
	if (bad)
		return 10 + bad; /* 元数据/类型名/实参解码失败 */
	if (seen == before)
		return 3; /* 越界移位必须报告 */
	(void)r;      /* 越界移位的「结果」本身是 UB，不作断言 */
	return 0;
}
