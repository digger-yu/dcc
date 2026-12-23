// Minimal licm.rs - just to make the module compile
use super::cfgopt;
use super::ir::*;

pub(crate) fn optimize(_mir: &MirFunction) -> bool {
    false
}
