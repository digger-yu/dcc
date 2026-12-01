// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{BlockItem, Decl, Expr, FuncDecl, Stmt, Type};
use crate::codegen::riscv64::codegen::{
    aggregate_size, is_aggregate, stmt_has_call, Riscv64Codegen,
};
use crate::ir::Function;
use std::collections::HashMap;

/// 干跑 (measure-pass) 前的可回滚状态快照。
///
/// WHY: riscv64 的 `frame_bytes` 必须在 prologue 之前定死, 但很多临时槽
/// (`<asgn>`/`<sw_val>`/`<ret_tmp>`/`<sret>`/嵌套块变量/位域暂存) 是在函数体
/// 生成期间才 `alloc_local` 的, 会把 `stack_bytes` 顶过预先算好的帧 → 越界
/// store 破坏调用者栈 (segfault)。先对函数体跑一遍只量 `stack_bytes` 峰值,
/// 然后回除所有副作用, 再用真峰值算帧。代码生成完全确定 (alloc_local 单调
/// 增长、fresh_label 由 label_serial 驱动、无分配偏移依赖 frame_bytes), 因此
/// 测量跑的 alloc 序列与正式跑一致, 只需保留 stack_bytes 峰值。
struct RvMeasureState {
    code_len: usize,
    rodata_len: usize,
    symbols_len: usize,
    relocations_len: usize,
    rodata_relocations_len: usize,
    labels: HashMap<String, u64>,
    locals: HashMap<String, i32>,
    global_rodata: HashMap<String, u64>,
    float_refs_len: usize,
    const64_refs_len: usize,
    sym_index: HashMap<String, u32>,
    stack_bytes: i32,
    label_serial: u32,
    pending_branches_len: usize,
    extra_sections_len: usize,
    comdat_groups_len: usize,
    va_save_base_off: i32,
    va_gp_offs: i32,
    va_flt_offs: i32,
    raw_func_asm_lines_len: usize,
    diagnostics_len: usize,
    mcount_loc_entries_len: usize,
    break_continue_stack_len: usize,
    line_entries_len: usize,
    emitted_return: bool,
}

