// 回归夹具：类模板的嵌套类，其成员函数在类外定义（hash_table<...>::iterator::slide 形状），
// 且函数体裸用外层类的静态成员（is_empty/is_deleted 形状）。
//
// 两个修复点：
//  1) parser: 类外定义 A<T>::B::f 必须并回嵌套类 B 的类体，否则 filter_template_decls
//     把它当顶层模板剔除 ⇒ 成员永不单态化 ⇒ 引用点留 U（xgcc SIGSEGV 根因）。
//  2) sema: 摊平后的嵌套实例类是顶层类，裸名 is_empty 沿 nested_entity_owner 链
//     上跳到外层实例类的静态成员作用域解析。
//
// 预期：dcc 与 g++ 输出一致（rc=0, stdout 全 0）。

template <class Descriptor>
struct Outer {
    typedef Descriptor value_type;
    static bool is_empty(value_type &v) { return v.x == 0; }
    static bool is_deleted(value_type &v) { return v.x < 0; }

    class iterator {
    public:
        iterator(value_type *s, int *t) : m_slot(s), m_touched(t) {}
        value_type &operator*() { return *m_slot; }
        void slide();
        iterator &operator++();
    private:
        value_type *m_slot;
        int *m_touched;
    };

    void use(value_type *slots, int *touched) {
        iterator it(slots, touched);
        ++it;          // 引用 iterator::operator++ / slide
        (void)*it;
    }
};

// 类外定义：所属类是 Outer<Descriptor> 的嵌套类 iterator
template <class Descriptor>
void Outer<Descriptor>::iterator::slide() {
    value_type &x = *m_slot;
    // 裸名 is_empty/is_deleted：外层 Outer 的静态成员（两处修复的关键）
    if (!is_empty(x) && !is_deleted(x)) {
        *m_touched += 1;
    }
}

template <class Descriptor>
typename Outer<Descriptor>::iterator &
Outer<Descriptor>::iterator::operator++() {
    ++m_slot;
    slide();
    return *this;
}

struct D { int x; };

int main() {
    D slots[3] = {{1}, {2}, {3}};
    int touched = 0;
    Outer<D> o;
    o.use(slots, &touched);
    // ++ 后 m_slot 指向 slots[1]（x=2），is_empty=false, is_deleted=false ⇒ touched=1
    return touched == 1 ? 0 : 1;
}
