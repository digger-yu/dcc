// D624 [class.derived]/1 + [basic.lookup.qual]/1: 嵌套类的**基类子句写成限定名**
// (`struct ID : OB::IB`) 时，基类必须进布局、继承成员必须查得到 —— 修前这一臂自己写了一份
// 「按裸名查一个 Class 符号」的循环，限定名必然落空，落空后**不报错、把基类整段丢掉**：
// 实测 `sizeof` 少掉整个基类子对象 (4 / g++ 12)，继承成员读不到。
// 顶层类那一臂一直读的是 `parse_base_specs`，本站把嵌套臂接到**同一座**问答上；
// 顶层那一形 (`struct TD : TB`) 与控制形逐字不许动。
// 观察值逐行 printf，与 g++ 逐字节比对。
#include <cstdio>

struct OB {
    struct IB {
        int x = 1;
        char c = 2;
        int g () { return x + (int) c; }
        template <class T> int t (T v) { return (int) v + x; }
    };
    struct SIB { int s = 7; int gs () { return s; } };
};

struct OD {
    struct ID : OB::IB { int y = 3; };
    struct JD : ID { int z = 4; };
};

// 控制形: 顶层基类 (修前就绿，一字不许动)
struct TB { int b = 10; int gb () { return b; } };
struct TD : TB { int d = 20; };

int main () {
    OD::ID i;
    printf ("size %d %d\n", (int) sizeof (OB::IB), (int) sizeof (OD::ID));
    printf ("inherit %d %d\n", i.g (), i.x);
    printf ("own %d\n", i.y);
    OD::JD j;
    printf ("chain %d %d %d\n", j.g (), j.y, j.z);
    // 三层: 嵌套类从**同族另一枚嵌套类**继承 (链上每一环都是限定名写的基类)
    OB::SIB sib;
    printf ("sibling %d\n", sib.gs ());
    // 上转型: 指向派生的指针绑到基类引用
    OB::IB &r = i;
    printf ("upcast %d %d\n", r.g (), r.x);
    // 基类里的成员模板经限定名写的基类继承到 (D619 与本站的交格)
    printf ("tpl %d\n", i.t (10));
    // 控制形
    TD td;
    printf ("control %d %d %d\n", td.gb (), td.b, td.d);
    return 0;
}
