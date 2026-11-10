// D621 [conv.ptr]/1 + [over.match.viable]/1: 模板实参**已给定**时，把候选分开的是形参表，
// 而标量侧的可行性以前不在这条否决口径里 —— `g (T)` 与 `g (T *)` 在 `g<int>` 下都能代入，
// 选中第一枚 (形参 `int`) 后调用点只能硬错 `cannot convert 'int *' to 'int'`。
// 本站补的是**标量那一侧**的否决 (指针 / 数组 / `nullptr` 交不进标量形参)，
// 反方向 (形参指针 / 实参整型) 刻意**不剪** —— 那是空指针常量 `0` 的合法通道。
// 观察值逐行 printf，与 g++ 逐字节比对。
#include <cstdio>

struct S {
    template <class T> int g (T x) { return 1; }
    template <class T> int g (T *x) { return 2 + *x; }
};

// 自由函数同形 (登记时那句「缺口在口径本身，不在成员那一路」的另一半)
template <class T> int fg (T x) { return 10; }
template <class T> int fg (T *x) { return 20 + *x; }

// 类族那一族 (D279 的既有面，逐字不许动)
struct C { int n = 5; };
struct SD {
    template <class T> int h (T x) { return 100 + x.n; }
    template <class T> int h (T *x) { return 200 + x->n; }
};

// 数组实参衰减成指针 → 仍不许进标量形参；`0` 走的是空指针常量那一格 (反方向**不剪**)
struct AR {
    template <class T> int k (T x) { return 1; }
    template <class T> int k (T *x) { return 2; }
    template <class T> int z (T *x) { return (x == 0) ? 3 : 4; }
};

int main () {
    S s; int v = 3; int *p = &v;
    printf ("member %d %d\n", s.g<int> (v), s.g<int> (p));
    printf ("free %d %d\n", fg<int> (v), fg<int> (p));
    SD sd; C c;
    printf ("record %d %d\n", sd.h<C> (c), sd.h<C> (&c));
    printf ("deduce %d %d\n", s.g (v), s.g (p));
    AR ar; int arr[2] = {7, 8};
    printf ("array %d\n", ar.k<int> (arr));
    printf ("nullconst %d\n", ar.z<int> (0));
    return 0;
}
