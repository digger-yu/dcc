// 缺陷 D113（GCC generator 探针 top-1 `unknown class type: ...::pop_ret_type`，23/34 频次）：
// **偏特化**类模板带默认模板实参（`vec<T, int A = va_heap, typename L = vl_ptr>`），其偏特化
// `vec<T, va_heap, vl_ptr>` 定义了一个**依赖成员别名** `pop_ret_type`（GCC `vec.h:1616/2092`
// `using pop_ret_type = conditional<is_trivially_destructible<T>::value, T&, void>::type;`），
// 并在**类外**用限定名 `typename vec<T, va_heap, vl_ptr>::pop_ret_type` 作返回类型定义成员
// `pop()`。dcc 对该形态有两条独立根因，本站各以**单一真源、非窄门控**修法：
//
// facet1（`template.rs::instantiate_class`）：特化匹配 / 缓存 key 计算**之前**未补齐默认模板
//   实参。使用点 `vec<int>`（元数 1）跑 `pick_partial`，而偏特 pattern 是 3 段 → `patterns.len()
//   != args.len()` → 偏特永不匹配 → 退化**主模板**实例化（丢偏特成员别名）→ 主模板 `resolve_args`
//   补齐后的完整 key 抢先入 `inst_cache` → 后续正确三元组命中这份错误缓存 → `pop_ret_type` 查不到。
//   修：新增 `fill_default_args_for_matching`（保守护栏：主模板缺失 / 含变参包 / 已满元 / 省略段
//   非全默认 → 原样返回），在 folded args 后归一化，令 `vec<int>` 与 `vec<int,va_heap,vl_ptr>`
//   走同一条（偏特优先）路径、同一个 key。
//
// facet2（`parser.rs::attach_out_of_class_template_members`）：类外成员定义的并回（D11）只把
//   `Template{Class}`（主模板）当目标，从不把 `PartialSpec` 当目标；`template_owner_qualifier`
//   剥实参表后 `vec<T,va_heap,vl_ptr>::pop` 仅按短名 `vec` 匹配 → 把**偏特**成员函数体挂进了主模板
//   类体 → 偏特实例只有 `pop` 声明无定义 → 链接 `undefined reference`。修：`PendingTemplateMember`
//   携带 `written_args`（书写实参表文本），归属前先按 pattern 相等把定义分拨进对应 `PartialSpec`
//   类体（`place_out_of_class_partial_template_members`），主模板分拨退居其后兜底。
//
// 本夹具走 g++ 为有效 oracle、逐值确定（守零静默错值红线）：走 `std::conditional` 依赖别名求得的
// **值语义**返回（把 GCC 真形里的 `T&` 换成按值 `T`）——引用返回（`T&`）叠加上另一条**与偏特/模板
// 无关的既有独立缺陷**「命名引用由返回引用的函数调用初始化」`int& r = f()` 会被 dcc 错误降级成
// 值载入再二次解引用（段错误），属另一站（收敛计划 §0.2），故本站夹具刻意避开引用返回、专测别名
// 解析与偏特类外并回。撤 facet1 或 facet2 → 整 TU 在 sema/链接处硬拒（夹具无法产出与 g++ 一致 →
// 翻红），牙齿由 f5 负向探针锁定。
#include <cstdio>
#include <type_traits>

enum allocation { va_heap = 0 };
struct vl_ptr;

// 主模板：带两个默认模板实参（对应 GCC `vec.h` 的 allocator/layout 默认）。
template <typename T, int A = va_heap, typename L = vl_ptr>
struct vec {
    T *arr;
    unsigned length;
};

// 偏特化：定义依赖成员别名（真形 GCC 为 `conditional<..., T&, void>::type`，此处取按值分支以
// 规避与本站无关的引用返回既有缺陷），并声明成员 `pop`。
template <typename T>
struct vec<T, va_heap, vl_ptr> {
    using pop_ret_type = typename std::conditional<
        std::is_trivially_destructible<T>::value, T, void>::type;
    pop_ret_type pop();
    T *arr;
    unsigned length;
};

// 类外定义：返回类型是用**限定名**引用的偏特成员别名 `vec<T,va_heap,vl_ptr>::pop_ret_type`
// —— facet1+facet2 命中处。
template <typename T>
inline typename vec<T, va_heap, vl_ptr>::pop_ret_type
vec<T, va_heap, vl_ptr>::pop() {
    --length;
    return arr[length];
}

int main() {
    int buf[3] = {10, 20, 30};
    vec<int> v; // 短实参表：facet1 补齐到 <int, va_heap, vl_ptr> 才能命中偏特
    v.arr = buf;
    v.length = 2;
    int r = v.pop(); // --length -> 1, arr[1] = 20
    unsigned len = v.length;
    printf("pop=%d len=%d\n", r, len);
    return (r == 20 && len == 1) ? 0 : 1;
}
