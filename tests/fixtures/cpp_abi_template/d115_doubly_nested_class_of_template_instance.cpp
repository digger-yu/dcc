// 缺陷 D115（g++ 逐值交叉夹具）—— **多层**嵌套类（`hash-map.h:251-281` 的
// `hash_map::iterator::reference_pair` 形状）：改名必须逐层递回，每层都拿到
// 以自己所属实例为前缀的名字，且体内每一层的裸名使用点都要跟着改写。
//
// 为什么单独一枚：根因修法 (`substitute_decl` 的 Class 臂) 是**递归**的 —— 只修直接
// 成员会放过第二层 (`reference_pair` 的宿主是嵌套类 `iterator`，它自己也是被改名过的
// 实例)。覆盖面 = 第二层名出现在**返回类型** (`make`)、**局部变量声明类型** (`drive`)、
// **按值数据成员** (`last`，令 sizeof (iterator) 随 K/V 变化) 三处，外加第一层名出现在
// 外层体的局部变量 (`probe`) 与形参/返回类型 (`copy_of`)。任何一层漏改名都会以
// `unknown class type: ...` 硬错或 sizeof 串味暴露。
#include <cstdio>
#include <cstddef>
using std::printf;

template <typename K, typename V>
struct box {
    class iterator {
    public:
        class reference_pair {
        public:
            K first;
            V second;
            int probe () const { return (int) first + (int) second; }
        };
        reference_pair make () {
            reference_pair r;   // 第二层裸名 (在**已改名的第一层实例**体内)
            r.first = 7;
            r.second = 8;
            return r;
        }
        int drive () {
            reference_pair rp = make ();   // 第二层名作局部变量声明类型
            rp.first = 4;
            rp.second = 5;
            return rp.probe ();            // 9
        }
        reference_pair last;    // 第一层按值持有第二层 -> sizeof (iterator) 随 K/V 变化
    };
    iterator m_it;
    int probe () {
        iterator i;             // 第一层裸名
        i.last.first = 1;
        i.last.second = 2;
        return i.drive () + i.last.probe ();   // 9 + 3 = 12
    }
    int sizeof_probe () { return (int) sizeof (m_it); }
    // 返回类型与形参类型都写嵌套类名。这里**逐字段拷贝后返回新构造的局部对象**，
    // 而不是 `return other;` —— 后者会命中一条与模板/嵌套类完全无关的既有静默错值
    // 缺陷 (`return 引用形参;`)，把别人的牙算到本站头上 (已登记 §0.3)。
    iterator copy_of (const iterator &other) {
        iterator r;
        r.last = other.last;
        return r;
    }
    int copy_probe () {
        iterator cp = copy_of (m_it);   // 嵌套类名作局部变量声明类型 (外层体内)
        return cp.last.probe ();        // m_it.last 由 main 在调用前显式赋值
    }
};

int main () {
    box<int, int> b;
    box<long, int> c;
    b.m_it.last.first = 1;
    b.m_it.last.second = 2;
    c.m_it.last.first = 3;
    c.m_it.last.second = 4;
    printf ("s1=%d\n", b.probe ());        // 12
    printf ("s2=%d\n", c.probe ());        // 12 (字段宽度不同也要算对)
    printf ("s3=%d\n", b.sizeof_probe ());  // sizeof iterator<int,int> = 8
    printf ("s4=%d\n", c.sizeof_probe ());  // sizeof iterator<long,int> = 16
    printf ("s5=%d\n", b.copy_probe ());    // 3 (= 1 + 2)
    printf ("s6=%d\n", c.copy_probe ());    // 7 (= 3 + 4, f9 复审 m4: 原注释误写 5)
    return 0;
}
