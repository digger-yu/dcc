//! 驱动 CLI 面助手：待测 `dcc` 可执行入口、临时源文件/目录、夹具根目录，
//! 以及 C++ 后端**路径选择**（`--cxx-native=auto|off|on`）契约用例需要的两类源文件。
//!
//! 由 `tests/common/harness.rs` 挂载，经 `pub(crate) use` 注入 integration crate root，
//! 供 `tests/integration/cpp_runtime.rs` 的路径契约测试与 `tests/profile.rs` 复用
//! （profile 不再自带一份 `dcc()` / 夹具路径逻辑）。这里只放“驱动 / 命令行”侧的
//! 助手；AST/HIR 侧的对照助手在 `cpp_frontend.rs`。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 待测 dcc 可执行文件（`CARGO_BIN_EXE_dcc` 由 cargo 注入，指向本次构建产物）。
///
/// 名字不叫 `dcc()`：并入 integration crate root 后，`dcc` 同时是 lib crate 名，
/// 会与它撞名（`dcc::cpp::…` 路径解析优先于 glob 导入的同名函数）。
pub(crate) fn dcc_cmd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_dcc"))
}

/// 夹具根目录（`tests/fixtures`）。运行时路径一律基于 `CARGO_MANIFEST_DIR`，
/// 与源文件位置无关（§5.2 规则 4）。
pub(crate) fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// 写一个临时源文件, 返回其路径。
pub(crate) fn write_src(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).expect("写入临时源文件");
    p
}

/// 每个用例一个独立临时目录（带 pid 后缀，避免并行用例互踩）。
pub(crate) fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("dcc-cxx-native-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).expect("创建临时目录");
    dir
}

/// native 能力矩阵认可的普通类 TU：`on`/默认必须走 native 并成功；`off` 请求的
/// legacy 后端已在 Step 2 (D1) 删除，必须硬报 E0505。
pub(crate) const PLAIN_CLASS: &str = r#"
struct P { int x; int get() const { return x; } };
int main() { P p; p.x = 3; return p.get(); }
"#;

/// native 至今**点名拒绝**的写法：命名作用域的 lambda（`D561` 站留下的那面墙，诊断里
/// 就带着 `(D561 wall)`）。`on` 与 `auto` 都必须报 E0500 —— Step 2 之后没有 legacy 可回落。
///
/// 这一枚样本必须始终停在「尚未支持」那一侧：`D561` 落地闭包之后，原先用的
/// `auto f = [](int x){…}; f(1);` 已经真能被 native 接住，于是这两枚门换成
/// 「静默接住了不该支持的 TU」而红。谁补上命名作用域 lambda，就要把这一格换成
/// **仍然**未被支持的形（换之前先 `dcc --cxx-native=on` 量一遍，别凭印象挑）。
pub(crate) const NATIVE_REJECTED: &str = r#"
auto g = [](int x) { return x; };
int main() { return g(1); }
"#;
