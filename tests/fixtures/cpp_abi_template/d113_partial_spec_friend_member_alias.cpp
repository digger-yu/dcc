// 缺陷 D113（GCC generator 探针 top-1 `unknown class type: __dcc_template_vec_p_char_va_heap_vl_ptr::pop_ret_type`，23/34 频次）：
//
// **真实根因**（GCC `vec.h` 逐行取证 + 真实 genattr.cc 插桩坐实）：偏特化类模板
// `vec<T, va_heap, vl_ptr>`（`vec.h:1537`）的**类体内含 `friend` 声明**
// （`template <typename, typename, typename> friend struct vec;` / `friend struct va_heap;`）。
// 本前端 `parse_member_decl` 尚不支持 `friend` 成员形态，返回 `Unsupported("declaration form")`。
// 而偏特化的类体解析循环（`parser.rs::parse_template_decl` 偏特分支）旧实现用 `?` 把该错误
// **一路上抛**，于是从第一个 `friend` 起**整个 PartialSpec 被丢弃**（连它前面 37 个已成功解析的
// 成员一起丢），偏特从未 `register_partial` 登记。下游 `vec<char*>` 取别名 `pop_ret_type`
// 时 `pick_partial` 无偏特候选 → 退化到**空主模板** → 成员别名查不到 →
// `unknown class type: ...::pop_ret_type`（23 个 generator TU 首错）。
//
// 修法（单一真源、非窄门控）：偏特化类体成员循环必须与**普通类体循环**同等容错 —— 单个成员
// 解析失败只降级**该成员**为 `CppDecl::Opaque`、`skip_to_member_end()` resync 后继续，绝不
// `?` 抛弃整个偏特。`friend` 仅影响访问控制、不参与布局/取值/链接，降级为 Opaque 与普通类体
// 对未支持成员的处理**同构**，不引入任何静默错值，却保住了偏特的全部其余成员（含 `pop_ret_type`）。
//
// 本夹具把真实形状收敛为**可逐值执行**的最小形态（守零静默错值红线，g++ 作有效 oracle）：
// 偏特体内各放一条 `friend`（触发根因），成员别名 `ret_type` 经**类外限定名定义**的 `pop()`
// 返回（走 facet2 的偏特类外并回）；返回值取 `T`（按值）以规避与本站无关的既有独立缺陷
// 「命名引用由返回引用的函数调用初始化」`int& r = f()` 段错（收敛计划 §0.2 另站）。
// 撤本 facet（偏特体 `?` 上抛）→ 两个偏特都被丢弃 → `vec<...>` 退化空主模板 → 整 TU 在
// sema/链接硬拒、无法产出与 g++ 一致 → 翻红；牙齿由 f5 负向探针锁定。
#include <cstdio>

struct heap { };
struct embed { };
struct ptr_ { };

// 主模板（空体，对应 GCC `vec.h` 主模板；偏特体丢失时下游会退化到这里）。
template <typename T, typename A = heap, typename L = embed>
struct vec {
};

// 偏特化一：类体首行即 `friend`（真实 `vec.h` 用 `template<...> friend struct vec;`）。
template <typename T>
struct vec<T, heap, embed> {
    template <typename, typename, typename> friend struct vec; // 触发根因的 friend 成员
    using ret_type = T;                                        // 依赖成员别名（真形 pop_ret_type）
    ret_type pop();
    T *arr;
    unsigned len;
};

// 偏特化二：类体含普通 `friend struct X;`。
template <typename T>
struct vec<T, heap, ptr_> {
    friend struct heap;                                        // 触发根因的 friend 成员
    using ret_type = T;
    ret_type pop();
    vec<T, heap, embed> *inner;
};

// 类外限定名定义（facet2 命中处：偏特成员函数体须并回**偏特**类体而非主模板）。
template <typename T>
inline typename vec<T, heap, embed>::ret_type
vec<T, heap, embed>::pop() {
    return arr[--len];
}

template <typename T>
inline typename vec<T, heap, ptr_>::ret_type
vec<T, heap, ptr_>::pop() {
    return inner->pop();
}

int main() {
    int buf[3] = {10, 20, 30};
    vec<int, heap, embed> e;
    e.arr = buf;
    e.len = 3;
    vec<int, heap, ptr_> v;
    v.inner = &e;
    int r = v.pop(); // ptr_::pop -> embed::pop -> arr[--len] = buf[2] = 30, len -> 2
    printf("r=%d len=%d\n", r, e.len);
    return (r == 30 && e.len == 2) ? 0 : 1;
}
