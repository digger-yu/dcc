// complex_float_types.cpp — `_Complex` 类型词与布局夹具 (§0.2 第 17 项)
//
// 为什么必须有这条夹具: `_Complex float __cfloat128 __attribute__ ((__mode__ (__TC__)))`
// 与 `__float128` 都在 glibc `<bits/floatn.h>` 里, 而它被 `<features.h>` 拉进**每一个**
// 包含系统头的 TU。C++ 前端当时不认 `_Complex`, 于是它被当成**类名**, 整条 typedef 降级成
// `unsupported opaque declaration`, libcpp 的 16 个 TU 全部卡死。
//
// 布局判据 (x86_64 glibc 实测): sizeof(_Complex float)=8、(_Complex double)=16、
// (_Complex long double)=32, 对齐与内型一致 —— 用「char 前缀 + 复数成员」的结构体尺寸
// 把对齐钉住, 而不是写 alignof: native 后端目前不支持 `alignof` (整条语句降级 OpaqueStmt),
// 混进来会让失败归因失真。
//
// 已知未覆盖 (登记为 §0.3 的 D10): GCC 的 `__real__` / `__imag__` 分量运算符与复数算术。
// C 前端有 `Expr::Real`/`Expr::Imag`, C++ 侧尚未建模。
#include <cstdio>

typedef _Complex float dcc_cf32;
typedef _Complex double dcc_cf64;
typedef _Complex long double dcc_cld;

// 结构体尺寸同时反映「复数类型的大小」与「它的对齐」: 若对齐被算成 1,
// Pad32 会从 12 变 8, 一眼就能看出布局退化。
struct Pad32 {
    char c;
    dcc_cf32 f;
};
struct Pad64 {
    char c;
    dcc_cf64 f;
};
struct PadLD {
    char c;
    dcc_cld f;
};

int main() {
    dcc_cf32 a;
    dcc_cf64 b;
    dcc_cld d;
    printf("by_type=%d/%d/%d\n", (int)sizeof(dcc_cf32), (int)sizeof(dcc_cf64), (int)sizeof(dcc_cld));
    printf("by_var=%d/%d/%d\n", (int)sizeof(a), (int)sizeof(b), (int)sizeof(d));
    printf("pad=%d/%d/%d\n", (int)sizeof(Pad32), (int)sizeof(Pad64), (int)sizeof(PadLD));
    // 整体拷贝: 复数按值搬运, 尺寸错就会串到相邻字节。
    dcc_cf32 e;
    e = a;
    printf("copy_same_size=%d\n", (int)(sizeof(e) == sizeof(a)));
    return 0;
}
