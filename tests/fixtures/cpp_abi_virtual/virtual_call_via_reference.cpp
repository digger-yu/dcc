// D570/D571/D572 ABI 交叉验证: 虚派发按接收者的**动态类型**走 vtable,
// 三条接收者通道逐条对照 g++, 外加虚 `operator()` 与普通虚成员同表:
// 1. `const B&` / `B&` 形参上的 `b.f(v)` —— 成员调用取址必须经 `build_addr_of`
//    剥引用 (修前记出 pointer-to-reference, 查不到 vtable 槽 → 回退 sema 槽号,
//    `vptr + 8*slot` 越界, rc=139);
// 2. `B*` 形参;
// 3. `virtual int operator()(int)` —— `virtual` 过去被 parse_operator_fn 吃掉,
//    vtable 里没有这条槽, 经基类引用调用静默静态绑定;
// 4. 虚析构声明在类首/类尾两种排布, 槽号不得因重复登记被抬高。
#include <cstdio>

struct B {
    virtual int f(int v) const { return v + 1; }
    virtual int operator()(int v) const { return v + 10; }
    virtual ~B() {}
};

struct D : B {
    int f(int v) const { return v + 2; }
    int operator()(int v) const { return v + 20; }
};

struct E {
    virtual ~E() {}
    virtual int g(int v) { return v + 3; }
};

struct F : E {
    int g(int v) { return v + 4; }
};

int call_ref(const B& b, int v) { return b.f(v); }
int call_ref_op(const B& b, int v) { return b(v); }
int call_mut_ref(B& b, int v) { return b.f(v); }
int call_ptr(const B* b, int v) { return b->f(v); }

int main() {
    B b;
    D d;
    B& rb = d;
    const B& cb = d;

    printf("plain=%d refB=%d refD=%d ptrD=%d\n", b.f(10), call_ref(b, 10),
           call_ref(d, 10), call_ptr(&d, 10));
    printf("lref=%d cref=%d mref=%d\n", rb.f(10), cb.f(10), call_mut_ref(d, 10));
    printf("opB=%d opD=%d opRefD=%d opLrefD=%d\n", b(5), d(5), call_ref_op(d, 5),
           rb(5));
    printf("opRefB=%d mrefB=%d\n", call_ref_op(b, 5), call_mut_ref(b, 10));

    F f;
    E& re = f;
    printf("dtorFirst=%d own=%d\n", re.g(10), f.g(10));
    return 0;
}
