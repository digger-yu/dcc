// 缺陷 (complete-class context): 类体是**完整上下文** —— [class.mem]/6 把成员函数体、
// ctor-initializer、默认成员初值等列为完整上下文, [basic.lookup.unqual]/1 叠加
// [class.member.lookup] 让成员函数体里的非限定名在**整个类及其基类**中查找
// (等价于隐式 `this->name`)。所以「先用后声明」是合法 C++。
//
// 早前 native sema 按声明顺序「登记一个成员就立刻构建它的函数体」, 先声明的函数体
// 看不到后声明的成员, 两个出口都卡 (实测):
//   * `void use_later() { release(); }`  → `undeclared identifier: release`
//   * `other.release ();`                → `member 'release' not found`
// GCC libcpp `include/label-text.h:46` 的移动构造正是第二种形状 (`release` 定义在
// 类尾部且是 private), 16 个 TU 里 12 个卡在这里。
//
// 交叉验证口径: 全部观察值自己 printf 出来, 与 g++ 逐行比。
#include <cstdio>
#include <cstdlib>
#include <cstring>

// 1. 隐式 this 的非限定调用 (后声明的成员函数) + ctor-initializer 调用后声明成员
struct Deferred {
    int v;
    Deferred() : v(twice(1)) {} // 构造初值调用类尾部定义的成员函数
    void use_later() {
        release();
        bump();
    }
    static int twice(int x) { return x * 2; }

private:
    // 定义在类尾部的两个 private 成员函数: `use_later` 里都是「先用后声明」
    void release() { v = 42; }
    void bump() { v = v + 1; }
};

// 2. 数据成员声明在成员函数之后 (成员函数体 / 构造初值都看得见全类字段)
struct FieldLater {
    int get() const { return v_; }
    void set(int x) { v_ = x; }
    int twice_get() const { return get() + v_; }
    FieldLater() : v_(0) {}
    int v_; // 声明在所有成员函数之后
};

// 3. label_text 形状: 显式对象成员访问 (`other.release ()`) + private + 类尾部定义
class LabelText {
public:
    LabelText() : buf(nullptr), owned(false) {}
    explicit LabelText(const char* s) : buf(strdup(s)), owned(true) {}
    // 移动构造: 与 libcpp label_text 的 `label_text (label_text &&other)` 同形状
    LabelText(LabelText&& other) : buf(other.buf), owned(other.owned) {
        other.release(); // 显式对象 + private + 后声明
    }
    ~LabelText() { release_own(); }
    int len() const { return (int)strlen(buf ? buf : ""); }
    bool released() const { return buf == nullptr && !owned; }
    // 同类对象调用 private 成员 (非 this 路径): 引用形参 + private 数据成员也在类尾
    int steal_from(LabelText& o) {
        int n = o.len();
        if (o.owned) free(o.buf);
        o.release();
        return n;
    }

private:
    // 类尾部的 private 成员: 上面所有「先用后声明」都靠它们触发缺陷
    void release() {
        buf = nullptr;
        owned = false;
    }
    void release_own() {
        if (owned) free(buf);
        release();
    }
    char* buf;
    bool owned;
};

// 从函数返回临时量 -> 触发上面的移动构造形状 (不依赖 std::move)
LabelText make_text(const char* s) { return LabelText(s); }

// 4. 继承: 基类体内调用基类中后声明的成员; 派生类体内调用基类成员 + 本类后声明成员
struct Base {
    int b;
    Base() : b(3) {}
    int call_later() { return tail() * 2; }
    int tail() { return 21; }
};
struct Derived : Base {
    // `tail` 属于基类, `own_tail` 声明在本函数之后
    int call_base_and_own() { return tail() + own_tail(); }

private:
    int own_tail() { return 5; }
};

// 5. 嵌套类体同样是完整上下文; 虚成员的槽位也要在预声明遍就定下来
struct Outer {
    struct Inner {
        int v;
        Inner() : v(10) {}
        int use_later() { return tail() + v; } // 后声明成员函数 + 后声明字段
        int tail() { return 7; }
    };
    int run(Inner& i) { return i.use_later() + own_later(); }
    int second_virtual() { return later_virtual() + 1; } // 声明在前、定义在类外
    virtual int later_virtual();
    int show_hidden() { return hidden(); }
    int own_later() { return 1; }

private:
    int hidden() { return later_virtual() * 2; } // private + 调用类外定义的成员
};
int Outer::later_virtual() { return 100; }

// 6. 运算符重载与析构函数里的后向调用
struct Ops {
    int n;
    Ops() : n(0) {}
    Ops operator+(int k) {
        n = bump_by(k);
        return *this;
    }
    ~Ops() { n = settle(n); }
    int bump_by(int k) { return n + k; }
    static int settle(int x) { return x * 3; }
};

int main() {
    Deferred d;
    printf("ctor_init=%d\n", d.v);
    d.use_later();
    printf("use_later=%d\n", d.v);

    FieldLater f;
    f.set(11);
    printf("get=%d twice_get=%d\n", f.get(), f.twice_get());

    LabelText a("abc");
    printf("a.len=%d\n", a.len());
    // 移动构造 `other.release ()` (label-text.h:46 的形状) 只要**能编过**就已经
    // 命中本缺陷; 它在 C++17 保证拷贝消除下不会被 `make_text` 的返回量调用,
    // 而「按值形参收 LabelText」是另一条独立的既有缺口 (与本缺陷无关),
    // 所以运行期的「显式对象调用类尾部 private 成员」由下面的 steal_from 覆盖。
    LabelText borrowed(make_text("abcdef"));
    printf("borrowed.len=%d a.len=%d\n", borrowed.len(), a.len());

    Derived dv;
    printf("base_later=%d derived_later=%d\n", dv.call_later(), dv.call_base_and_own());

    Outer::Inner in;
    Outer o;
    printf("nested=%d virtual=%d hidden=%d\n",
           o.run(in), o.second_virtual(), o.show_hidden());

    Ops op;
    Ops r = op + 4;
    printf("ops=%d op_n=%d\n", r.n, op.n);

    LabelText c("world");
    LabelText moved(make_text("hello"));
    // 逐语句取值: 实参求值顺序 unspecified, 有副作用的调用不能挤在同一个 printf 里
    int mlen = moved.len();
    int stolen = c.steal_from(moved);
    int after = moved.released();
    printf("moved.len=%d steal=%d after_steal=%d c.len=%d\n", mlen, stolen, after, c.len());
    return 0;
}
