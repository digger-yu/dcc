//! mem/access.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::BoolExpect;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::{MemOperand, Operand, SimdWidth, X86_64Opcode};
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

/// 消费点读到了后端**还没接线**的家（`Spill`/`Imm`/非 GP 通道）。
/// 与 `report_internal_bug` 同族：它不是用户代码错误，而是「新增了一种家却没改消费点」。
const DIAG_UNPLUMBED_HOME: &str = "E1129";
impl Codegen {
    pub(crate) fn copy_r13_bytes(&mut self, src_off: i64, dst_off: i64, size: usize) {
        self.emit_lea_r13(6, src_off);
        self.emit_lea_r13(7, dst_off);
        self.mov_imm(1, size as i128);
        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
        self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
    }
    fn emit_address_descriptor(
        &mut self,
        desc: &crate::semantics::AddressDescriptor,
        original_expr: &Expr,
        dst: u8,
    ) -> bool {
        self.emit_address_descriptor_inner(desc, original_expr, dst, false)
    }

    /// `DCC_CONST_DISP_LOAD` 用的发射入口：`fold_const_disp` 为真时，
    /// `ByteOffset::Constant` **不发 `add dst, imm`**，留给调用方折进 load 的 disp。
    /// 只有 `materialize_address::LoadScalar` 会打开这一臂；其余路径（store、取址、
    /// 聚合读写）仍走 `emit_address_descriptor` 的老行为。
    fn emit_address_descriptor_inner(
        &mut self,
        desc: &crate::semantics::AddressDescriptor,
        original_expr: &Expr,
        dst: u8,
        fold_const_disp: bool,
    ) -> bool {
        use crate::semantics::{AddressBase, ByteOffset};

        // 先检查是否能完整处理: 运行时偏移无法物化, 必须整体退回
        if matches!(
            &desc.offset,
            ByteOffset::Runtime { .. } | ByteOffset::VlaRuntime { .. } | ByteOffset::Unsupported
        ) {
            return false;
        }
        // Upvar 暂未实现
        if matches!(&desc.base, AddressBase::UpvarLoad { .. }) {
            return false;
        }

        // Step 1: 发射基址计算指令
        if !self.emit_addr_base(&desc.base, original_expr, dst) {
            return false;
        }

        // Step 2: 发射常量偏移
        if let ByteOffset::Constant(off) = &desc.offset {
            if *off != 0 {
                if fold_const_disp && *off >= i32::MIN as i64 && *off <= i32::MAX as i64 {
                    // 这一笔由调用方折进 `[rax+disp]` 的 load，不再发 add。
                } else {
                    // 复用 typed 构造器: add dst, off (B64, imm8/imm32 自动短/长形式).
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, *off));
                }
            }
        }

        true
    }

    /// 只把地址描述符的**基座**物化到 `dst`，不加任何偏移。
    ///
    /// 与 [`Self::emit_address_descriptor_inner`] 的第 1 步同源（单一真源）；
    /// SIB 快路需要「基址一个号、索引另一个号」，而描述符物化只会把整条地址
    /// 算进一个号，所以把基座那一段单独提出来复用，避免第二份手写匹配。
    fn emit_addr_base(
        &mut self,
        base: &crate::semantics::AddressBase,
        original_expr: &Expr,
        dst: u8,
    ) -> bool {
        use crate::semantics::AddressBase;
        match base {
            AddressBase::StackFrame { offset } => {
                self.emit_lea_r13(dst, *offset);
            },
            AddressBase::StackSlotLoad { offset } => {
                self.load_stack(dst, *offset);
            },
            // 非栈家（物理寄存器 / spill 槽）：按名字走家的单一读入口。
            // 直接按 offset load 就是「写寄存器、读栈槽」的第二个家。
            AddressBase::HomeLoad { name } => {
                self.mov_from_stack(dst, name);
            },
            AddressBase::GlobalSymbolAddr { symbol_key } => {
                self.emit_global_addr(dst, symbol_key);
            },
            AddressBase::GlobalSymbolLoad { symbol_key } => {
                self.emit_global_load(dst, symbol_key);
            },
            AddressBase::UpvarLoad { .. } => {
                return false;
            },
            AddressBase::ComputedAddr { expr } => {
                self.gen_expr(expr, dst);
            },
            AddressBase::Unknown => {
                return false;
            },
            AddressBase::ExprAddr { sub } => {
                // `*p` 形态: 递归物化子描述符得到的就是 `p` 的**值** (目标地址)。
                // 这里绝不能 `return` 递归结果 —— 本层 `desc.offset` (由内层常量
                // 下标 / 字段偏移累加而来) 会被整个丢掉: `(*(e + 2))[1]` 的 `+8`
                // 即此, 表现为内层常量下标被静默抹掉, 恒读到 `[0]`。
                // 与下方 `PointerValue` 臂同构: 拿到基址后一律落到 Step 2。
                if !self.emit_address_descriptor(sub, original_expr, dst) {
                    return false;
                }
            },
            AddressBase::PointerValue { sub } => {
                if !self.emit_address_descriptor(sub, original_expr, dst) {
                    return false;
                }
                if dst == 0 {
                    self.emit_load_mem(8);
                } else {
                    // `push r; pop r2` 就是 `mov r2, r`（净栈变化为零）；用栈做纯寄存器
                    // 搬运既多两条指令，又让栈与写入顺序假扮成依赖。
                    self.mov(0, dst);
                    self.emit_load_mem(8);
                    self.mov(dst, 0);
                }
            },
        }
        true
    }

    /// SIB 快路只接「一条指令就能把基座物化进号」的描述符，递归/加载类留给
    /// 通用路径（它们本身可能还要占 rcx，与索引寄存器冲突）。
    fn sib_base_ok(base: &crate::semantics::AddressBase) -> bool {
        use crate::semantics::AddressBase;
        matches!(
            base,
            AddressBase::StackFrame { .. }
                | AddressBase::StackSlotLoad { .. }
                | AddressBase::HomeLoad { .. }
                | AddressBase::GlobalSymbolAddr { .. }
                | AddressBase::GlobalSymbolLoad { .. }
                | AddressBase::ComputedAddr { .. }
        )
    }

    fn emit_address_descriptor_with_index(
        &mut self,
        desc: &crate::semantics::AddressDescriptor,
        original_expr: &Expr,
        dst: u8,
    ) -> bool {
        use crate::semantics::{AddressBase, ByteOffset};

        // 先尝试常量偏移快速路径
        if matches!(&desc.offset, ByteOffset::Constant(_)) {
            return self.emit_address_descriptor(desc, original_expr, dst);
        }
        // 语义层无法表达的偏移: 整体退回调用方旧路径
        if matches!(&desc.offset, ByteOffset::Unsupported) {
            return false;
        }
        // Upvar 暂未实现
        if matches!(&desc.base, AddressBase::UpvarLoad { .. }) {
            return false;
        }

        // 基址恒算到 rax (寄存器 0), 索引进 rcx (寄存器 1)。
        // 不能把基址直接算到 dst: 当 dst==1 时它与索引寄存器 rcx 重合,
        // 保存/恢复基址的 push/pop 会覆盖刚求出的索引, 使地址被错算成
        // base*stride (见 loop_opt sum_array 的 arr[i] 段错误)。
        const BASE: u8 = 0; // rax
        const INDEX: u8 = 1; // rcx

        // Step 1: 发射基址计算到 rax
        match &desc.base {
            AddressBase::StackFrame { offset } => {
                self.emit_lea_r13(BASE, *offset);
            },
            AddressBase::StackSlotLoad { offset } => {
                self.load_stack(BASE, *offset);
            },
            AddressBase::HomeLoad { name } => {
                self.mov_from_stack(BASE, name);
            },
            AddressBase::GlobalSymbolAddr { symbol_key } => {
                self.emit_global_addr(BASE, symbol_key);
            },
            AddressBase::GlobalSymbolLoad { symbol_key } => {
                self.emit_global_load(BASE, symbol_key);
            },
            AddressBase::UpvarLoad { .. } => {
                return false;
            },
            AddressBase::ComputedAddr { expr } => {
                self.gen_expr(expr, BASE);
            },
            AddressBase::Unknown => {
                return false;
            },
            AddressBase::ExprAddr { sub } => {
                // 递归: 子描述符也可能有运行时偏移, 但我们只处理一层
                // (两层运行时偏移需要额外临时寄存器, 暂退回 false)
                if matches!(&sub.offset, ByteOffset::Runtime { .. } | ByteOffset::VlaRuntime { .. })
                {
                    return false;
                }
                if !self.emit_address_descriptor(sub, original_expr, BASE) {
                    return false;
                }
            },
            AddressBase::PointerValue { sub } => {
                // 子描述符自带运行时下标时必须递归物化, 不能退回: 那层下标叠加
                // 在「已 load 出的指针值」上, 得到的是**本层要 load 的那个指针槽
                // 地址** (`p->pp[i][j]` 中的 `&p->pp[i]`)。旧实现在这里见到
                // Runtime/VlaRuntime 就 return false, 上层 Index 臂的「基址已是
                // PointerValue 则不补 LOAD」守卫又吞掉了那次解引用, 两者合起来
                // 把 `ap[i][j]` 发成 `*(u32*)(ap + i*8 + j*4)` —— 读到指针数组自己
                // 字节(SQLite walFramePgno 因此把堆指针当页号返回)。
                if !self.emit_address_descriptor_with_index(sub, original_expr, BASE) {
                    return false;
                }
                self.emit_load_mem(8);
            },
        }

        // Step 2: 处理运行时偏移, 偏移结果放在 rcx
        match &desc.offset {
            ByteOffset::Constant(_) => {
                // 已在上面快速路径处理
            },
            ByteOffset::Unsupported => {
                return false;
            },
            ByteOffset::Runtime { terms, addend } => {
                // 逐项累加 (`a[i][j][k]` 三层下标 = 3 项) —— 每一项自带下标
                // 表达式, 不需要调用点猜「本层 idx 是不是那个运行时下标」。
                if terms.is_empty() {
                    return false;
                }
                // 保存基址, 求值索引到 rcx, 恢复基址到 rax, 计算偏移到 rcx
                //
                // 只有一项运行时下标、且它的求值只写自己的落点（`rcx`）时，基址
                // 不必押栈：这正是 `a[i]` / `p->f[i]` 的主力形状，实测
                // `sqlite3.o -O2` 上 `push %rax; movslq …,%rcx; imul …; pop %rax`
                // 约 1.3k 对。判据单源 `rhs_only_writes_stage`（与 Binop 右值同一扇门），
                // 它不收调用/赋值/短路/自增，那些形状照旧押栈。
                let single_pure_term =
                    terms.len() == 1 && Self::rhs_only_writes_stage(&terms[0].index);
                if !single_pure_term {
                    self.push(BASE);
                }
                for (k, term) in terms.iter().enumerate() {
                    self.gen_expr(&term.index, INDEX); // rcx = 本层下标
                                                       // `DCC_INT32`：下标是 4 字节有符号时只有低 32 位规范，下面的
                                                       // stride 乘与 64 位基址相加都按 64 位解释 —— 负数下标会被
                                                       // 零扩展成大正数（sqlite `yy_reduce` 的 `yymsp[yysize]`）。
                    {
                        let it = term.index.ty();
                        if crate::codegen::x86_64::emit::expr::int32_model()
                            && it.size() == 4
                            && Self::is_signed_int(&it)
                        {
                            self.emit_insn(
                                &Insn::mov_ext(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    INDEX,
                                    INDEX,
                                )
                                .with_gas("movsxd %ecx, %rcx".to_string()),
                            );
                        }
                    }
                    if term.stride != 1 {
                        let stride_i32 = term.stride as i32;
                        // imul rcx, rcx, imm32 via typed constructor.
                        self.emit_insn(&Insn::imul_rm_reg_imm32_b64(1, stride_i32));
                    }
                    if k > 0 {
                        // add rcx, [rsp]; add rsp, 8  (合并上一层的部分和)
                        self.emit_insn(&Insn::alu_rm_mem(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            1,
                            4,
                            0,
                        ));
                        self.emit_insn(&Insn::add_rsp_imm(8));
                    }
                    if k + 1 < terms.len() {
                        self.push(INDEX); // 部分和入栈, 供下一层合并
                    }
                }
                if !single_pure_term {
                    self.pop(BASE); // rax = base (不能 pop 回 rcx, 否则覆盖索引)
                }
                // add rcx, addend
                if *addend != 0 {
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 1, *addend)); // add rcx, imm32
                }
                // add rax, rcx: alu_rm_reg_reg(B64, Add, dst=0, src=1)
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
            },
            ByteOffset::VlaRuntime { index, addend } => {
                // VLA: stride 在运行时确定, 需要从 VLA 元数据槽加载
                // 先找 VLA stride slot
                let stride_slot = self.find_vla_stride_slot_from_desc(desc);
                if stride_slot.is_none() {
                    return false;
                }
                let slot = stride_slot.unwrap();
                // 同上：VLA 下标只写 rcx 时基址不必押栈。
                let pure_index = Self::rhs_only_writes_stage(index);
                if !pure_index {
                    self.push(BASE);
                }
                self.gen_expr(index, INDEX); // rcx = index
                                             // mov rdx, [r13+slot]; imul rcx, rdx
                self.emit_mov_mem_r13(2, slot);
                self.emit_insn(&Insn::imul_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    2, // rcx, rdx
                ));
                if !pure_index {
                    self.pop(BASE); // rax = base
                }
                if *addend != 0 {
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 1, *addend)); // add rcx, imm32
                }
                // add rax, rcx
                self.emit_insn(&Insn::alu_rm_reg_reg(
                    crate::codegen::x86_64::opcode::AluOp::Add,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    1,
                ));
            },
        }

        // 最终地址在 rax, 按需搬到调用方要求的 dst
        if dst != BASE {
            self.mov(dst, BASE);
        }

        true
    }
    pub(crate) fn pic_needs_got(&self, name: &str) -> bool {
        self.relocatable
            && self.target.pic
            && !self.target.kernel_code_model
            && !Self::is_internal_label(name)
            && !self.pic_local_symbols.contains(name)
    }

    /// MOV 读取 GOT 槽内的实际地址。返回 disp32 的位置，供数据和函数地址重定位共用。
    pub(crate) fn emit_got_load(&mut self, dst: u8, name: &str) -> u64 {
        use crate::codegen::shared::asm_operand::Width;
        use crate::codegen::x86_64::emit::gas::REG64;
        self.emit_insn(&Insn::mov_rm_rip(true, Width::B64, dst, 0).with_gas(format!(
            "mov {}@GOTPCREL(%rip), {}",
            name,
            REG64[(dst & 15) as usize]
        )));
        self.pos() - 4
    }

    /// 对需要 GOT 的全局/函数符号取实际地址到 `dst`，并登记对应的
    /// `R_X86_64_GOTPCREL` 重定位（addend=-4：GOTPCREL 的 P 指向 disp32 字段）。
    pub(crate) fn emit_got_symbol_addr(&mut self, dst: u8, resolved: &str) -> u64 {
        let offset = self.emit_got_load(dst, resolved);
        self.pending_code_rels
            .push(crate::codegen::x86_64::PendingCodeRel {
                offset,
                symbol: resolved.to_string(),
                rel_type: crate::codegen::shared::elf::R_X86_64_GOTPCREL,
                addend: -4,
            });
        offset
    }

    pub(crate) fn emit_func_addr(&mut self, dst: u8, name: &str) {
        // LEA/MOV dst, [rip+disp32] via typed constructors (encoder 字节与手写等价).
        // 文本必须带符号名：类型化 `Lea{rip_relative}` 的渲染器只知道 disp=0，
        // `-S` 会印成 `leaq 0, %rax`（绝对地址 0），重新汇编后调用直接跑飞。
        let sym_gas = {
            use crate::codegen::x86_64::emit::gas::REG64 as GAS_REG64;
            format!("lea {}(%rip), {}", name, GAS_REG64[(dst & 15) as usize])
        };
        let lea_rip = move |dst: u8, disp: i32| -> Insn {
            Insn::new(
                crate::codegen::x86_64::opcode::X86_64Opcode::Lea {
                    dst: crate::codegen::x86_64::opcode::Operand::Reg(
                        dst,
                        crate::codegen::shared::asm_operand::Width::B64,
                    ),
                    mem: crate::codegen::x86_64::opcode::MemOperand {
                        disp,
                        base: None,
                        index: None,
                        seg: None,
                    },
                    rip_relative: true,
                },
                &[],
            )
            .with_gas(sym_gas.clone())
        };
        if !self.relocatable {
            // ET_EXEC: LEA + label_addr_refs
            self.emit_insn(&lea_rip(dst, 0));
            let disp32_pos = self.pos() - 4;
            self.label_addr_refs.push((disp32_pos, name.to_string()));
        } else if (self.defined_funcs.contains(name) && !self.pic_needs_got(name))
            || self.nested_funcs.contains_key(name)
            || self.target.kernel_code_model
        {
            // 内部函数或内核代码模型: LEA dst, [RIP+disp32] → 直接地址
            self.emit_insn(&lea_rip(dst, 0));
            let disp32_pos = self.pos() - 4;
            self.pending_func_rels.push((disp32_pos, name.to_string()));
        } else {
            // 共享库内即使有函数定义，其地址也可能由加载器重新绑定。
            let disp32_pos = self.emit_got_load(dst, name);
            self.pending_func_addr_rels
                .push((disp32_pos, name.to_string(), false));
        }
    }
    /// 登记全局符号 RIP-relative 引用的重定位。
    /// `disp_pos` = 指令内 disp32 首字节绝对位置（fld/fstp/mov 各形态通用）。
    pub(crate) fn push_global_float_rel(&mut self, disp_pos: u64, name: &str) {
        let resolved = self.resolve_global_key(name).to_string();
        // TLS 全局变量: ET_EXEC 走 pending_tls_rels 由 resolve() 修补,
        // ET_REL 走 pending_data_rels + R_X86_64_PC32 (与整数路径一致)
        let is_tls = self
            .globals_raw
            .get(&resolved)
            .map(|g| g.is_tls)
            .unwrap_or(false);
        if is_tls && !self.relocatable {
            self.pending_tls_rels.push((disp_pos, resolved, 0));
        } else {
            self.pending_data_rels.push((disp_pos, resolved));
        }
    }

    /// 全局标量浮点 rvalue load 的**单一真源**：
    /// - st0 通道（`long double`，或 `-mno-sse`）发 RIP-relative `fld`
    ///   （float=`D9 /5`、double=`DD /5`、long double=`DB /5 m80`，6 字节）；
    /// - xmm 通道保留 movss/movsd（8 字节）。
    /// 旧写法对 `long double` 发 movsd，只读走真 80-bit 槽的低 8 字节，
    /// 全局量读回恒为 `-nan`（局部路径早已修为 fldt，这是唯一漏网标量站点）。
    pub(crate) fn emit_global_float_load(&mut self, name: &str, ty: &Type) {
        // _Imaginary: 按内型加载
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        if self.float_in_st0(effective_ty) {
            // TLS（ET_REL）：`fld %fs:disp32`（local-exec）。RIP 相对形态在这里
            // 读到的是模板，不是本线程副本 —— 见 instructions.rs 的 TLS 段注释。
            let resolved_tls = self.resolve_global_key(name).to_string();
            if self.relocatable && self.is_tls_global(&resolved_tls) {
                let width: u8 = match effective_ty {
                    Type::Float => 4,
                    Type::LongDouble => 10,
                    _ => 8,
                };
                self.emit_tls_rel_x87_load(&resolved_tls, width);
                return;
            }
            let (opcode, modrm) = match effective_ty {
                Type::Float => (0xD9u8, 0x05u8),
                Type::LongDouble => (0xDBu8, 0x2Du8),
                _ => (0xDDu8, 0x05u8),
            };
            // fld m32/m64/m80 [rip+disp32]：disp32 是指令末尾的 4 字节。
            // 段限定全局走同一个口：前缀在 opcode 之前，pos 在其后取。
            //
            // 为什么不在 `emit_insn` 之前算 `pos()+2`：发射入口现在可能在**本次发射的
            // 字节之前**插入若干事（区内家 的存出回写），那会把预算的绝对位置整条
            // 推前，disp32 补丁就落到上一条指令中间（实测表现为 RIP 相对 store 被写成
            // 一 SIB 存出 + 一串零）。改为「先发射，再按 `pos()-4` 定位」，与同文件
            // 其他几个 RIP 发射点同一个口径。
            let resolved = self.resolve_global_key(name).to_string();
            if self.relocatable && self.tls_global(&resolved) {
                self.emit_tls_x87(opcode, modrm, &resolved, 0);
                return;
            }
            if self.pic_needs_got(&resolved) {
                let width: u8 = match effective_ty {
                    Type::Float => 4,
                    Type::LongDouble => 10,
                    _ => 8,
                };
                self.emit_got_symbol_addr(11, &resolved);
                self.emit_global_seg(&resolved);
                self.emit_insn(&Insn::x87_mem(
                    crate::codegen::x86_64::opcode::X87Op::FldMem { width },
                    11,
                    0,
                ));
                return;
            }
            self.emit_global_seg(&resolved);
            self.emit_insn(&Insn::raw_bytes(&[opcode, modrm, 0, 0, 0, 0]));
            self.push_global_float_rel(self.pos() - 4, name);
            return;
        }
        self.emit_global_float_load_to_xmm(0, name, ty);
    }

    pub(crate) fn emit_global_float_load_to_xmm(&mut self, xmm: u8, name: &str, ty: &Type) {
        // _Imaginary: 按内型加载
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        // binary128：整 16 字节有效载荷，mandatory prefix (F3/F2) 会让 movs[sd]
        // 只读 4/8 字节并清零高半 → 静默丢尾数高位。必须无前缀的 movups 整块读。
        let is_float128 = matches!(effective_ty, Type::Float128);
        let is_float = matches!(effective_ty, Type::Float);
        let mut rex = 0u8;
        if xmm >= 8 {
            rex |= 0x04;
        }
        let modrm = 0x05 | ((xmm & 7) << 3);
        let mut ins = Vec::new();
        // mandatory prefix 必须在 REX 之前；Float128 不加（→ movups 16B）
        if !is_float128 {
            if is_float {
                ins.push(0xF3);
            } else {
                ins.push(0xF2);
            }
        }
        if rex != 0 {
            ins.push(0x40 | rex);
        }
        ins.extend_from_slice(&[0x0F, 0x10, modrm, 0, 0, 0, 0]);
        let resolved = self.resolve_global_key(name).to_string();
        // TLS（ET_REL）：`movs[sd] %fs:disp32`（binary128 用无前缀 movups）。
        if self.relocatable && self.is_tls_global(&resolved) {
            self.emit_tls_rel_sse(xmm, &resolved, is_float, is_float128, false);
            return;
        }
        if self.pic_needs_got(&resolved) {
            let sw = if is_float128 {
                SimdWidth::PS
            } else if is_float {
                SimdWidth::SS
            } else {
                SimdWidth::SD
            };
            self.emit_got_symbol_addr(11, &resolved);
            self.emit_global_seg(&resolved);
            self.emit_insn(&Insn::simd_mov_mem_base(false, sw, xmm, 11, 0));
            return;
        }
        self.emit_global_seg(&resolved);
        self.emit_insn(&Insn::raw_bytes(&ins));
        // disp32 总在 RIP 相对形态的最后 4 字节，所发射后的 `pos()-4` 就是它。
        self.push_global_float_rel(self.pos() - 4, name);
    }
    pub(crate) fn emit_global_float_load_to_xmm_offset(
        &mut self,
        xmm: u8,
        name: &str,
        offset: i32,
        ty: &Type,
    ) {
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        let is_float = matches!(effective_ty, Type::Float);
        // 加载全局地址到 rax
        self.emit_global_addr(0, name);
        // 加偏移
        if offset != 0 {
            if (-128..=127).contains(&offset) {
                // add rax, offset (REX.W 83 C0 ib)
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 0, offset as i64));
            } else {
                // add rax, offset (REX.W 05 id) = ADD EAX, id (opcode 05, reg=rax implicit)
                // 与 alu_rm_reg_imm32_b64(0, 0, offset) 字节等价 (48 05 id = 48 81 C0 id).
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 0, offset as i64));
            }
        }
        // 从 [rax] 加载到 xmm
        // movss/movsd xmm, [rax] via typed simd_mov_mem_base.
        let swidth = if is_float {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        self.emit_insn(&Insn::simd_mov_mem_base(false, swidth, xmm, 0, 0));
    }

    /// 全局量 `name + offset` 的 x87 `fld`（用于 `_Complex long double`
    /// 全局量的实/虚部分量加载）。前置：ra 已无需由本函数准备；
    /// 本函数自取全局地址加偏移后发 `fld [addr]`，结果交付 st(0)。
    /// float=`D9 /0`、double=`DD /0`、long double=`DB /5 m80`。
    pub(crate) fn emit_global_float_load_x87_offset(&mut self, name: &str, offset: i32, ty: &Type) {
        self.emit_global_addr(0, name);
        if offset != 0 {
            if (-128..=127).contains(&offset) {
                self.emit_insn(&Insn::alu_rm_reg_imm8_b64(0, 0, offset as i64));
            } else {
                self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 0, offset as i64));
            }
        }
        // fld [rax] via typed x87_mem.
        let width: u8 = match ty {
            Type::Float => 4,
            Type::LongDouble => 10,
            _ => 8,
        };
        self.emit_insn(&Insn::x87_mem(
            crate::codegen::x86_64::opcode::X87Op::FldMem { width },
            0,
            0,
        ));
    }
    /// 全局标量浮点 store 的**单一真源**。
    /// 前置：`src_ty` 的 rvalue 已按通道约定求值（整数在 rax、float/double 在
    /// xmm0、`long double` 在 st(0)）。
    /// - st0 通道（`long double` / `-mno-sse`）：先把源操作数拓宽到 st(0)，
    ///   再发 RIP-relative `fstp`（float=`D9 /3`、double=`DD /3`、
    ///   long double=`DB /7 m80`），落真 80-bit 槽并弹出，与局部
    ///   `emit_store_scalar_float_at` 语义一致；
    /// - xmm 通道保留 movss/movsd。
    /// 旧写法对 `long double` 发 movsd + 手工清零高 8 字节，把陈旧 xmm0 的
    /// f64 位型写进真 80-bit 对象（且 st(0) 漏在 x87 栈上），赋值后读回 -nan。
    pub(crate) fn emit_global_float_store(&mut self, name: &str, dst_ty: &Type, src_ty: &Type) {
        let effective_ty = if let Type::Imaginary(ref inner) = dst_ty {
            &inner.base
        } else {
            dst_ty
        };
        // TLS（ET_REL）：按值通道选 `fstp %fs:disp32` 或 `movs[sd] %fs:disp32`。
        // 必须在通道分叉之前判：两条通道的指令形态都要换。
        let tls_resolved = self.resolve_global_key(name).to_string();
        if self.relocatable && self.is_tls_global(&tls_resolved) {
            if self.float_in_st0(effective_ty) {
                // 同一前置：源操作数 → st(0)。
                self.emit_operand_to_st0(src_ty, 0);
                let width: u8 = match effective_ty {
                    Type::Float => 4,
                    Type::LongDouble => 10,
                    _ => 8,
                };
                self.emit_tls_rel_x87_store(&tls_resolved, width);
            } else {
                let is_binary128 = matches!(effective_ty, Type::Float128);
                let is_float = matches!(effective_ty, Type::Float);
                self.emit_tls_rel_sse(0, &tls_resolved, is_float, is_binary128, true);
            }
            return;
        }
        if self.float_in_st0(effective_ty) {
            // 源操作数 → st(0)（整数/f32/f64 经精确拓宽，long double 已在 st0）。
            self.emit_operand_to_st0(src_ty, 0);
            let (opcode, modrm) = match effective_ty {
                Type::Float => (0xD9u8, 0x1Du8),
                Type::LongDouble => (0xDBu8, 0x3Du8),
                _ => (0xDDu8, 0x1Du8),
            };
            let resolved = self.resolve_global_key(name).to_string();
            if self.relocatable && self.tls_global(&resolved) {
                self.emit_tls_x87(opcode, modrm, &resolved, 0);
                return;
            }
            if self.pic_needs_got(&resolved) {
                let width: u8 = match effective_ty {
                    Type::Float => 4,
                    Type::LongDouble => 10,
                    _ => 8,
                };
                self.emit_got_symbol_addr(11, &resolved);
                self.emit_global_seg(&resolved);
                self.emit_insn(&Insn::x87_mem(
                    crate::codegen::x86_64::opcode::X87Op::FstpMem { width },
                    11,
                    0,
                ));
                return;
            }
            self.emit_global_seg(&resolved);
            // 同上：先发射再按 `pos()-4` 取 disp32，不在发射前算绝对位置。
            self.emit_insn(&Insn::raw_bytes(&[opcode, modrm, 0, 0, 0, 0]));
            self.push_global_float_rel(self.pos() - 4, name);
            return;
        }
        let resolved = self.resolve_global_key(name).to_string();
        let (_, is_tls, _off) = self
            .globals_raw
            .get(&resolved)
            .map(|g| (g.size, g.is_tls, g.offset))
            .unwrap_or((8, false, 0));
        let tls_exec = is_tls && !self.relocatable;
        let is_float = matches!(effective_ty, Type::Float);
        if self.pic_needs_got(&resolved) {
            let width = if matches!(effective_ty, Type::Float128) {
                SimdWidth::PS
            } else if is_float {
                SimdWidth::SS
            } else {
                SimdWidth::SD
            };
            self.emit_got_symbol_addr(11, &resolved);
            self.emit_global_seg(&resolved);
            self.emit_insn(&Insn::simd_mov_mem_base(true, width, 0, 11, 0));
            return;
        }
        // binary128: 整 16 字节写回，必须无前缀的 movups（simd_mov_rip 仅
        // 支持 SS/SD，对其它 width 返回 None → 不能走那条路）。
        if matches!(effective_ty, Type::Float128) {
            self.emit_global_seg(&resolved);
            // movups [rip+disp32], xmm0：两字节 opcode `0F 11` 后紧跟 modrm
            // `05`（rip-rel），disp32 落在索引 3..6。disp_pos 必须在 emit_global_seg
            // **之后**测量，否则段前缀会把整条指令右移一字节、错位到 modrm 上。
            let before = self.pos();
            // 文本必须带符号名：`-S` 是对字节的反向渲染，重定位不在字节里，
            // 渲染器只能印占位符 `<sym>`（非法操作数）。
            self.emit_insn(
                &Insn::raw_bytes(&[0x0F, 0x11, 0x05, 0, 0, 0, 0])
                    .with_gas(format!("movups\t%xmm0, {}(%rip)", resolved)),
            );
            let disp_pos = before + 3;
            if tls_exec {
                self.pending_tls_rels.push((disp_pos, resolved.clone(), 0));
            } else {
                self.pending_data_rels.push((disp_pos, resolved.clone()));
            }
            return;
        }
        let width = if is_float { SimdWidth::SS } else { SimdWidth::SD };
        if self.relocatable && is_tls {
            self.emit_tls_simd_mov(true, is_float, 0, &resolved, 0);
            return;
        }
        self.emit_global_seg(&resolved);
        let mnem = if is_float { "movss" } else { "movsd" };
        self.emit_insn(
            &Insn::simd_mov_rip(true, width, 0)
                .with_gas(format!("{mnem}\t%xmm0, {}(%rip)", resolved)),
        );
        // 先发射再定位（理由见上面那几条）。
        let pos = self.pos() - 4;
        if tls_exec {
            self.pending_tls_rels.push((pos, resolved.clone(), 0));
        } else {
            self.pending_data_rels.push((pos, resolved.clone()));
        }
    }
    pub(crate) fn emit_global_float_store_from_xmm(&mut self, xmm: u8, name: &str, ty: &Type) {
        let resolved = self.resolve_global_key(name).to_string();
        let is_float = matches!(ty, Type::Float);
        // TLS（ET_REL）：`movs[sd] %fs:disp32`。
        if self.relocatable && self.is_tls_global(&resolved) {
            let is_binary128 = matches!(ty, Type::Float128);
            self.emit_tls_rel_sse(xmm, &resolved, is_float, is_binary128, true);
            return;
        }
        if self.pic_needs_got(&resolved) {
            let sw = if matches!(ty, Type::Float128) {
                SimdWidth::PS
            } else if is_float {
                SimdWidth::SS
            } else {
                SimdWidth::SD
            };
            self.emit_got_symbol_addr(11, &resolved);
            self.emit_global_seg(&resolved);
            self.emit_insn(&Insn::simd_mov_mem_base(true, sw, xmm, 11, 0));
            return;
        }
        let mut rex = 0u8;
        if xmm >= 8 {
            rex |= 0x04;
        }
        let modrm = 0x05 | ((xmm & 7) << 3);
        // binary128: 整 16 字节写回，必须无前缀的 movups（F2/F3 前缀会把
        // 指令窄成 movsd/movss，只写低 8/4 字节 → 上半垃圾）。
        if matches!(ty, Type::Float128) {
            let mut ins = Vec::new();
            if rex != 0 {
                ins.push(0x40 | rex);
            }
            ins.extend_from_slice(&[0x0F, 0x11, modrm, 0, 0, 0, 0]);
            self.emit_global_seg(&resolved);
            let before = self.pos();
            self.emit_insn(&Insn::raw_bytes(&ins));
            // 段前缀可能在本条之前发射，disp32 必须在发射之后定位。
            let disp_pos = before + ins.len() as u64 - 4;
            self.pending_data_rels.push((disp_pos, resolved));
            return;
        }
        let mut ins = Vec::new();
        // mandatory prefix 必须在 REX 之前
        if is_float {
            ins.push(0xF3);
        } else {
            ins.push(0xF2);
        }
        if rex != 0 {
            ins.push(0x40 | rex);
        }
        ins.extend_from_slice(&[0x0F, 0x11, modrm, 0, 0, 0, 0]);
        if self.relocatable && self.tls_global(&resolved) {
            self.emit_tls_simd_mov(true, is_float, xmm, &resolved, 0);
            return;
        }
        self.emit_global_seg(&resolved);
        // 先发射再取 disp32：发射入口可能在本条之前插入存出，预算位置会被推前。
        self.emit_insn(&Insn::raw_bytes(&ins));
        self.pending_data_rels.push((self.pos() - 4, resolved));
    }

    /// 全局标量浮点 lvalue → 指定 xmm（inline asm xmm 约束输入）。
    /// long double：RIP fldt → 栈 scratch fstpt → 按 xmm 宽度
    /// fld/fstp 单步舍入 → movss/movsd；f32/f64 直接 RIP movss/movsd。
    /// 旧写法对 long double 发 RIP movsd/movq，读低 8 字节当 double。
    pub(crate) fn emit_global_float_to_xmm_typed(&mut self, xmm: u8, name: &str, ty: &Type) {
        let effective_ty = if let Type::Imaginary(ref inner) = ty {
            &inner.base
        } else {
            ty
        };
        if self.float_in_st0(effective_ty) {
            self.emit_insn(&Insn::sub_rsp_imm(16)); // sub rsp,16
                                                    // fld tbyte [rip+x]
            let (opcode, modrm) = match effective_ty {
                Type::Float => (0xD9u8, 0x05u8),
                Type::LongDouble => (0xDBu8, 0x2Du8),
                _ => (0xDDu8, 0x05u8),
            };
            let resolved = self.resolve_global_key(name).to_string();
            if self.relocatable && self.tls_global(&resolved) {
                self.emit_tls_x87(opcode, modrm, &resolved, 0);
                self.emit_x87_fstp_at(4, 0, effective_ty); // fstp tbyte [rsp]
                let sw = if matches!(effective_ty, Type::Float) {
                    crate::codegen::x86_64::opcode::SimdWidth::SS
                } else {
                    crate::codegen::x86_64::opcode::SimdWidth::SD
                };
                self.emit_insn(&Insn::simd_mov_mem_base(false, sw, xmm, 4, 0));
                self.emit_insn(&Insn::add_rsp_imm(16));
                return;
            }
            if self.pic_needs_got(&resolved) {
                let width: u8 = match effective_ty {
                    Type::Float => 4,
                    Type::LongDouble => 10,
                    _ => 8,
                };
                self.emit_got_symbol_addr(11, &resolved);
                self.emit_global_seg(&resolved);
                self.emit_insn(&Insn::x87_mem(
                    crate::codegen::x86_64::opcode::X87Op::FldMem { width },
                    11,
                    0,
                ));
            } else {
                self.emit_global_seg(&resolved);
                // 先发射再取 disp32（发射入口可能在本条之前插存出，预算位置会被推前）。
                self.emit_insn(&Insn::raw_bytes(&[opcode, modrm, 0, 0, 0, 0]));
                self.push_global_float_rel(self.pos() - 4, name);
            }
            self.emit_x87_fstp_at(4, 0, effective_ty); // fstp tbyte [rsp]
            let is_float = matches!(effective_ty, Type::Float);
            let swidth = if is_float {
                crate::codegen::x86_64::opcode::SimdWidth::SS
            } else {
                crate::codegen::x86_64::opcode::SimdWidth::SD
            };
            // movss/movsd xmm, [rsp] via typed constructor.
            self.emit_insn(&Insn::simd_mov_mem_base(false, swidth, xmm, 4, 0));
            self.emit_insn(&Insn::add_rsp_imm(16)); // add rsp,16
            return;
        }
        self.emit_global_float_load_to_xmm(xmm, name, ty);
    }

    /// xmm（f32/f64）→ 全局 long double lvalue（inline asm xmm 约束
    /// 写回）：栈 scratch mov → fld 拓宽 → RIP fstpt。
    /// 旧写法发 RIP movsd，把 f64 位型写进 80-bit 对象（读回 -nan）。
    pub(crate) fn emit_xmm_to_global_float_typed(
        &mut self,
        xmm: u8,
        name: &str,
        src_ty: &Type,
        dst_ty: &Type,
    ) {
        let effective_dst = if let Type::Imaginary(ref inner) = dst_ty {
            &inner.base
        } else {
            dst_ty
        };
        let effective_src = if let Type::Imaginary(ref inner) = src_ty {
            &inner.base
        } else {
            src_ty
        };
        debug_assert!(self.float_in_st0(effective_dst));
        self.emit_insn(&Insn::sub_rsp_imm(16)); // sub rsp,16
        let swidth = if matches!(effective_src, Type::Float) {
            crate::codegen::x86_64::opcode::SimdWidth::SS
        } else {
            crate::codegen::x86_64::opcode::SimdWidth::SD
        };
        // movss/movsd [rsp], xmm via typed constructor.
        self.emit_insn(&Insn::simd_mov_mem_base(true, swidth, xmm, 4, 0));
        self.emit_x87_fld_at(4, 0, effective_src); // fld [rsp]
        let (opcode, modrm) = match effective_dst {
            Type::Float => (0xD9u8, 0x1Du8),
            Type::LongDouble => (0xDBu8, 0x3Du8),
            _ => (0xDDu8, 0x1Du8),
        };
        let resolved = self.resolve_global_key(name).to_string();
        if self.relocatable && self.tls_global(&resolved) {
            self.emit_tls_x87(opcode, modrm, &resolved, 0);
            self.emit_insn(&Insn::add_rsp_imm(16));
            return;
        }
        if self.pic_needs_got(&resolved) {
            let width: u8 = match effective_dst {
                Type::Float => 4,
                Type::LongDouble => 10,
                _ => 8,
            };
            self.emit_got_symbol_addr(11, &resolved);
            self.emit_global_seg(&resolved);
            self.emit_insn(&Insn::x87_mem(
                crate::codegen::x86_64::opcode::X87Op::FstpMem { width },
                11,
                0,
            ));
            self.emit_insn(&Insn::add_rsp_imm(16));
            return;
        }
        self.emit_global_seg(&resolved);
        // 同上：先发射再按 `pos()-4` 取 disp32。
        self.emit_insn(&Insn::raw_bytes(&[opcode, modrm, 0, 0, 0, 0])); // fstp [rip+x]
        self.push_global_float_rel(self.pos() - 4, name);
        self.emit_insn(&Insn::add_rsp_imm(16)); // add rsp,16
    }

    pub(crate) fn emit_ident_base_addr(&mut self, name: &str, arr_ty: &Type, dst: u8) {
        // 嵌套函数 upvar 数组/VLA: 对象在定义父帧中。VLA/VM struct 的
        // 父帧 [off] 是元数据槽, 槽内容才是数据基址 (二次加载);
        // 普通数组/向量的父帧+off 即数据地址 (921017-1: 嵌套函数
        // g 读外层 VLA a, 无此分支会懒分配本帧垃圾槽)。
        if self.current_func_is_nested && self.upvar_offsets.contains_key(name) {
            let parent_off = self.upvar_offsets.get(name).copied().unwrap_or(0);
            let intermediates: Vec<i64> = self
                .upvar_intermediate_offsets
                .get(name)
                .cloned()
                .unwrap_or_default();
            // 走到起源帧
            self.load_stack(dst, self.static_chain_offset);
            for &ioff in &intermediates {
                if Self::fits_disp32(ioff) {
                    // mov dst,[dst+ioff] via typed constructor
                    // (self-relative load, base==dst, disp32).
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                        ioff as i32,
                    ));
                } else {
                    self.mov_imm(10, ioff as i128);
                    // lea r11, [r11+r10] — typed Lea SIB.
                    let insn = Insn::new(
                        X86_64Opcode::Lea {
                            dst: Operand::Reg(11, crate::codegen::shared::asm_operand::Width::B64),
                            mem: MemOperand {
                                disp: 0,
                                base: Some(11),
                                index: Some((10, 1)),
                                seg: None,
                            },
                            rip_relative: false,
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::raw_bytes(&[0x4F, 0x8D, 0x1C, 0xD3]));
                        // 兜底
                    }
                }
            }
            if Self::type_has_vla(arr_ty) {
                // VLA: 起源帧[off] 是元数据槽, 槽内容是数据基址 (二次加载)
                // 指令: mov dst, [dst + parent_off]  (dst 已指向起源帧)
                // modrm: mod=10(disp32), reg=dst, rm=dst
                // 原 bug 用 0x03 (mod=00, rm=rbx) 导致 mov (%rbx), dst +
                // 垃圾字节被后续指令流误解析 → SIGILL.
                if Self::fits_disp32(parent_off) {
                    // mov dst,[dst+parent_off] via typed constructor
                    // (self-relative load, mod=10 disp32).
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                        parent_off as i32,
                    ));
                } else {
                    self.mov_imm(10, parent_off as i128);
                    // lea dst, [dst + r10] via typed Lea SIB.
                    // REX.WXB=0x4F, modrm=0x1C, sib=0xD0|(dst&7) (index=r10, base=dst).
                    let insn = Insn::new(
                        X86_64Opcode::Lea {
                            dst: Operand::Reg(dst, crate::codegen::shared::asm_operand::Width::B64),
                            mem: MemOperand {
                                disp: 0,
                                base: Some(dst),
                                index: Some((10, 1)),
                                seg: None,
                            },
                            rip_relative: false,
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::raw_bytes(&[0x4D, 0x8D, 0x1C, 0xD0 | (dst & 7)]));
                        // 兜底
                    }
                    // mov dst, [dst] via typed MovRm (mod=00, no disp).
                    // 与原手写 [rex, 0x8B, (dst&7)] 逐字节等价.
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        dst,
                        dst,
                        0,
                    ));
                }
            } else {
                // 普通数组/向量: 起源帧 + parent_off 即数据地址
                if parent_off != 0 {
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, dst, parent_off));
                }
            }
            return;
        }
        if self.vla_offsets.contains_key(name) {
            // VLA: 基址存储在变量栈槽中
            let off = self.var_offset(name);
            self.load_stack(dst, off);
        } else if matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _)) {
            // 数组/向量: 取地址 (不加载)
            let resolved_key = self.resolve_global_key(name).to_string();
            if self.globals_raw.contains_key(&resolved_key) && !self.is_local_name(name) {
                self.emit_global_addr(dst, &resolved_key);
            } else {
                let off = self.var_offset(name);
                self.emit_lea_r13(dst, off);
            }
        } else {
            // 指针/标量: 加载值 (但全局数组衰减需用 LEA)
            let resolved_key = self.resolve_global_key(name).to_string();
            let is_global_array = self
                .globals_raw
                .get(&resolved_key)
                .is_some_and(|g| matches!(g.ty, Type::Array(_, _) | Type::Vector(_, _)));
            if is_global_array && !self.is_local_name(name) {
                // 全局数组衰减: 取地址而非加载
                self.emit_global_addr(dst, &resolved_key);
            } else if self.is_global_not_local(name) {
                // 全局指针/标量: 加载值
                self.emit_global_load(dst, &resolved_key);
            } else {
                // 局部变量: 从家读取（物理寄存器家 / spill 槽 / 栈槽三态统一由
                // `mov_from_stack` 按名字翻译；裸 `load_stack(var_offset)` 只认识栈槽，
                // 绑了寄存器的指针会在下标基址处读到从未写入的帧槽）。
                self.mov_from_stack(dst, name);
            }
        }
    }
    pub(crate) fn emit_index_scale(&mut self, es: i32, arr: &Expr, elem_ty: &Type, idx: &Expr) {
        // `DCC_INT32`：下标是 4 字节有符号时，寄存器里只有低 32 位是规范形态
        // （32 位生产者的写会把高 32 位清零）。而这里紧接着把 `rcx` 当 64 位索引
        // 加/乘到基址上，必须先符号扩展，否则负数下标变成 0x00000000FFFFFFxx
        // （sqlite `yy_reduce` 的 `yymsp[yysize]`、yysize=-2 时直接 GPF）。
        if crate::codegen::x86_64::emit::expr::int32_model() {
            let it = idx.ty();
            if it.size() == 4 && Self::is_signed_int(&it) {
                self.emit_insn(
                    &Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        1,
                    )
                    .with_gas("movsxd %ecx, %rcx".to_string()),
                );
            }
        }
        // Ptr(VM struct) 索引: 元素大小是运行时值 (sizeof 语义), 不能用
        // 编译期 size() 回退值; es==1 早退前先判定, 避免回退值 1 漏乘
        if matches!(elem_ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _))
            && elem_ty.has_vla()
        {
            if let Some(slot) = self.vm_size_slot(elem_ty) {
                self.emit_mov_mem_r13(2, slot);
                self.emit_insn(&Insn::imul_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    2, // rcx, rdx
                ));
            } else {
                self.gen_sizeof_runtime(elem_ty, 11);
                // imul rcx, r11
                self.emit_insn(&Insn::imul_rm_reg(
                    crate::codegen::shared::asm_operand::Width::B64,
                    1,
                    11, // rcx, r11
                ));
            }
            return;
        }
        if es == 1 {
            return;
        }
        if let Some(slot) = self.vla_runtime_stride_slot(arr, elem_ty) {
            // mov rdx, [r13+slot]; imul rcx, rdx
            self.emit_mov_mem_r13(2, slot);
            self.emit_insn(&Insn::imul_rm_reg(
                crate::codegen::shared::asm_operand::Width::B64,
                1,
                2, // rcx, rdx
            ));
        } else {
            // imul rcx, rcx, imm32 via typed constructor.
            self.emit_insn(&Insn::imul_rm_reg_imm32_b64(1, es));
        }
    }
    pub(crate) fn emit_load_global_indexed(
        &mut self,
        dst_gp: u8,
        idx_reg: u8,
        global: &str,
        elem_size: u8,
        elem_ty: &Type,
    ) {
        // 符号本体带段限定（`__seg_gs int arr[4];` 的 `arr[i]`）：前缀只能贴在**真正做
        // 内存访问**的那一笔上（上面的 LEA 不算访问，贴了是空操作）。本函数是「全局数组
        // 下标」这一族的单一入口，所以在此处统一处理，而不是回到各个调用点分支。
        let seg = self.global_seg_prefix(global);
        // 基址号：这张表要是已经被本函数常驻进 `%rbp`，那条 lea 就不必再发，
        // 下面每一笔变址访问的基座跟着换成 5。其余情形（没常驻、或常驻的是另一张表）逐字节
        // 维持原形状：`lea` 进 `%r11`（帧寻址 scratch）+ 以 11 为基的变址访问。
        let hoisted_base = self.disptab_base_reg_sym.as_deref() == Some(global);
        let base: u8 = if hoisted_base { 5 } else { 11 };
        // 报障用（`DCC_DUMP_JT=1`，只读一次 env）：这一条是「全局数组下标」族的单一入口，
        // 基址号选 5 还是 11 全看这个比较；把它和站点自己的符号一起打出来。
        if Self::dump_jt_enabled() {
            eprintln!(
                "JT-LOAD| fn={} global={} hoisted={:?} base={} lea={}",
                self.current_func_name, global, self.disptab_base_reg_sym, base, !hoisted_base
            );
        }
        // lea r11, [rip + disp32] (RIP-relative, 链接时修补 PC 相对位移)
        // typed Lea RIP-relative (encoder 字节: 4C 8D 1D disp32).
        // 参考 emit_global_addr (instructions.rs:1380) 的做法: 必须在此显式挂 gas_text,
        // 否则反汇编回填会用 op.render() 兜底, 而 render() 在 rip_relative=true && disp=0
        // 时只输出 "leaq 0, %r11", 丢失用户原文里的 `idx(%rip)` 符号引用.
        // `D795`：TLS 数组的下标访问也先过 local-exec 取址（`movq %fs:0` + `addq $x@tpoff`），
        // 后面 `(%r11, idx, scale)` 那一族照常 —— 只有取址这一笔换形。
        if self.relocatable && self.tls_global(global) {
            self.emit_tls_addr(11, global);
        } else if !hoisted_base {
            if self.pic_needs_got(global) {
                self.emit_got_symbol_addr(11, global);
            } else {
                let lea_pos = self.pos();
                let mut lea_insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::Lea {
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            11,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        mem: crate::codegen::x86_64::opcode::MemOperand {
                            disp: 0,
                            base: None,
                            index: None,
                            seg: None,
                        },
                        rip_relative: true,
                    },
                    &[],
                );
                lea_insn.gas_text = Some(format!("lea {global}(%rip), %r11"));
                self.emit_insn(&lea_insn);
                self.pending_data_rels
                    .push((lea_pos + 3, global.to_string()));
            }
        }
        let is_float = matches!(elem_ty, Type::Float);
        let is_double = matches!(elem_ty, Type::Double | Type::LongDouble);
        if matches!(elem_ty, Type::Float | Type::Double | Type::LongDouble)
            && self.float_in_st0(elem_ty)
        {
            // long double（及 -mno-sse 下的全部浮点）：`fld tbyte [r11 + idx*scale]`。
            // 旧写法对 LongDouble 发 movsd，只拿到低 8 字节。
            // 16 字节元素无法用 SIB scale 表达（最大 8），先把索引乘成字节偏移。
            use crate::codegen::x86_64::opcode::X87Op;
            let x87_op = match elem_ty {
                Type::Float => X87Op::FldMem { width: 4 },
                Type::LongDouble => X87Op::FldMem { width: 10 },
                _ => X87Op::FldMem { width: 8 },
            };
            let sib_scale: u8 = if elem_size == 16 {
                // imul idx, idx, 16 via typed imul_rm_reg_imm32_b64.
                self.emit_insn(&Insn::imul_rm_reg_imm32_b64(idx_reg, 16));
                1 // 已经 imul 过, 这里 scale=1 (字节偏移)
            } else {
                // 与上面 scale (log2) 对应: 2->2, 4->4, 8->8, else->1.
                match elem_size {
                    2 => 2,
                    4 => 4,
                    8 => 8,
                    _ => 1,
                }
            };
            self.emit_seg(seg);
            self.emit_insn(&Insn::x87_mem_sib(x87_op, base, idx_reg, sib_scale))
                .expect("typed-opcode: x87_mem_sib");
        } else if is_float {
            // movss xmm0, [r11 + idx*scale] via typed simd_mov_mem_base_sib.
            // elem_size_to_sib_scale: 2->2,4->4,8->8,else->1 (与上面 sib_scale 一致).
            let sib_scale: u8 = match elem_size {
                2 => 2,
                4 => 4,
                8 => 8,
                _ => 1,
            };
            self.emit_seg(seg);
            self.emit_insn(&Insn::simd_mov_mem_base_sib(
                false,
                crate::codegen::x86_64::opcode::SimdWidth::SS,
                0,
                base,
                idx_reg,
                sib_scale,
            ))
            .expect("typed-opcode: simd_mov_mem_base_sib");
        } else if is_double {
            // movsd xmm0, [r11 + idx*scale] via typed simd_mov_mem_base_sib.
            let sib_scale: u8 = match elem_size {
                2 => 2,
                4 => 4,
                8 => 8,
                _ => 1,
            };
            self.emit_seg(seg);
            self.emit_insn(&Insn::simd_mov_mem_base_sib(
                false,
                crate::codegen::x86_64::opcode::SimdWidth::SD,
                0,
                base,
                idx_reg,
                sib_scale,
            ))
            .expect("typed-opcode: simd_mov_mem_base_sib");
        } else {
            // 按 elem_size 和符号性选加载指令:
            // signed: movsbq/movswq/movsxd (符号扩展)
            // unsigned: movzbq/movzwq/mov (零扩展)
            // 收敛到 typed mov_ext_mem_sib / mov_rm_mem_sib.
            // base=r11(11), index=idx_reg, scale = elem_size (真实乘数 1/2/4/8).
            // elem_size==16 时上面已经 imul idx,idx,16, 这里用 scale=1 (字节偏移).
            use crate::codegen::shared::asm_operand::Width::*;
            let is_signed = Self::is_signed_int(elem_ty);
            let sib_scale: u8 = match elem_size {
                2 => 2,
                4 => 4,
                8 => 8,
                _ => 1,
            };
            self.emit_seg(seg);
            match (is_signed, elem_size) {
                (true, 1) => {
                    self.emit_insn(&Insn::mov_ext_mem_sib(
                        true, B8, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_ext_mem_sib");
                },
                (true, 2) => {
                    self.emit_insn(&Insn::mov_ext_mem_sib(
                        true, B16, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_ext_mem_sib");
                },
                (true, 4) => {
                    self.emit_insn(&Insn::mov_ext_mem_sib(
                        true, B32, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_ext_mem_sib");
                },
                (true, _) => {
                    self.emit_insn(&Insn::mov_rm_mem_sib(
                        true, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_rm_mem_sib");
                },
                (false, 1) => {
                    self.emit_insn(&Insn::mov_ext_mem_sib(
                        false, B8, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_ext_mem_sib");
                },
                (false, 2) => {
                    self.emit_insn(&Insn::mov_ext_mem_sib(
                        false, B16, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_ext_mem_sib");
                },
                (false, 8) => {
                    self.emit_insn(&Insn::mov_rm_mem_sib(
                        true, B64, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_rm_mem_sib");
                },
                (false, _) => {
                    self.emit_insn(&Insn::mov_rm_mem_sib(
                        true, B32, dst_gp, base, idx_reg, sib_scale,
                    ))
                    .expect("typed-opcode: mov_rm_mem_sib");
                },
            }
        }
    }
    pub(crate) fn emit_load_mem_typed_disp(&mut self, size: usize, ty: &Type, disp: i64) {
        // 收敛到 typed 构造器. 基址恒为 rax (调用方约定);
        // ModRM mod/disp 由 encode() 自动处理 (disp=0 → mod=00; disp8 → mod=01; disp32 → mod=10).
        let disp_i32 = disp as i32;
        match ty {
            Type::Float | Type::Double | Type::LongDouble => {
                // long double 走 `fld tbyte`（见 emit_load_scalar_float_at），
                // 旧写法把 LongDouble 归入 movsd 分支依赖"高 8 字节为 0"的旧不变量。
                if self.float_in_st0(ty) {
                    let width: u8 = match ty {
                        Type::Float => 4,
                        Type::LongDouble => 10,
                        _ => 8,
                    };
                    self.emit_insn(&Insn::x87_mem(
                        crate::codegen::x86_64::opcode::X87Op::FldMem { width },
                        0,
                        disp_i32,
                    ));
                } else {
                    let swidth = if matches!(ty, Type::Float) {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    // movss/movsd xmm0, [rax+disp]
                    self.emit_insn(&Insn::simd_mov_mem_base(false, swidth, 0, 0, disp_i32));
                }
            },
            _ => {
                // __int128 必须先取高 64 位到 rdx、再取低 64 位到 rax（否则 rax 被
                // 覆盖后 `8(%rax)` 读的是别的地址）。`emit_load_mem` 的 16 分支
                // 已有这套顺序，但带 disp 的同族先前漏了，导致 `DCC_CONST_DISP_LOAD`
                // 一开就把 int128 向量广播读成垃圾（实测 rc=3，应为 0）。
                if size == 16 {
                    let hi = disp_i32.checked_add(8).expect("disp32+8 must fit");
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        2,
                        0,
                        hi,
                    ));
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        0,
                        disp_i32,
                    ));
                    return;
                }
                let signed4 = Self::is_signed_int(ty);
                if size < 8 && signed4 {
                    match size {
                        1 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                true,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                disp_i32,
                            ))
                            .expect("typed-opcode: mov_ext_mem");
                        },
                        2 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                true,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                disp_i32,
                            ))
                            .expect("typed-opcode: mov_ext_mem");
                        },
                        _ => {
                            if size == 4 && crate::codegen::x86_64::emit::expr::int32_model() {
                                // `DCC_INT32`：32 位有符号载入给出规范形态，不再 movsxd。
                                self.emit_insn(&Insn::mov_rm_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    0,
                                    0,
                                    disp_i32,
                                ));
                            } else {
                                self.emit_insn(&Insn::mov_ext_mem(
                                    true,
                                    crate::codegen::shared::asm_operand::Width::B32,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                    0,
                                    0,
                                    disp_i32,
                                ))
                                .expect("typed-opcode: mov_ext_mem");
                            }
                        },
                    }
                } else {
                    match size {
                        1 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                disp_i32,
                            ))
                            .expect("typed-opcode: mov_ext_mem");
                        },
                        2 => {
                            self.emit_insn(&Insn::mov_ext_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B16,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                0,
                                disp_i32,
                            ))
                            .expect("typed-opcode: mov_ext_mem");
                        },
                        _ => {
                            // 4 字节: B32 load (无 REX.W); 8 字节: B64 load.
                            let w = if size == 4 {
                                crate::codegen::shared::asm_operand::Width::B32
                            } else {
                                crate::codegen::shared::asm_operand::Width::B64
                            };
                            self.emit_insn(&Insn::mov_rm_mem(true, w, 0, 0, disp_i32));
                        },
                    }
                }
            },
        }
    }
    pub(crate) fn emit_load_mem_typed_seg(&mut self, size: usize, ty: &Type, seg_prefix: u8) {
        self.emit_insn(&Insn::seg_prefix(seg_prefix));
        self.emit_load_mem_typed(size, ty);
    }
    /// 段限定（`__seg_gs`/`__seg_fs`）目标上的聚合拷贝：`rsi` = 源，`rdi` = 目标。
    ///
    /// 为什么不能沿用 `rep movsb`：64 位模式下字符串指令的段前缀被 CPU 忽略，
    /// 所以上面挂一枚 `65` 的 `rep movsb` **等于写到非段内存** —— 不报错、不改字节，
    /// 只是写错地方（旧实现把前缀发在 `cld` 前面，连“给 movsb 用”都说不上）。
    /// gcc 同一形状发的是带前缀的普通存取（`movaps %xmm0,%gs:(%rdi)` 等）。
    ///
    /// 这里按 8/4/2/1 字节展开搬运，**每一笔落点单独带前缀**（前缀只作用下一条指令）。
    /// 尺寸是编译期常量（VLA + 段限定的聚合不在本路径：上面 `size()` 对 VLA 不可信）。
    pub(crate) fn copy_agg_to_seg(&mut self, size: usize, seg: u8) {
        // rax 在本路径上是存活值（聚合赋值的地址/值约定），当暂存器用前先压后复。
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                op: crate::codegen::x86_64::opcode::StackOp::Push,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
            },
            &[],
        )); // push rax
            // 一笔「读 [rsi+off] 的 w 字节」：rax 作暂存（源侧是通用地址空间，不需前缀）
            // 收敛到 typed mov_rm_mem (base=rsi=6, reg=rax=0).
        macro_rules! load_at {
            ($w:expr, $off:expr) => {{
                let off_i32: i32 = $off as i32;
                match $w {
                    8 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            6,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    4 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            6,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    2 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B16,
                            0,
                            6,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    _ => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            true,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            6,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                }
            }};
        }
        // 一笔「写 al/rax 到 seg:[rdi+off]」—— 前缀逐笔发，不共享
        macro_rules! store_at {
            ($w:expr, $off:expr) => {{
                let off_i32: i32 = $off as i32;
                self.emit_insn(&Insn::seg_prefix(seg));
                match $w {
                    8 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            7,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    4 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B32,
                            0,
                            7,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    2 => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B16,
                            0,
                            7,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                    _ => {
                        self.emit_insn(&Insn::mov_rm_mem(
                            false,
                            crate::codegen::shared::asm_operand::Width::B8,
                            0,
                            7,
                            off_i32,
                        ))
                        .expect("typed-opcode: mov_rm_mem");
                    },
                }
            }};
        }
        let mut off = 0usize;
        while size - off >= 8 {
            load_at!(8, off);
            store_at!(8, off);
            off += 8;
        }
        for w in [4usize, 2, 1] {
            if size - off >= w {
                load_at!(w, off);
                store_at!(w, off);
                off += w;
            }
        }
        self.emit_insn(&Insn::new(
            crate::codegen::x86_64::opcode::X86_64Opcode::Stack {
                op: crate::codegen::x86_64::opcode::StackOp::Pop,
                width: crate::codegen::shared::asm_operand::Width::B64,
                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                    0,
                    crate::codegen::shared::asm_operand::Width::B64,
                ),
            },
            &[],
        )); // pop rax
    }
    /// 尺寸只有运行期才能定（VLA 聚合）且目标带段时的逐字节搬运：
    /// `rsi` = 源、`rdi` = 目标、`rcx` = 己计好的字节数（与 `rep movsb` 同一约定）。
    /// 循环体定长，所以 `jnz` 的反向位移是编译期常量：不能拿运行期长度算。
    pub(crate) fn copy_bytes_to_seg_runtime(&mut self, seg: u8) {
        // 位移算术（循环体定长 16 字节）：
        //   0: 48 85 C9  test rcx,rcx
        //   3: 74 10     jz   +16  （跳到 jnz 之后，即 21）
        //   5: 8A 06     mov  al,[rsi]
        //   7: <seg> 88 07  mov  seg:[rdi],al
        //  10: 48 FF C6  inc  rsi
        //  13: 48 FF C7  inc  rdi
        //  16: 48 FF C9  dec  rcx
        //  19: 75 F0     jnz  -16  （回到 5）
        // test rcx, rcx: alu_rm_reg_reg(B64, Test, dst=1, src=1)
        self.emit_insn(&Insn::test_rm_reg(crate::codegen::shared::asm_operand::Width::B64, 1, 1));
        self.emit_insn(&Insn::short_jump_rel8(0x74, 0x10)); // jz +16
                                                            // mov al, [rsi] (B8 load: 8A /r, no REX needed since al/rsi < 8)
        self.emit_insn(&Insn::mov_rm_mem(
            true,
            crate::codegen::shared::asm_operand::Width::B8,
            0,
            6,
            0,
        ));
        self.emit_insn(&Insn::seg_prefix(seg)); // seg prefix
                                                // mov seg:[rdi], al (B8 store: 88 /r)
        self.emit_insn(&Insn::mov_rm_mem(
            false,
            crate::codegen::shared::asm_operand::Width::B8,
            0,
            7,
            0,
        ));
        // inc rsi/rdi + dec rcx via UnaryRm typed opcode.
        self.emit_insn(&Insn::unary_rm_reg(
            crate::codegen::x86_64::opcode::UnaryOp::Inc,
            crate::codegen::shared::asm_operand::Width::B64,
            6,
        ));
        self.emit_insn(&Insn::unary_rm_reg(
            crate::codegen::x86_64::opcode::UnaryOp::Inc,
            crate::codegen::shared::asm_operand::Width::B64,
            7,
        ));
        self.emit_insn(&Insn::unary_rm_reg(
            crate::codegen::x86_64::opcode::UnaryOp::Dec,
            crate::codegen::shared::asm_operand::Width::B64,
            1,
        ));
        self.emit_insn(&Insn::short_jump_rel8(0x75, -16)); // jnz -> 回到 mov al,[rsi]
    }
    pub(crate) fn emit_store_rsp0(&mut self, inner_sz: i64) {
        match inner_sz {
            8 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                ))
                .expect("typed-opcode: new");
            },
            4 => {
                self.emit_insn(&Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                        rip_relative: false,
                        width: crate::codegen::shared::asm_operand::Width::B32,
                        dst: crate::codegen::x86_64::opcode::Operand::Mem(
                            crate::codegen::x86_64::opcode::MemOperand {
                                disp: 0,
                                base: Some(4),
                                index: None,
                                seg: None,
                            },
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B32,
                        ),
                    },
                    &[],
                ))
                .expect("typed-opcode: new");
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    4,
                    0,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
            _ => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    4,
                    0,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
        }
    }
    pub(crate) fn emit_store_rspi(&mut self, inner_sz: i64) {
        match inner_sz {
            8 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B64,
                    0,
                    4,
                    inner_sz as i32,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
            4 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B32,
                    0,
                    4,
                    inner_sz as i32,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
            2 => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B16,
                    0,
                    4,
                    inner_sz as i32,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
            _ => {
                self.emit_insn(&Insn::mov_rm_mem(
                    false,
                    crate::codegen::shared::asm_operand::Width::B8,
                    0,
                    4,
                    inner_sz as i32,
                ))
                .expect("typed-opcode: mov_rm_mem");
            },
        }
    }
    pub(crate) fn lookup_global_info(&self, source_name: &str) -> Option<&GlobalVar> {
        let key = self.resolve_global_key(source_name);
        self.globals_raw.get(key)
    }
    /// `DCC_CONST_DISP_LOAD`：常量下标偏移折进 load 的 disp（默认开）。
    /// 关掉后产物逐字节不变；这是「错误形态」而不是新语义。A/B 与四档对拍
    /// 已跑完（`DCC_CONST_DISP_LOAD=0` 可退回旧的 `add` 形态）。
    fn const_disp_load_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("DCC_CONST_DISP_LOAD")
                .map(|v| v != "0")
                .unwrap_or(true)
        })
    }

    /// `DCC_DEST_LOAD`：地址已经落在目的号里时，直接 `mov dst, [dst+disp]`（默认开）。
    ///
    /// 旧路径把同一件事拆成三条：`mov rax,dst` + `mov dst,[rax+disp]` + `mov dst,rax`
    /// —— 地址与结果硬挤在 `%rax` 上。x86 的基址在写目的**之前**取，同号成立，
    /// 所以一条就够。这是「求值基址复用」在访存点上的那一半：不把地址搬进
    /// `%rax`，也就不需要把它搬回来（`CONST_DISP_LOAD` 折入的位移也由这条 load 带走）。
    ///
    /// 关掉时产物逐字节不变（`DCC_DEST_LOAD=0`）。
    fn dest_load_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("DCC_DEST_LOAD")
                .map(|v| v != "0")
                .unwrap_or(true)
        })
    }

    /// `DCC_DEST_BASE`：基址是**物理寄存器家**时，常量位移直接并进 load 的 disp
    /// （`mov dst, [home+disp]`），不再把基址搬进 `%rax`（默认开）。
    ///
    /// 这是「求值基址复用」的另一半：`p[i]` / `p->f` 的旧形状是
    /// `mov dst,home` + `add dst,off` + `mov rax,dst` + `mov dst,[rax]` +
    /// `mov dst,rax`，而 home 里本来就握着那个指针，一条 `mov dst,[home+disp]` 就够。
    ///
    /// 只收 `AddressBase::HomeLoad`：栈槽家要先 `mov dst,[r13+off]` 才能拿到指针，
    /// 那就没有可复用的基址号了（`[mem+mem]` 在 x86 上不存在）。
    fn dest_base_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("DCC_DEST_BASE")
                .map(|v| v != "0")
                .unwrap_or(true)
        })
    }

    /// `DCC_SIB_LOAD`：单运行时下标的标量装载直接发 `[base + rcx*scale + disp]`
    /// （默认开；`0` 关，用于 A/B）。
    ///
    /// x86 只有 1/2/4/8 四档 scale，所以 24 字节的 `Mem`、12 字节的结构体等仍要
    /// `imul`；收的是 `int[]` / 指针数组 / `char[]` 这类主力形状。
    fn sib_load_enabled() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("DCC_SIB_LOAD")
                .map(|v| v != "0")
                .unwrap_or(true)
        })
    }

    /// 单运行时下标的 SIB 标量装载：`a[i]` / `p->arr[i]`（元素宽 1/2/4/8）直接发
    /// `mov dst, [base + rcx*scale + addend]`，取代
    /// `movslq; imul $s; add %rcx,%rax; mov (%rax)` 的地址链。
    ///
    /// 只在**所有判据都成立之后**才发字节；判据里含 `ComputedAddr` 基座（可能是一次
    /// 带副作用的调用），所以一旦开闸就必须走到装载成功，不能中途退回重算。
    ///
    /// 基址固定用 `%rax`、索引固定用 `%rcx`：`rhs_only_writes_stage` 的「只写自己的
    /// 落点」正是按「左值停在 %rax」这一场景验证的（见其注释里的 `_Bool`/指针相减
    /// 反例），换别的基址号没有同等证据。结果不在 `dst` 时按通用路径的同一约定补
    /// 一条 `mov dst,%rax`，仍比 `imul`+`add` 少一条。
    fn try_sib_load(
        &mut self,
        desc: &crate::semantics::AddressDescriptor,
        original_expr: &Expr,
        dst: u8,
    ) -> bool {
        use crate::semantics::ByteOffset;
        if !Self::sib_load_enabled() || !Self::sib_base_ok(&desc.base) {
            return false;
        }
        let ByteOffset::Runtime { terms, addend } = &desc.offset else {
            return false;
        };
        let [term] = terms.as_slice() else {
            return false;
        };
        if !matches!(term.stride, 1 | 2 | 4 | 8) {
            return false;
        }
        if *addend < i32::MIN as i64 || *addend > i32::MAX as i64 {
            return false;
        }
        let elem_ty = original_expr.ty();
        if !Self::stage_scalar_ty(&elem_ty) {
            return false;
        }
        if !matches!(desc.element_info.size, 1 | 2 | 4 | 8) {
            return false;
        }
        if self.lvalue_seg_prefix(original_expr).is_some() {
            return false;
        }
        if !Self::rhs_only_writes_stage(&term.index) {
            return false;
        }
        // —— 判据已全部成立，以下不再退回 ——
        if !self.emit_addr_base(&desc.base, original_expr, 0) {
            return false;
        }
        self.gen_expr(&term.index, 1); // rcx = 索引
        {
            let it = term.index.ty();
            if crate::codegen::x86_64::emit::expr::int32_model()
                && it.size() == 4
                && Self::is_signed_int(&it)
            {
                // 与 `emit_address_descriptor_with_index` 同一条规范：int32 值模型下
                // 4 字节有符号下标只有低 32 位规范，作为 64 位 SIB 索引前必须符号扩展。
                self.emit_insn(
                    &Insn::mov_ext(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        crate::codegen::shared::asm_operand::Width::B64,
                        1,
                        1,
                    )
                    .with_gas("movsxd %ecx, %rcx".to_string()),
                );
            }
        }
        if !self.emit_load_mem_typed_at_sib(
            desc.element_info.size,
            &elem_ty,
            0,
            1,
            term.stride as u8,
            *addend as i32,
            0,
        ) {
            return false;
        }
        if dst != 0 {
            self.mov(dst, 0);
        }
        if std::env::var_os("DCC_SIB_LOAD_TRACE").is_some() {
            eprintln!(
                "[sib] {} size={} stride={} addend={} dst={}",
                self.current_func_name, desc.element_info.size, term.stride, addend, dst
            );
        }
        true
    }

    pub(crate) fn materialize_address<'a>(
        &mut self,
        desc: &crate::semantics::AddressDescriptor,
        action: crate::semantics::MaterializeAction,
        _index_expr: Option<&'a Expr>,
        original_expr: &'a Expr,
        _arr_expr: Option<&'a Expr>,
        dst: u8,
    ) -> bool {
        use crate::semantics::{ByteOffset, MaterializeAction as MA};

        // `DCC_CONST_DISP_LOAD`：常量偏移不再先 `add dst, imm`，而是留给下面的
        // `LoadScalar` 直接折进 `[rax+disp]`。判据只收 i32 可表达的偏移（ModRM 的
        // disp32 上限），其它形状与 store/取址路径一律走老路。
        let const_disp: Option<i64> = if Self::const_disp_load_enabled() {
            match &desc.offset {
                ByteOffset::Constant(off)
                    if *off != 0 && *off >= i32::MIN as i64 && *off <= (i32::MAX as i64 - 8) =>
                {
                    Some(*off)
                },
                _ => None,
            }
        } else {
            None
        };
        // 只有 LoadScalar 能折：store 的值在 rax、地址在 rcx，折进去要改 store 的构造器；
        // 取址类动作的结果**就是地址**，不能把偏移藏进后续 load。
        let fold = const_disp.is_some() && matches!(action, MA::LoadScalar);

        // 求值基址复用（`DCC_DEST_BASE`）：`p[i]` / `p->f` 的基址就是某个号的**值**时，
        // 常量偏移并进 load 的 disp ⇒ `mov dst, [home+disp]` 一条。
        // 旧形状是 `mov dst,home` + `add dst,off` + `mov rax,dst` + `mov dst,[rax]` +
        // `mov dst,rax`，其中把基址搬进 `%rax` 再搬回结果的四步全是多余。
        // 判据只收 `HomeLoad` + 常量偏移 + 标量装载：栈槽家没有可复用的基址号
        // （`[mem+mem]` 不存在），段限定与浮点通道各有自己的寻址约定。
        //
        // 这条**先于** `fold` 判定：`CONST_DISP_LOAD` 的折入路径仍要过一次 `%rax`
        // （`emit_address_descriptor_inner` 把基址材化到 dst，LoadScalar 再搬去 rax），
        // 而这里连那次搬运都省掉。两者不冲突：命中即 `return`，未命中的基址
        // （`GlobalSymbolLoad` / `StackSlotLoad` 等）才落到下面的 `fold`。
        if Self::dest_base_enabled() && matches!(action, MA::LoadScalar) {
            if let (
                crate::semantics::AddressBase::HomeLoad { name },
                crate::semantics::ByteOffset::Constant(off),
            ) = (&desc.base, &desc.offset)
            {
                let elem_ty = original_expr.ty();
                let disp_ok = *off >= i32::MIN as i64 && *off <= i32::MAX as i64;
                if disp_ok
                    && self.lvalue_seg_prefix(original_expr).is_none()
                    && !self.is_scalar_float_channel_ty(&elem_ty)
                {
                    if let crate::location::Location::Reg(rid) = self.home_for(name) {
                        if rid.bank == crate::location::RegBank::Gp
                            && rid.n != 13
                            && self.emit_load_mem_typed_at_disp(
                                desc.element_info.size,
                                &elem_ty,
                                rid.n,
                                *off as i32,
                                dst,
                            )
                        {
                            return true;
                        }
                    }
                }
            }
        }

        // 单运行时下标 + 元素宽 1/2/4/8：一条 `[base + rcx*scale + disp]` 取代
        // `imul`/`add` 地址链。放在通用描述符物化之前；判据不成立时字节数为零。
        if matches!(action, MA::LoadScalar) && self.try_sib_load(desc, original_expr, dst) {
            return true;
        }

        // 偏移项 (`ByteOffset::Runtime.terms` / `ByteOffset::VlaRuntime.index`)
        // 自带各层下标表达式 —— 描述符完全自描述, 调用点传来的本层 `idx`
        // 不再参与寻址。旧实现在这里用 `runtime_index_in_chain` 猜「本层 idx
        // 是否就是那个运行时下标」, 只能修好单层错配, ≥三层下标与常量/变量
        // 交错时仍会算错地址 (全局多维数组行 stride 塌缩)。
        // 无法表达的形状 (`ByteOffset::Unsupported`) 统一返回 false, 由各调用
        // 点自己的旧路径接管 —— 单一真源在描述符, 不在调用点的浅层试探。
        let addr_ok = if fold {
            // 常量偏移这一支与 `with_index` 等价（后者立刻转发给 `emit_address_descriptor`）。
            self.emit_address_descriptor_inner(desc, original_expr, dst, true)
        } else {
            self.emit_address_descriptor_with_index(desc, original_expr, dst)
        };
        if !addr_ok {
            return false;
        }

        // Step 2: 根据动作执行加载/存储
        let elem_size = desc.element_info.size;
        match action {
            MA::TakeAddress | MA::ArrayDecay | MA::AggregateLoad | MA::AggregateStore => {
                // 地址就是结果, 已经在 dst 中
            },
            MA::LoadScalar => {
                let elem_ty = original_expr.ty();
                let seg = self.lvalue_seg_prefix(original_expr);
                // 折入形态下地址只算到「基址」, 常量位移留给这条 load 自己带。
                let disp = const_disp.filter(|_| fold).unwrap_or(0) as i32;
                // 求值结果留驻（`DCC_DEST_LOAD`）：地址已经在 `dst` 里，直接
                // `mov dst, [dst+disp]`。旧路径统一经 `%rax`：`mov rax,dst` → load
                // → `mov dst,rax` 三条，而 `dst` 本来就是地址 —— 基址在写目的之前
                // 取，同号恒等。段限定约定基址为 `%rax`，浮点走 xmm/st(0) 通道，
                // 这两类让回旧路径（`_at_disp` 对它们也会返 false，此处显式判出）。
                if dst != 0
                    && Self::dest_load_enabled()
                    && seg.is_none()
                    && !self.is_scalar_float_channel_ty(&elem_ty)
                    && self.emit_load_mem_typed_at_disp(elem_size, &elem_ty, dst, disp, dst)
                {
                    return true;
                }
                // 从地址加载标量值
                if dst != 0 {
                    // 地址在 dst, 需要移到 rax 再加载（纯寄存器搬运，不走栈）
                    self.mov(0, dst);
                }
                // 基址是 `__seg_gs`/`__seg_fs` 指针时（`p[i]`、`q->a`、`a[i].f`）必须
                // 带段前缀；判据单一入口见 [`Codegen::lvalue_seg_prefix`]。
                if let Some(seg) = seg {
                    self.emit_insn(&Insn::seg_prefix(seg));
                }
                if let Some(off) = const_disp.filter(|_| fold) {
                    // `emit_load_mem_typed_disp` 的基址/dst 都约定为 rax，上面已经搬好。
                    self.emit_load_mem_typed_disp(elem_size, &elem_ty, off);
                } else {
                    self.emit_load_mem_typed(elem_size, &elem_ty);
                }
                if dst != 0 && !self.is_scalar_float_channel_ty(&elem_ty) {
                    self.mov(dst, 0);
                }
            },
            MA::StoreScalar => {
                // 存储标量值到地址
                // 值在 rax, 地址在 dst; 需要地址在 rcx, 值在 rax
                if dst != 1 {
                    // 把地址移到 rcx
                    if dst == 0 {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // mov rcx, rax
                    } else {
                        // 上面 `dst == 0` 那支已经老老实实发 `mov rcx, rax`：这里同形。
                        self.mov(1, dst); // rcx = addr
                    }
                }
                let elem_ty = original_expr.ty();
                // 同 LoadScalar：地址已经算在 rcx，段限定基址必须让这一笔写入落在段里。
                let seg = self.lvalue_seg_prefix(original_expr);
                if self.is_scalar_float_channel_ty(&elem_ty) {
                    // 单一真源：值可能在 xmm0（f32/f64）或 st(0)（long double），
                    // 旧写法无条件 `movsd [rcx], xmm0` 会把陈旧 xmm0 写进
                    // long double 对象，并把真正的 80-bit 值漏在 x87 栈上。
                    if let Some(seg) = seg {
                        self.emit_insn(&Insn::seg_prefix(seg));
                    }
                    self.emit_store_scalar_float_at(&elem_ty, &elem_ty, 1);
                } else {
                    if let Some(seg) = seg {
                        self.emit_insn(&Insn::seg_prefix(seg));
                    }
                    match elem_size {
                        1 => {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B8,
                                0,
                                1,
                                0,
                            ))
                            .expect("typed-opcode: mov_rm_mem");
                        },
                        2 => {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B16,
                                0,
                                1,
                                0,
                            ))
                            .expect("typed-opcode: mov_rm_mem");
                        },
                        4 => {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B32,
                                0,
                                1,
                                0,
                            ))
                            .expect("typed-opcode: mov_rm_mem");
                        },
                        16 => {
                            // __int128: rax = 低 64 位, rdx = 高 64 位
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                1,
                                0,
                            ))
                            .expect("typed-opcode: mov_rm_mem"); // mov %rax, (%rcx)
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                2,
                                1,
                                8,
                            ))
                            .expect("typed-opcode: mov_rm_mem"); // mov %rdx, 8(%rcx)
                        },
                        _ => {
                            self.emit_insn(&Insn::mov_rm_mem(
                                false,
                                crate::codegen::shared::asm_operand::Width::B64,
                                0,
                                1,
                                0,
                            ))
                            .expect("typed-opcode: mov_rm_mem");
                        },
                    }
                }
            },
            MA::ComplexLoad => {
                // 复数加载: 地址在 dst, 加载到临时槽并返回地址
                if dst != 0 {
                    // 地址在 dst, 需要移到 rax（纯寄存器搬运，不走栈）
                    self.mov(0, dst);
                }
                let elem_ty = original_expr.ty();
                let result_off = self.complex_result_off();
                if let Type::Complex(ref inner) = elem_ty {
                    let inner_sz = inner.base.size();
                    let pfx = if matches!(inner.base, Type::Float) {
                        0xF3u8
                    } else {
                        0xF2u8
                    };
                    let base_off = result_off;
                    // 加载实部: [rax] → xmm0
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                6,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // mov rsi, rax
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            6,
                            0,
                        )); // movss xmm0, [rsi]
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            6,
                            0,
                        )); // movsd xmm0, [rsi]
                    }
                    // 保存实部 → [r13 + base_off]
                    self.emit_lea_r13(7, base_off);
                    self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], base_off);
                    // 加载虚部: [rax + inner_sz] → xmm0
                    let inner_sz_i64 = inner_sz as i64;
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 0, inner_sz_i64)); // add rax, inner_sz
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                6,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // mov rsi, rax
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            6,
                            0,
                        )); // movss xmm0, [rsi]
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            6,
                            0,
                        )); // movsd xmm0, [rsi]
                    }
                    // 保存虚部 → [r13 + base_off + inner_sz]
                    self.emit_lea_r13(7, base_off + inner_sz_i64);
                    self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], base_off + inner_sz_i64);
                    // 恢复 xmm0 到实部
                    self.emit_lea_r13(6, base_off);
                    // movss/movsd xmm0, [r13+base_off] via typed constructor.
                    let swidth = if matches!(inner.base, Type::Float) {
                        crate::codegen::x86_64::opcode::SimdWidth::SS
                    } else {
                        crate::codegen::x86_64::opcode::SimdWidth::SD
                    };
                    self.emit_insn(&Insn::simd_mov_mem_base(false, swidth, 0, 13, base_off as i32));
                    // 返回地址在 rax/dst
                    self.emit_lea_r13(0, base_off);
                    if dst != 0 {
                        self.mov(dst, 0);
                    }
                }
            },
            MA::ComplexStore => {
                // 复数存储: 地址在 dst, 值来自 rvalue 的临时槽
                // 值已经在内存的临时槽，只需要拷贝到目标地址
                if dst != 1 {
                    // 把地址移到 rcx
                    if dst == 0 {
                        self.emit_insn(&Insn::new(
                            crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                                rip_relative: false,
                                width: crate::codegen::shared::asm_operand::Width::B64,
                                dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                    1,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                                src: crate::codegen::x86_64::opcode::Operand::Reg(
                                    0,
                                    crate::codegen::shared::asm_operand::Width::B64,
                                ),
                            },
                            &[],
                        )); // mov rcx, rax
                    } else {
                        self.mov(1, dst); // rcx = addr
                    }
                }
                let elem_ty = original_expr.ty();
                if let Type::Complex(ref inner) = elem_ty {
                    // rvalue 已经在 result_off 生成，直接拷贝
                    let inner_sz = inner.base.size();
                    let result_off = self.complex_result_off();
                    self.emit_lea_r13(6, result_off); // rsi = source
                                                      // 存储实部: xmm0 → [rcx]
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                6,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // mov rdx, rsi
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            2,
                            0,
                        )); // movss xmm0, [rdx]
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            2,
                            0,
                        )); // movsd xmm0, [rdx]
                    }
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            true,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            1,
                            0,
                        )); // movss [rcx], xmm0
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            true,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            1,
                            0,
                        )); // movsd [rcx], xmm0
                    }
                    // 存储虚部: [rdx + inner_sz] → [rcx + inner_sz]
                    let inner_sz_i64 = inner_sz as i64;
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 2, inner_sz_i64)); // add rdx, inner_sz
                    self.emit_insn(&Insn::alu_rm_reg_imm32_b64(0, 1, inner_sz_i64)); // add rcx, inner_sz
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            2,
                            0,
                        )); // movss xmm0, [rdx]
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            false,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            2,
                            0,
                        )); // movsd xmm0, [rdx]
                    }
                    if matches!(inner.base, Type::Float) {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            true,
                            crate::codegen::x86_64::opcode::SimdWidth::SS,
                            0,
                            1,
                            0,
                        )); // movss [rcx], xmm0
                    } else {
                        self.emit_insn(&Insn::simd_mov_mem_base(
                            true,
                            crate::codegen::x86_64::opcode::SimdWidth::SD,
                            0,
                            1,
                            0,
                        )); // movsd [rcx], xmm0
                    }
                }
            },
        }

        true
    }
    /// 变量存取宽度口径的**唯一真源**：返回 `(字节数, 4 字节有符号?, 窄有符号枚举?, 是聚合?)`。
    ///
    /// 为什么要把这段计算抽出来而不是各写一遍：栈槽路径的宽度规则是专门修过的（窄写
    /// 只写那么多字节、读时按符号性 `movsxd`/`movzx`），而 `register asm` 绑定路径原来是
    /// 两次裸 64 位 `mov` —— 同一个变量在两条通路下给出两个值。实测
    /// `register unsigned int v asm("rbx"); v = 0x100000001UL; unsigned long back = v;`
    /// 在 -O0 读出 `back=4294967297`，而栈槽路径与 gcc 都是 `1`。
    ///
    /// 类型来源:`var_map`（局部变量，`pre_register_vars` 必然登记过）→ 绑定表里携带的
    /// 声明类型（file-scope 的 `register asm` 变量在收集全局时被 `continue` 掉，既不在
    /// `var_map` 也不在 `globals_raw`）→ 8 字节有符号回退。
    pub(crate) fn var_access_shape(&self, name: &str) -> (usize, bool, bool, bool) {
        let Some(t) = self
            .var_map
            .get(name)
            .map(|(_, t)| t)
            .or_else(|| self.homes.get(name).map(|(_, t)| t))
        else {
            return (8, true, false, false);
        };
        let s = t.size();
        // 符号性: int / 默认枚举 / _Atomic(int) 视为 signed;
        // C23 固定底层类型枚举按底层类型判定 (如 enum E : int),
        // 否则负枚举值会被零扩展成巨大正数.
        let signed = |ty: &Type| -> bool {
            match ty {
                Type::Int => true,
                Type::Enum(_, _, None) => true,
                Type::Enum(_, _, Some(u)) => Self::is_signed_int(&u.base),
                Type::Atomic(b) => match &b.base {
                    Type::Int => true,
                    Type::Enum(_, _, Some(u)) => Self::is_signed_int(&u.base),
                    _ => false,
                },
                _ => false,
            }
        };
        // signed_narrow: 窄类型 (1/2 字节) 且 signed, 但调用方的
        // gen_int_promote 不处理枚举 (ty.is_int() 不含 Enum),
        // 需在此处补 movsx 符号扩展.
        let sn = s < 4 && matches!(t, Type::Enum(_, _, Some(u)) if Self::is_signed_int(&u.base));
        // For struct/union types, treat as unsigned to avoid
        // sign-extension loads that truncate the value.
        let is_struct = matches!(t, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _));
        (s, signed(t) && !is_struct, sn, is_struct)
    }
    /// 名字 → 家：**唯一的读入口**（取代「先查 `var_map` 再查 `homes`」
    /// 这种在每个消费点各自定优先级的写法）。
    ///
    /// 双轨的害不在「有两条路」，而在**每个点自己决定谁优先**——/实测结论
    /// 是「所有权判据一旦有两套，弱的那一套决定产物」。现在优先级只在本函数里定一次，
    /// 消费点只能 `match` 到底（不留 `_ => {}`，新增变体会在这里编不过/立刻报内部错误）。
    ///
    /// 没有家的名字返回 `Stack(off)`，偏移由 `var_offset` 按今天的懒注册口径给出（同一
    /// 个名字永远得到同一个偏移），所以这一步对产物没有任何改变；把偏移在发射前全部
    /// 定完是「会长的那一段」（晚分配搬进解算阶段）的事。
    pub(crate) fn home_for(&mut self, name: &str) -> crate::location::Location {
        // 程序点级覆盖优先：在一个 call 序列的存/取窗口里，某个寄存器家的值
        // 暂时只在内存里。读入口只有这一个，所以地址类消费点与存取两侧看到的是同一个
        // 答案；把这条判定再抄到各消费点就是第六个现场推算位置的人。
        if let Some(&loc) = self.home_overrides.get(name) {
            return loc;
        }
        if let Some((loc, _)) = self.homes.get(name) {
            return *loc;
        }
        let o = self.var_offset(name);
        crate::location::Location::Stack(o)
    }

    /// 后端还没接线的家（`Imm`、非 GP 通道）。今天没有任何生产者会给出它们，所以这里
    /// 既不 `unreachable!` 也不静默回退：**报内部错误并退回该名字的栈槽**，让「新增了
    /// 没接线的家」在测试与产物上立刻可见（同 那族错的处理方式：宁可可见地失败）。
    ///
    /// `Spill` 不在这条路上：它是**已接线**的家，翻译只发生在
    /// [`crate::codegen::x86_64::abi::layout::LayoutMap::spill_off`]（见 `Location::Spill` 上的
    /// 单位约定：携带的是槽序号）。
    fn unplumbed_home(&mut self, site: &str, loc: &crate::location::Location, name: &str) -> i64 {
        self.report_internal_bug(
            DIAG_UNPLUMBED_HOME,
            format!("{} 读到尚未接线的家 {:?}（变量 '{}'）", site, loc, name),
            "接多通道（XMM/x87）或常量家时必须同时更新本文件的消费点，不得让新家静默走回退",
        );
        self.var_offset(name)
    }

    /// 取地址类消费点（`AddrOf` / `MemberAddr` / `IndexAddr` 与地址计算）用的帧内偏移。
    ///
    /// 它走同一个 `home_for` 读入口，所以「先查 `var_map` 再查绑定表」的优先级在全后端
    /// 只有 `home_for` 一处。名字如果带着**非栈**的家（住在寄存器里），就是「地址逸出的
    /// 对象不得绑寄存器」那条判据漏了 —— 今天由 `register_binding_allowed` 与
    /// `bindable_ty` 挡着，但「现在挡着」不等于「不可能」；而静默把 `&v` 指向一个
    /// 从未写过的栈槽，正是 /已经实测过的那族错值。所以这里报内部错误，
    /// 不拿 `debug_assert` 充数（release 构建里 debug_assert 不成立就仍是静默错值）。
    pub(crate) fn stack_home_off(&mut self, name: &str) -> i64 {
        match self.home_for(name) {
            crate::location::Location::Stack(o) => o,
            // spill 槽就是内存：取地址与变量槽同形（地址只在帧内有效，跳帧逸出由
            // `register_binding_allowed`/`collect_addr_escaped` 挡在外面）。
            crate::location::Location::Spill(slot) => self.frame_layout.spill_off(slot),
            other => self.unplumbed_home("取地址", &other, name),
        }
    }

    pub(crate) fn mov_from_stack(&mut self, reg: u8, name: &str) {
        let (sz, signed4, signed_narrow, is_struct) = self.var_access_shape(name);
        // 家只有一个读入口（`home_for`）；下面每个分支只回答「这个家怎么读」。
        // 寄存器路的宽度口径与栈槽路同源：写入侧立的是规范形态（低位有效、高位为 0），
        // 所以无符号与 8 字节就是普通 64 位搬运，有符号窄类型补 movsx/movsxd。
        // 先取到一个局部再匹配：诊断臂需要把同一个家按引用递出去，而在 match 的 scrutinee
        // 上再调一次 `home_for` 就是多一个读入口（旧代码正是这么写的）。
        let home = self.home_for(name);
        let off = match home {
            crate::location::Location::Reg(r) => {
                if r.bank == crate::location::RegBank::Gp {
                    self.mov_reg_extend(reg, r.n, sz, signed4 || signed_narrow);
                    return;
                }
                self.unplumbed_home("mov_from_stack", &home, name)
            },
            crate::location::Location::Stack(o) => o,
            crate::location::Location::Spill(slot) => self.frame_layout.spill_off(slot),
            crate::location::Location::Imm(_) => self.unplumbed_home("mov_from_stack", &home, name),
        };
        // 按声明类型宽度加载. 槽可能被窄写污染 (如 *ip = v 只写 4 字节,
        // 高 4 字节是启动代码残留的栈垃圾), 恒用 64 位 load 会把未定义
        // 高位一起读入 (64 位比较/传参即出错).
        // signed 4 字节用 movsxd 符号扩展, unsigned 4 字节用 32 位 load
        // (写 32 位寄存器自动清零高位); 1/2 字节用 movzx, 普通窄类型的
        // 符号语义由调用方的 gen_int_promote 处理, 窄有符号枚举在此处
        // 补 movsx (promote 不覆盖枚举); 8 字节维持 64 位 load.
        // For struct/union types, always load 8 bytes to avoid truncation.
        // Structs may have sizes like 6 bytes, but we need to load the full
        // 8-byte register to preserve all fields.
        if is_struct {
            self.load_stack(reg, off);
            return;
        }
        match sz {
            4 => {
                // movsxd r64,[r13+off] / mov r32,[r13+off] via typed constructors.
                // base=13 (r13) forces disp32 when off==0 (encode() 对 base==5 & !SIB 强制 mod=10),
                // 与原手写 mod=01 disp8=0 / mod=10 disp32 分支等价; off 实际非零, 走 mod=01/10 自然路径.
                let off_i32 = off as i32;
                if signed4 && !crate::codegen::x86_64::emit::expr::int32_model() {
                    self.emit_insn(&Insn::mov_ext_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        crate::codegen::shared::asm_operand::Width::B64,
                        reg,
                        13,
                        off_i32,
                    ));
                } else if signed4 {
                    // `DCC_INT32`：4 字节有符号变量的规范形态是「低 32 位是值、高 32
                    // 位为零」，32 位 load 天然给出它（写目的即清零高半）。旧模型
                    // 的 `movsxd` 把符号扩到 64 位，正是 14 179 条帧载入的来源。
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        reg,
                        13,
                        off_i32,
                    ));
                } else {
                    self.emit_insn(&Insn::mov_rm_mem(
                        true,
                        crate::codegen::shared::asm_operand::Width::B32,
                        reg,
                        13,
                        off_i32,
                    ));
                }
            },
            1 | 2 => {
                self.load_stack_sized(reg, off, sz);
                if signed_narrow {
                    // movsx reg, reg_lowN: 窄有符号枚举 (C23 enum E : signed char/short)
                    // 零扩展读后符号扩展到 64 位 (调用方 promote 不覆盖枚举)
                    // mov_ext(sign=true, from=B8/B16, to=B64, dst=reg, src=reg)
                    let from = if sz == 1 {
                        crate::codegen::shared::asm_operand::Width::B8
                    } else {
                        crate::codegen::shared::asm_operand::Width::B16
                    };
                    self.emit_insn(&Insn::mov_ext(
                        true,
                        from,
                        crate::codegen::shared::asm_operand::Width::B64,
                        reg,
                        reg,
                    ));
                }
            },
            _ => self.load_stack(reg, off),
        }
    }
    /// 名字是否是 `_Bool` 对象（含 `_Atomic(_Bool)`）。
    ///
    /// store 侧必须问这个：C11 6.3.1.2p1 要求任何标量存入 `_Bool` 对象时先归
    /// 一化为 0/1，而 `_Bool` 只占 1 字节 —— 「按宽度截断」在 `movzbq` 上看
    /// 像同一个转换，实际把 0x200 存成 0（内核停点）。
    fn var_is_bool(&self, name: &str) -> bool {
        let t = self
            .var_map
            .get(name)
            .map(|(_, t)| t)
            .or_else(|| self.homes.get(name).map(|(_, t)| t));
        match t {
            Some(Type::Bool) => true,
            Some(Type::Atomic(b)) => matches!(&b.base, Type::Bool),
            _ => false,
        }
    }
    pub(crate) fn mov_to_stack(&mut self, reg: u8, name: &str) {
        // `_Bool` 目标的 store 先归一化（C11 6.3.1.2p1）。具名变量的**所有**
        // store 都经过这里：声明初始化（stmt.rs / functions.rs 两处）、普通赋值、
        // ++/--、opmap 路径 —— 逐个站点补必然漏，而漏掉的那条通道就是
        // 内核停点（`bool b = 0x200;` 的初值原先连截断都没有）。
        if self.var_is_bool(name) {
            self.emit_normalize_bool(reg);
        }
        let (sz, _, _, _) = self.var_access_shape(name);
        // 与读出侧共用同一个读入口；按声明宽度截断成规范形态与下面栈槽路径的
        // 「按宽度 store」同口径（缺陷与实测见 `var_access_shape`）。
        let home = self.home_for(name);
        let off = match home {
            crate::location::Location::Reg(r) => {
                if r.bank == crate::location::RegBank::Gp {
                    self.mov_reg_truncate(r.n, reg, sz);
                    return;
                }
                self.unplumbed_home("mov_to_stack", &home, name)
            },
            crate::location::Location::Stack(o) => o,
            crate::location::Location::Spill(slot) => self.frame_layout.spill_off(slot),
            crate::location::Location::Imm(_) => self.unplumbed_home("mov_to_stack", &home, name),
        };
        // 按变量声明类型宽度存储, 避免 64 位 store 把高位垃圾
        // 写入小类型变量的栈槽 (后续 idiv 等指令加载时会读
        // 到错误的高位). 例如 `signed int xx = ulong_x` 必须只
        // 写 4 字节, 使 movsxd 加载时能正确符号扩展.
        match sz {
            1 | 2 | 4 => self.emit_store(reg, off, sz),
            _ => self.store_stack(reg, off),
        }
    }
    /// `__int128`/`unsigned __int128` 值的**唯一落槽入口**（三个声明发射点共用：
    /// `emit/stmt.rs::gen_block_item`、`emit/functions.rs` 顶层声明、
    /// `emit/expr/dispatch.rs` 的 `Expr::StmtExpr` 臂）。
    ///
    /// 值通道是 `rdx:rax`（低半 rax、高半 rdx），而 `store_stack` 一次只写 8 字节，
    /// 所以 16 字节对象必须写两次。漏掉高半不是「高半保持旧值」而是**读到栈残值**：
    /// 循环里的 `__int128 v = va_arg(...)` 之后再 `v >> 64` 会读到上一轮的字节，
    /// 内联展开出的 `({ __int128 k = (__int128)0; switch (k) … })` 则让选择子
    /// 永远不匹配任何 case（第五形状 /的`switch_dispatch_shapes.c`）。
    ///
    /// `extend_narrow`：源不是 128 位时，是否先把 rdx 归一再整存。
    ///   * `true`  —— 窄整型源按有无符号零/符号扩展（与顶层声明的口径一致）；
    ///     浮点源仍然只落低半（float→int128 的转换通道只备 rax，rdx 无定义）。
    ///   * `false` —— 历史口径：只落低半（`gen_block_item` 的历史行为，
    ///     逐字节 A/B 认的就是它；语义插入的 `Cast` 已经让绝大多数初始化器变成
    ///     128 位源，所以这条兜底只覆盖没有插入转换的形态）。
    pub(crate) fn store_int128_value(&mut self, name: &str, init_ty: &Type, extend_narrow: bool) {
        if !matches!(init_ty, Type::Int128 | Type::UInt128) {
            if !extend_narrow || !Self::is_integer_type(init_ty) {
                // 只落低半：`mov_to_stack` 对 16 字节对象同样只写一个 8 字节 store。
                self.mov_to_stack(0, name);
                return;
            }
            // 窄整型源：高半由 rdx 归一得到。无符号源清零，有符号源 cqo（与顶层声明
            // 那条路径逐指令一致，两处不再各写一份）。
            let unsigned = matches!(
                init_ty,
                Type::Bool
                    | Type::UChar
                    | Type::UShort
                    | Type::UInt
                    | Type::ULong
                    | Type::ULongLong
            );
            if unsigned {
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Xor,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            2,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Xor,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                2,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    ));
                }
            } else {
                // `DCC_INT32`：4 字节有符号源只保证低 32 位，`cqo` 之前先把值符号
                // 扩展到 rax，否则高半按 bit63=0 取成 0（`__int128 x = i;` 的宽化路径）。
                if crate::codegen::x86_64::emit::expr::int32_model()
                    && init_ty.size() == 4
                    && Self::is_signed_int(init_ty)
                {
                    self.emit_insn(
                        &Insn::mov_ext(
                            true,
                            crate::codegen::shared::asm_operand::Width::B32,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            0,
                        )
                        .with_gas("movsxd %eax, %rax".to_string()),
                    );
                }
                // cqo: rdx = rax 的符号扩展（有符号窄源的高半）。
                self.emit_insn(&Insn::sign_extend_rax_to_rdx(
                    crate::codegen::shared::asm_operand::Width::B64,
                ));
            }
        }
        // 落槽位置同理只问 `home_for`（128 位对象没有 Reg 家：`bindable_ty` 限 ≤8B）。
        let home = self.home_for(name);
        let off = match home {
            crate::location::Location::Stack(o) => o,
            crate::location::Location::Spill(slot) => self.frame_layout.spill_off(slot),
            other => self.unplumbed_home("store_int128_value", &other, name),
        };
        self.store_stack(0, off); // 低半 rax → [r13+off]
        self.store_stack(2, off + 8); // 高半 rdx → [r13+off+8]
    }
    pub(crate) fn store_stack_imm32(&mut self, off: i64, val: i32) {
        // mov dword [r13+off], imm32 via store_imm32_mem.
        // r13=13 (>=8) 自动发 REX.B=0x01 (0x41); C7 /0 id.
        if Self::fits_disp32(off) {
            self.emit_insn(&Insn::store_imm32_mem(13, off as i32, val));
        } else {
            self.emit_lea_r13(11, off);
            // [r11] direct store: base=11 (>=8) REX.B. disp=0, rm=11&7=3, mod=00.
            self.emit_insn(&Insn::store_imm32_mem(11, 0, val));
        }
    }
}
