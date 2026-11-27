/* 变量符号别名：`__attribute__((alias("target")))` 不分配自己的存储，
   函数体里对别名的访问必须落到目标对象的地址上（tree-ssa/ssa-fre-42）。

   两处都不能错：
   - 代码生成：别名缺席全局表时会退化成隐式局部（栈槽），读到栈垃圾；
   - 优化器：别名目标的"引用"在符号层，表达式遍历看不见，DCE 若把它删掉，
     别名就指向一块不存在的存储。 */

struct big {
    int a[128];
};

static const struct big a = { 0, 1, 2, 3 };
static const struct big A __attribute__((alias("a")));
/* 链式别名：别名指向别名 */
static const struct big AA __attribute__((alias("A")));

struct big *q;

__attribute__((noinline)) static int through_alias(void) {
    struct big b = A;
    int *p = &b.a[2];
    /* 防 SRA/内联把整块拷贝折掉 */
    q = &b;
    return *p;
}

__attribute__((noinline)) static int through_chain(void) {
    return AA.a[1];
}

int main(void) {
    if (through_alias() != 2)
        return 1;
    if (through_chain() != 1)
        return 2;
    if (a.a[3] != 3)
        return 3;
    return 0;
}
