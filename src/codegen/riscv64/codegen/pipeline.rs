// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::{Decl, Program};
use crate::codegen::shared::asm_source::AsmPassthroughRecord;
use crate::codegen::shared::elf::{
    self, ComdatGroup, ElfRela, ElfSection, ElfSym, STB_GLOBAL, STB_LOCAL, STB_WEAK, STT_FUNC,
    STT_OBJECT, STT_TLS,
};
use crate::ir::{ExprKind, ExprLiteral, Global, Module, TypedExpr, ValueType};
use crate::target::Target;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::common::{align_rodata, align_up_u64, find_func, value_type_size, var_is_static};
use super::struct_def::{Riscv64Codegen, RvvConfig};
use crate::codegen::shared::asm_operand::LayoutMap;

/// 一枚全局对象的落位计划（`emit_globals` 第一趟的产出）。
pub(crate) struct GlobalPlan {
    /// 所属节: 2=`.rodata` 3=`.data` 4=`.bss`
    pub(crate) section: u16,
    /// 节内偏移
    pub(crate) off: u64,
    pub(crate) size: usize,
    /// `extern` 声明（不是定义）: 只登记名字，不落节
    pub(crate) skip: bool,
}

/// 静态初值里"存的是某符号地址"时，那枚符号怎么指。
pub(crate) enum RefTarget {
    /// 按名字（本 TU 全局或外部符号）
    Name(String),
    /// `.rodata` 里的字面量（偏移, 大小）→ 建 `.LC<off>` 局部符号
    Literal(u64, u64),
}

/// 初值是否全零（零初值一律进 `.bss`，不占文件空间）。
pub(crate) fn init_is_all_zero(e: &crate::ir::TypedExpr) -> bool {
    if let Some(lit) = &e.literal {
        return match lit {
            crate::ir::ExprLiteral::Int(v) => *v == 0,
            crate::ir::ExprLiteral::Float(v) => v.as_f64() == 0.0,
            crate::ir::ExprLiteral::Str(_) => false,
        };
    }
    !e.children.is_empty() && e.children.iter().all(init_is_all_zero)
}

/// 静态初值的常量值（折叠 `-5`、`(double)1`、`~0` 之后的形态）。
pub(crate) enum ConstVal {
    Int(i64),
    Float(f64),
}

/// 把初值子树折成常量。
///
/// IR 里 `int x = -5` 是 `Unary(Neg, Constant(5))`、`double d = 1` 是
/// `Cast(Int→Float)`，只认"带 literal 的节点"会把这些全写成 0。
pub(crate) fn fold_init_const(e: &crate::ir::TypedExpr) -> Option<ConstVal> {
    use crate::ir::ExprKind as K;
    match &e.kind {
        K::Unary(op) if !e.children.is_empty() => {
            let v = fold_init_const(&e.children[0])?;
            match (op, v) {
                (crate::ast::UnOp::Neg, ConstVal::Int(i)) => Some(ConstVal::Int(i.wrapping_neg())),
                (crate::ast::UnOp::Neg, ConstVal::Float(f)) => Some(ConstVal::Float(-f)),
                (crate::ast::UnOp::BitNot, ConstVal::Int(i)) => Some(ConstVal::Int(!i)),
                (crate::ast::UnOp::Plus, v) => Some(v),
                _ => None,
            }
        },
        K::Cast if !e.children.is_empty() => {
            let v = fold_init_const(&e.children[0])?;
            match (&e.ty, v) {
                (crate::ir::ValueType::Float { .. }, ConstVal::Int(i)) => {
                    Some(ConstVal::Float(i as f64))
                },
                (crate::ir::ValueType::Integer { .. }, ConstVal::Float(f)) => {
                    Some(ConstVal::Int(f as i64))
                },
                (_, v) => Some(v),
            }
        },
        _ => match &e.literal {
            Some(crate::ir::ExprLiteral::Int(v)) => Some(ConstVal::Int(*v as i64)),
            Some(crate::ir::ExprLiteral::Float(v)) => Some(ConstVal::Float(v.as_f64())),
            _ => None,
        },
    }
}

/// 在 `buf` 末尾按 `align` 对齐并返回对齐后的偏移（内容原样保留）。
pub(crate) fn align_sec(buf: &mut Vec<u8>, align: u64) -> u64 {
    let align = align.max(1) as usize;
    let off = (buf.len() + align - 1) & !(align - 1);
    buf.resize(off, 0);
    off as u64
}

