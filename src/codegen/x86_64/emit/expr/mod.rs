// src/codegen/x86_64/emit/expr/mod.rs
// Expression code generation submodules for x86_64 backend.
//
// 各 arm 搬迁进度记录于 mod.rs 的 `gen_expr` 委托中。旧影子 dispatcher
// `pub fn gen_expr(cg, e, dst)` 及 `unimplemented!()` 存根自由函数在
// batch 4 逐 arm 搬迁过程中已彻底无引用，一并作废删除。

/// `int`（4 字节有符号整型）的**32 位值模型**（默认开；`DCC_INT32=0` 回退）。
///
/// 旧模型把 `int` 的规范形态定义为「64 位寄存器里符号扩展」，于是每个产生 `int`
/// 结果的运算后面都要补一条 `movsxd %eX,%rX`（sqlite3.o 上 24 412 条、静态指令
/// 差距的 13.8%）。32 位模型把规范形态改成「低 32 位是值、高 32 位为零」—— 任何
/// 32 位 ALU/载入天然给出这一形态，于是产生点不再补扩展；只有**把 4 字节值当 8
/// 字节用**的消费点（宽化转换 / 指针算术 / 混宽比较 / 8 字节运算）才补一条
/// `movsxd`。等价性：低 32 位就是 C 的 `int` 值，`movsxd` 在消费点恢复符号扩展
/// 后与旧模型逐位相同。
///
/// 回退臂保留：这是**整条值模型**（不是某个发射点的窥孔），`DCC_INT32=0` 逐字节
/// 回到旧模型，供 A/B、torture/sqlite/lua 的产物级读数与 bisect 使用。
pub(crate) fn int32_model() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("DCC_INT32").map(|s| s != "0").unwrap_or(true))
}

/// 32 位 `int` 的**帧驻留读-改-写折叠**（默认开；`DCC_INT32_RMW=0` 回退）。
///
/// 值模型改成 32 位形态后，帧槽上的 `a = a op imm`（parser 的复合赋值脱糖形）
/// 可以发一条 `op<l> $imm, -off(%r13)`：原来 `movl -off(%r13),%r8d; add $imm,%r8d;
/// mov %r8d,-off(%r13)` 的 2 次帧访存降为 1 次，3 条指令降为 1 条。
/// 这是 §12.1「值模型（32 位 `int` 形态）」那条降帧流量路径的兑现点，与
/// `DCC_INT32` 同一族：关掉即逐字节回到改动前，供 A/B 与 bisect 使用。
pub(crate) fn int32_rmw() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        int32_model()
            && std::env::var("DCC_INT32_RMW")
                .map(|s| s != "0")
                .unwrap_or(true)
    })
}

/// 64 位整数的帧槽读-改-写折叠（默认开；`DCC_RMW64=0` 回退）。
///
/// 与 [`int32_rmw`] 同一处判据、同一形状，只是宽度是 `B64`：
/// `a = a op imm`（`a` 是 8 字节整型局部、住在帧槽）发一条
/// `addq/subl/... $imm, -off(%r13)`，3 条指令 2 次帧访存降为 1 条 1 次。
///
/// 为什么单独一个开关：64 位的寄存器家、原子与指针语义和 32 位值模型不完全重合，
/// 出问题时必须能逐字节退回（`DCC_RMW64=0` 与改动前产物一致）。
pub(crate) fn frame_rmw64() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // 跟着 `DCC_INT32=0` 一起关：那条开关的契约是「逐字节回到 32 位值模型之前」，
    // 而 64 位折叠是值模型之后才有的发射形态。要单独关 64 位用 `DCC_RMW64=0`。
    *V.get_or_init(|| int32_model() && std::env::var("DCC_RMW64").map(|s| s != "0").unwrap_or(true))
}

pub mod aggregate;
pub mod complex;
pub mod dispatch;
pub mod float;
pub mod int_ops;
pub mod lvalue;
pub mod utils;
pub mod va_arg_store;
pub mod vector;

pub mod call;
pub mod cast;
pub mod compound;
pub mod increment;
pub mod literal;
pub mod va_arg;
