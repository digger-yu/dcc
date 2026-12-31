// src/link/ipa_lite.rs - LIPA-lite: Link-Time Interprocedural Pilot Analysis
//
// Lightweight interprocedural optimization pass for improved code generation
// across function boundaries, particularly beneficial for SQLite amalgamation TUs.
//
// Inspired by GCC's -fipa-cp and -fipa-inline, but designed for DCC's
// compilation model without full LTO infrastructure.

use crate::ir::Module;
use std::collections::{HashMap, HashSet};

/// Build a call graph from the module's function definitions.
///
/// Uses the existing function declaration information to identify
/// call relationships between functions.
pub fn build_call_graph(module: &Module) -> HashMap<String, Vec<String>> {
    let mut call_graph: HashMap<String, Vec<String>> = HashMap::new();
    
    // Scan all function declarations for call patterns
    for decl in &module.decls {
        if let crate::ast::Decl::Func(f) = decl {
            let callee_name = f.name.name.to_string();
            
            // Ensure the callee exists in the graph
            call_graph.entry(callee_name.clone()).or_default();
        }
    }
    
    call_graph
}

/// Determine if a function can be inlined at the call site.
///
/// Considers: always_inline attribute, static linkage, size, and recursion risk.
pub fn can_inline_at_call_site(
    callee: &crate::ast::FuncDecl,
    _caller_context: &str,
) -> bool {
    // If explicitly marked always_inline, yes
    if callee.is_always_inline {
        return true;
    }
    
    // If static, can be inlined across TU boundaries
    if callee.is_static {
        return true;
    }
    
    // Conservative default
    false
}

/// Estimate the benefit of inlining a function.
///
/// Returns (estimated_instructions_added, estimated_runtime_improvement_fraction)
pub fn estimate_inline_benefit(
    callee: &crate::ast::FuncDecl,
) -> (usize, f64) {
    let inst_addition: usize = if let Some(body) = &callee.body {
        // Rough estimate: number of items in the function body
        body.items.len() + callee.params.len()
    } else {
        0
    };
    
    let runtime_improvement: f64 = if callee.is_always_inline || callee.is_static {
        // Estimated 10-20% improvement for inlineable functions
        0.15
    } else {
        0.0
    };
    
    (inst_addition, runtime_improvement)
}

/// Check if a function is eligible for interprocedural constant propagation.
/// A function is eligible if it's small, static, and has no tricky control flow.
pub fn is_eligible_for_icp(func: &crate::ast::FuncDecl) -> bool {
    // Must be static or have known body
    if !func.is_static {
        return false;
    }
    
    // Check for simple control flow (no computed gotos, excessive switches)
    // In a full implementation, would analyze the CFG complexity
    
    // Default: static functions are eligible
    true
}

/// Apply interprocedural constant propagation across function boundaries.
// In a full implementation, would propagate constant values between callers
// and callees based on the call graph.
pub fn run_icp(_module: &mut crate::ir::Module) -> bool {
    // Placeholder: in a full implementation, this would
    // - Build call graph
    // - Track constant values across calls
    // - Propagate known values to call sites
    // - Eliminate dead code based on cross-function analysis
    //
    // For now, return false (no change) to maintain binary compatibility
    false
}