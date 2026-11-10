// src/lib.rs - DCC library
//
// Re-exports all internal modules so integration tests can access them.
// The binary (src/main.rs) is a thin wrapper around this library.

#![allow(dead_code, unreachable_patterns, dropping_references)]

pub mod ast;
pub mod ast_asm;
pub mod ast_gvn;
#[cfg(test)]
mod ast_tests;
#[cfg(test)]
mod d334_books;
#[cfg(test)]
mod conv_func_books;
#[cfg(test)]
mod d543_cxx_books;
#[cfg(test)]
mod d682_books;
#[cfg(test)]
mod d183_books;
#[cfg(test)]
mod d670_books;
#[cfg(test)]
mod d671_books;
#[cfg(test)]
mod d681_books;
#[cfg(test)]
mod d654_books;
#[cfg(test)]
mod d357_books;
#[cfg(test)]
mod d868_books;
#[cfg(test)]
mod d348_books;
#[cfg(test)]
mod d589_books;
#[cfg(test)]
mod d350_books;
#[cfg(test)]
mod d546_books;
#[cfg(test)]
mod d636_books;
#[cfg(test)]
mod d638_books;
#[cfg(test)]
mod d740_books;
#[cfg(test)]
mod d531_books;
#[cfg(test)]
mod d789_books;
#[cfg(test)]
mod alignas_books;
#[cfg(test)]
mod d148_books;
#[cfg(test)]
mod d418_books;
#[cfg(test)]
mod d142_books;
#[cfg(test)]
mod d141_books;
#[cfg(test)]
mod d359_books;
#[cfg(test)]
mod d356_books;
#[cfg(test)]
mod d1005_books;
#[cfg(test)]
mod d1007_books;
#[cfg(test)]
mod d899_books;
#[cfg(test)]
mod d922_books;
#[cfg(test)]
mod d809_books;
#[cfg(test)]
mod d801_books;
#[cfg(test)]
mod d812_books;
#[cfg(test)]
mod d777_books;
#[cfg(test)]
mod d806_books;
#[cfg(test)]
mod d867_books;
#[cfg(test)]
mod d872_books;
pub mod c23_keywords;
pub mod bitfield_layout;
pub mod bootstrap;
pub mod cli;
pub mod codegen;
pub mod const_eval;
pub mod cpp;
pub mod cpuid;
pub mod debug;
pub mod diagnostics;
pub mod driver;
pub mod fixdep;
pub mod float80;
pub mod format_check;
pub mod incremental;
pub mod ipa_sra;
pub mod ir;
pub mod link;
pub mod linker_script;
pub mod location;
pub mod loop_opt;
pub mod lto;
pub mod memory_report;
pub mod mmap_io;
pub mod node_pool;
pub mod opt;
pub mod output_format;
pub mod parse_profile;
pub mod parser;
pub mod pratt;
pub mod preproc;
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
