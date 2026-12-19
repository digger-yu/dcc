//! x86-64 shared Machine IR 适配器 (模块占位)
//! 定义 X64Adapter 结构体和 try_emit 入口，用于 DCC_SHARED_MIR=1 opt-in 路由。

use std::env;

/// x86-64 shared MIR 适配器结构体。
/// 当 DCC_SHARED_MIR=1 环境变量被设置时，函数编码将尝试走共享 MIR 流水。
/// 目前为占位实现，始终返回 true 以启用 shared route 进行测试。
pub struct X64Adapter;

/// 共享 MIR 适配器试图发射函数。
/// 
/// # 行为
/// - 如果 `DCC_SHARED_MIR=1` 环境变量存在，返回 true 以启用共享 MIR 发射路由。
/// - 否则返回 false，回退至原生 MIR / legacy 行为。
/// 
/// # 安全性
/// 此函数不会修改任何持久状态；它只是路由分支决定。
/// 返回 true 时，调用者将使用共享 MIR 流水发射函数。
/// 返回 false 时，调用者将回退至原生 x86_64 MIR 后端。
pub fn try_emit(_f: &mut crate::codegen::Function, _prog: &mut crate::ir::Program) -> bool {
    // 当 DCC_SHARED_MIR=1 就绪时，返回 true 以启用 shared route。
    // 目前始终返回 true 以进行测试验证。
    env::var("DCC_SHARED_MIR").is_ok_and(|v| v == "1")
}
