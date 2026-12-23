// tests/integration/main.rs — 唯一 cargo integration target 壳。
// 全部测试按主题位于 tests/integration/*.rs，由本壳以下方的 include 指令文本级粘贴聚合，
// 公共助手位于 tests/harness/mod.rs。子文件内不得再写 use/mod/fn main，
// 导入权归本壳（规则 2）。
use dcc::ast::{
    Block, BlockItem, Case, Decl, EnumDef, Expr, Field, FuncDecl, Ident, InitItem, Param, QualType,
    Stmt, StructDef, Type, VarDecl,
};
use dcc::codegen::shared::elf;
use dcc::cpp::mangle::MangleType;
use dcc::cpp::parser::{Access, CppDecl, CppParser, TemplateArgs, TemplateParam};
use dcc::cpp::sema::CxxSymbolKind;
use dcc::cpp::template::TemplateRegistry;
use dcc::diagnostics::Span;
use dcc::link::target_clones::{TargetClonesFunc, TargetClonesTable, TargetVariant};
#[allow(unused_imports)]
use dcc::{
    ast, ast_asm, ast_cmp_fold, ast_dispatch, ast_gvn, bigalloc, bit_ccp, bitfield_layout,
    bootstrap, c23_keywords, cli, codegen, const_eval, cpp, cpuid, debug, diagnostics, driver,
    equal_prop, facts, fast_hash, fixdep, float128, float80, format_check, frame_guard, hi_float,
    implicit_builtins, incremental, ipa, ipa_modref, ipa_sra, ir, libm_builtins, link, location,
    loop_opt, lto, mmap_io, node_pool, opt, output_format, parse_profile, parser, pass_metrics,
    pass_probe, preproc, printf_fold, profile, sanitizer, semantics, slab, ssa, static_locals,
    symbol, target, timing, tokens, visit_set,
};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::Write;
use std::mem::size_of;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

#[path = "../harness/mod.rs"]
mod harness;
use harness::*;

include!("c_lang.rs");

include!("c_asm.rs");

include!("c_kernel.rs");

include!("c_attr_builtin.rs");

include!("c_pp_c23.rs");

include!("c_pp_cache.rs");

include!("c_abi_vararg.rs");

include!("c_link_debug.rs");

include!("c_cross.rs");

include!("c_sanitizer.rs");

include!("cpp_lang.rs");

include!("cpp_stdlib.rs");

include!("cpp_runtime.rs");

include!("opt.rs");

include!("opt_licm.rs");

include!("opt_ssa_gate.rs");

include!("opt_inline_matrix.rs");

include!("stage_c_ipa.rs");

include!("p16_rotation.rs");

include!("p16_dump.rs");

include!("codegen_cold_layout.rs");

include!("codegen_param_home.rs");

include!("codegen_frame_facts.rs");

include!("xfail.rs");

include!("glue_misc.rs");

include!("parallel_rodata.rs");

include!("dwarf_gdb.rs");

include!("stage_d_mir.rs");
include!("stage_e_mir_inline.rs");
include!("x86_shared_mir.rs");

include!("ast_layout.rs");

include!("public_api.rs");

include!("cpp_symbols.rs");

include!("tool_contracts.rs");
