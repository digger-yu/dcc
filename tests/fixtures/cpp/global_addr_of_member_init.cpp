// 全局对象的**成员取址** `&g.f` 是链接期地址常量 ([basic.link] 的地址常量 +
// 常量偏移), 后端按布局表算字段偏移 (GCC `genoutput.cc:137` 的
// `static struct operand_data **odata_end = &null_operand.next;`)。
//
// 旧实现只认 `&g` / `&a[i]`, 这一形落进「static initializer 不可链接期表示」
// 的硬拒。若偏移被丢掉 (只发 `&g`), `tail` 会指向 `head.value` —— 写穿会改坏
// 数据, 下面的断言能把它抓出来。

struct node
{
  int value;
  struct node *next;
};

static struct node head = { 7, 0 };
static struct node **tail = &head.next;

int main ()
{
  struct node second = { 9, 0 };
  *tail = &second;
  if (head.value != 7)
    return 1;
  if (head.next != &second)
    return 2;
  return head.next->value == 9 ? 0 : 3;
}