impl Riscv64Codegen {
    pub(crate) fn gen_function(&mut self, func: &Function, ast: Option<&FuncDecl>) {
        // __attribute__((naked)): 不生成 prologue/epilogue
        if ast.map(|f| f.is_naked).unwrap_or(false) {
            self.emitted_return = false;
            if let Some(body) = ast.and_then(|f| f.body.as_ref()) {
                for item in &body.items {
                    match item {
                        BlockItem::Stmt(Stmt::Expr { e, .. }) => {
                            self.gen_naked_asm_expr(e);
                        },
                        BlockItem::Stmt(Stmt::AsmGoto { data, span }) => {
                            let crate::ast::AsmGotoPayload {
                                asm_str,
                                outputs,
                                output_names: _,
                                output_constraints: _,
                                inputs: _,
                                input_names: _,
                                input_constraints: _,
                                clobbers: _,
                                goto_labels,
                                volatile: _,
                            } = &**data;
                            let mut resolved = asm_str.clone();
                            let label_base = outputs.len();
                            for (i, label) in goto_labels.iter().enumerate().rev() {
                                resolved = resolved.replace(&format!("%l{}", i), &label.name);
                                resolved =
                                    resolved.replace(&format!("%l{}", label_base + i), &label.name);
                                resolved =
                                    resolved.replace(&format!("%l[{}]", label.name), &label.name);
                            }
                            for line in resolved.split('\n') {
                                let line = line.trim();
                                if !line.is_empty() {
                                    self.emit_asm_line_naked(line, span);
                                }
                            }
                        },
                        _ => {}, // naked 函数忽略非 asm 语句
                    }
                }
            }
            return;
        }
        self.plan_locals(ast);
        // 记录当前函数返回类型 (sret/HFA 判定)
        self.current_return_ty = Some(func.return_type.clone());
        // Stack protector: allocate canary slot before frame size calculation
        if self._target.stack_protector {
            self.canary_slot_off = self.alloc_local("<canary>", 8);
        } else {
            self.canary_slot_off = 0;
        }
        // 变参函数需要在 frame 顶部预留寄存器保存区:
        // a0..a7 (64 字节) + fa0..fa7 (64 字节) = 128 字节.
        let is_variadic = ast.map(|f| f.is_variadic).unwrap_or(false);
        self.is_current_func_variadic = is_variadic;
        self.va_gp_offs = 0;
        self.va_flt_offs = 0;
        if is_variadic {
            self.va_save_base_off = self.stack_bytes;
            self.stack_bytes += 128;
            // 统计命名参数消耗的 GP/FP 寄存器槽数 (RV64 psABI: 浮点走 fa0..fa7,
            // 其余走 a0..a7)。若本函数返回聚合 (sret), a0 被隐藏指针占用, GP 基
            // 数额外 +1。va_start 据此把 gp_offset/fp_offset 初始化为命名参数之后。
            let (mut gp, mut flt) = (0i32, 0i32);
            if let Some(f) = ast {
                for p in &f.params {
                    match &p.ty {
                        Type::Float | Type::Double | Type::LongDouble => flt += 1,
                        _ => gp += 1,
                    }
                }
            }
            self.va_named_gp = gp;
            self.va_named_flt = flt;
        } else {
            self.va_save_base_off = 0;
            self.va_named_gp = 0;
            self.va_named_flt = 0;
        }
        // 聚合返回 (sret): caller 把隐藏返回缓冲区指针放在入口 a0。函数体会算坏
        // a0, 因此在 measure-pass 之前预留一个稳定的 <sret_ptr> 保存槽 (计入帧),
        // prologue 后把 a0 落盘, 返回 memcpy 前再载回 a0。
        let ret_is_agg =
            is_aggregate(&func.return_type) && aggregate_size(&func.return_type).is_some();
        if ret_is_agg {
            self.sret_save_off = self.alloc_local("<sret_ptr>", 8);
        } else {
            self.sret_save_off = -1;
        }
        // measure-pass: 先干跑一遍函数体, 量出 body 期 alloc_local 的栈峰值,
        // 再回滚所有副作用, 用真峰值定 frame_bytes。planned_stack 是 body 前
        // (参数 + 顶层变量 + canary + 变参保存区) 的基线, 峰值不会低于它。
        let planned_stack = self.stack_bytes;
        let mstate = self.rv_measure_begin();
        {
            let body = ast.and_then(|f| f.body.as_ref());
            let items = body.map(|b| b.items.as_slice()).unwrap_or(&[]);
            for (item, ir) in items.iter().zip(func.body.iter()) {
                self.gen_block_item(item, ir);
            }
        }
        let peak_stack = self.stack_bytes.max(planned_stack);
        self.rv_measure_end(mstate);
        self.frame_bytes = (peak_stack + 15) & !15;
        // 非叶子函数必须保存 ra/x1: jal 覆写 ra，本函数 ret 需要回退地址。叶子函数不需帧存
        // ra，保持帧尺寸不变 (不扰动已有产物字节)。ftrace/__fentry__/mcount 也是调用，
        // stack-protector 的 __stack_chk_fail 也是调用，同样需保存 ra。
        let ftrace_pos: Option<u64>;
        if matches!(self._target.ftrace_mode, crate::cli::FtraceMode::None) {
            ftrace_pos = None;
        } else {
            // Check call positions later; for now assume non-leaf if ftrace enabled
            if func.body.iter().any(stmt_has_call) {
                ftrace_pos = Some(0); // Placeholder to mark non-leaf
            } else {
                ftrace_pos = Some(1); // Will be overwritten
            }
        }
        let is_leaf = ftrace_pos.is_none()
            && !func.body.iter().any(stmt_has_call)
            && !(self._target.stack_protector && self.canary_slot_off > 0);
        self.ret_addr_off = if is_leaf {
            -1
        } else {
            let off = self.frame_bytes;
            self.frame_bytes += 8; // Frame top slot for ra (8 bytes aligned)
            off
        };
        if self.frame_bytes > 0 {
            if self._target.stack_clash_protection && self.frame_bytes > 4096 {
                self.emit_stack_clash_probes(self.frame_bytes as u32);
            } else {
                self.addi_sp(-self.frame_bytes);
            }
        }
        // -ftrivial-auto-var-init=zero: 零初始化整个栈帧
        if self._target.auto_var_init_zero && self.frame_bytes > 0 {
            self.emit_zero_init_frame(self.frame_bytes as usize);
        }
        // 存 ra 必须在帧零初始化之后，否则 ra 会被清零覆盖。
        if self.ret_addr_off >= 0 {
            self.emit_sd(1, 2, self.ret_addr_off); // sd x1, ret_addr_off(sp)
        }
        // Stack protector: store canary value on stack after frame setup
        if self._target.stack_protector && self.canary_slot_off > 0 {
            self.emit_stack_chk_prologue(self.canary_slot_off);
        }
        // FTRACE: emit call to mcount/__fentry__ before function body
        let ftrace_call_pos: Option<u64> = match self._target.ftrace_mode {
            crate::cli::FtraceMode::FEntry | crate::cli::FtraceMode::RecordMCount => {
                let pos = self.pos();
                self.emit_jal_to("__fentry__");
                Some(pos)
            },
            crate::cli::FtraceMode::MCount => {
                let pos = self.pos();
                self.emit_jal_to("mcount");
                Some(pos)
            },
            crate::cli::FtraceMode::None => None,
        };
        // -mrecord-mcount: record call site for __mcount_loc section
        if matches!(self._target.ftrace_mode, crate::cli::FtraceMode::RecordMCount) {
            if let Some(call_pos) = ftrace_call_pos {
                self.mcount_loc_entries.push((call_pos, func.name.clone()));
            }
        }
        // 进入变参函数立即把 a0..a7 和 fa0..fa7 写入保存区
        if is_variadic {
            for i in 0..8u8 {
                self.emit_sd(10 + i, 2, self.va_save_base_off + (i as i32) * 8);
            }
            for i in 0..8u8 {
                self.emit_fsd(10 + i, 2, self.va_save_base_off + 64 + (i as i32) * 8);
            }
        }
        // 把进入的寄存器实参落盘到 plan_locals 分配的参数槽。
        // riscv64 psABI: 整数/指针实参走 a0..a7, 浮点走 fa0..fa7。
        // 若本函数返回聚合(走 sret), a0 被隐藏返回指针占用, 真实参从 a1 起。
        // 先把入口 a0 (sret 目标指针) 落盘到 <sret_ptr>, 供返回时恢复。
        if ret_is_agg {
            self.emit_sd(10, 2, self.sret_save_off);
        }
        self.emit_param_save(ast, ret_is_agg);
        self.emitted_return = false;
        let body = ast.and_then(|f| f.body.as_ref());
        let items = body.map(|b| b.items.as_slice()).unwrap_or(&[]);
        for (item, ir) in items.iter().zip(func.body.iter()) {
            self.gen_block_item(item, ir);
        }
        if !self.emitted_return {
            self.li_a0(0);
            self.ret();
        }
        self.current_return_ty = None;
    }

