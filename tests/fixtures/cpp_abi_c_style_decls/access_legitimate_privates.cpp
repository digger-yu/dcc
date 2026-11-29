// 缺陷 (成员访问控制 [class.access]): native 后端的访问检查把「合法的同族 /
// 嵌套 / 友元访问」一并判成越权, 且类体内的 `friend` 声明根本不登记符号。
// 修前的实测出口:
//   * 类体内 `friend int peek(const A&);` / `friend int peek(const A&) {...}` →
//     `undeclared identifier: peek`: 类内 FreeFn 分支直接 `=> Ok(())` 丢弃声明,
//     于是友元函数既查不到名字, 它的体也拿不到「本类友元」这个身份;
//   * 嵌套类读外层类的 private → `'opiv_' is a private member of 'Outer',
//     inaccessible here`: [class.access]/2 明确允许 (嵌套类是外层类的成员, 与任何
//     其它成员有同样的访问权)。注意**反方向不成立**, 外层类对嵌套类的成员没有特权,
//     g++ 也拒绝, 所以本夹具只放单向的那条;
//   * 同族互访 (dcc 自带 `<memory>` 的 `shared_ptr`/`weak_ptr` 形状, 对应 libstdc++
//     的 `__shared_count`/`__shared_ptr`/`__weak_ptr`) 需要友元 → 探测里 32 个
//     生成器 TU 全卡在同一条 `'s_' is a private member of 'shared_ptr'`;
//   * 访问路径上的 `using` 声明没有参与判定 (检查只看**成员在基类里的原始说明符**)
//     → `struct D : B { using B::p; };` 之后类外读 `d.p` 报
//     `'p' is a protected member of 'B', inaccessible here`, 而 g++ 零报错
//     ([class.access.base]/1 + [using.normal]/4: using 声明在 D 里生成一个同名新名字,
//     可访问性由书写处的访问说明符决定)。本夹具第 8 节。
//
// 本夹具只放**合法**形状: 目录约束 `cpp_abi_fixtures_are_standard_cxx` 要求每条夹具
// 都能被 g++ 编译并运行, 而真正的越权访问 (无关类读 private、经无关对象读
// protected) g++ 本身就拒绝, 写进来只会让夹具失去意义 —— 那类负向用例钉在
// `src/cpp/sema.rs` 的单元测试与 `tests/integration/cpp_lang.rs` 的跨 TU 用例里。
//
// 三个与本缺陷无关、因此刻意不写进来的前端缺口 (各有独立登记):
//   * `friend class X;` 的**类名**被 `parser::parse_friend_decl` 丢弃, 友元类无法
//     登记 → 这里用同族友元**函数**覆盖同一份访问语义;
//   * `Class::static_fn()` 这类**限定形式**的静态成员函数调用报 `member function
//     call missing this argument` → 静态成员一律经非限定名在成员函数体里调用;
//   * 函数体里的**局部类** (`void f() { struct L {...}; }`) 与**类外定义的嵌套类**
//     (`struct Outer::Inner { ... };`) 都只能落成 `OpaqueStmt` / `unsupported opaque
//     declaration` (文法没接住, 与访问检查无关) → 嵌套访问只覆盖「类体内直接定义」
//     那一层 (第 7 节)。
#include <cstdio>

// ===== 1. 同类成员访问 private (隐式 this / 显式 this / 另一个同类对象 / 指针) =====
class SameClass {
public:
    SameClass() : secret_(7) {}
    int via_this() { return secret_; }
    int via_arrow() { return this->secret_; }
    // **另一个**同类对象的 private 数据成员 (同类对象互访合法)
    int via_other(const SameClass& o) { return secret_ + o.secret_; }
    // 同类另一份实例的 private 成员函数
    int call_other_priv(const SameClass& o) { return o.tail(); }
    // 经指针形参访问 private
    int via_ptr(SameClass* p) { return p->secret_; }

private:
    int tail() const { return secret_ * 2; }
    int secret_;
};

