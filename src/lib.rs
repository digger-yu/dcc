// src/lib.rs - DCC library
//
// Re-exports all internal modules so integration tests can access them.
// The binary (src/main.rs) is a thin wrapper around this library.
//
// Physical modules live in responsibility directories; the root module names
// below are the stable compatibility facade.

#![allow(dead_code, unreachable_patterns, dropping_references)]

mod arch;
mod common;
mod embedded;
mod frontend;
mod optimize;
mod session;
mod tools;

#[cfg(test)]
mod books;
pub mod codegen;
pub mod cpp;
pub mod ir;
pub mod link;
pub mod profile;
pub mod ssa;

pub use arch::{cpuid, target};
pub use common::{
    bigalloc, diagnostics, fast_hash, location, mmap_io, node_pool, parse_profile, pass_metrics,
    pass_probe, slab, symbol, timing, visit_set,
};
pub use embedded::output_format;
pub(crate) use frontend::macro_tokens;
pub use frontend::{
    ast, ast_asm, bitfield_layout, c23_keywords, const_eval, float128, float80, format_check,
    hi_float, libm_builtins, parser, preproc, semantics, tokens,
};
pub use optimize::{
    ast_cmp_fold, ast_dispatch, ast_gvn, bit_ccp, equal_prop, facts, frame_guard,
    implicit_builtins, ipa, ipa_modref, ipa_sra, loop_opt, opt, printf_fold, static_locals,
};
pub use session::{bootstrap, cli, debug, driver, incremental, lto, sanitizer};
pub use tools::fixdep;

#[cfg(test)]
pub use frontend::ast_tests;