impl Riscv64Codegen {
    /// 产出当前 `labels`/`func_sizes` 的只读快照 (`LayoutMap`)。
    pub(crate) fn snapshot_layout(&self) -> LayoutMap {
        let text_end = self.entry + self.code.len() as u64;
        LayoutMap::snapshot(&self.labels, &self.func_sizes, text_end)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum BranchKind {
    Jal,
    Beqz,
    Bne,
    Beq,
    Bge,
    Blt,
}

impl Riscv64Codegen {
    pub(crate) fn new(target: Target, relocatable: bool) -> Self {
        Self {
            code: Vec::new(),
            rodata: Vec::new(),
            entry: if relocatable { 0 } else { 0x400000 + 64 + 56 },
            relocatable,
            symbols: Vec::new(),
            relocations: Vec::new(),
            rodata_relocations: Vec::new(),
            func_sizes: HashMap::new(),
            labels: HashMap::new(),
            locals: HashMap::new(),
            func_names: HashSet::new(),
            global_rodata: HashMap::new(),
            global_sec: HashMap::new(),
            data: Vec::new(),
            bss_size: 0,
            data_relocations: Vec::new(),
            float_refs: Vec::new(),
            const64_refs: Vec::new(),
            sym_index: HashMap::new(),
            stack_bytes: 0,
            frame_bytes: 0,
            ret_addr_off: -1,
            sret_save_off: -1,
            emitted_return: false,
            source_name: String::new(),
            label_serial: 0,
            pending_branches: Vec::new(),
            extra_sections: Vec::new(),
            comdat_groups: Vec::new(),
            current_return_ty: None,
            aggregate_fields: HashMap::new(),
            variadic_fns: HashMap::new(),
            out_args_base: -1,
            pending_out_args: 0,
            rvv: RvvConfig::default(),
            is_current_func_variadic: false,
            va_save_base_off: 0,
            va_named_gp: 0,
            va_named_flt: 0,
            va_gp_offs: 0,
            va_flt_offs: 0,
            raw_global_asm_lines: Vec::new(),
            raw_func_asm_lines: Vec::new(),
            asm_passthrough: Vec::new(),
            asm_passthrough_regions: Vec::new(),
            diagnostics: Vec::new(),
            reported_i128_unsupported: false,
            fenv_access: false,
            // 构造即初始化（而不是等 `compile()`）: 单测/`-S` 直发路径也能
            // 正确判断"能不能用压缩指令"，避免两处初始化口径不一致。
            ext_gate: crate::codegen::riscv64::ext_gate::ExtGate::new(
                crate::codegen::riscv64::ext_gate::available(&target),
            ),
            canary_slot_off: 0,
            mcount_loc_entries: Vec::new(),
            tls_globals: HashMap::new(),
            _target: target,
            break_continue_stack: Vec::new(),
            asm_label_map: HashMap::new(),
            line_entries: Vec::new(),
        }
    }

    pub(crate) fn set_source_name(&mut self, name: impl Into<String>) {
        self.source_name = name.into();
    }

    /// 解析 GNU asm label: 如果 C 名有对应的 asm 标签则返回 asm 标签名，
    /// 否则返回原始 C 名。用于 ELF 符号名、重定位目标和汇编标签发射。
    pub(crate) fn resolve_asm_label<'a>(&'a self, c_name: &'a str) -> &'a str {
        self.asm_label_map
            .get(c_name)
            .map(|s| s.as_str())
            .unwrap_or(c_name)
    }

    /// 收集 GNU asm label 映射和 TLS 变量访问模型
    pub(crate) fn collect_asm_labels(&mut self, prog: &Program) {
        for decl in &prog.decls {
            match decl {
                Decl::Func(f) => {
                    if let Some(ref label) = f.asm_label {
                        self.asm_label_map
                            .insert(f.name.name.to_string(), label.clone());
                    }
                },
                Decl::Var(v) => {
                    if let Some(ref label) = v.asm_label {
                        self.asm_label_map
                            .insert(v.name.name.to_string(), label.clone());
                    }
                },
                _ => {},
            }
        }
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
            crate::codegen::shared::asm_source::AsmIsa::RiscV64,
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

    pub(crate) fn push_extra_section(&mut self, sec: ElfSection) {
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

    pub(crate) fn compile(&mut self, module: &Module) {
        let prog = module.source();
        // TU 级浮点环境语义：`#pragma STDC FENV_ACCESS ON` ⇒ 运算用动态舍入模式
        self.fenv_access = prog.fenv_access;
        // 扩展门控：可用集来自 -march（无则 triple 默认），需求集由发射出口记账
        self.ext_gate = crate::codegen::riscv64::ext_gate::ExtGate::new(
            crate::codegen::riscv64::ext_gate::available(&self._target),
        );
        self.collect_asm_labels(prog);
        self.build_aggregate_fields(prog);
        // 函数名集合: 供 `Local(name)` 值位置区分"函数取址"与"外部全局读值"
        for f in &module.functions {
            self.func_names.insert(f.name.clone());
        }
        for d in &prog.decls {
            if let crate::ast::Decl::Func(f) = d {
                self.func_names.insert(f.name.name.to_string());
            }
        }
        self.emit_globals(module, prog);
        if self.relocatable {
            self.compile_rel(module, prog);
            self.finalize_branches();
        } else {
            self.compile_exec(module, prog);
            self.finalize_exec();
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
        // 扩展门控收尾（`docs/design/riscv-backend-completion-plan.md` 的 P0-7）：凡是发射过、但 `-march` 没开对应扩展的，
        // 一律报 E0316 —— 否则 `-march=rv64i` 也会照发 `fadd.d`，到硬件上才炸。
        let gate_diags = self
            .ext_gate
            .diagnostics(self._target.march.as_deref(), crate::diagnostics::Span::unknown());
        self.diagnostics.extend(gate_diags);
        // -mrecord-mcount: generate __mcount_loc section with call site addresses
        if matches!(self._target.ftrace_mode, crate::cli::FtraceMode::RecordMCount)
            && !self.mcount_loc_entries.is_empty()
        {
            let mut mcount_data = Vec::with_capacity(self.mcount_loc_entries.len() * 8);
            for &(call_pos, _) in &self.mcount_loc_entries {
                // Each entry is a 64-bit address
                mcount_data.extend_from_slice(&call_pos.to_le_bytes());
            }
            self.extra_sections.push(elf::ElfSection {
                name: "__mcount_loc".to_string(),
                data: mcount_data,
                ty: elf::SHT_PROGBITS,
                flags: elf::SHF_ALLOC,
                align: 8,
                group_name: None,
            });
        }
    }

    /// 递归登记一个 AST 类型里的所有聚合体（含成员里的嵌套聚合）。
    ///
    /// 为什么不能只看 `Decl::StructDef`: `struct R { char c; int x; } rs;`
    /// 是"定义类型 + 声明变量"的**同一条**声明，AST 里它是一个 `Decl::Var`，
    /// 类型的字段表只挂在 `Type::Struct` 上。漏登记 → 成员偏移全按 0 算
    /// （`rs.x` 读成 `rs.c`）。
    pub(crate) fn register_aggregate_type(&mut self, ty: &crate::ast::Type) {
        use crate::ast::Type as T;
        match ty {
            T::Struct(name, fields, _, _, _) | T::Union(name, fields, _, _, _) => {
                let is_union = matches!(ty, T::Union(..));
                self.aggregate_fields
                    .entry(name.to_string())
                    .or_insert_with(|| (fields.clone(), is_union));
                for f in fields.iter() {
                    self.register_aggregate_type(&f.ty);
                }
            },
            T::Array(inner, _) | T::Ptr(inner) | T::Atomic(inner) => {
                self.register_aggregate_type(&inner.base);
            },
            T::Func(ret, params) => {
                self.register_aggregate_type(&ret.base);
                for p in params {
                    self.register_aggregate_type(&p.base);
                }
            },
            _ => {},
        }
    }

    pub(crate) fn build_aggregate_fields(&mut self, prog: &Program) {
        self.aggregate_fields.clear();
        for decl in &prog.decls {
            match decl {
                Decl::StructDef(s) => {
                    self.aggregate_fields
                        .insert(s.name.name.to_string(), (Arc::new(s.fields.clone()), false));
                    for f in s.fields.iter() {
                        self.register_aggregate_type(&f.ty);
                    }
                },
                Decl::UnionDef(u) => {
                    self.aggregate_fields
                        .insert(u.name.name.to_string(), (Arc::new(u.fields.clone()), true));
                    for f in u.fields.iter() {
                        self.register_aggregate_type(&f.ty);
                    }
                },
                // `struct S {..} v, *p;` 这类"类型+变量"合并声明
                Decl::Var(v) => self.register_aggregate_type(&v.ty),
                Decl::Func(f) => {
                    for param in &f.params {
                        self.register_aggregate_type(&param.ty);
                    }
                    self.register_aggregate_type(&f.ret_ty);
                    // 变参函数登记在这里 —— 千万别另开一条 `Decl::Func` 分支：
                    // 后者永远不可达，`variadic_fns` 会整表为空，浮点变参于是
                    // 按普通浮点参数走 fa0（va_arg 读 GP 区 → 读到 0）。
                    if f.is_variadic {
                        let named = f.params.iter().filter(|p| p.name.is_some()).count();
                        self.variadic_fns.insert(f.name.name.to_string(), named);
                    }
                },
                _ => {},
            }
        }
    }

    /// 全局对象落位（`.rodata` / `.data` / `.bss` 三选一）。
    ///
    /// 为什么分三趟而不是一趟写完：初值可以引用**后面**才定义的符号
    /// （`int *p = &g; int g = 1;`）。`.rela.data` 需要那枚符号的表下标，而
    /// "先造一条 section 0 的占位符、定义落地后再改"会留下两条同名符号
    /// （链接器报 duplicate symbol）。所以先把**所有**符号的表项建好，再回填字节。
    pub(crate) fn emit_globals(&mut self, module: &Module, prog: &Program) {
        let plans = self.plan_globals(module, prog);
        // 第二趟：符号表项（节号/偏移/大小都已定）
        for (g, plan) in module.globals.iter().zip(&plans) {
            if plan.skip {
                continue;
            }
            self.global_rodata.insert(g.name.clone(), plan.off);
            self.global_sec.insert(g.name.clone(), plan.section);
            if g.is_tls {
                // TLS 仍走既有序列（`.tdata`/`.tbss` 尚未落地，先留在 rodata 里按
                // STT_TLS 标记，访问侧由 `emit_tls_le_access` 负责）
                self.tls_globals.insert(g.name.clone(), plan.off);
            }
            if !self.relocatable {
                continue;
            }
            // 内部链接的文件作用域变量必须是 STB_LOCAL: 函数内 static local
            // (g.is_static_local) 和顶层 `static int g;` 都不能以可导出符号出现,
            // 否则跨 TU 同名会误链接/冲突。
            let is_internal = g.is_static_local || var_is_static(prog, &g.name);
            let bind = if is_internal { STB_LOCAL } else { STB_GLOBAL };
            self.symbols.push(ElfSym {
                name: g.name.clone(),
                section: plan.section,
                value: plan.off,
                size: plan.size as u64,
                bind,
                ty: if g.is_tls { STT_TLS } else { STT_OBJECT },
                visibility: elf::STV_DEFAULT,
            });
            self.sym_index
                .insert(g.name.clone(), self.symbols.len() as u32);
        }
        // 第三趟：初值字节 + `.rela.data`
        for (g, plan) in module.globals.iter().zip(&plans) {
            if plan.skip {
                continue;
            }
            if let Some(init) = &g.initializer {
                self.write_global_init(g, init, plan);
            }
        }
        // 节符号（.rela.* 之外的工具会读它；GAS 对每个非空节都补一条）
        let sec_syms: [(u16, usize); 3] = [
            (2, self.rodata.len()),
            (3, self.data.len()),
            (4, self.bss_size as usize),
        ];
        for (sec, size) in sec_syms {
            if size == 0 {
                continue;
            }
            let name = match sec {
                2 => ".rodata",
                3 => ".data",
                _ => ".bss",
            };
            self.symbols.push(ElfSym {
                name: name.to_string(),
                section: sec,
                value: 0,
                size: size as u64,
                bind: STB_LOCAL,
                ty: elf::STT_SECTION,
                visibility: elf::STV_DEFAULT,
            });
            self.sym_index
                .insert(name.to_string(), self.symbols.len() as u32);
        }
    }

    /// 第一趟：给每枚全局定下 **节 + 偏移 + 大小**，并把节内容撑到含它。
    fn plan_globals(&mut self, module: &Module, prog: &Program) -> Vec<GlobalPlan> {
        // 同一 TU 里 `int x; int x = 5;`（试探性定义 + 定义）只算**一个**对象，
        // 否则 `.bss` 和 `.data` 各落一份，链接器报 multiple definition。
        // 选取规则: 有初值的那个胜出（真定义），否则取第一条非 extern 声明。
        // 每个名字在 AST 里的"是否 extern"序列。判定"本 TU 是否定义了这个对象"
        // 只看这一件事: 有任一非 extern 声明（试探性定义）或有初值 ⇒ 是定义。
        // 至于从哪一条 IR 记录里落字节无关紧要（同名的类型/大小必然一致）。
        let mut ast_extern: HashMap<String, Vec<bool>> = HashMap::new();
        for d in &prog.decls {
            if let Decl::Var(v) = d {
                ast_extern
                    .entry(v.name.name.to_string())
                    .or_default()
                    .push(v.is_extern);
            }
        }
        let mut ir_pos: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, g) in module.globals.iter().enumerate() {
            ir_pos.entry(g.name.clone()).or_default().push(i);
        }
        let mut pick: HashMap<String, usize> = HashMap::new();
        let mut has_def: HashMap<String, bool> = HashMap::new();
        for (name, idxs) in &ir_pos {
            let any_init = idxs
                .iter()
                .any(|&i| module.globals[i].initializer.is_some());
            let any_non_extern = ast_extern
                .get(name)
                .map(|f| f.iter().any(|e| !*e))
                .unwrap_or(true);
            has_def.insert(name.clone(), any_init || any_non_extern);
            let k = idxs
                .iter()
                .find(|&&i| module.globals[i].initializer.is_some())
                .copied()
                .unwrap_or(idxs[0]);
            pick.insert(name.clone(), k);
        }
        let mut chosen: HashMap<usize, ()> = HashMap::new();
        for idx in pick.values() {
            chosen.insert(*idx, ());
        }
        let mut plans: Vec<GlobalPlan> = Vec::with_capacity(module.globals.len());
        for (i, g) in module.globals.iter().enumerate() {
            let size = value_type_size(&g.ty).max(1);
            let align = (g.alignment.max(1) as u64).min(4096);
            // `extern int g;`（无初值）不是定义: 落了节就会与真定义撞名
            let skip = !chosen.contains_key(&i) || !has_def.get(&g.name).copied().unwrap_or(true);
            // 非重定位的单块镜像只有一个 RWX 段（`build_elf_riscv64` 的
            // PT_LOAD flags = 7），全部放 rodata 即可，行为与改动前一致。
            // TLS 与 exec 保持原样；其余按"有非零初值 → .data，否则 → .bss"。
            let all_zero = g.initializer.as_ref().map(init_is_all_zero).unwrap_or(true);
            let section = if !self.relocatable || g.is_tls || skip {
                2
            } else if all_zero {
                4
            } else {
                3
            };
            let off = match section {
                3 => {
                    let off = align_sec(&mut self.data, align);
                    self.data.resize(off as usize + size, 0);
                    off
                },
                4 => {
                    let off = (self.bss_size + align - 1) & !(align - 1);
                    self.bss_size = off + size as u64;
                    off
                },
                _ => {
                    let off = align_rodata(&mut self.rodata, align.max(1));
                    self.rodata.resize(off as usize + size, 0);
                    off
                },
            };
            plans.push(GlobalPlan {
                section,
                off,
                size,
                skip,
            });
        }
        plans
    }

    /// 把一枚全局初值写进它所在的节（`plan.section` / `plan.off`）。
    ///
    /// 静态初值全是编译期可定的：字面量直接落字节，符号地址落 `.rela.data`
    /// （`R_RISCV_64` + 加数），字符串字面量先进 `.rodata` 再挂 `.LC` 符号。
    fn write_global_init(&mut self, g: &Global, init: &TypedExpr, plan: &GlobalPlan) {
        // `.bss` 里的对象全零且不占文件字节：初值字节什么都不用写。
        // 以前这里不看节号，`int x = 0;`（全零初值 ⇒ 落 .bss）会按 `.data`
        // 的偏移去写 `self.rodata`，越界 panic（`-S`/`-c` 都直接 abort）。
        if plan.section == 4 {
            return;
        }
        let mut patch: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut relocs: Vec<(usize, RefTarget, i64)> = Vec::new();
        self.collect_init_bytes(init, &g.ty, &mut patch, &mut relocs);
        let base = plan.off as usize;
        for (off, bytes) in patch {
            if off >= plan.size {
                continue;
            }
            let n = bytes.len().min(plan.size - off);
            match plan.section {
                3 => {
                    let at = base + off;
                    self.data[at..at + n].copy_from_slice(&bytes[..n]);
                },
                _ => {
                    let at = base + off;
                    self.rodata[at..at + n].copy_from_slice(&bytes[..n]);
                },
            }
        }
        for (off, target, addend) in relocs {
            let sym_index = match target {
                RefTarget::Name(name) => {
                    // 本 TU 已定义的全局用 OBJECT 类型；其余（函数/外部符号）
                    // 走 `ensure_sym` 的默认 STT_FUNC。
                    if self.global_rodata.contains_key(&name) {
                        self.ensure_sym_object(&name)
                    } else {
                        self.ensure_sym(&name)
                    }
                },
                RefTarget::Literal(off_in_rodata, size) => {
                    self.ensure_literal_sym(off_in_rodata, size)
                },
            };
            let rel = ElfRela {
                offset: base as u64 + off as u64,
                sym_index,
                rel_type: elf::R_RISCV_64,
                addend,
            };
            match plan.section {
                3 => self.data_relocations.push(rel),
                2 => self.rodata_relocations.push(rel),
                _ => {},
            }
        }
        // TLS 全局（仍在 rodata）走 `tls_globals` 记录，无需额外处理
        let _ = g;
    }

    /// 递归折出初值字节（相对该对象首字节）与"存的是符号地址"的槽位。
    fn collect_init_bytes(
        &mut self,
        init: &TypedExpr,
        ty: &ValueType,
        patch: &mut Vec<(usize, Vec<u8>)>,
        relocs: &mut Vec<(usize, RefTarget, i64)>,
    ) {
        let mut out = vec![(0usize, Vec::new())];
        let mut rels = Vec::new();
        self.collect_init_inner(init, ty, 0, &mut out, &mut rels);
        patch.extend(out.into_iter().filter(|(_, b)| !b.is_empty()));
        relocs.extend(rels);
    }

    fn collect_init_inner(
        &mut self,
        e: &TypedExpr,
        ty: &ValueType,
        at: usize,
        patch: &mut Vec<(usize, Vec<u8>)>,
        relocs: &mut Vec<(usize, RefTarget, i64)>,
    ) {
        let size = value_type_size(ty).max(1);
        match &e.kind {
            // 聚合：按声明字段偏移铺开（与运行时初始化同一张表）
            ExprKind::Aggregate => {
                let layout: Option<Vec<(u64, usize)>> = match ty {
                    ValueType::Aggregate { name, .. } => {
                        self.aggregate_fields.get(name).map(|(f, _)| {
                            f.iter()
                                .map(|fd| (fd.offset as u64, fd.ty.size().max(1)))
                                .collect()
                        })
                    },
                    _ => None,
                };
                let elem_ty: Option<ValueType> = match ty {
                    ValueType::Array(inner, _) => Some((**inner).clone()),
                    _ => None,
                };
                let mut elem_at = 0usize;
                let mut elem_size = 1usize;
                for (i, c) in e.children.iter().enumerate() {
                    let (off, csize, cty) = match (&layout, &elem_ty) {
                        (Some(l), _) => match l.get(i) {
                            Some((o, sz)) => (*o as usize, *sz, c.ty.clone()),
                            None => continue,
                        },
                        (None, Some(t)) => {
                            let sz = value_type_size(t).max(1);
                            let o = elem_at;
                            elem_at += sz;
                            elem_size = sz;
                            (o, sz, t.clone())
                        },
                        _ => {
                            let sz = value_type_size(&c.ty).max(1);
                            let o = elem_at;
                            elem_at += sz;
                            (o, sz, c.ty.clone())
                        },
                    };
                    let _ = (csize, elem_size);
                    self.collect_init_inner(c, &cty, at + off, patch, relocs);
                }
            },
            _ => {
                // 标量: 先折常量（-5 / (double)1 / ~0 都在这一步落地）
                if let Some(v) = fold_init_const(e) {
                    let dst_float = matches!(ty, ValueType::Float { .. });
                    match (dst_float, v) {
                        (true, ConstVal::Float(f)) => {
                            if size >= 8 {
                                patch.push((at, f.to_bits().to_le_bytes().to_vec()));
                            } else {
                                patch.push((at, (f as f32).to_bits().to_le_bytes().to_vec()));
                            }
                        },
                        (true, ConstVal::Int(i)) => {
                            let f = i as f64;
                            if size >= 8 {
                                patch.push((at, f.to_bits().to_le_bytes().to_vec()));
                            } else {
                                patch.push((at, (f as f32).to_bits().to_le_bytes().to_vec()));
                            }
                        },
                        (false, ConstVal::Int(i)) => {
                            let bytes = i.to_le_bytes();
                            let n = size.min(8);
                            patch.push((at, bytes[..n].to_vec()));
                            if size > 8 {
                                patch.push((at + 8, vec![0u8; size - 8]));
                            }
                        },
                        (false, ConstVal::Float(f)) => {
                            let bytes = (f as i64).to_le_bytes();
                            let n = size.min(8);
                            patch.push((at, bytes[..n].to_vec()));
                        },
                    }
                    return;
                }
                // 标量字面量已在上面 `fold_init_const` 里处理
                if let Some(ExprLiteral::Str(bytes)) = &e.literal {
                    if matches!(ty, ValueType::Array(..)) {
                        // `char a[] = "abc"` / `char a[3] = "abc"`: 字节**内联**
                        // （这是数组初始化，不是指针初始化 —— 之前往 4 字节的
                        // 数组里塞一个 8 字节指针重定位，把 .data 写坏了）
                        let mut v = bytes.clone();
                        v.push(0);
                        v.truncate(size);
                        patch.push((at, v));
                    } else {
                        // `char *p = "abc"`: 内容进 .rodata，这里存指针
                        let off = align_rodata(&mut self.rodata, 1);
                        self.rodata.extend_from_slice(bytes);
                        self.rodata.push(0);
                        relocs.push((at, RefTarget::Literal(off, bytes.len() as u64 + 1), 0));
                    }
                    return;
                }
                match &e.kind {
                    // `&g` / `&arr[2]`（加数由 Address 的偏移折在 addend 上不可能，
                    // 数组下标形态在静态初值里必须先折成常量加数；这里只处理
                    // 直接取址与裸名字）
                    ExprKind::Address if !e.children.is_empty() => {
                        let target = &e.children[0];
                        if let ExprKind::Local(name) = &target.kind {
                            relocs.push((at, RefTarget::Name(name.clone()), 0));
                        } else if let ExprKind::Index = target.kind {
                            // `int *p = &arr[2]` → 符号 arr + 常量加数
                            if target.children.len() >= 2 {
                                if let ExprKind::Local(name) = &target.children[0].kind {
                                    let addend = match &target.children[1].literal {
                                        Some(ExprLiteral::Int(k)) => {
                                            let esz = value_type_size(&target.ty).max(1);
                                            (*k as i64) * esz as i64
                                        },
                                        _ => 0,
                                    };
                                    relocs.push((at, RefTarget::Name(name.clone()), addend));
                                }
                            }
                        }
                    },
                    // 数组名/函数名/外部符号作初值：等价于取址
                    ExprKind::Local(name) => {
                        relocs.push((at, RefTarget::Name(name.clone()), 0));
                    },
                    _ => {},
                }
            },
        }
    }

    pub(crate) fn compile_exec(&mut self, module: &Module, prog: &Program) {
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
        self.label("_start");
        let jal_pos = self.pos();
        self.emit_jal_placeholder(1); // ra
        self.li_a7(93);
        self.li_a0(0);
        self.ecall();
        for func in &module.functions {
            // __attribute__((alias/copy)): 别名函数无函数体, 跳过代码生成
            if find_func(prog, &func.name)
                .and_then(|f| f.alias_name.as_ref())
                .is_some()
            {
                continue;
            }
            if find_func(prog, &func.name)
                .and_then(|f| f.body.as_ref())
                .is_none()
            {
                continue;
            }
            // -fpatchable-function-entry: emit NOPs before and after label
            if let Some((n, m)) = self._target.patchable_function_entry {
                let prefix_len = m.min(n);
                let suffix_len = n.saturating_sub(prefix_len);
                for _ in 0..prefix_len {
                    // RISC-V NOP: ADDI x0, x0, 0 = 0x00000013
                    self.code.extend_from_slice(&0x00000013u32.to_le_bytes());
                }
                // 使用 asm label 覆盖符号名 (如果有)
                let sym_name = self.resolve_asm_label(&func.name).to_string();
                self.label(&sym_name);
                for _ in 0..suffix_len {
                    self.code.extend_from_slice(&0x00000013u32.to_le_bytes());
                }
            } else {
                // 使用 asm label 覆盖符号名 (如果有)
                let sym_name = self.resolve_asm_label(&func.name).to_string();
                self.label(&sym_name);
            }
            let start = self.pos();
            self.gen_function(func, find_func(prog, &func.name));
            self.func_sizes
                .insert(func.name.clone(), self.pos() - start);
            if func.name == "main" {
                self.patch_jal(jal_pos, start);
            }
        }
    }

    pub(crate) fn compile_rel(&mut self, module: &Module, prog: &Program) {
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
        let mut text_off = 0u64;
        for func in &module.functions {
            // __attribute__((alias/copy)): 别名函数无函数体, 跳过代码生成
            if find_func(prog, &func.name)
                .and_then(|f| f.alias_name.as_ref())
                .is_some()
            {
                continue;
            }
            if find_func(prog, &func.name)
                .and_then(|f| f.body.as_ref())
                .is_none()
            {
                continue;
            }
            // -fpatchable-function-entry: emit NOPs before and after label
            if let Some((n, m)) = self._target.patchable_function_entry {
                let prefix_len = m.min(n);
                let suffix_len = n.saturating_sub(prefix_len);
                for _ in 0..prefix_len {
                    // RISC-V NOP: ADDI x0, x0, 0 = 0x00000013
                    self.code.extend_from_slice(&0x00000013u32.to_le_bytes());
                }
                // 使用 asm label 覆盖符号名 (如果有)
                let sym_name = self.resolve_asm_label(&func.name).to_string();
                self.label(&sym_name);
                for _ in 0..suffix_len {
                    self.code.extend_from_slice(&0x00000013u32.to_le_bytes());
                }
            } else {
                // 使用 asm label 覆盖符号名 (如果有)
                let sym_name = self.resolve_asm_label(&func.name).to_string();
                self.label(&sym_name);
            }
            let start = self.pos();
            self.gen_function(func, find_func(prog, &func.name));
            let size = self.pos() - start;
            self.func_sizes.insert(func.name.clone(), size);
            let func_bind = if find_func(prog, &func.name)
                .map(|f| f.is_weak)
                .unwrap_or(false)
            {
                STB_WEAK
            } else if find_func(prog, &func.name)
                .map(|f| f.is_static)
                .unwrap_or(false)
            {
                STB_LOCAL
            } else {
                STB_GLOBAL
            };
            self.symbols.push(ElfSym {
                name: func.name.clone(),
                section: 1,
                value: text_off,
                size,
                bind: func_bind,
                ty: STT_FUNC,
                visibility: elf::STV_DEFAULT,
            });
            self.sym_index
                .insert(func.name.clone(), self.symbols.len() as u32);

            // COMDAT group for weak/inline functions: linker deduplicates
            if find_func(prog, &func.name)
                .map(|f| f.is_weak)
                .unwrap_or(false)
            {
                self.comdat_groups.push(ComdatGroup {
                    signature: func.name.clone(),
                    member_sec_indices: vec![],
                });
            }
            text_off += size;
        }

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
                            visibility: elf::STV_DEFAULT,
                        };
                        self.sym_index
                            .insert(f.name.name.to_string(), self.symbols.len() as u32);
                        self.symbols.push(alias_sym);
                    }
                }
            }
        }
    }

    pub(crate) fn finalize_exec(&mut self) {
        let rodata_start = self.entry + align_up_u64(self.code.len() as u64, 8);
        let refs: Vec<_> = std::mem::take(&mut self.float_refs);
        for (code_pos, rodata_off, is_double) in refs {
            self.patch_auipc_load(code_pos, rodata_start + rodata_off, is_double);
        }
        let c64: Vec<_> = std::mem::take(&mut self.const64_refs);
        for (code_pos, rodata_off) in c64 {
            self.patch_auipc_ld(code_pos, rodata_start + rodata_off);
        }
        self.finalize_branches();
    }

    pub(crate) fn finalize_branches(&mut self) {
        let pending: Vec<_> = std::mem::take(&mut self.pending_branches);
        for (at, label, kind) in pending {
            if let Some(&target) = self.labels.get(&label) {
                match kind {
                    BranchKind::Jal => self.patch_jal(at, target),
                    BranchKind::Beqz => self.patch_beqz(at, target),
                    BranchKind::Bne | BranchKind::Beq | BranchKind::Bge | BranchKind::Blt => {
                        let bytes = &self.code[at as usize..at as usize + 4];
                        let insn = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                        let rs1 = ((insn >> 15) & 0x1f) as u8;
                        let rs2 = ((insn >> 20) & 0x1f) as u8;
                        let funct3 = match kind {
                            BranchKind::Beq => 0u32,
                            BranchKind::Bne => 1u32,
                            BranchKind::Bge => 5u32,
                            BranchKind::Blt => 4u32,
                            _ => unreachable!(),
                        };
                        self.patch_branch(at, rs1, rs2, target, funct3);
                    },
                }
            }
        }
    }
}