// ===== 2. 派生类访问基类 protected (直接基类 / 间接基类 / this 限定 / 私有继承) =====
class Proto {
protected:
    int gp_; // 间接基类的 protected
public:
    Proto() : gp_(1) {}
    int gp_via_base_fn() { return gp_; }
};

class Base : public Proto {
protected:
    int prot_; // 直接基类的 protected
private:
    int priv_; // 派生类碰不到, 只能由基类自己的成员函数暴露
public:
    Base() : prot_(2), priv_(99) {}
    int own_private() { return priv_; }
};

class Derived : public Base {
public:
    // 继承来的 protected: 非限定名与 this 限定两条写法
    int read_protected() { return prot_ + this->prot_; }
    // 间接基类 (Derived <- Base <- Proto) 的 protected 要沿整条基类链传递
    int read_grandparent() { return gp_ + gp_via_base_fn(); }
    // 基类自己的 private 经基类的 public 成员函数取 (与派生类的访问权无关)
    int read_base_private_indirectly() { return own_private(); }
};

// 私有继承: 派生类**自身**仍能访问基类的 public/protected, 只是不再向外传递。
class DerivedPriv : Base {
public:
    int read() { return prot_ + own_private(); }
};

// ===== 3. 友元函数: 类内定义 / 类内声明 + 类外定义 =====
class Peekable {
public:
    Peekable() : hidden_(11) {}
    // 友元函数在类内**定义**: 不是成员, 但拿到访问权 ([class.friend]/1)
    friend int peek_inline(const Peekable& p) { return p.hidden_; }
    // 友元函数只在类内**声明**, 定义给在类外 (同一实体, 符号必须复用)
    friend int peek_out_of_class(const Peekable& p);
    // 本类静态成员函数读**自己**的 private (静态成员仍在类上下文里)
    int via_static_peer() { return peer(*this) + hidden_; }

private:
    static int peer(const Peekable& p) { return p.hidden_; }
    int hidden_;
};

int peek_out_of_class(const Peekable& p) { return p.hidden_ * 2; }

// ===== 4. `static` private 成员经成员函数访问 =====
// 说明: 静态 private **数据**成员的读取在 native 后端拿到的是垃圾值 (实测
// `static const int kF = 3;` 与 C++17 `inline static int live_ = 3;` 两种写法都不对),
// 那是与访问控制无关的既有缺口, 所以这里覆盖的是「静态 private 成员函数经成员函数
// 访问」与「静态成员函数经对象访问本类 private 数据成员」两条合法形状。
class Ledger {
public:
    Ledger() : open_(2) {}
    // 非静态成员函数调用本类的静态 private 成员函数
    int via_static() { return add_secret(open_); }
    // 静态 private 成员函数的定义在**类外**: 它的体仍能读本类 private (类上下文)
    int call_total_of(const Ledger& b) { return total_of(*this, b); }
    // 同类对象的 private 数据成员经本类静态成员函数读
    int pair_sum(const Ledger& o) { return add_secret(o.open_) + open_; }

private:
    static int total_of(const Ledger& a, const Ledger& b);
    static int add_secret(int x) { return x + 5; }
    int open_;
};

// 类外定义的静态成员函数: 与类内定义同样在 Ledger 的类上下文里
int Ledger::total_of(const Ledger& a, const Ledger& b) { return a.open_ + b.open_; }

// ===== 5. 模板类内部访问自身 private (实例化后的成员体仍在自己的类上下文里) =====
// 只放**一个**数据成员: 模板类里两个数据成员的初始化在 native 后端是另一条与访问
// 控制无关的既有缺口 (第二个字段恒为 0), 混进来会掩盖本缺陷的判据。
template <typename T>
class Box {
public:
    Box(T v) : v_(v) {}
    T get() const { return v_; }
    // 体内访问自己的 private 数据成员 + private 成员函数 + **另一个实例**的 private
    int sum_with(const Box& other) const { return v_ + other.v_ + reveal(); }
    // 静态成员函数经参数对象访问模板类的 private (经非限定名调用, 避开限定调用)
    int peek_via_static() const { return peek_box(*this); }

private:
    int reveal() const { return v_ + 1; }
    static int peek_box(const Box& b) { return b.v_ * 2; }
    T v_;
};

