// 缺陷 (libcpp probe: `traditional` 越过 D33 后的新首错,
// `unsupported statement kind: OpaqueStmt(" += (((__builtin_offsetof (struct block, text)...")`):
//
// GCC libcpp 的函数体里大量用 `__builtin_offsetof(type, member)`（`offsetof`
// 宏在 system.h 里即映射到它）做字节偏移计算，例如把字段偏移写进调试/序列化
// 缓冲。C 前端（`src/parser.rs`）早有专用分支把 `__builtin_offsetof` 打成
// `Expr::Offsetof`，但 **C++ native 路径完全没有对应处理**：`parse_primary`
// 把 `__builtin_offsetof (` 当普通函数调用进入, 而第一个实参是 **type-id**
// （`struct block`）而非表达式, 于是解析失败, 整条语句降级成 OpaqueStmt。
//
// 修法（贯穿 5 文件，与 `sizeof(T)`/`va_arg` 同一「类型实参内建」建模）:
//   1. `src/cpp/parser.rs`：`CppExpr` 加 `Offsetof { ty: MangleType, member: String }`;
//      `parse_postfix_tail` 在 `__builtin_offsetof`/`offsetof` 后特判——用
//      `parse_mangle_type` 吃类型（而非 `parse_expr`）、`,`、裸 Ident 成员名、`)`。
//      `sub_exprs_mut` 把 `Offsetof` 归入无子表达式组。
//   2. `src/cpp/hir.rs`：`HirExprKind` 加 `OffsetOf(CxxType, String)`。
//   3. `src/cpp/sema.rs`：`build_expr` 把 `Offsetof` 经 `convert_type` +
//      `require_complete_type` 折成 `OffsetOf`，结果类型 `size_t`（i64 无符号）。
//   4. `src/cpp/lower_ir.rs`：`lower_expr` 用布局层唯一真源
//      （`class_of_object_type` + `field_offset_in_class`）把偏移算成
//      `Operand::Int`，与 `&obj.field` 的成员访问同源，保证布局一致。
//   5. `src/cpp/lower.rs`（legacy C 文本发射器）：`expr_can_throw`/
//      `scan_expr_types`/`emit_expr` 补 `Offsetof` 臂，发射 C 同名内建。
//
// 注: libcpp 内 4 处 offsetof 均为单层字段；本夹具覆盖 struct/union 单层与
// 嵌套（非成员链设计器, 单层字段即可）+ 语句级复合赋值上下文, 与 g++ 逐行一致。
#include <cstdio>
#include <cstddef>

struct block {
    int a;        // off 0
    char text;    // off 4
    double d;     // off 8
};

union U {
    int i;        // off 0
    char c;       // off 0
    long l;       // off 0
};

struct nested {
    block b;      // off 0
    long tail;    // off 16
};

// 直接返回各字段偏移, 验证 __builtin_offsetof 折叠为编译期常量。
static int off_block_text() { return (int)__builtin_offsetof(struct block, text); }
static int off_block_d() { return (int)__builtin_offsetof(struct block, d); }
static int off_nested_tail() { return (int)__builtin_offsetof(struct nested, tail); }

// offsetof 处于语句级复合赋值 / 算术表达式内（libcpp 真实形状）。
static int accumulate(int *buf) {
    int i = 0;
    buf[0] += ((int)__builtin_offsetof(struct block, text));
    buf[i] = (buf[0] + (int)__builtin_offsetof(struct block, a)) * 2;
    return buf[0] + buf[i];
}

// 经 <cstddef> 的 offsetof 宏（映射到同一内建）。
static int via_macro() { return (int)offsetof(struct nested, tail); }

int main() {
    int buf[2];
    buf[0] = 0;
    buf[1] = 0;
    printf("text=%d d=%d tail=%d\n", off_block_text(), off_block_d(), off_nested_tail());
    printf("acc=%d\n", accumulate(buf));
    printf("u_i=%d u_c=%d u_l=%d\n",
        (int)__builtin_offsetof(U, i),
        (int)__builtin_offsetof(U, c),
        (int)__builtin_offsetof(U, l));
    printf("macro=%d\n", via_macro());
    return 0;
}