// asm_source 的数据容器接入: 本后端只负责存储, 不负责任何“能不能编、
// 编不出怎么办”的判断 —— 那份策略全仓只有一份 (record_asm_stmt)。
impl crate::codegen::shared::asm_source::AsmOutcomeSink for Riscv64Codegen {
    fn pc(&self) -> u64 {
        self.pos()
    }
    fn push_code(&mut self, bytes: &[u8]) {
        // 内联汇编绕过了 `emit_insn`（它由 shared::asm_source 直接产字节），
        // 所以门控必须在这里再记一遍：按 RISC-V 变长编码（低 2 位决定 2/4
        // 字节）逐条解码。漏了这里，`asm("fadd.d ...")` 在 -march=rv64i 下
        // 依然会静默产出非法指令。
        let mut i = 0usize;
        while i + 2 <= bytes.len() {
            let half = u16::from_le_bytes([bytes[i], bytes[i + 1]]) as u32;
            if half & 0b11 != 0b11 {
                self.ext_gate.note_word(half, self.code.len());
                i += 2;
            } else if i + 4 <= bytes.len() {
                let word = u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
                self.ext_gate.note_word(word, self.code.len());
                i += 4;
            } else {
                break;
            }
        }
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
impl crate::codegen::shared::asm_source::AsmStmtSink for Riscv64Codegen {
    fn save_asm_text(&mut self, key: &str, lines: Vec<String>) {
        self.raw_func_asm_lines.push((key.to_string(), lines));
    }
}
