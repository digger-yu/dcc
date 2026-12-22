// src/codegen/x86_64/mir/mod.rs - x86_64 MIR backend.
pub(crate) mod cfgopt;
pub(crate) mod emit;
pub(crate) mod frame;
pub(crate) mod gvn;
pub(crate) mod inline;
pub(crate) mod ir;
pub(crate) mod isel;
pub(crate) mod lower;
pub(crate) mod print;
pub(crate) mod regalloc;
pub(crate) mod verify;

pub(crate) use emit::{
    function_candidate, is_enabled, is_enabled_at, prepare_tu, try_emit_function,
};
pub(crate) use inline::{clear_cache, selectively_inline};
