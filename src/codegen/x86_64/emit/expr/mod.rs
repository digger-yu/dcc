// src/codegen/x86_64/emit/expr/mod.rs
// Expression code generation submodules for x86_64 backend.
//
// 各 arm 搬迁进度记录于 mod.rs 的 `gen_expr` 委托中。旧影子 dispatcher
// `pub fn gen_expr(cg, e, dst)` 及 `unimplemented!()` 存根自由函数在
// batch 4 逐 arm 搬迁过程中已彻底无引用，一并作废删除。

/// `DCC_INT32=1`：`int`（4 字节有符号整型）改用**32 位值模型**（默认关）。
///
/// 旧模型把 `int` 的规范形态定义为「64 位寄存器里符号扩展」，于是每个产生 `int`
/// 结果的运算后面都要补一条 `movsxd %eX,%rX`（sqlite3.o 上 24 412 条、静态指令
/// 差距的 13.8%）。32 位模型把规范形态改成「低 32 位是值、高 32 位为零」—— 任何
/// 32 位 ALU/载入天然给出这一形态，于是产生点不再补扩展；只有**把 4 字节值当 8
/// 字节用**的消费点（宽化转换 / 指针算术 / 混宽比较 / 8 字节运算）才补一条
/// `movsxd`。等价性：低 32 位就是 C 的 `int` 值，`movsxd` 在消费点恢复符号扩展
/// 后与旧模型逐位相同。
///
/// 为什么必须有开关：这是**整条值模型**（不是某个发射点的窥孔），A/B 通道先立
/// 起来才能用 torture/sqlite/lua 的产物级读数判红绿；关掉时产物逐字节不变。
pub(crate) fn int32_model() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("DCC_INT32")
            .map(|s| s != "0")
            .unwrap_or(false)
    })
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