    /// 快照当前所有会被函数体生成改变的累积状态 (与 aarch64 measure-pass 同理)。
    fn rv_measure_begin(&mut self) -> RvMeasureState {
        RvMeasureState {
            code_len: self.code.len(),
            rodata_len: self.rodata.len(),
            symbols_len: self.symbols.len(),
            relocations_len: self.relocations.len(),
            rodata_relocations_len: self.rodata_relocations.len(),
            labels: self.labels.clone(),
            locals: self.locals.clone(),
            global_rodata: self.global_rodata.clone(),
            float_refs_len: self.float_refs.len(),
            const64_refs_len: self.const64_refs.len(),
            sym_index: self.sym_index.clone(),
            stack_bytes: self.stack_bytes,
            label_serial: self.label_serial,
            pending_branches_len: self.pending_branches.len(),
            extra_sections_len: self.extra_sections.len(),
            comdat_groups_len: self.comdat_groups.len(),
            va_save_base_off: self.va_save_base_off,
            va_gp_offs: self.va_gp_offs,
            va_flt_offs: self.va_flt_offs,
            raw_func_asm_lines_len: self.raw_func_asm_lines.len(),
            diagnostics_len: self.diagnostics.len(),
            mcount_loc_entries_len: self.mcount_loc_entries.len(),
            break_continue_stack_len: self.break_continue_stack.len(),
            line_entries_len: self.line_entries.len(),
            emitted_return: self.emitted_return,
        }
    }

    /// 回滚 measure-pass 的全部副作用 (只保留调用方取的 stack_bytes 峰值)。
    fn rv_measure_end(&mut self, s: RvMeasureState) {
        self.code.truncate(s.code_len);
        self.rodata.truncate(s.rodata_len);
        self.symbols.truncate(s.symbols_len);
        self.relocations.truncate(s.relocations_len);
        self.rodata_relocations.truncate(s.rodata_relocations_len);
        self.labels = s.labels;
        self.locals = s.locals;
        self.global_rodata = s.global_rodata;
        self.float_refs.truncate(s.float_refs_len);
        self.const64_refs.truncate(s.const64_refs_len);
        self.sym_index = s.sym_index;
        self.stack_bytes = s.stack_bytes;
        self.label_serial = s.label_serial;
        self.pending_branches.truncate(s.pending_branches_len);
        self.extra_sections.truncate(s.extra_sections_len);
        self.comdat_groups.truncate(s.comdat_groups_len);
        self.va_save_base_off = s.va_save_base_off;
        self.va_gp_offs = s.va_gp_offs;
        self.va_flt_offs = s.va_flt_offs;
        self.raw_func_asm_lines.truncate(s.raw_func_asm_lines_len);
        self.diagnostics.truncate(s.diagnostics_len);
        self.mcount_loc_entries.truncate(s.mcount_loc_entries_len);
        self.break_continue_stack
            .truncate(s.break_continue_stack_len);
        self.line_entries.truncate(s.line_entries_len);
        self.emitted_return = s.emitted_return;
    }

