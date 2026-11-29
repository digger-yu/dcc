// 缺陷 D110：一个声明的 decl-specifier-seq **以 `typename` 起始**、其后是**限定名**
// （nested-name-specifier）返回类型的**函数**时，`parser.rs::parse_decl` 顶层「自由函数
// vs 带类型变量」分流的前瞻扫描会停在限定名的**首段**、把 declarator 名算错，整条声明
// 既不像函数（名后是 `::` 而非 `(`）也不落变量分支，沿顶层容错降级成 `CppDecl::Opaque`，
// sema 硬报 `unsupported opaque declaration`，阻塞**整个 TU**。GCC generator 探针里
// `wi::bit_not`（`gcc/wide-int.h:602`，宏 `UNARY_FUNCTION` 展开为
// `template <typename T> typename wi::binary_traits<T, T>::result_type bit_not(const T &)`）
// 曾以 24/34 的频次位列 top-1 阻塞。
//
// 根因（受控复现矩阵 `.work_tmp/d110/p1..p22` 逐因子隔离）：扫描在「Ident 后紧跟 `::`」
// 这一 nested-name-specifier 段没有推进游标 —— 只处理了独立 `::` token 与 template-id 后
// 的 `::`（D11），漏了裸 Ident 段（`ns::` / `wi::`）。于是 `typename ns::X::result_type f()`
// 的前瞻停在 `ns`，name_pos 落在 `ns` 上、其后 `::` 非 `(`，误判分流失效。
//
// **触发三条件合取**（负向探针 f5 逐一坐实、缺一不可）：(a) decl-specifier 以 `typename`
// 起始（使进入 `is_type_kw_or_spec` 分流）；(b) 返回类型是**限定名**（含 `::`）——对照
// p8/p9/p12（非限定 `binary_traits<T,T>::result_type`）修前**本就 PASS、不复现**，唯限定
// `wi::`/`ns::` 形（p10/p11/p13/p16/p22）翻红；(c) declarator 在**文件作用域**——命名空间
// 体内成员走另一条本就正常的解析路径、不经此顶层前瞻支。对照维度坐实：同 `typename` 限定
// 类型出现在**形参位**（p18）、**全局变量起始**（p20）、**typedef 起始**（p21）均正常；裸
// 限定返回 `ns::Y f()`（p15，走 `is_qualified_return_fn` 另一路径）正常；唯独本组合翻车
// （p16 非依赖 / p22 依赖 / 真实形状均翻红）。
//
// 修法（`parser.rs::parse_decl` 前瞻扫描、单一真源、非窄门控）：在 Ident 分支补一条判据 ——
// 当前 Ident 紧跟 `::` 即视为 nested-name-specifier 的一段（限定类型前缀），跳过本段 Ident、
// 下一轮循环由既有 ColonColon 分支吞 `::`；游标得以越过整条限定链、落到真正的 declarator 名，
// 再按名后是否 `(` 正确分流。零回归：非限定链、模板实参链（D11/M26）、变量/形参路径均不触及。
//
// 本夹具走完全确定、g++ 为有效 oracle 的形状（值逐行核对，守零静默错值红线）：三个触发点
// 均为**文件作用域 + `typename` 起始限定返回**，覆盖三条件合取的全部翻车形态：
// ① `dbl` —— 函数模板 + 限定**依赖**返回类型 `typename ns::traits<T>::result_type`（bit_not
//    真实形；预修二进制在此首报 `unsupported opaque declaration: <typename T> typename ns::traits<T>::...`）；
// ② `triple` —— 顶层普通函数 + 限定 template-id 返回 `typename ns::traits<long>::result_type`（p14 形）；
// ③ `addone` —— 顶层普通函数 + 限定非依赖返回 `typename ns::X::result_type`（p16 形）。
// 三者各产出确定整数（40 / 3000 / 41），旧 parser 会在任一触发点降级 Opaque、整个 TU 编不过
// （dcc 产不出 .o）→ dcc 与 g++ 分叉、夹具翻红。
#include <cstdio>

namespace ns {
struct X { typedef int result_type; };
template<typename T> struct traits { typedef T result_type; };
}

// ① D110 触发点（bit_not 真实形）：函数模板 + 顶层 `typename` 起始限定**依赖**返回类型。
template<typename T> typename ns::traits<T>::result_type dbl(const T& x) { return x * 2; }

// ② D110 触发点（p14 形）：顶层普通函数 + `typename` 起始限定 template-id 返回类型。
typename ns::traits<long>::result_type triple(long x) { return x * 3; }

// ③ D110 触发点（p16 形）：顶层普通函数 + `typename` 起始限定非依赖返回类型。
typename ns::X::result_type addone(int x) { return x + 1; }

int main() {
    int  a = dbl<int>(20);           // 40
    long b = triple(1000L);          // 3000
    int  c = addone(40);             // 41
    printf("a=%d b=%ld c=%d\n", a, b, c);
    return (a == 40 && b == 3000 && c == 41) ? 0 : 1;
}
