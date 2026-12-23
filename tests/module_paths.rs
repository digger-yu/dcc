// 公共模块路径兼容守卫：目录归位后旧路径继续可用。
#![allow(unused_imports)]

#[test]
fn public_module_paths_remain_available() {
    use dcc::{
        ast, ast_asm, ast_cmp_fold, ast_dispatch, ast_gvn, bigalloc, bit_ccp, bitfield_layout,
        bootstrap, c23_keywords, cli, codegen, const_eval, cpp, cpuid, debug, diagnostics, driver,
        equal_prop, facts, fast_hash, fixdep, float128, float80, format_check, frame_guard,
        hi_float, implicit_builtins, incremental, ipa, ipa_modref, ipa_sra, ir, libm_builtins,
        link, location, loop_opt, lto, mmap_io, node_pool, opt, output_format, parse_profile,
        parser, pass_metrics, pass_probe, preproc, printf_fold, profile, sanitizer, semantics,
        slab, ssa, static_locals, symbol, target, timing, tokens, visit_set,
    };
    // 关键类型真正被路径引用一次，避免纯 use 被优化成“只解析名字”。
    let _ = std::any::type_name::<dcc::ast::Program>();
    let _ = std::any::type_name::<dcc::cli::Config>();
    let _ = std::any::type_name::<dcc::ir::Module>();
    let _ = std::any::type_name::<dcc::diagnostics::Diagnostic>();
    let _ = std::any::type_name::<dcc::tokens::TokKind>();
}
