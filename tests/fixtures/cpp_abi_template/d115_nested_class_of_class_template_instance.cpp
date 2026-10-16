// 缺陷 D115（g++ 逐值交叉夹具）—— 类模板实例里的**嵌套类**必须拥有自己的实例名。
//
// 现场（GCC 15.3.0 `gcc/hash-map.h:42-47`，generator 组件 20/34 TU 的首错）：
//   template<typename KeyId, typename Value, typename Traits> class hash_map {
//     struct hash_entry { Key m_key; Value m_value; typedef hash_entry value_type; ... };
//     ...  hash_entry *e = m_table.find_slot_with_hash (...);   // 体内**裸用**嵌套类名
//   };
// 根因在 `template.rs::substitute_decl`: 标量参数 `class_rename` 只描述「本次实例化的
// 那一个类」，旧实现却把它**一路传进递归**，于是类体里的嵌套类被改名成与外层同名
// (实测 `struct he` -> `__dcc_template_mp_int`)、嵌套类自己的成员函数 / ctor 的 `class`
// 字段也被记成外层类，而体内 `he h;` / `he *e` 用的还是源短名 —— 实例体里残留一个
// 从未登记过的类名，sema 报 `unknown class type: hash_entry`。
//
// 观察点为什么这么设计：
//   v1/v2 走「体内裸用嵌套类名声明局部变量 + 调它的成员函数」= 本站主形状；
//   v3/v4 用**同一模板的两个实例**各自的嵌套类：它们字段宽度不同，若嵌套类因改名
//      不足而共用一个符号，`sizeof` 会相同、赋值会串味 = 静默错值，这里逐值钉死；
//   v5 让嵌套类的成员函数被真实调用（其 `class` 归属若错记到外层类，链接名与派发都错）。
#include <cstdio>
using std::printf;
#include <cstddef>

template <typename K, typename V>
struct pair_like {
    struct entry {
        K key;
        V val;
        int probe () const { return (int) key * 100 + (int) val; }
    };
    entry e;
    int sum () const {
        // 体内**裸用**嵌套类名 —— D115 前这里就是 `unknown class type: entry`
        entry tmp;
        tmp.key = 3;
        tmp.val = 4;
        return e.probe () + tmp.probe ();
    }
};

int main () {
    pair_like<int, int> a;
    a.e.key = 1;
    a.e.val = 2;
    pair_like<long, short> b;
    b.e.key = 7;
    b.e.val = 8;

    printf ("v1=%d\n", a.sum ());     // 1*100+2 + 3*100+4 = 406
    printf ("v2=%d\n", b.sum ());     // 7*100+8 + 304      = 1012
    // 反静默错值护栏: 两个实例的嵌套类必须是**不同**类型 (字段宽度不同)。
    printf ("v3=%d\n", (int) sizeof (a));
    printf ("v4=%d\n", (int) sizeof (b));
    pair_like<int, int> c;
    c.e.key = 9;
    c.e.val = 9;
    printf ("v5=%d\n", c.e.probe ()); // 9*100+9 = 909
    return 0;
}
