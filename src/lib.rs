// src/lib.rs - DCC library
//
// Re-exports all internal modules so integration tests can access them.
// The binary (src/main.rs) is a thin wrapper around this library.

#![allow(dead_code, unreachable_patterns, dropping_references)]

pub mod ast;
pub mod ast_asm;
pub mod ast_cmp_fold;
pub mod ast_dispatch;
pub mod ast_gvn;
#[cfg(test)]
mod ast_tests;
pub mod bigalloc;
pub mod bit_ccp;
pub mod bitfield_layout;
#[cfg(test)]
mod books;
pub mod bootstrap;
pub mod c23_keywords;
pub mod cli;
pub mod codegen;
pub mod const_eval;
pub mod cpp;
pub mod cpuid;
pub mod debug;
pub mod diagnostics;
pub mod equal_prop;
// 进程环境不变式的闸门 (只看得到测试, 不进产物)
pub mod driver;
#[cfg(test)]
mod env_hygiene_tests;
pub mod facts;
pub mod fast_hash;
pub mod fixdep;
pub mod float128;
pub mod float80;
pub mod format_check;
/// 帧事实与寄存器家的控制流护栏（要求的唯一判据点）。
pub mod frame_guard;
pub mod hi_float;
pub mod implicit_builtins;
pub mod incremental;
pub mod ipa;
pub mod ipa_modref;
pub mod ipa_sra;
pub mod ir;
pub mod libm_builtins;
pub mod link;
pub mod linker_script;
pub mod location;
pub mod loop_opt;
pub mod lto;
mod macro_tokens;
pub mod memory_report;
pub mod mmap_io;
pub mod node_pool;
pub mod opt;
pub mod output_format;
pub mod parse_profile;
pub mod parser;
pub mod slab;
// `DCC_PASS_STATS=1` 下的优化 pass 体检（只读诊断，不进产物）。
pub mod pass_probe;
// `DCC_PASS_COUNT=1` 下的迭代记账（只读诊断，不进产物）。
pub mod pass_metrics;
pub mod pratt;
pub mod preproc;
pub mod printf_fold;
pub mod profile;
pub mod riscv32;
pub mod sanitizer;
pub mod semantics;
pub mod ssa;
pub mod static_locals;
pub mod symbol;
pub mod target;
pub mod thumb;
pub mod timing;
pub mod tokens;
// 类型图遍历的访问集（三套同义实现共用一份语义）。
pub mod visit_set;
