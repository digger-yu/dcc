// ARM backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{Decl, Program};
use crate::codegen::arm::insn::Insn;
use crate::codegen::shared::asm_constraints::{
    self, resolve_asm_operands, resolve_asm_template_enhanced, AsmArch,
};
use crate::codegen::shared::asm_source::AsmPassthroughRecord;
use crate::codegen::shared::elf::{self, ElfSym, STB_GLOBAL, STT_FUNC};
use crate::ir::{Global, Module, ValueType};
use crate::target::Target;
use std::collections::HashMap;

use super::struct_def::ArmCodegen;
use crate::codegen::shared::asm_operand::LayoutMap;

impl ArmCodegen {
    /// 产出当前 `labels`/`func_sizes` 的只读快照 (`LayoutMap`)。
    pub(crate) fn snapshot_layout(&self) -> LayoutMap {
        let text_end = self.entry + self.code.len() as u64;
        LayoutMap::snapshot(&self.labels, &self.func_sizes, text_end)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum BranchKind {
    Beq,
    B,
}

impl ArmCodegen {
    pub(crate) fn new(target: Target, relocatable: bool) -> Self {
        Self {
            code: Vec::new(),
            rodata: Vec::new(),
            relocatable,
            symbols: Vec::new(),
            relocations: Vec::new(),
            rodata_relocations: Vec::new(),
            func_sizes: HashMap::new(),
            labels: HashMap::new(),
            locals: HashMap::new(),
            param_gp_spills: Vec::new(),
            global_rodata: HashMap::new(),
            string_pool: HashMap::new(),
            sym_index: HashMap::new(),
            stack_bytes: 0,
            frame_bytes: 0,
            source_name: String::new(),
            extra_sections: Vec::new(),
            current_return_ty: None,
            aggregate_fields: HashMap::new(),
            emitted_return: false,
            label_serial: 0,
            pending_bl_calls: Vec::new(),
            pending_branches: Vec::new(),
            break_labels: Vec::new(),
            continue_labels: Vec::new(),
            raw_global_asm_lines: Vec::new(),
            raw_func_asm_lines: Vec::new(),
            asm_passthrough: Vec::new(),
            asm_passthrough_regions: Vec::new(),
            entry: if relocatable { 0 } else { 0x400000 + 52 + 32 },
            start_call_pos: None,
            is_current_func_variadic: false,
            va_save_base_off: 0,
            vararg_buf_off: 0,
            va_gp_offs: 0,
            va_flt_offs: 0,
            float_pool: HashMap::new(),
            canary_slot_off: 0,
            mcount_loc_entries: Vec::new(),
            diagnostics: Vec::new(),
            _target: target,
        }
    }

    pub(crate) fn set_source_name(&mut self, name: impl Into<String>) {
        self.source_name = name.into();
    }

    /// 处理一条已解析的 asm 语句 —— 薄壳。
    ///
    /// 策略、编码、透传判定全部在 `asm_source::record_asm_stmt` (全仓唯一实现);
    /// 本后端只提供数据容器 (见下方 `AsmStmtSink` 实现)。旧版本在这里各自
    /// 写了一份“能不能编、编不出怎么报告”的逻辑, 5 个后端 5 微妙不一致。
    pub(crate) fn emit_asm_stmt(
        &mut self,
        key: &str,
        resolved: &str,
        span_file: &str,
        span_line: u32,
    ) {
        crate::codegen::shared::asm_source::record_asm_stmt(
            self,
            crate::codegen::shared::asm_source::AsmIsa::Arm,
            key,
            resolved,
            span_file,
            span_line,
        );
    }

    /// 兼容旧名: 无显式 key 的调用点 (naked / 单行)。
    pub(crate) fn encode_and_emit_asm(&mut self, resolved: &str, span_file: &str, span_line: u32) {
        let key = format!("__inline_{}", self.label_serial);
        self.label_serial += 1;
        self.emit_asm_stmt(&key, resolved, span_file, span_line);
    }

    pub(crate) fn push_extra_section(&mut self, sec: crate::codegen::shared::elf::ElfSection) {
        self.extra_sections.push(sec);
    }

    pub(crate) fn func_frames(&self, module: &Module) -> Vec<crate::debug::FuncFrame> {
        module
            .functions
            .iter()
            .filter_map(|f| {
                self.labels.get(&f.name).and_then(|&pc| {
                    self.func_sizes
                        .get(&f.name)
                        .map(|&sz| crate::debug::FuncFrame::new(pc, sz as u32))
                })
            })
            .collect()
    }

    pub(crate) fn build_aggregate_fields(&mut self, prog: &Program) {
        self.aggregate_fields.clear();
        for decl in &prog.decls {
            match decl {
                Decl::StructDef(s) => {
                    self.aggregate_fields.insert(
                        s.name.name.to_string(),
                        (std::sync::Arc::new(s.fields.clone()), false),
                    );
                },
                Decl::UnionDef(u) => {
                    self.aggregate_fields.insert(
                        u.name.name.to_string(),
                        (std::sync::Arc::new(u.fields.clone()), true),
                    );
                },
                _ => {},
            }
        }
    }

    pub(crate) fn compile(&mut self, module: &Module) {
        let prog = module.source();
        self.build_aggregate_fields(prog);
        self.emit_globals(module);
        // 文件级 asm: 收集原始文本行 (增强版约束解析 + 寄存器名替换)
        for decl in &prog.decls {
            if let Decl::GlobalAsm {
                asm_str,
                output_names,
                output_constraints,
                input_names,
                input_constraints,
                ..
            } = decl
            {
                let resolved = Self::resolve_asm_template_enhanced(
                    asm_str,
                    output_constraints,
                    input_constraints,
                    output_names,
                    input_names,
                    &[],
                );
                for line in resolved.split('\n') {
                    let t = line.trim();
                    if !t.is_empty() {
                        self.raw_global_asm_lines.push(t.to_string());
                    }
                }
            }
        }
        if self.relocatable {
            self.compile_rel(module, prog);
        } else {
            self.compile_exec(module, prog);
        }
        // 解析所有 BL 调用点 (emit_bl 只记录了 pending, 从不落地):
        //   - 目标在本模块有定义 (labels 命中) → 段内直接 patch BL 偏移;
        //   - 外部符号 (libc __divsi3 / printf …) → 改写为 addend-0 占位
        //     (imm24=0xFFFFFE) 并追加 R_ARM_CALL 重定位, 交链接器解析。
        self.resolve_pending_bl_calls();
        // __attribute__((alias)): 创建函数别名符号
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if let Some(ref alias_target) = f.alias_name {
                    if let Some(&target_idx) = self.sym_index.get(alias_target) {
                        let target_sym = &self.symbols[target_idx as usize];
                        let alias_sym = ElfSym {
                            name: f.name.name.to_string(),
                            section: target_sym.section,
                            value: target_sym.value,
                            size: target_sym.size,
                            bind: STB_GLOBAL,
                            ty: STT_FUNC,
                            visibility: 0,
                        };
                        self.sym_index
                            .insert(f.name.name.to_string(), self.symbols.len() as u32);
                        self.symbols.push(alias_sym);
                    }
                }
            }
        }
        // Stack canary: add __stack_chk_guard/__stack_chk_fail undefined symbols
        if self._target.stack_protector {
            self.ensure_sym_object("__stack_chk_guard");
            self.ensure_sym("__stack_chk_fail");
        }
        // FTRACE: add mcount/__fentry__ undefined symbols
        match self._target.ftrace_mode {
            crate::cli::FtraceMode::MCount => {
                self.ensure_sym("mcount");
            },
            crate::cli::FtraceMode::FEntry | crate::cli::FtraceMode::RecordMCount => {
                self.ensure_sym("__fentry__");
            },
            crate::cli::FtraceMode::None => {},
        }
        // -mrecord-mcount: generate __mcount_loc section with call site addresses
        if matches!(self._target.ftrace_mode, crate::cli::FtraceMode::RecordMCount)
            && !self.mcount_loc_entries.is_empty()
        {
            let mut mcount_data = Vec::with_capacity(self.mcount_loc_entries.len() * 4); // ARM: 32-bit addresses
            for &(call_pos, _) in &self.mcount_loc_entries {
                mcount_data.extend_from_slice(&(call_pos as u32).to_le_bytes());
            }
            self.extra_sections.push(elf::ElfSection {
                name: "__mcount_loc".to_string(),
                data: mcount_data,
                ty: elf::SHT_PROGBITS,
                flags: elf::SHF_ALLOC,
                align: 4,
                group_name: None,
            });
        }
    }

