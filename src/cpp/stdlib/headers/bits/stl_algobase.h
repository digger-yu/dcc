#pragma once
// <bits/stl_algobase.h> - dcc++ 替身层 (对照 libstdc++ 的同名头)
//
// **为什么要有这一层**: libstdc++ 把两个实参的 `std::min` / `std::max` 放在
// `<bits/stl_algobase.h>` 里, 而 `<string>` / `<vector>` / `<utility>` /
// `<map>` / `<array>` … 全都包含它 —— 于是「只 include 了 `<utility>` 的程序」
// 也能用 `std::max`。这条**传递可见性**是 GCC 自己的源码依赖的:
//
//   gcc/text-art/widget.cc:67
//       result.w = std::max (result.w, child_req_size.w);
//
// 而 `gcc/system.h:202` 里的 `# include <algorithm>` 是被
// `#if defined (INCLUDE_ALGORITHM) || !defined (HAVE_SWAP_IN_UTILITY)` 挡着的,
// `HAVE_SWAP_IN_UTILITY` 在已配置好的构建树里是**定义**的 (`build/gcc/auto-host.h`)
// ⇒ `<algorithm>` 根本没被包含。真实 libstdc++ 里这行靠 `<utility>` →
// stl_algobase 这条链拿到 `std::max`; dcc 替身层若把 min/max 只放在
// `<algorithm>`, 这一族 TU 就报 `'max' not found in qualified name`。
//
// **为什么单独成头**: `<algorithm>` 与 `<string>`/`<vector>`/`<utility>` 都包含
// 它 ⇒ 同一份模板定义只进一次 (`#pragma once` + 模板本身可重定义), 不会出现
// 「同名符号重定义」(D182 那条「替身头缺 inline / 同名符号重定义」的同族问题)。
//
// 标准把 min/max 放在 `<algorithm>`, libstdc++ 额外在 stl_algobase 里给了**两个
// 实参**的版本; 替身层照抄这个布局, 才与真实 libstdc++ 的可见性一致。
//
// D1075: 本层同时提供 `std::copy` / `std::equal` / `std::swap_ranges` 这三枚
// libstdc++ 也放在 stl_algobase 的算法 —— 同样是「`<algorithm>` 不被包含时
// 仍然可见」的那一批。

namespace std {

    namespace __dcc_algobase_detail {
        // 交换两个**同类型**的元素 (标准要求 swap_ranges 的两个区间元素类型可交换)。
        // 放在内嵌命名空间里, 免得与 `<utility>` 的 `std::swap` 撞名 —— 后者才是
        // 标准给 `std::swap` 的位置, 本层只是借用它的「按位交换」实现。
        template <typename T>
        inline void swap_same(T& a, T& b) {
            T tmp = a;
            a = b;
            b = tmp;
        }
    }

    // ===== min / max (两个实参) =====
    //
    // 标准签名: `template<class T> constexpr const T& max(const T& a, const T& b);`
    // 实现按标准写法 `a < b ? b : a` —— 因此要求 T 有 `operator<`。
    // 三参版本 (带比较器) 在 `<algorithm>` 里。
    template <typename T>
    inline const T& min(const T& a, const T& b) { return b < a ? b : a; }

    template <typename T>
    inline const T& max(const T& a, const T& b) { return a < b ? b : a; }

    // ===== copy / equal / swap_ranges =====
    //
    // libstdc++ 的 stl_algobase 里这三枚也在; 它们在 dcc 里是**指针区间**形态
    // (替身层的迭代器普遍就是元素指针, 见 `<vector>` 的 `typedef T* iterator`),
    // 因此按指针区间实现即可, 不必引入迭代器 Traits。
    template <typename In, typename Out>
    inline Out copy(In first, In last, Out d_first) {
        while (first != last) {
            *d_first = *first;
            ++d_first;
            ++first;
        }
        return d_first;
    }

    template <typename In1, typename In2>
    inline bool equal(In1 first1, In1 last1, In2 first2) {
        while (first1 != last1) {
            if (!(*first1 == *first2)) {
                return false;
            }
            ++first1;
            ++first2;
        }
        return true;
    }

    template <typename In1, typename In2>
    inline bool equal(In1 first1, In1 last1, In2 first2, In2 last2) {
        while (first1 != last1 && first2 != last2) {
            if (!(*first1 == *first2)) {
                return false;
            }
            ++first1;
            ++first2;
        }
        return first1 == last1 && first2 == last2;
    }

    template <typename It1, typename It2>
    inline void swap_ranges(It1 first1, It1 last1, It2 first2) {
        while (first1 != last1) {
            __dcc_algobase_detail::swap_same(*first1, *first2);
            ++first1;
            ++first2;
        }
    }

}  // namespace std
