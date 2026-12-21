// tests/integration.rs — 唯一 cargo integration target 壳。
// 全部测试按主题位于 tests/integration/*.rs，由本壳以下方的 include 指令文本级粘贴聚合，
// 公共助手位于 tests/common/harness.rs。子文件内不得再写 use/mod/fn main，
// 导入权归本壳（规则 2）。
use dcc::codegen::shared::elf;
use dcc::cpp::mangle::MangleType;
use dcc::cpp::parser::{Access, CppDecl, CppParser, TemplateArgs, TemplateParam};
use dcc::cpp::sema::CxxSymbolKind;
use dcc::cpp::template::TemplateRegistry;
use dcc::link::target_clones::{TargetClonesFunc, TargetClonesTable, TargetVariant};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

#[path = "common/harness.rs"]
mod harness;
use harness::*;

/// gcc 在本套件的 `LC_ALL=C` 环境里把诊断消息里的引号打成 ASCII（`'x'`），
/// dcc 始终输出弯引号（`‘x’`）⇒ 两侧逐字对比前先统一成 ASCII。只动引号，
/// 句子文字、行列号不受影响。
fn ascii_quotes(s: &str) -> String {
    s.replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
}

include!("integration/c_lang.rs");

include!("integration/c_asm.rs");

include!("integration/c_kernel.rs");

include!("integration/c_attr_builtin.rs");

include!("integration/c_pp_c23.rs");

include!("integration/c_pp_cache.rs");

include!("integration/c_abi_vararg.rs");

include!("integration/c_link_debug.rs");

include!("integration/c_cross.rs");

include!("integration/c_sanitizer.rs");

include!("integration/cpp_lang.rs");

include!("integration/cpp_stdlib.rs");

include!("integration/cpp_runtime.rs");

include!("integration/opt.rs");

include!("integration/opt_licm.rs");

include!("integration/opt_ssa_gate.rs");

include!("integration/opt_inline_matrix.rs");

include!("integration/stage_c_ipa.rs");

include!("integration/p16_rotation.rs");

include!("integration/p16_dump.rs");

include!("integration/codegen_cold_layout.rs");

include!("integration/codegen_param_home.rs");

include!("integration/codegen_frame_facts.rs");

include!("integration/xfail.rs");

include!("integration/glue_misc.rs");

include!("integration/parallel_rodata.rs");

include!("integration/dwarf_gdb.rs");

include!("integration/stage_d_mir.rs");
include!("integration/stage_e_mir_inline.rs");
include!("integration/x86_shared_mir.rs");