    pub(crate) fn compile_exec(&mut self, module: &Module, prog: &Program) {
        // _start: BL main (placeholder)
        let start_pos = self.code.len() as u64;
        self.labels.insert("_start".to_string(), start_pos);
        // BL placeholder (will be patched to main)
        let bl_pos = self.code.len() as u64;
        self.start_call_pos = Some(bl_pos);
        self.emit_insn(&Insn::raw(0xEB000000)); // BL offset=0
                                                // r0 already has main's return value
                                                // mov r7, #1 (__NR_exit)
        self.emit_mov_imm(7, 1);
        // svc #0
        let svc_inst: u32 = 0xEF000000; // SVC #0
        self.emit_insn(&Insn::raw(svc_inst));
        // Compile functions
        for func in &module.functions {
            let has_body = prog
                .decls
                .iter()
                .find_map(|d| match d {
                    Decl::Func(f) if f.name.name == func.name => Some(f),
                    _ => None,
                })
                .and_then(|f| f.body.as_ref())
                .is_some();
            if !has_body {
                continue;
            }
            self.gen_function(
                func,
                prog.decls.iter().find_map(|d| match d {
                    Decl::Func(f) if f.name.name == func.name => Some(f.as_ref()),
                    _ => None,
                }),
            );
            // Patch BL to main
            if func.name == "main" {
                if let Some(bl_pos) = self.start_call_pos {
                    if let Some(&main_addr) = self.labels.get("main") {
                        self.patch_b(bl_pos, main_addr); // BL uses same offset encoding as B
                    }
                }
            }
        }
        // Finalize pending branches
        self.finalize_branches();
    }

