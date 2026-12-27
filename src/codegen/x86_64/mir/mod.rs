// src/codegen/x86_64/mir/mod.rs - x86_64 MIR backend.
pub(crate) mod cfgopt;
pub(crate) mod emit;
pub(crate) mod endian;
pub(crate) mod frame;
pub(crate) mod gvn;
pub(crate) mod inline;
pub(crate) mod ir;
pub(crate) mod isel;
pub(crate) mod licm;
pub(crate) mod lower;
pub(crate) mod print;
pub(crate) mod regalloc;
pub(crate) mod verify;

pub(crate) use emit::{
    candidate_reject_reason, function_candidate, is_enabled, is_enabled_at, prepare_tu,
    report_mir_reject, try_emit_function,
};
pub(crate) use inline::{clear_cache, selectively_inline};
