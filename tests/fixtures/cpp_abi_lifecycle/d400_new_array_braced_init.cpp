// D400 [expr.new]/4 + [dcl.init.list]: 数组 new 的逐元素初始化。
//
// 修前 dcc 把 `new T[N]{e1, e2, ...}` 的圆括号/花括号尾丢弃，元素一个都没构造，
// 跑出来是未初始化内存：g++ 交 `1 2` / `3 3 3` / `10 20 30 40`，dcc 交 `0 0` / 垃圾 / 垃圾。
//
// 本站钉的是**运行值**：类元素逐枚跑构造（含 braced-init 选中的那一枚重载），标量元素
// 带 braced-init 时逐元素写入。无 braced-init 的标量数组按 C++ 语义保持未初始化
// （不写、不引入指令），故本站不核验其运行值。
//
// 逐元素构造目前对**编译期常量 count** 展开（与 emit_agg_place 同一路数，不依赖表达式层
// phi）；动态 count 的数组逐元素构造属边角、不被本套件覆盖，保持旧行为。
#include <cstdio>

struct W {
    int v;
    W() : v(3) {}
    W(int x) : v(x) {}
};

int main() {
    // 类元素 + braced-init：每枚选中 W(int) 构造
    W* p = new W[2]{1, 2};
    printf("A %d %d\n", p[0].v, p[1].v);  // g++/dcc 同: 1 2
    delete[] p;

    // 类元素默认构造（无 braced-init）
    W* q = new W[3];
    printf("B %d %d %d\n", q[0].v, q[1].v, q[2].v);  // g++/dcc 同: 3 3 3
    delete[] q;

    // 标量元素 + braced-init：逐元素写入
    int* ia = new int[4]{10, 20, 30, 40};
    printf("C %d %d %d %d\n", ia[0], ia[1], ia[2], ia[3]);  // g++/dcc 同: 10 20 30 40
    delete[] ia;

    return 0;
}