    pub(crate) fn finalize_branches(&mut self) {
        let pending: Vec<_> = std::mem::take(&mut self.pending_branches);
        for (at, label, kind) in pending {
            if let Some(&target) = self.labels.get(&label) {
                match kind {
                    BranchKind::Beq => self.patch_beq(at, target),
                    BranchKind::B => self.patch_b(at, target),
                }
            }
        }
    }

    /// 解析 `emit_bl` 留下的所有 BL 调用占位。
    /// 必须在本模块所有函数体生成完毕、`self.labels` 收录了全部函数入口地址
    /// 之后调用, 否则本模块前向调用的目标地址尚未确定。
    pub(crate) fn resolve_pending_bl_calls(&mut self) {
        let pending: Vec<_> = std::mem::take(&mut self.pending_bl_calls);
        for (at, name) in pending {
            if let Some(&target) = self.labels.get(&name) {
                // 本模块定义的函数: 段内直接写回 BL 偏移。
                self.patch_bl(at, target);
            } else if self.relocatable {
                // 外部函数: 写成 addend-0 占位 (BL→自身) + R_ARM_CALL 重定位,
                // 与 gcc/binutils 的隐式 addend 约定一致 (imm24=0xFFFFFE)。
                self.code[at as usize..at as usize + 4]
                    .copy_from_slice(&0xEBFFFFFEu32.to_le_bytes());
                let sym = self.ensure_sym(&name);
                self.relocations.push(elf::ElfRela {
                    offset: at,
                    sym_index: sym,
                    rel_type: elf::R_ARM_CALL,
                    addend: 0,
                });
            } else {
                // 非可重定位 (内部 exe) 且目标未知: 保持占位, 无从解析。
            }
        }
    }

    pub(crate) fn emit_globals(&mut self, module: &Module) {
        for g in &module.globals {
            if g.initializer.is_some() {
                self.emit_global_init(g);
            }
        }
    }