    /// naked 函数中处理表达式: 仅处理 AsmExpr，其他忽略
    pub(crate) fn gen_naked_asm_expr(&mut self, e: &Expr) {
        match e {
            Expr::AsmExpr { data, span, .. } => {
                let crate::ast::AsmPayload {
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    volatile,
                    ..
                } = &**data;
                self.emit_inline_asm(
                    asm_str,
                    outputs,
                    output_names,
                    output_constraints,
                    inputs,
                    input_names,
                    input_constraints,
                    clobbers,
                    span.file(),
                    span.line,
                    *volatile,
                );
            },
            // 语句表达式 ({...}) 可能包含 asm: 递归处理
            Expr::StmtExpr { block, .. } => {
                for item in &block.items {
                    if let BlockItem::Stmt(Stmt::Expr { e: inner, .. }) = item {
                        self.gen_naked_asm_expr(inner);
                    }
                }
            },
            _ => {}, // 忽略非 asm 表达式
        }
    }

    /// naked 函数中发射单条 asm 文本行 (asm goto 用)
    pub(crate) fn emit_asm_line_naked(&mut self, line: &str, span: &crate::diagnostics::Span) {
        // 与内联 asm 走同一个单一真源入口: 文本与字节同次产出。
        self.encode_and_emit_asm(line, span.file(), span.line);
    }

    /// 把进入的寄存器实参落盘到各自参数槽 (与 call.rs 的实参寄存器分配镜像)。
    /// `ret_is_agg` 为真时 a0 被 sret 指针占用, 整数参数基索引从 1 起。
    fn emit_param_save(&mut self, ast: Option<&FuncDecl>, ret_is_agg: bool) {
        let Some(f) = ast else { return };
        let base = if ret_is_agg { 1usize } else { 0usize };
        for (i, param) in f.params.iter().enumerate() {
            let Some(name) = &param.name else { continue };
            let Some(&off) = self.locals.get(name.name.as_str()) else {
                continue;
            };
            let aidx = (base + i) as u8;
            let reg = 10 + aidx; // a0..a7 = x10..x17
            match &param.ty {
                Type::Float => self.emit_fsw(10 + aidx, 2, off),
                Type::Double => self.emit_fsd(10 + aidx, 2, off),
                Type::LongDouble => {
                    // RV64 long double 存 8 字节 (对齐 f64 存储路径)
                    self.emit_fsd(10 + aidx, 2, off);
                },
                Type::Struct(..) | Type::Union(..) | Type::Array(..) => {
                    // 聚合参数: 进入 reg 是指向调用方对象的指针, 拷回本帧槽。
                    let size = param.ty.size();
                    self.copy_ptrreg_to_sp(off, reg, size);
                },
                _ => {
                    // 整数/指针: 存 8 字节 (槽至少 8 字节, 小端低 4 字节即 int)
                    self.emit_sd(reg, 2, off);
                },
            }
        }
    }

    /// 把入口保存的 sret 目标指针载回 a0 (返回 memcpy 前调用)。
    /// 非 sret 函数 (sret_save_off < 0) 无需恢复。
    pub(crate) fn restore_sret_a0(&mut self) {
        if self.sret_save_off >= 0 {
            self.emit_ld(10, 2, self.sret_save_off); // ld a0, <sret_ptr>(sp)
        }
    }

    /// 把 `reg` 指向的 `size` 字节拷到 `[sp+dst]` (聚合参数落盘)。
    pub(crate) fn copy_ptrreg_to_sp(&mut self, dst: i32, reg: u8, size: usize) {
        let mut c = 0usize;
        while c + 8 <= size {
            self.emit_ld(5, reg, c as i32); // t0 = [reg+c]
            self.emit_sd(5, 2, dst + c as i32);
            c += 8;
        }
        while c + 4 <= size {
            self.emit_lw(5, reg, c as i32);
            self.emit_sw(5, 2, dst + c as i32);
            c += 4;
        }
        while c < size {
            self.emit_lbu(5, reg, c as i32);
            self.emit_sb(5, 2, dst + c as i32);
            c += 1;
        }
    }

    pub(crate) fn plan_locals(&mut self, ast: Option<&FuncDecl>) {
        self.locals.clear();
        self.stack_bytes = 0;
        let Some(body) = ast.and_then(|f| f.body.as_ref()) else {
            return;
        };
        // Allocate space for function parameters
        if let Some(func_ast) = ast {
            for param in &func_ast.params {
                if let Some(ref name) = param.name {
                    let size = param.ty.size().max(4) as i32;
                    self.alloc_local(&name.name, size);
                }
            }
        }
        for item in &body.items {
            if let BlockItem::Decl(Decl::Var(v)) = item {
                self.alloc_local(&v.name.name, v.ty.size().max(4) as i32);
            }
        }
    }
}
