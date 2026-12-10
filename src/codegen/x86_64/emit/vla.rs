//! emit/vla.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::Codegen;
use crate::codegen::x86_64::*;
use crate::const_eval::{self, ConstValue};
use crate::debug::*;
use crate::diagnostics::{Diagnostic, Severity, Span};
use crate::ir::{self, *};
use crate::semantics::{self, *};
use crate::target::Target;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
impl Codegen {
    pub(crate) fn atomic_elem_size(&self, args: &[Expr], idx: usize) -> usize {
        if idx >= args.len() {
            return 8;
        }
        match args[idx].ty() {
            Type::Ptr(ref inner) => inner.size(),
            Type::Array(ref inner, _) => inner.size(),
            _ => 8,
        }
    }
    /// `expr_contains_alloca` / `stmt_contains_alloca`: alloca (含 `__builtin_alloca`)
    /// 和 VLA 声明一样在**运行期下推 rsp**, 必须在函数级静态扫描里一并认出。
    ///
    /// 为什么这是函数级事实而不是「发到那条指令时再弃账」: 尾声是按发射顺序线性
    /// 生成的, 早于 alloca 那条指令的 Return 尾声在生成时账还是 `Some(0)`, 会选
    /// `add $帧长,%rsp` 形式; 运行期 rsp 已被 alloca 下推, 这一条就少退了一截,
    /// 随后 `pop %r13` / `ret` 从错误位置取值 → 跳进 ld.so / 堆元数据被写坏。
    /// GCC `prefix.cc::translate_name` 的 `xgcc --version` 崩溃正是这一形。
    fn expr_contains_alloca(e: &Expr) -> bool {
        match e {
            Expr::Call { callee, args, .. } => {
                let is_alloca = matches!(
                    callee.as_ref(),
                    Expr::Ident { name, .. }
                        if name.name == "alloca" || name.name == "__builtin_alloca"
                );
                is_alloca
                    || Self::expr_contains_alloca(callee)
                    || args.iter().any(Self::expr_contains_alloca)
            },
            Expr::Binop { l, r, .. } | Expr::Assign { l, r, .. } => {
                Self::expr_contains_alloca(l) || Self::expr_contains_alloca(r)
            },
            Expr::Unary { e, .. }
            | Expr::Cast { e, .. }
            | Expr::SizeofExpr { e, .. }
            | Expr::Deref { e, .. }
            | Expr::AddrOf { e, .. }
            | Expr::PostInc { e, .. }
            | Expr::PostDec { e, .. }
            | Expr::PreInc { e, .. }
            | Expr::PreDec { e, .. }
            | Expr::Real { e, .. }
            | Expr::Imag { e, .. } => Self::expr_contains_alloca(e),
            Expr::Cond {
                cond, then_, else_, ..
            } => {
                Self::expr_contains_alloca(cond)
                    || Self::expr_contains_alloca(then_)
                    || Self::expr_contains_alloca(else_)
            },
            Expr::Index { arr, idx, .. } => {
                Self::expr_contains_alloca(arr) || Self::expr_contains_alloca(idx)
            },
            Expr::Member { expr, .. } => Self::expr_contains_alloca(expr),
            _ => false,
        }
    }
    fn stmt_contains_alloca(s: &Stmt) -> bool {
        match s {
            Stmt::Expr { e, .. } => Self::expr_contains_alloca(e),
            Stmt::Return { val, .. } => val.as_ref().is_some_and(Self::expr_contains_alloca),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                Self::expr_contains_alloca(cond)
                    || Self::stmt_contains_alloca(then_)
                    || else_
                        .as_ref()
                        .is_some_and(|s| Self::stmt_contains_alloca(s))
            },
            Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
                Self::expr_contains_alloca(cond) || Self::stmt_contains_alloca(body)
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                init.as_ref().is_some_and(|s| Self::stmt_contains_alloca(s))
                    || cond.as_deref().is_some_and(Self::expr_contains_alloca)
                    || step.as_deref().is_some_and(Self::expr_contains_alloca)
                    || Self::stmt_contains_alloca(body)
            },
            Stmt::Block { b, .. } => Self::block_contains_alloca(&b.items),
            Stmt::Switch {
                expr,
                cases,
                prelude,
                ..
            } => {
                Self::expr_contains_alloca(expr)
                    || Self::block_contains_alloca(prelude)
                    || cases
                        .iter()
                        .any(|c| Self::block_contains_alloca(&c.body.items))
            },
            Stmt::Label { stmt, .. } => Self::stmt_contains_alloca(stmt),
            Stmt::GotoIndirect { expr, .. } => Self::expr_contains_alloca(expr),
            Stmt::Invoke { call, .. } => Self::stmt_contains_alloca(call),
            Stmt::EhLandingPad {
                object, selector, ..
            } => Self::expr_contains_alloca(object) || Self::expr_contains_alloca(selector),
            _ => false,
        }
    }
    /// alloca 专用块扫描, 与 `block_contains_vla` 分开: 后者被每个 Block 语句
    /// 在发 Codegen 时反复调用 (stmt.rs), 把 alloca 递归塞进去会把 opts.cc 这类
    /// 深 AST 的编译从 3 分钟拖到 15 分钟以上。alloca 只需在**函数级**扫一次。
    pub(crate) fn block_contains_alloca(items: &[BlockItem]) -> bool {
        items.iter().any(|item| match item {
            BlockItem::Decl(Decl::Var(v)) => {
                v.init.as_ref().is_some_and(Self::expr_contains_alloca)
            },
            BlockItem::Decl(Decl::Func(f)) => f
                .body
                .as_ref()
                .is_some_and(|b| Self::block_contains_alloca(&b.items)),
            BlockItem::Stmt(s) => Self::stmt_contains_alloca(s),
            _ => false,
        })
    }

    pub(crate) fn block_contains_vla(items: &[BlockItem]) -> bool {
        items.iter().any(|item| match item {
            BlockItem::Decl(Decl::Var(v)) => Self::type_has_vla(&v.ty),
            BlockItem::Decl(Decl::Func(f)) => f
                .body
                .as_ref()
                .is_some_and(|b| Self::block_contains_vla(&b.items)),
            BlockItem::Stmt(s) => Self::stmt_contains_vla(s),
            _ => false,
        })
    }
    /// `DCC_INT32`：VLA 的维度/步长表达式是 `int` 时，值只在低 32 位规范，而后继
    /// `imulq` / `subq` 都按 64 位解释。旧模型靠「int 值在 64 位寄存器里已符号扩展」
    /// 把它当恒等；新模型必须在乘/减之前显式补宽，否则
    /// `int negn = -1; int a[negn + n];` 的负宽度被零扩展成 4GB 量级，
    /// `subq %rax,%rsp` 直接打穿栈（array_dim_valid_bounds 的 `-O0` 段错误）。
    /// 无符号 4 字节只需清高 32 位（`mov %eax,%eax`）。
    fn canonicalize_vla_size_reg(&mut self, ty: &Type) {
        if !crate::codegen::x86_64::emit::expr::int32_model() || ty.size() >= 8 {
            return;
        }
        use crate::codegen::shared::asm_operand::Width;
        if Self::is_signed_int(ty) {
            self.emit_insn(
                &Insn::mov_ext(true, Width::B32, Width::B64, 0, 0)
                    .with_gas("movsxd %eax, %rax".to_string()),
            );
        } else if ty.size() == 4 {
            self.emit_insn(&Insn::mov_rm_reg(Width::B32, 0, 0));
        }
    }
    fn emit_vla_elem_size(&mut self, ty: &Type) {
        match ty {
            Type::Array(inner, ArraySize::Var(n_expr)) => {
                self.gen_expr(n_expr, Self::EVAL_BASE); // rax = 本维元素个数
                self.canonicalize_vla_size_reg(&n_expr.ty());
                let isz = inner.size() as i32;
                if isz != 1 {
                    // imul rax, rax, imm32: 48 69 C0 id
                    self.emit_insn(&Insn::imul_rm_reg_imm32_b64(0, isz));
                }
            },
            Type::Array(inner, ArraySize::Const(n)) if Self::type_has_vla(&inner.base) => {
                // 内层仍是 VLA (如 int a[2][N] 的 elem, 或 3D a[2][3][N]
                // stride): 递归求内层运行时大小, 再乘本维常量个数
                self.emit_vla_elem_size(&inner.base);
                if *n != 1 {
                    self.imul_imm(0, *n as i128);
                }
            },
            _ => {
                let sz = ty.size().max(1) as i32;
                // mov rax, imm32 (sign-ext): 48 C7 C0 id
                self.emit_insn(&Insn::mov_reg_imm_compact(0, sz));
            },
        }
    }
    pub(crate) fn emit_vla_restore(&mut self) {
        if self.cur_func_has_vla && self.frame_layout.frame_size > 0 {
            // lea rsp, [r13 + (-frame_size)]
            self.emit_lea_r13(4, self.frame_layout.frame_base());
        }
    }
    pub(crate) fn find_vla_stride_slot_from_desc(
        &self,
        desc: &crate::semantics::AddressDescriptor,
    ) -> Option<i64> {
        use crate::semantics::AddressBase;
        match &desc.base {
            AddressBase::StackSlotLoad { offset } => {
                // VLA 变量: [offset] 是数据基址槽, stride 在 offset+8
                // 需要确认这是 VLA (通过 vla_offsets 查找)
                // 这里我们用一个启发式: 检查 offset 是否在 vla_offsets 中
                for (_, &vla_off) in &self.vla_offsets {
                    if vla_off == *offset {
                        return Some(offset + 8);
                    }
                }
                None
            },
            _ => None,
        }
    }
    pub(crate) fn gen_vla_alloc(&mut self, v: &VarDecl) {
        // VM struct/union 变量 (局部类型含 VLA 字段): 整体大小是运行时
        // 值, 数据区在 rsp 动态区, 元数据槽布局与 VLA 数组统一:
        // [off]=数据基址, [off+8]=步长 (VM struct 无数组语义, 占位 0),
        // [off+16]=声明时总大小 (sizeof/聚合拷贝取用)。
        // C11 6.2.4p7: 生命周期开始时类型大小固定, 不随后续维度变量
        // 改变 (20070919-1)
        if matches!(v.ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _))
            && Self::type_has_vla(&v.ty)
        {
            let off = self.var_offset(&v.name.name);
            self.vla_offsets.insert(v.name.name.to_string(), off);
            // rax = 声明时总大小: 声明点绑定槽优先 (gen_vm_struct_bind
            // 已在类型声明点求值), 缺失则运行时重算
            if let Some(slot) = self.vm_size_slot(&v.ty) {
                self.emit_mov_mem_r13(0, slot);
            } else {
                self.gen_sizeof_runtime(&v.ty, Self::EVAL_BASE);
            }
            self.emit_store_rax_r13(off + 16);
            self.mov_imm(0, 0i128);
            self.emit_store_rax_r13(off + 8); // stride 槽占位 0
                                              // 重新加载 size 到 rax (mov_imm 覆盖了 rax)
            self.emit_mov_mem_r13(0, off + 16);
            // 对齐 16 字节后 sub rsp 分配数据区, 基址存入 [off]
            // (与 VLA 数组同一约定, gen_lvalue_addr/load_stack 统一读)
            // add rax, 15: 走 AluRm encode() 的 imm8 短形式 产出 48 83 C0 0F
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Add,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Imm(15),
                },
                &[],
            ));
            // and rax, -16: 走 AluRm encode() 的 imm8 短形式 产出 48 83 E0 F0
            self.emit_insn(&Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::And,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Imm(-16),
                },
                &[],
            ));
            // 收敛到 AluRm{Sub, B64, rsp, rax}.
            {
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Sub,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            4,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Sub,
                        crate::codegen::shared::asm_operand::Width::B64,
                        4,
                        0,
                    )); // sub rsp, rax
                }
            }
            self.store_stack(4, off);
            return;
        }
        // VLA 变量: 最外层 ArraySize::Var, 或外层常量但内层含 Var
        // (int a[2][N] → Array(Array(Int,Var(N)), Const(2)))。两者的总
        // 大小都是运行时值, 需动态栈分配 + 3 槽元数据 (基址/行大小/
        // 声明时总大小)
        // (const_n, var_e): 最外层维度个数 — 常量或运行时表达式二选一
        let (elem_ty, const_n, var_e) = match &v.ty {
            Type::Array(elem, ArraySize::Var(se)) => (elem, 0usize, Some(se.as_ref())),
            Type::Array(elem, ArraySize::Const(n)) if Self::type_has_vla(&elem.base) => {
                (elem, *n, None)
            },
            _ => return,
        };
        // 行 (元素) 大小: elem 自身是 VLA (2D+) 时为运行时值
        self.emit_vla_elem_size(&elem_ty.base); // rax = stride
        let off = self.var_offset(&v.name.name);
        self.vla_offsets.insert(v.name.name.to_string(), off);
        // mov [r13 + off + 8], rax: 存 stride 到 stride 槽
        self.emit_store_rax_r13(off + 8);
        // rax = 元素个数
        match var_e {
            Some(se) => {
                self.gen_expr(se, Self::EVAL_BASE);
                self.canonicalize_vla_size_reg(&se.ty());
            },
            None => self.mov_imm(0, const_n as i128),
        }
        // rax *= stride: mov rcx, [r13+off+8]; imul rax, rcx
        self.emit_mov_mem_r13(1, off + 8);
        self.emit_insn(&Insn::imul_rm_reg(
            crate::codegen::shared::asm_operand::Width::B64,
            0,
            1, // rax, rcx
        ));
        // mov [r13 + off + 16], rax: 声明时总大小 (未对齐), sizeof 取用
        self.emit_store_rax_r13(off + 16);
        // 对齐到 16 字节: (rax + 15) & ~15
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                op: crate::codegen::x86_64::opcode::AluOp::Add,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Imm(15),
            },
            &[],
        )); // add rax, 15
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                op: crate::codegen::x86_64::opcode::AluOp::And,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
                src: crate::codegen::x86_64::opcode::Operand::Imm(-16),
            },
            &[],
        )); // and rax, -16
            // 保存当前 rsp (VLA 基址)
            // sub rsp, rax: 48 29 C4
            // 收敛到 AluRm{Sub, B64, rsp, rax}.
        {
            let insn = Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                    op: crate::codegen::x86_64::opcode::AluOp::Sub,
                    width: crate::codegen::shared::asm_operand::Width::B64,
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        4,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    src: crate::codegen::x86_64::opcode::Operand::Reg(
                        0,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                },
                &[],
            );
            if !self.emit_insn(&insn) {
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Sub,
                    crate::codegen::shared::asm_operand::Width::B64,
                    4,
                    0,
                ));
            }
        }
        self.store_stack(4, off);
        // 对齐 rsp 到 16 字节 (已经是 16 对齐的, 因为 rax 是 16 对齐的)
    }
    pub(crate) fn gen_vm_member_offset(&mut self, ty: &Type, field_name: &str, dst: u8) -> bool {
        // 诊断（`DCC_TRACE_VM=<字段名子串>`，空值 = 全部）：记录 VM struct
        // 成员访问究竟走了运行时偏移还是退回静态偏移，以及退回的原因。
        // 只写 stderr、不进产物；未设置环境变量时零副作用。
        let trace = std::env::var("DCC_TRACE_VM")
            .ok()
            .filter(|p| p.is_empty() || field_name.contains(p.as_str()));
        if let Some(p) = &trace {
            let tag = match ty {
                Type::Struct(t, _, _, packed, _) | Type::Union(t, _, _, packed, _) => {
                    format!("{t} packed={packed}")
                },
                _ => "<非记录类型>".to_string(),
            };
            eprintln!(
                "[VM] field={} ty={} slot={:?} has_vla={}",
                field_name,
                tag,
                self.vm_size_slot(ty),
                ty.has_vla()
            );
            let _ = p;
        }
        let fields = match ty {
            Type::Struct(_, fields, _, false, _) => fields,
            _ => return false,
        };
        if self.vm_size_slot(ty).is_none() {
            return false;
        }
        let Some(tf_idx) = fields.iter().position(|f| f.name == field_name) else {
            return false; // 匿名穿透 (find_field extra) 场景: 交静态路径
        };
        let Some(fv_idx) = fields.iter().position(|f| f.ty.has_vla()) else {
            return false;
        };
        if fields[tf_idx].offset < fields[fv_idx].offset {
            // 目标在首个 VLA 字段之前: 静态前缀编译期正确
            return false;
        }
        // 目标若是位域, 与它同 `offset` 的前驱位域共享一个存储单元:
        // 偏移只能算到**单元起点**, 不能越过。`char d[n]; int a:3, b:17,
        // c:12;` 里 a/b/c 静态布局的 offset 相同 (同一 4 字节单元), 访问 b
        // 时若按字段逐个 +sizeof(int) 累加, 得到的是单元末尾的下一个单元
        // (n=8 时 12 而非 8)。anchor = 该单元的第一个位域。
        let mut anchor = tf_idx;
        while anchor > fv_idx
            && fields[anchor].bit_width.is_some()
            && fields[anchor - 1].bit_width.is_some()
            && fields[anchor - 1].offset == fields[anchor].offset
        {
            anchor -= 1;
        }
        // 累计器避开 dst (dst 持基址, 最后 add dst, acc 不能自加)
        let acc: u8 = if dst == 10 { 9 } else { 10 };
        // 阶段 1: 按声明顺序求值 [fv, anchor) 内各 VLA 字段 sizeof 到 scratch 槽
        let mut slots: Vec<i64> = Vec::new();
        let mut slot_idx = 0usize;
        for f in fields.iter().take(anchor).skip(fv_idx) {
            if !f.ty.has_vla() {
                continue;
            }
            // 按序号复用真正局部变量（晚分配带, 帧内持久）:
            // 旧实现每个站点 `alloc_sret_slot(8)`，而 sret 水位在语句边界
            // 会 restore —— 同一表达式树里十几次成员访问就撑爆预算（E1128）。
            let slot = self.vm_off_slot(slot_idx);
            slot_idx += 1;
            self.gen_sizeof_runtime(&f.ty, 11);
            self.store_stack(11, slot);
            slots.push(slot);
        }
        // 阶段 2: 纯算术累加 (无 gen_expr)
        let fv = &fields[fv_idx];
        let fa0 = fv.field_align.unwrap_or(fv.ty.align()).max(1);
        self.mov_imm(acc, ((fv.offset + fa0 - 1) & !(fa0 - 1)) as i128);
        let mut slot_iter = slots.iter();
        if anchor != fv_idx {
            let s0 = *slot_iter.next().unwrap();
            self.load_stack(11, s0);
            // add acc, r11: AluRm reg,reg (r/m=acc, reg=r11) 走 encode 分支 B
            self.emit_insn(&Insn::alu_rm_reg_reg(
                crate::codegen::x86_64::opcode::AluOp::Add,
                crate::codegen::shared::asm_operand::Width::B64,
                acc,
                11,
            ));
        }
        for f in fields
            .iter()
            .skip(fv_idx + 1)
            .take(anchor.saturating_sub(fv_idx + 1))
        {
            let fa = f.field_align.unwrap_or(f.ty.align()).max(1);
            if fa > 1 {
                let m = (fa - 1) as i128;
                // add acc, imm32 / and acc, ~imm32: 走 alu_rm_reg_imm32_b64 (恒 0x81 id)
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, acc, m as i64));
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, acc, (!m as u64) as i64));
            }
            // 与目标位域同存储单元的成员: 单元整体由目标处的 align_up 定位,
            // 不再计入自己的容器大小 (否则同一个 4 字节单元被算多次)。
            if f.bit_width.is_some()
                && fields[anchor].bit_width.is_some()
                && f.offset == fields[anchor].offset
            {
                continue;
            }
            if f.ty.has_vla() {
                let s = *slot_iter.next().unwrap();
                self.load_stack(11, s);
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    acc,
                    11,
                ));
            } else {
                let sz = f.ty.size() as i64;
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, acc, sz));
            }
        }
        // 目标字段偏移 = align_up(acc, 单元首字段对齐)
        let tfa = fields[anchor]
            .field_align
            .unwrap_or(fields[anchor].ty.align())
            .max(1);
        if tfa > 1 {
            let m = (tfa - 1) as i128;
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, acc, m as i64));
            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, acc, (!m as u64) as i64));
        }
        // dst += acc: AluRm reg,reg (r/m=dst, reg=acc) 走 encode 分支 B
        self.emit_insn(&Insn::alu_rm_reg_reg(
            crate::codegen::x86_64::opcode::AluOp::Add,
            crate::codegen::shared::asm_operand::Width::B64,
            dst,
            acc,
        ));
        true
    }
    /// VM 成员偏移阶段 1 的 scratch 槽（按序号复用, 名字 `__vmoff_<i>`）。
    ///
    /// 不用 `alloc_sret_slot`：sret 水位在语句边界会 restore，跨语句复用会
    /// 被后续分配覆盖；作为真正的局部变量登记进晚分配带后，槽在本函数内持久，
    /// 且全函数只占 `i` 个（与成员访问次数无关）。晚分配带的预算由
    /// `func_setup::LateNeed::vm_off_slots` 提供。
    fn vm_off_slot(&mut self, idx: usize) -> i64 {
        while self.vm_off_scratch.len() <= idx {
            let name = format!("__vmoff_{}", self.vm_off_scratch.len());
            let slot = self.register_var(&name, &Type::Long);
            self.vm_off_scratch.push(slot);
        }
        self.vm_off_scratch[idx]
    }
    pub(crate) fn gen_vm_struct_bind(&mut self, sd: &StructDef, is_union: bool) {
        // struct 尾部对齐: packed 布局时字段 align 全为 1, 推导值
        // 自然为 1 (无尾部圆整); 非 packed 时为最大字段对齐。
        let salign = sd
            .fields
            .iter()
            .map(|f| f.field_align.unwrap_or(f.ty.align()).max(1))
            .max()
            .unwrap_or(1);
        let nm_sym = crate::symbol::Sym::intern(&sd.name.name);
        let vm_ty = if is_union {
            Type::Union(nm_sym, Arc::new(sd.fields.clone()), salign, false, sd.may_alias)
        } else {
            Type::Struct(nm_sym, Arc::new(sd.fields.clone()), salign, false, sd.may_alias)
        };
        self.gen_vm_type_bind(&vm_ty);
    }
    pub(crate) fn gen_vm_type_bind(&mut self, ty: &Type) {
        // 键拼法与「要不要占一槽」的判据都住在 `func_setup`（规划期那份静态扫描读的是
        // 同一对函数）：两处各自 `format!` / 各自扫字段，扫描就会少计一槽（`E1133`）。
        let Some(key) = Self::vm_size_key(ty) else {
            return;
        };
        if !Self::vm_record_needs_size_slot(ty) {
            self.vm_struct_size_slots.remove(&key);
            return;
        }
        let slot_name = format!("__vmsize_{}", key);
        let slot = self.register_var(&slot_name, &Type::Long);
        self.gen_sizeof_runtime(ty, Self::EVAL_BASE); // rax = 总大小 (运行时)
        self.emit_store_rax_r13(slot);
        self.vm_struct_size_slots.insert(key, slot);
    }
    fn param_vla_stride_slot(&self, name: &str) -> Option<i64> {
        self.var_map.get(name).and_then(|&(off, ref ty)| {
            if matches!(ty, Type::Ptr(q)
                if matches!(&q.base, Type::Array(_, ArraySize::Var(_))))
            {
                Some(off - 8)
            } else {
                None
            }
        })
    }
    fn stmt_contains_vla(s: &Stmt) -> bool {
        match s {
            Stmt::Block { b, .. } => Self::block_contains_vla(&b.items),
            Stmt::If { then_, else_, .. } => {
                Self::stmt_contains_vla(then_)
                    || else_.as_ref().is_some_and(|e| Self::stmt_contains_vla(e))
            },
            Stmt::While { body, .. }
            | Stmt::Do { body, .. }
            | Stmt::For { body, .. }
            | Stmt::Label { stmt: body, .. } => Self::stmt_contains_vla(body),
            Stmt::Switch { cases, .. } => cases
                .iter()
                .any(|c| Self::block_contains_vla(&c.body.items)),
            _ => false,
        }
    }
    pub(crate) fn type_has_vla(ty: &Type) -> bool {
        ty.has_vla()
    }
    pub(crate) fn vla_bound_size_slot(&self, e: &Expr) -> Option<i64> {
        match e {
            Expr::Ident { name, .. } => {
                self.vla_offsets.get(name.name.as_str()).map(|off| off + 16)
            },
            Expr::Index { arr, ty, .. } => {
                if !matches!(ty, Type::Array(_, ArraySize::Var(_))) {
                    return None; // 元素非 VLA: 编译期 size 即可
                }
                let mut cur = arr.as_ref();
                loop {
                    match cur {
                        Expr::Ident { name, .. } => {
                            if let Some(&off) = self.vla_offsets.get(name.name.as_str()) {
                                return Some(off + 8);
                            }
                            // VLA 形参: stride 槽在指针槽前
                            return self.param_vla_stride_slot(&name.name);
                        },
                        Expr::Index { arr: inner, .. } => cur = inner,
                        _ => return None,
                    }
                }
            },
            _ => None,
        }
    }
    pub(crate) fn vla_runtime_stride_slot(&self, arr: &Expr, elem_ty: &Type) -> Option<i64> {
        if !matches!(elem_ty, Type::Array(_, ArraySize::Var(_))) {
            return None;
        }
        let mut cur = arr;
        loop {
            match cur {
                Expr::Ident { name, .. } => {
                    if let Some(&off) = self.vla_offsets.get(name.name.as_str()) {
                        return Some(off + 8);
                    }
                    // VLA 形参: stride 槽在指针槽前
                    return self.param_vla_stride_slot(&name.name);
                },
                Expr::Index { arr: inner, .. } => cur = inner,
                _ => return None,
            }
        }
    }
    pub(crate) fn vm_size_slot(&self, ty: &Type) -> Option<i64> {
        match ty {
            Type::Struct(tag, _, _, false, _) => self
                .vm_struct_size_slots
                .get(&format!("struct:{}", tag))
                .copied(),
            Type::Union(tag, _, _, false, _) => self
                .vm_struct_size_slots
                .get(&format!("union:{}", tag))
                .copied(),
            _ => None,
        }
    }
}