    pub(crate) fn emit_global_init(&mut self, g: &Global) {
        let offset = self.rodata.len() as u64;
        self.global_rodata.insert(g.name.clone(), offset);
        // Evaluate constant initializer or default to zero
        if let Some(init_expr) = &g.initializer {
            // Try to extract constant value from TypedExpr
            let val = match (&init_expr.kind, &init_expr.literal) {
                (crate::ir::ExprKind::Constant, Some(crate::ir::ExprLiteral::Int(v))) => {
                    Some(*v as i64)
                },
                _ => None,
            };
            if let Some(val) = val {
                // Emit proper size based on type
                let size = match &g.ty {
                    ValueType::Integer { bits, .. } => (*bits / 8).max(4) as usize,
                    ValueType::Pointer(_) => 4, // ARM32: 4-byte pointers
                    _ => 4,
                };
                if size == 8 {
                    self.rodata
                        .extend_from_slice(&(val as i32 as i64).to_le_bytes());
                } else {
                    self.rodata.extend_from_slice(&(val as i32).to_le_bytes());
                }
            } else {
                // Non-constant initializer: emit zero for now
                self.rodata.extend_from_slice(&[0u8; 4]);
            }
        } else {
            // No initializer: emit zero
            self.rodata.extend_from_slice(&[0u8; 4]);
        }
    }

    pub(crate) fn compile_rel(&mut self, module: &Module, prog: &Program) {
        for func in &module.functions {
            // __attribute__((alias/copy)): 别名函数无函数体, 跳过代码生成
            if prog.decls.iter().any(|d| matches!(d, Decl::Func(f) if f.name.name == func.name && f.alias_name.is_some())) {
                continue;
            }
            let ast = module.source().decls.iter().find_map(|d| match d {
                Decl::Func(f) if f.name.name == func.name => Some(f.as_ref()),
                _ => None,
            });
            self.gen_function(func, ast);
        }
    }

    /// 增强版 asm 模板占位符替换: 使用共享约束解析器分配寄存器并替换为实际寄存器名
    pub(crate) fn resolve_asm_template_enhanced(
        asm_str: &str,
        output_constraints: &[String],
        input_constraints: &[String],
        output_names: &[Option<String>],
        input_names: &[Option<String>],
        goto_labels: &[(String, String)],
    ) -> String {
        let pool = asm_constraints::arm_reg_pool();
        let operands = resolve_asm_operands(
            output_constraints,
            input_constraints,
            output_names,
            input_names,
            &pool,
        );
        resolve_asm_template_enhanced(
            asm_str,
            &operands,
            output_names,
            input_names,
            goto_labels,
            AsmArch::Arm,
            false,
        )
    }

    /// 指令记录统一发射入口 (AArch32 定长 4 字节小端).
    pub(crate) fn emit_insn(&mut self, insn: &crate::codegen::arm::insn::Insn) -> bool {
        match insn.encode_bytes() {
            Some(bytes) => {
                self.code.extend_from_slice(&bytes);
                true
            },
            None => false,
        }
    }
}

// asm_source 的数据容器接入: 本后端只负责存储, 不负责任何“能不能编、
// 编不出怎么办”的判断 —— 那份策略全仓只有一份 (record_asm_stmt)。
// 本后端没有 aarch64/riscv64 那样的 `pos()` 辅助方法, 取当前位置沿用
// 既有写法 `self.code.len() as u64`。
impl crate::codegen::shared::asm_source::AsmOutcomeSink for ArmCodegen {
    fn pc(&self) -> u64 {
        self.code.len() as u64
    }
    fn push_code(&mut self, bytes: &[u8]) {
        self.code.extend_from_slice(bytes);
    }
    fn save_passthrough_region(&mut self, pc: u64, lines: Vec<String>) {
        self.asm_passthrough_regions.push((pc, lines));
    }
    fn add_passthrough_records(&mut self, recs: Vec<AsmPassthroughRecord>) {
        self.asm_passthrough.extend(recs);
    }
}

// AsmStmtSink 的文本面: 本后端保存内联 asm 原文, 使 -S 与降级都有可信文本来源。
impl crate::codegen::shared::asm_source::AsmStmtSink for ArmCodegen {
    fn save_asm_text(&mut self, key: &str, lines: Vec<String>) {
        self.raw_func_asm_lines.push((key.to_string(), lines));
    }
}
