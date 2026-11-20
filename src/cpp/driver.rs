//! C++ 编译驱动 (M7 最小).
//!
//! 流程: 读入 C++ 源 -> C 预处理器 (展开 #include) -> lex/parse ->
//! lower 到 C 字符串 -> 写到临时 .c 文件 -> 调 dcc C 驱动编译.
//!
//! 限制: M7 阶段只支持 .cpp → .o 一次性编译, 不支持单独头文件.
//! M11 stdlib: 默认 include 路径加入 src/cpp/stdlib/headers,
//!   允许 `#include <string>` / `#include <vector>` 等直接被解析.

use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::cpp::lower::Lower;
use crate::cpp::parser::CppParser;
use crate::cpp::CppError;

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

/// 编译 C++ 源到 .o
/// Stage 10.4: 该函数仅在 `--features legacy-strip-debug` 启用时才走
/// `strip_cpp_keywords` 的 legacy C 文本路径. 默认编译下, C++ 后端
/// 直接走 native (sema → hir → lower_ir), 不再产生剥离后的 C 文本.
/// `DCC_KEEP_TEMP` 行为保持不变.
pub fn compile_cpp(
    cpp_src: &Path,
    obj_out: &Path,
    dcc_bin: &Path,
    include_paths: &[String],
    opt_level: u8,
) -> Result<(), CppError> {
    let src = fs::read_to_string(cpp_src).map_err(|e| {
        CppError::Io(std::io::Error::new(e.kind(), format!("read {}: {}", cpp_src.display(), e)))
    })?;
    let bytes = src.as_bytes();
    let file = cpp_src.to_str().unwrap_or("input.cpp");

    // M11 stdlib: 先用 dcc C 预处理器展开 #include / #define / #ifndef
    // 等预处理指令, 这样 dcc++ 的 parser 就可以处理已展开的源.
    // 始终把 stdlib headers 加到 include 路径, 允许 #include <string>.
    let mut all_includes: Vec<PathBuf> = include_paths.iter().map(PathBuf::from).collect();
    if let Some(stdlib_inc) = default_stdlib_include() {
        all_includes.push(stdlib_inc);
    }
    let pp_out = crate::preproc::preprocess(
        bytes,
        file,
        &all_includes,
        &[], /* system paths */
        &[], /* quote paths */
        &[], /* after paths */
        &[], /* defines */
        crate::cli::StdMode::Gnu11,
        &[],                                    /* force includes */
        false,                                  /* freestanding */
        &crate::preproc::PchOptions::default(), /* PCH */
        false,                                  /* kernel_code_model */
        false,                                  /* short_wchar */
        &crate::cli::TargetTriple::host(),      /* target */
        &[],                                    /* macro_prefix_maps */
        128,                                    /* macro_depth_limit */
        false,                                  /* trigraphs */
        false,                                  /* warn_undef */
        false,                                  /* undef_builtins */
        0,                                      /* opt_level */
    );
    if !pp_out.diags.is_empty() {
        let mut out = Vec::new();
        for d in &pp_out.diags {
            out.push(d.clone());
        }
        return Err(CppError::Diagnostics(out));
    }
    let preprocessed = pp_out.text;
    let preprocessed_bytes = preprocessed.clone().into_bytes();

    let mut parser = CppParser::new(&preprocessed_bytes, file);
    let decls = parser
        .parse_top_level()
        .map_err(|e| CppError::Diagnostics(vec![e.to_diag(file)]))?;
    // M54: constexpr 函数表必须随 AST 一起交接给降级器 —— 静态初始化器里的
    // constexpr 调用要在发射前折成字面量 (C 后端不接受静态初始化里的函数调用)。
    // 表里只有「能完整转换成解释器语句」的函数, 转换失败的本来就没登记。
    let mut lower = Lower::with_constexpr_fns(parser.into_constexpr_fns());
    lower.lower_decls(&decls);
    let c_src = lower.finish();

    // 写到临时 .c 文件, 调 dcc 编译后删除
    let tmp = std::env::temp_dir().join(format!(
        "dcc-cpp-{}-{}.c",
        std::process::id(),
        cpp_src
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("input")
    ));
    fs::write(&tmp, c_src.clone())?;

    // 调 dcc 编译
    let mut cmd = Command::new(dcc_bin);
    cmd.arg("-c");
    cmd.arg("-fpermissive");
    cmd.arg(format!("-O{}", opt_level));
    for inc in include_paths {
        cmd.arg("-I").arg(inc);
    }
    cmd.arg("-o").arg(obj_out);
    cmd.arg(&tmp);

    let out = cmd
        .output()
        .map_err(|e| CppError::Io(std::io::Error::new(e.kind(), format!("spawn dcc: {}", e))))?;
    // Keep temp file if DCC_KEEP_TEMP=1 is set (for debugging)
    if std::env::var("DCC_KEEP_TEMP").as_deref() != Ok("1") {
        let _ = fs::remove_file(&tmp);
    } else {
        eprintln!("[dcc] kept temp file: {}", tmp.display());
    }
    if !out.status.success() {
        let mut span = crate::diagnostics::Span::point(file, 0, 0);
        span.file = std::sync::Arc::from(file);
        return Err(CppError::Diagnostics(vec![crate::diagnostics::Diagnostic::err(
            "C0100",
            format!("dcc failed: {}", String::from_utf8_lossy(&out.stderr)),
            span,
        )]));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpp::lower::Lower;
    use crate::cpp::parser::CppParser;

    #[test]
    fn lower_simple_class_produces_c_output() {
        // 单元测试: 仅验证 lower 阶段产生预期的 C 字符串
        // 完整 dcc 集成编译测试在 tests/integration.rs 单独跑
        let src = b"class Counter { public: Counter() { } };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let mut l = Lower::new();
        l.lower_decls(&decls);
        let s = l.finish();
        assert!(s.contains("struct Counter"), "missing struct Counter in: {}", s);
        assert!(s.contains("_ZN7CounterC1Ev"), "missing ctor in: {}", s);
    }

    #[test]
    fn lower_cpp_to_c_emits_valid_c_syntax() {
        // 测试 dtor + ctor 都能降级
        let src = b"class Foo { public: Foo() { } ~Foo() { } };";
        let mut p = CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let mut l = Lower::new();
        l.lower_decls(&decls);
        let s = l.finish();
        assert!(s.contains("struct Foo"), "{}", s);
        assert!(s.contains("_ZN3FooC1Ev"), "{}", s);
        assert!(s.contains("_ZN3FooD1Ev"), "{}", s);
    }
}
