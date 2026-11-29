// D195: 类模板特化的**隐式实例化时机** —— 别名/指针/引用语境不要求完整类型
// ([temp.inst]/2), 到要求完整性的使用点才实例化。
//
// 真源形状是 `gcc/wide-int.h`: `:336` 只写 `class wide_int_storage;`,
// `:343` 就是 `typedef generic_wide_int <wide_int_storage> wide_int;`, 而那个
// 存储类要到 `:1125` 才定义。dcc 此前在别名行上强行实例化, 首错
// `base class 'storage' is incomplete` 一次拦住 generator 24/26、gcc/cp 37/41
// 只 TU。这里把「推迟 + 到点再实例化 + 布局仍与 g++ 逐字节一致」钉成夹具。
#include <cstdio>
#include <cstddef>

// 只有前向声明: 此刻它是不完整类型, 基类子句还无法求值。
class storage;

template <typename storage>
class gw : public storage {
public:
    int tag;
    int twice() const { return tag * 2; }
};

// 别名、指针、引用、返回类型都不要求完整类型 —— 这四行在 g++ 里都不触发实例化。
typedef gw<storage> wide;
wide* gptr = 0;
wide& gref_proxy();

// 真正的定义在别名之后。
class storage {
public:
    long value;
    long tail;
    storage() : value(0), tail(0) {}
};

int main() {
    // 第一个要求完整性的点: 定义对象。实例化必须在这里发生, 且布局与 g++ 一致。
    wide v;
    v.value = 21;
    v.tag = 7;
    v.tail = -1;
    printf("sizeof_wide=%zu sizeof_storage=%zu\n", sizeof(wide), sizeof(storage));
    printf("off_tag=%td off_value=%td\n",
           (const char*)&v.tag - (const char*)&v,
           (const char*)&v.value - (const char*)&v);
    // 继承来的成员可读、成员函数可调 (基类子对象确实存在且偏移正确)。
    printf("twice=%d tag=%d value=%ld tail=%ld\n", v.twice(), v.tag, v.value, v.tail);
    // 指针语境继续只需不完整身份。
    gptr = &v;
    printf("ptr_value=%ld\n", gptr->value);
    return 0;
}