// ===== 6. 同族互访 (模拟 libstdc++ 的 __shared_count / __shared_ptr / __weak_ptr) =====
struct ControlBlock {
    long use_;
    ControlBlock() : use_(1) {}
};

ControlBlock g_block; // 固定实例, 避免堆分配把本夹具的注意力引到别处

class SharedCount {
protected:
    ControlBlock* pi_; // libstdc++ 里的 `__shared_count::_M_pi`

public:
    SharedCount() : pi_(&g_block) {}
    long use_count() const { return pi_->use_; }
};

class SharedPtr : public SharedCount {
    // 同族友元: 家族内部要把内部句柄交给 WeakRef。libstdc++ 写的是
    // `template<typename> friend class __weak_ptr;`, 这里用等价的同族友元函数。
    friend ControlBlock shared_ptr_handle(const SharedPtr& p);

public:
    SharedPtr() : px_(0) {}
    // 派生类读**基类**的 protected 字段
    long raw_use() const { return pi_->use_; }
    // 同类对象读自己的 private 数据成员
    long null_ptr(const SharedPtr& o) const { return (long)(o.px_ == 0); }

private:
    void* px_;
};

ControlBlock shared_ptr_handle(const SharedPtr& p) { return *p.pi_; }

class WeakRef {
public:
    WeakRef() : block_() {}
    // 用普通成员函数而不是「带引用形参的构造函数」完成这次同族转移: 后者会踩另一条
    // 与本缺陷无关的既有缺口 (构造函数的引用形参在 native 后端被用错 -> 运行期崩溃,
    // 实测 `WeakRef(const SharedPtr& sp) : block_(shared_ptr_handle(sp)) {}` 段错误)。
    void adopt(const SharedPtr& sp) { block_ = shared_ptr_handle(sp); }
    long alive() const { return block_.use_; }

private:
    ControlBlock block_;
};

// ===== 7. 嵌套类与外层类互访 ([class.access]/2, 两个方向 + 更深层) =====
class Outer {
public:
    Outer() : opiv_(5) {}

    struct Inner2 {
        int ipiv_; // 嵌套类里 public 的一格, 供外层类的成员函数直接读
        Inner2() : ipiv_(8), priv_(6) {}
        // 嵌套类读外层类的 private
        int read_outer(Outer& o) { return o.opiv_; }
        // 嵌套类读另一个实例自己的 private 数据成员 + private 成员函数
        int read_sibling(const Inner2& s) { return s.priv_ + s.tail(); }

        // 更深层: 嵌套类里再嵌一个类, 访问权要一路传递
        struct Deep {
            int read_outer(Outer& o) { return o.opiv_; }
            int read_host(const Inner2& i) { return i.priv_; }
        };

    private:
        int tail() const { return 1; }
        int priv_; // 只有 Inner2 自己 (和它的嵌套层) 能读: 外层类对它**没有**特权
    };

    // 外层类读嵌套类的 public 字段。注意反向不成立: [class.access]/2 的注明确写着
    // 「外层类对嵌套类的成员没有特殊访问权」, 实测 g++ 也拒绝 `Outer` 读
    // `Inner2::priv_` (要读得写 `friend class Outer;`, 而那正是 parser 丢名字的缺口)。
    int read_inner_public(Inner2& i) { return i.ipiv_; }
    // 反向合法的那条: 嵌套类读外层类的 private
    int outer_from_inner(Inner2& i) { return i.read_outer(*this); }

private:
    int opiv_;
};

