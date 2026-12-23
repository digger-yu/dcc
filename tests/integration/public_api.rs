// included from tests/integration/main.rs — not a standalone cargo target
// 公共模块路径兼容守卫：目录归位后旧路径继续可用。

#[test]
fn public_module_paths_remain_available() {
    // 关键类型真正被路径引用一次，避免纯 use 被优化成“只解析名字”。
    let _ = std::any::type_name::<dcc::ast::Program>();
    let _ = std::any::type_name::<dcc::cli::Config>();
    let _ = std::any::type_name::<dcc::ir::Module>();
    let _ = std::any::type_name::<dcc::diagnostics::Diagnostic>();
    let _ = std::any::type_name::<dcc::tokens::TokKind>();
    assert!(
        std::any::type_name::<dcc::ast::Program>().contains("dcc"),
        "公共模块路径必须仍可解析"
    );
}
