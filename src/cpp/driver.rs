//! C++ 驱动的 stdlib 路径解析。
//!
//! Step 2 (债务 D1 / D6) 之后本文件**不再含任何 C++ 编译路径**: 原先的
//! `compile_cpp()` 把 C++ AST 降级成 C 文本、写临时 `.c`, 再 `Command::new(dcc_bin)`
//! 起子进程编成 `.o` —— 那是 legacy 文本降级的最后一条「产物型」出口, 且全仓零
//! 调用方 (唯一的 C++ 入口是 `src/driver.rs::run_cpp_driver` 的 native 管线)。
//! WHY 直接删除而不是留成 `#[deprecated]`: 留着就还是一条可被脚本重新接上的
//! 文本降级通路, 与「native 是唯一 C++ 后端」这条判据冲突。
//!
//! 保留项只有 `default_stdlib_include()`: C++ 的预处理入口 (native 与非 native)
//! 都要靠它定位 `src/cpp/stdlib/headers`。

use std::path::PathBuf;

/// M11 stdlib 默认 include 路径 (含本 crate 的 stdlib/headers)
/// 搜索顺序: CWD 相对路径 → 二进制位置相对路径 (支持从任意目录运行 dcc)
pub fn default_stdlib_include() -> Option<PathBuf> {
    // 1. CWD 相对 (开发时 cargo run / 测试)
    let p = PathBuf::from("src/cpp/stdlib/headers");
    if p.is_dir() {
        return Some(p);
    }
    // 2. 相对于二进制位置 (release 安装后从任意目录调用)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(bin_dir) = exe.parent() {
            // target/release/dcc → ../../.. 回到项目根
            for ancestor in [
                bin_dir,
                bin_dir.parent().unwrap_or(bin_dir),
                bin_dir.parent().and_then(|p| p.parent()).unwrap_or(bin_dir),
            ] {
                let candidate = ancestor.join("src/cpp/stdlib/headers");
                if candidate.is_dir() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}