// ===== 8. using 声明改变可访问性 ([class.access.base]/1 + [using.normal]/4) =====
// 访问检查必须走「访问路径」: 对象静态类型 (及其基类) 里那条 using 声明才是最终
// 答案, 不能停在成员于基类里的原始说明符上。修前实测三条合法形状全报
// `'tag_' is a protected member of 'ReexportBase', inaccessible here`。
struct ReexportBase {
protected:
    int tag_;
    ReexportBase() : tag_(0) {}
};

// `struct` 里不带访问说明符 = public 再导出: 基类的 protected 名字在这里变成 public
struct ReexportPublic : public ReexportBase {
    using ReexportBase::tag_;
    int set_tag(int v) {
        tag_ = v;
        return tag_;
    }
};

// 自由函数与**无关类**的成员函数都经这条路径读取
int free_peek(ReexportPublic& r) { return r.tag_ * 2; }

struct Outsider {
    int peek(ReexportPublic& r) { return r.tag_; }
    int peek_ptr(ReexportPublic* r) { return r->tag_; }
};

// protected 再导出: 仍然只对再导出类的派生类开放 (对类外上下文非法, 那半边判据
// 钉在 sema 单元测试里, 夹具目录要求 g++ 也能编, 写不进来)。
struct HalfSecret {
protected:
    int hid_;
    HalfSecret() : hid_(0) {}
};

struct ReexportProtected : public HalfSecret {
protected:
    using HalfSecret::hid_;
};

struct GrandReader : public ReexportProtected {
    int write_read(int v) {
        hid_ = v;
        return hid_;
    }
    int via_object(GrandReader& g) { return g.hid_; }
};

int main() {
    // 1
    SameClass a, b;
    printf("same_this=%d same_arrow=%d same_other=%d same_ptr=%d same_priv_fn=%d\n",
           a.via_this(), a.via_arrow(), a.via_other(b), a.via_ptr(&b),
           a.call_other_priv(b));
    // 2
    Derived d;
    DerivedPriv dp;
    printf("derived_prot=%d derived_gp=%d base_private_indirect=%d private_base=%d\n",
           d.read_protected(), d.read_grandparent(), d.read_base_private_indirectly(),
           dp.read());
    // 3
    Peekable p;
    printf("friend_inline=%d friend_out_of_class=%d friend_via_static_peer=%d\n",
           peek_inline(p), peek_out_of_class(p), p.via_static_peer());
    // 4
    Ledger g1, g2;
    printf("ledger_via_static=%d ledger_pair_sum=%d ledger_static_total=%d\n",
           g1.via_static(), g1.pair_sum(g2), g1.call_total_of(g2));
    // 5
    Box<int> x(3), y(4);
    printf("template_get=%d template_sum=%d template_static_peek=%d\n",
           x.get(), x.sum_with(y), x.peek_via_static());
    // 6
    SharedPtr sp;
    WeakRef w;
    w.adopt(sp);
    printf("family_use=%d family_raw=%d family_weak=%d family_null_ptr=%d\n",
           (int)sp.use_count(), (int)sp.raw_use(), (int)w.alive(),
           (int)sp.null_ptr(sp));
    // 7
    Outer o;
    Outer::Inner2 in;
    Outer::Inner2::Deep deep;
    printf("nested_outer=%d nested_sibling=%d nested_deep_outer=%d nested_deep_host=%d\n",
           in.read_outer(o), in.read_sibling(in), deep.read_outer(o),
           deep.read_host(in));
    printf("outer_reads_inner_public=%d outer_via_inner=%d\n",
           o.read_inner_public(in), o.outer_from_inner(in));
    // 8
    ReexportPublic rp;
    Outsider out;
    int setv = rp.set_tag(4);
    GrandReader gr;
    int gv = gr.write_read(19);
    printf("reexport_free=%d reexport_peek=%d reexport_ptr=%d reexport_set=%d\n",
           free_peek(rp), out.peek(rp), out.peek_ptr(&rp), setv);
    printf("reexport_grand=%d reexport_grand_obj=%d\n", gv, gr.via_object(gr));
    return 0;
}
