// src/codegen/x86_64/emit/expr/lvalue.rs
// gen_expr 中 lvalue-rvalue 类别的 arm 搬迁 (Member / Index / Deref / Ident)。
// 本文件由 mod.rs 逐字搬迁而来 (batch 4g): 每个 arm body 原样剪切进
// `impl Codegen` 的一个新方法, 语义 diff 为 0。旧影子自由函数
// `gen_lvalue_addr` / `handle_identifier` / `handle_member` 等一并作废。

use crate::ast::{find_field, Expr, Ident, Type};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{Codegen, JumpKind};
use crate::diagnostics::Span;

impl Codegen {
    /// gen_expr 中 Expr::Deref arm 的搬迁体, 逐字复制, 未改逻辑。
    pub fn gen_expr_deref_rvalue(&mut self, e: &Expr, ty: &Type, dst: u8) {
        // C11 6.3.2.1p4: 函数指示符在值上下文退化为指向函数的指针。
        // `*fp`（fp 是函数指针）的类型是**函数类型**, 它的值就是 fp 本身,
        // 不得按对象大小再 load 一次 —— 那会把目标函数入口的头几个字节当指针。
        // 现场: `static_call_update(key, *apic->wakeup_secondary_cpu)` 多出一条
        // `mov (%rax),%rax`, `apic->wakeup_secondary_cpu` 为 NULL 时在
        // arch/x86/kernel/apic/init.c 的 update_static_calls() 里直接 #PF。
        if matches!(ty, Type::Func(_, _)) {
            self.gen_expr(e, dst);
            return;
        }
        // *e: 求值内部表达式得到地址, 然后按结果类型大小加载
        let load_ty = ty.clone();
        let load_size = load_ty.size().max(1);
        // C11 6.3.2.1p3: *e 的类型是数组时 (e 指向数组的指针),
        // 值上下文衰减为首元素地址 = e 的值本身, 不得按数组
        // 大小加载内容 (va-arg-21: vprintf(s, **ap_ptr) 会把
        // va_list 前 8 字节当指针传入 → 段错误)。
        if matches!(load_ty, Type::Array(_, _)) {
            self.gen_expr(e, dst);
            return;
        }
        // 目标导向的标量载入（`DCC_DEST_DEREF=1`）：指针已经在某个号里时，直接发
        // `mov dst, [base]`。这一条专治每步必经的 `i = *(pc++)`：旧路径先 `mov rax,rbx`
        // 再 `mov eax,[rax]`（地址与结果都挤 %rax），而 pc 的家就在 %rbx。
        // 与下面 dst!=EVAL_BASE 那条的区别：这里 **dst 可以是 %rax**（只要基址号不
        // 是同一个号），因为需要的已经只是一个内存操作数而不是一个暂存号。
        if Self::dest_deref_enabled()
            && self.seg_prefix_of_base(e).is_none()
            && matches!(load_size, 1 | 2 | 4 | 8)
            // 只接「一个 GP 装载就能装完」的标量：尺寸在 1/2/4/8 里但类型是 struct 的
            // 很多（一个 quad 正好 8 字节），而聚合的 rvalue 约定是**地址**，把内容装进
            // 寄存器就是错值。同一个扇门用 `stage_scalar_ty`，不另写名单。
            && Self::stage_scalar_ty(&load_ty)
        {
            if let Expr::Ident { name, .. } = e {
                // 全局/嵌套捕获的名字没有帧 home：`home_for` 会把它们误登记成
                // 变量槽（`luac.c::doargs` 里的全局 `output` 实测 E1134 + E1133），
                // 它们继续走下面那条的 `%rax` 后备路径。
                let has_local_home = !self.is_global_not_local(&name.name)
                    && !(self.current_func_is_nested
                        && self.upvar_offsets.contains_key(name.name.as_str()));
                // `Location::Reg` 携的是 (bank, n)：只有 Gp 通道能当内存基址，
                // Simd/FloatStack 的同号是另一个物理寄存器，不得拿 `n` 直接当号用。
                if has_local_home {
                    if let crate::location::Location::Reg(rid) = self.home_for(&name.name) {
                        if rid.bank == crate::location::RegBank::Gp {
                            let base = rid.n;
                            if base != dst
                                && self.emit_load_mem_typed_at(load_size, &load_ty, base, dst)
                            {
                                return;
                            }
                        }
                    }
                }
            }
        }
        // 后缀自增与解引用合成「一次访存 + 一次加法」（`DCC_POSTINC_FOLD`，默认开）。
        //
        // 为什么单独立一条而不是指望窥孔：`i = *(pc++)` 今天的形状是
        // `mov rax,rbx` + `add rbx,4` + `mov eax,[rax]` 三条 —— 上面那个「8 字节家的
        // 读-改-写」快路径（`increment.rs`）先把旧指针复制进 `%rax`，接着 `add` 就毁了
        // 「rax == rbx」这条相等事实，而地址恰恰是**旧值**（这是应当的）。所以
        // `R_CPYBASE` 那类后向窥孔在本形状上结构吃不到（实测 `luaV_execute` 命中 0 次），
        // 只有发射时知道「这是一次 post-inc 载入」才能塌成 `mov eax,[rbx]; add rbx,4`。
        // 而这条是每步必经的取指路径（85 个臂每份自带一份 vmbreak）。
        //
        // 只接后缀（`*p++` / `*p--`），不接前缀：前缀要先发 `add` 再发载入，而载入
        // 能否编出来只有发完才知道 —— 已经发出去的 `add` 收不回来，退路会变成「自增两次」。
        // 后缀那一支先载入（失败就一事不发，直接退回原路）再发 `add`，因此不需要
        // 「试探式编码」这个新能力。前缀要接，得先给编码器补一条 can-encode 进路。
        if Self::postinc_fold_enabled()
            && matches!(load_size, 1 | 2 | 4 | 8)
            && Self::stage_scalar_ty(&load_ty)
        {
            if let Expr::PostInc { e: lv, .. } | Expr::PostDec { e: lv, .. } = e {
                let is_inc = matches!(e, Expr::PostInc { .. });
                if let Expr::Ident { name, .. } = &**lv {
                    // 全局不接：全局的地址是 RIP 相对，不是「某个号里的值」。
                    if !self.is_global_not_local(&name.name) {
                        // 步进量与 `gen_inc_dec` 同一口径：指针所指类型的大小。
                        // 所指对象带 volatile ⇒ 不合成（可观察的读写次数/顺序本身就是语义）。
                        let pt = lv.ty();
                        let (step, vol) = match &pt {
                            crate::ast::Type::Ptr(q) => (q.size() as i32, q.quals.is_volatile()),
                            _ => (1, false),
                        };
                        if !vol {
                            if let crate::location::Location::Reg(rid) = self.home_for(&name.name) {
                                if rid.bank == crate::location::RegBank::Gp {
                                    let base = rid.n;
                                    // `dst == base` 时不能合成：`mov d,[d]` 先把旧地址毁掉，
                                    // 紧接着的 `add d,step` 加的就是载入值而不是地址。
                                    if base != dst
                                        && self
                                            .emit_load_mem_typed_at(load_size, &load_ty, base, dst)
                                    {
                                        self.emit_inc_dec_reg(base, is_inc, step);
                                        return;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // 目标导向的解引用（`DCC_DEST_DEREF=1`，默认关）：把指针值直接算进 `dst`，
        // 再就地 `mov d,[d]` 装载（`emit_load_self_typed` 本来就是寄存器无关的）。
        //
        // 为什么要这一条：下面那条后备路径把指针值固定算进 `%rax`（EVAL_BASE），于是任何一层
        // 解引用都要占用 `%rax`。而 Binop 臂的左值就放在 `%rax` 里 —— 两边挤同一个号，就是
        // 「先把左值溅到帧槽、算完右值再取回」的根因（实测 `luaV_execute` 里 248 条这种链）。
        // 按本机标定，一次每步内存操作值 30–75 ms，一条每步指令只值 3.2 ms，所省的不是
        // 那一条 `mov`，而是那两次存/取。
        //
        // 只收安全形状：整数/字符/布尔且宽度 1/2/4/8（浮点走 xmm/st(0) 通道、int128 走
        // rdx:rax 成对、带段前缀的另有 `%gs:` 发射路径，三者都不进这里）。
        if dst != Self::EVAL_BASE
            && Self::dest_deref_enabled()
            && self.seg_prefix_of_base(e).is_none()
            && matches!(load_size, 1 | 2 | 4 | 8)
            && matches!(
                load_ty,
                Type::Bool
                    | Type::Char
                    | Type::SChar
                    | Type::UChar
                    | Type::Short
                    | Type::UShort
                    | Type::Int
                    | Type::UInt
                    | Type::Long
                    | Type::ULong
                    | Type::LongLong
                    | Type::ULongLong
                    | Type::Ptr(_)
            )
        {
            self.gen_expr(e, dst);
            let signed = Self::is_signed_int(&load_ty);
            self.emit_load_self_typed(load_size, signed, dst);
            return;
        }
        self.gen_expr(e, Self::EVAL_BASE);
        // __seg_gs/__seg_fs 指针解引用: 发射段前缀 (%gs:/%fs:)。`e` 就是**基址表达式**，
        // 所以走 `seg_prefix_of_base`（先看本层 pointee，再沿链下潜 —— `*pp` /
        // `*(p + 1)` 这些形状外层不一定就是带段指针）。
        if let Some(seg) = self.seg_prefix_of_base(e) {
            self.emit_load_mem_typed_seg(load_size, &load_ty, seg);
        } else {
            self.emit_load_mem_typed(load_size, &load_ty);
        }
        if dst != 0 && !self.is_scalar_float_channel_ty(&load_ty) {
            self.mov(dst, 0);
        }
    }

    /// gen_expr 中 Expr::Index arm 的搬迁体, 逐字复制, 未改逻辑。
    pub fn gen_expr_index_rvalue(
        &mut self,
        e: &Expr,
        arr: &Expr,
        idx: &Expr,
        elem_ty: &Type,
        span: &Span,
        dst: u8,
    ) {
        // Step 1: 语义层计算地址描述符
        use crate::semantics::{
            compute_lvalue_address, determine_action, AddressBase, AddressContext, ByteOffset,
            MaterializeAction,
        };

        let ctx = AddressContext {
            is_nested: self.current_func_is_nested,
        };

        // 多维/混合下标链由语义层描述符完整表达 (`ByteOffset::Runtime.terms`
        // 逐项携带自己的下标表达式), 因此这里不需要任何「嵌套运行时索引」
        // 浅层试探: 物化失败时统一退回下方旧路径。
        {
            let desc = compute_lvalue_address(self, e, &ctx);

            // Step 2: 确定物化动作
            let action = determine_action(elem_ty, true);

            // Step 3: SIB 快速路径优化 (仅全局数组 + 标量加载 + 单个运行时下标)
            // 这是在语义层解析之后的优化: 使用已解析的 symbol_key
            if matches!(action, MaterializeAction::LoadScalar)
                && matches!(&desc.base, AddressBase::GlobalSymbolAddr { .. })
                && matches!(&desc.offset, ByteOffset::Runtime { addend: 0, .. })
            {
                if let AddressBase::GlobalSymbolAddr { symbol_key } = &desc.base {
                    if let ByteOffset::Runtime { terms, addend: 0 } = &desc.offset {
                        // 只有单个运行时下标项才能走 SIB scale
                        if let [term] = terms.as_slice() {
                            let es = term.stride as u8;
                            // 只有 1/2/4/8 字节元素能用 SIB scale
                            if term.stride == 1
                                || term.stride == 2
                                || term.stride == 4
                                || term.stride == 8
                            {
                                self.gen_expr(&term.index, 1);
                                self.emit_load_global_indexed(dst, 1, symbol_key, es, elem_ty);
                                return;
                            }
                        }
                    }
                }
            }

            if std::env::var("DCC_DBG_IDX").is_ok()
                && self.current_func_name == "vdbeSorterCompareInt"
            {
                eprintln!("[IDX-ENTER] f={} e={} elem={} arr_ty={} desc.base={:?} desc.off={:?} action={:?}",
                self.current_func_name, crate::ast::type_kind_summary(&e.ty()),
                crate::ast::type_kind_summary(elem_ty),
                crate::ast::type_kind_summary(&arr.ty()),
                desc.base, desc.offset,
                determine_action(elem_ty, true));
            }
            // Step 4: 通用路径 - 通过语义层物化
            // 数组元素衰减: 元素是数组时返回地址 (ArrayDecay)
            if matches!(action, MaterializeAction::ArrayDecay) {
                if self.materialize_address(
                    &desc,
                    MaterializeAction::TakeAddress,
                    Some(idx),
                    e,
                    Some(arr),
                    dst,
                ) {
                    return;
                }
            } else if matches!(action, MaterializeAction::AggregateLoad) {
                // 聚合元素: 返回地址供调用方使用
                if self.materialize_address(
                    &desc,
                    MaterializeAction::TakeAddress,
                    Some(idx),
                    e,
                    Some(arr),
                    dst,
                ) {
                    return;
                }
            } else if matches!(action, MaterializeAction::LoadScalar) {
                // 标量加载: 先做 bounds check, 再加载
                // 注意: bounds check 需要在索引求值后、地址计算前插入
                // 为简化实现, 我们先尝试语义层路径, 失败则退回旧路径
                if self.bounds_check {
                    // bounds check 模式: 退回旧路径 (保证边界检查正确)
                    // TODO: 将 bounds check 集成到 materialize_address 中
                } else {
                    if self.materialize_address(&desc, action, Some(idx), e, Some(arr), dst) {
                        if std::env::var("DCC_DBG_IDX").is_ok()
                            && self.current_func_name == "vdbeSorterCompareInt"
                        {
                            eprintln!("[IDX-MAT-OK] f={}", self.current_func_name);
                        }
                        return;
                    }
                    if std::env::var("DCC_DBG_IDX").is_ok()
                        && self.current_func_name == "vdbeSorterCompareInt"
                    {
                        eprintln!("[IDX-MAT-FAIL] f={} -> fallback", self.current_func_name);
                    }
                }
            }
        }

        // Fallback: 旧路径 (语义层无法处理时使用)
        // 数组类型的元素作为值使用时退化为指向首元素的指针
        // (C11 6.3.2.1p3): 如 words[1] (char words[][6]) 作函数参数
        // 时应传 &words[1] 地址, 而非对元素做标量加载。
        if matches!(elem_ty, Type::Array(_, _)) {
            self.gen_lvalue_addr(e, dst);
            return;
        }
        let es = elem_ty.size() as i32;
        if let Expr::Ident {
            name: arr_name,
            ty: arr_ty,
            ..
        } = arr
        {
            // 仅全局数组走 SIB 索引快速路径; 全局指针 (char *s = "hello")
            // 下标访问必须先加载指针值再解引用, 不能对符号本身绝对寻址。
            // 修复: 使用 resolve_global_key 解析 static local -> mangled 名,
            // 避免源名称与文件级全局同名时的错误路由 (BUG-A)。
            // 注意: SIB 快速路径仅用于文件级全局数组 (RIP-relative 寻址)。
            // Static local 虽然注册在 globals 中, 但不能用 RIP-relative,
            // 必须走慢路径 (emit_ident_base_addr) 从栈帧访问。
            let is_static_local = self
                .static_local_map
                .is_static_local(&self.current_func_name, &arr_name.name);
            let resolved_key = self.resolve_global_key(&arr_name.name).to_string();
            let is_global_array = !is_static_local
                && self
                    .globals_raw
                    .get(&resolved_key)
                    .is_some_and(|g| matches!(g.ty, Type::Array(_, _)));
            if is_global_array {
                // 全局数组: 单条 [disp32+idx*scale] 加载, 避免 LEA+ADD 两步。
                // 注: 不在前面 imul rcx, rcx, es - emit_load_global_indexed 已用 SIB scale 体现 es。
                self.gen_expr(idx, 1);
                self.emit_load_global_indexed(dst, 1, &resolved_key, es as u8, elem_ty);
            } else {
                // 统一基址计算 (修复 BUG-B: 使用 resolve_global_key 解析 static local)
                //
                // 不开 -fbounds-check 时先算下标、后算基址。基址这一路
                // `emit_ident_base_addr` 只会写 `rax`，不再需要把基址押到栈上去躲
                // `gen_expr(idx, 1)`（C11 里 `a` 与 `i` 本就 unsequenced，交换顺序不改
                // 变可观察行为）。开 bounds-check 时保留今天的押栈顺序：那一段里有
                // `mov rsi, rcx` 与可能的 handler 调用，顺序动了要重新证一遍。
                if !self.bounds_check {
                    self.gen_expr(idx, 1); // rcx = index
                    self.emit_ident_base_addr(&arr_name.name, arr_ty, 0); // rax = 基址
                } else {
                    self.emit_ident_base_addr(&arr_name.name, arr_ty, 0);
                    self.push(0); // 保存基址 (gen_expr(idx) 可能破坏 rax)
                    self.gen_expr(idx, 1); // rcx = index
                    self.pop(0); // 恢复基址到 rax
                }
                if self.bounds_check {
                    // 保存元素索引 (imul 会覆盖 rcx): libubsan handler 第二参数
                    self.emit_insn(&Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::MovRm {
                            rip_relative: false,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                6,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    )); // mov rsi, rcx
                }
                self.emit_index_scale(es, arr, elem_ty, idx);
                // -fbounds-check: 数组下标运行时边界检查
                if self.bounds_check {
                    if let Type::Array(_, crate::ast::ArraySize::Const(n)) = arr_ty {
                        // 比较 rcx (idx*es) < n*es; 不在范围内调 __ubsan_handle_out_of_bounds
                        let ok_label = self.fresh_label();
                        let n_imm = (*n as i64) * (es as i64);
                        if n_imm > 0 && n_imm < i32::MAX as i64 {
                            // cmp rcx, imm32 (81 /7 id, B64). 走类型化 imm32 构造器.
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(7, 1, n_imm));
                            self.jmp_rel32(&ok_label, JumpKind::Jb);
                            // out of bounds: 调用 __ubsan_handle_out_of_bounds
                            // 签名: (OutOfBoundsData *Data, unsigned long Index)。
                            // Data 不能传 0/NULL: libubsan 会解引用
                            // Data->Loc 与描述符打印诊断
                            // (此前传垃圾指针, 越界即段错误而非报错)。
                            self.emit_ubsan_oob_data(
                                &idx.ty(),
                                elem_ty,
                                &format!("{} [{}]", Self::ubsan_type_name(elem_ty), *n),
                                span,
                            );
                            self.emit_insn(&Insn::call_rel32()); // call rel32
                                                                 // call 位移起始于当前 code.len() - 4 (0xe8 之后).
                                                                 // 与 trapv 处同号。- 4 错为 - 0 会让 R_X86_64_PLT32
                                                                 // 盖到下一条指令首字节, 运行时 SIGILL.
                            let call_at = self.code.len() as u64 - 4;
                            self.pending_func_rels
                                .push((call_at, "__ubsan_handle_out_of_bounds".to_string()));
                            self.label(&ok_label);
                        }
                        // n_imm 溢出/0/未知大小: 跳过检查 (留待运行时)
                    }
                }
                // add rax, rcx via typed opcode.
                {
                    let insn = Insn::new(
                        crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                            op: crate::codegen::x86_64::opcode::AluOp::Add,
                            width: crate::codegen::shared::asm_operand::Width::B64,
                            dst: crate::codegen::x86_64::opcode::Operand::Reg(
                                0,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                            src: crate::codegen::x86_64::opcode::Operand::Reg(
                                1,
                                crate::codegen::shared::asm_operand::Width::B64,
                            ),
                        },
                        &[],
                    );
                    if !self.emit_insn(&insn) {
                        self.emit_insn(&Insn::alu_rm_reg_reg(
                            crate::codegen::x86_64::opcode::AluOp::Add,
                            crate::codegen::shared::asm_operand::Width::B64,
                            0,
                            1,
                        )); // add rax, rcx
                    }
                }
                // 语义层描述符接不住时的兼容路径：段限定基址同样要带前缀，
                // 否则 `p[i]` 会退化成普通访问（单一入口见 `lvalue_seg_prefix`）。
                self.emit_seg(self.lvalue_seg_prefix(e));
                self.emit_load_mem_typed(es as usize, elem_ty); // 按元素类型加载
                if dst != 0 && !matches!(elem_ty, Type::Float | Type::Double) {
                    self.mov(dst, 0);
                }
            }
        } else {
            // 通用路径: 基址来自任意 lvalue/指针表达式 (如 s.i[k])
            let arr_ty = arr.ty();
            let arr_is_arr = matches!(arr_ty, Type::Array(_, _) | Type::Vector(_, _));
            if arr_is_arr {
                if !self.gen_lvalue_addr(arr, Self::EVAL_BASE) {
                    // 向量右值 (`foo()[i]` / `(a+b)[i]`) 没有 lvalue 地址: dcc 的向量
                    // 值约定是「值在向量临时槽 0」, gen_expr 只写槽、不设 rax。
                    // 若直接 gen_expr, 下面 push/pop 保住的 rax 是调用残值,
                    // `foo()[0]` 于是按垃圾地址取元素 (pr52402 段错误)。
                    // 先物化到槽 0, 再把槽地址交给下标运算。
                    if matches!(arr_ty, Type::Vector(_, _)) {
                        self.gen_vector_load_into_slot(arr, 0);
                        self.emit_lea_r13(0, self.vector_temp_base(0, arr_ty.size()));
                    } else {
                        self.gen_expr(arr, Self::EVAL_BASE);
                    }
                }
            } else {
                self.gen_expr(arr, Self::EVAL_BASE);
            }
            // 下标求值只写它自己的落点（`rcx`）时，`rax` 里的基址不必押栈。
            // 判据复用 Binop 右值那一侧的同一条白名单（`rhs_only_writes_stage`）：
            // 它收的正是「只写 dst、不碰别的号」的读链（名字/字面量/成员链/
            // 常量移位/带常量一侧的乘），而不收调用、赋值、短路、自增下标等。
            // 实测 sqlite3.o -O2：`push %rax; <下标求值>; pop %rax` 这类整对
            // 约 3.9k 处，一半以上是 `a[i]` 的基址，且中间只有
            // `movslq X(%r13),%rcx` / `imul $n,%rcx,%rcx` 几条写 `rcx` 的指令。
            if Self::rhs_only_writes_stage(idx) {
                self.gen_expr(idx, 1); // rcx = index，rax 不动
            } else {
                self.push(0); // 保存基址 (gen_expr(idx) 可能破坏 rax)
                self.gen_expr(idx, 1);
                self.pop(0);
            }
            self.emit_index_scale(es, arr, elem_ty, idx);
            // add rax, rcx via typed opcode.
            {
                let insn = Insn::new(
                    crate::codegen::x86_64::opcode::X86_64Opcode::AluRm {
                        op: crate::codegen::x86_64::opcode::AluOp::Add,
                        width: crate::codegen::shared::asm_operand::Width::B64,
                        dst: crate::codegen::x86_64::opcode::Operand::Reg(
                            0,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                        src: crate::codegen::x86_64::opcode::Operand::Reg(
                            1,
                            crate::codegen::shared::asm_operand::Width::B64,
                        ),
                    },
                    &[],
                );
                if !self.emit_insn(&insn) {
                    self.emit_insn(&Insn::alu_rm_reg_reg(
                        crate::codegen::x86_64::opcode::AluOp::Add,
                        crate::codegen::shared::asm_operand::Width::B64,
                        0,
                        1,
                    )); // add rax, rcx
                }
            }
            self.emit_seg(self.lvalue_seg_prefix(e));
            self.emit_load_mem_typed(es as usize, elem_ty);
            if dst != 0 && !matches!(elem_ty, Type::Float | Type::Double) {
                self.mov(dst, 0);
            }
        }
    }

    /// gen_expr 中 Expr::Member arm 的搬迁体, 逐字复制, 未改逻辑。
    pub fn gen_expr_member_rvalue(
        &mut self,
        expr: &Expr,
        field: &Ident,
        is_arrow: &bool,
        ty: &Type,
        dst: u8,
    ) {
        // struct/union 成员访问: 基址 + 偏移
        // 1. 计算基址 (struct指针或struct变量地址)
        if *is_arrow {
            self.gen_expr(expr, dst);
        } else {
            if let Expr::Ident { name, .. } = expr {
                if self.is_global_not_local(&name.name) {
                    self.emit_global_addr(dst, &name.name);
                } else {
                    let off = self.var_offset(&name.name);
                    // VLA/VM struct 变量: [off] 存数据基址, 须加载
                    // 而非 lea 槽地址 (否则寻址到元数据槽,
                    // pr82210: s.a[i].c 写坏基址槽)
                    if self.vla_offsets.contains_key(name.name.as_str()) {
                        self.load_stack(dst, off);
                    } else {
                        // `lea off(%r13), dst`：目的寄存器在 ModRM.reg ⇒ dst>=8 需要的是
                        // REX.R。这三行以前手写 `0x49`（W+B，给的是基址 %r13）加
                        // `0x45|((dst&7)<<3)`，于是 dst>=8 时 reg 字段被截成 dst&7 而不扩：
                        // `lea -72(%r13), %r8` 实际编成 `%rax`，地址落错了号。
                        // 单源入口 `emit_lea_r13` 已经在算 REX.R，这里直接用它。
                        self.emit_lea_r13(dst, off);
                    }
                }
            } else {
                // 通用路径: 嵌套成员/下标等复合 lvalue (如 s.a.b)
                if !self.gen_lvalue_addr(expr, dst) {
                    self.gen_expr(expr, dst);
                    // If expr is a non-lvalue aggregate (e.g. function
                    // call returning struct), dst holds the struct VALUE
                    // not a pointer. We must spill it to a temp slot
                    // and use that slot's address as the base.
                    // Exception: 按**缓冲地址**交付的 rvalue (复合字面量、内存返回的
                    // 调用、>8 聚合赋值 / 语句表达式块值) 的 dst 已是地址, 无需物化。
                    // 交付形态只问单一真源 `aggregate.rs::agg_src_is_buffer_addr`
                    // (D136): 历史写法在这里自写一份「`size() > 16` 即地址」的阈值,
                    // 与 ABI 的真实分界 (>8 即不走寄存器) 错开一个 eightbyte,
                    // 于是 9..16 字节的聚合赋值结果 (`(aB = s).v[2]`) 被把**地址**
                    // 当数据物化, 读出指针字节 (实测 gcc 42 / dcc 0)。
                    let expr_ty = expr.ty();
                    if matches!(expr_ty, Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _))
                        && !Self::agg_src_is_buffer_addr(expr)
                    {
                        let struct_size = expr_ty.size();
                        // 物化到帧临时区 result_off (r13 相对)。
                        // 不能用动态 sub rsp 槽: 该槽在表达式求值
                        // 期间从不回收, 泄漏使后续 rsp 相对寻址
                        // (emit_sysv_call 的参数暂存槽/对齐垫) 全部
                        // 错位 — f().a 作 printf 实参时段错误/乱码。
                        // (寄存器交付的聚合值才需要走到这里: ≤8 全值在 rax,
                        //  9..16 在 rax:rdx; 更大尺寸的聚合不走寄存器。)
                        {
                            let result_off = self.complex_result_off();
                            self.emit_store(0, result_off, 8);
                            if struct_size > 8 {
                                self.emit_store(2, result_off + 8, 8);
                            }
                            // dst = 指向物化后的 struct 值
                            self.emit_lea_r13(dst, result_off);
                        }
                    }
                }
            }
        }
        // 2. 查找字段信息 (支持匿名 struct/union), 加上字段偏移
        //    注意: `->` 时 expr.ty() 是指针类型, 须解引用后再查字段
        let expr_ty = expr.ty();
        let target_ty =
            self.resolve_complete_struct_ty(Self::member_target_ty(expr_ty.clone(), *is_arrow));
        // `__attribute__((scalar_storage_order("big-endian")))`：本结构体的**直接标量
        // 字段**按大端存放（位域已在布局阶段镜像到高位起始）。
        let sso = match &target_ty {
            Type::Struct(_, _, _, r, _) | Type::Union(_, _, _, r, _) => *r,
            _ => false,
        };
        // 字段表留着给位域容器定宽（`bitfield_unit_size_in` 需要看到同单元
        // 全部位域）；匿名 struct/union 的字段在嵌套表里，顶层表仍按 offset 匹配。
        let (struct_fields, field_info) = match &target_ty {
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, false, _) => (
                fields.as_slice(),
                find_field(fields, &field.name).map(|(f, extra)| {
                    let mut fc = f.clone();
                    fc.offset += extra;
                    fc
                }),
            ),
            _ => (&[][..], None),
        };
        // VM struct 运行时成员偏移 (目标字段在首 VLA 字段之后,
        // pr82210): 偏移已加到 dst, 跳过静态偏移加法
        let vm_off_done = matches!(&target_ty, Type::Struct(_, _, _, _, _))
            && self.gen_vm_member_offset(&target_ty, &field.name, dst);
        // DEBUG: trace field resolution
        if std::env::var("DCC_DEBUG_FIELD").is_ok()
            && (field.name == "pBt"
                || (matches!(&expr_ty, Type::Ptr(p) if matches!(&p.base, Type::Struct(s,_,_,_, _) if s.as_str() == "Db"))))
        {
            eprintln!("[FIELD] name={} arrow={} expr_ty={:?} target_ty={:?} field_info={:?} ty={:?} vm_off_done={}",
                    field.name, is_arrow, expr_ty, target_ty,
                    field_info.as_ref().map(|f| (f.offset, format!("{:?}", f.ty))), ty, vm_off_done);
        }
        if std::env::var("DCC_DBG_NOFIELD").is_ok() && field_info.is_none() {
            eprintln!(
                "[NOFIELD] field={} arrow={} expr_ty={:?} target_ty={:?}",
                field.name, is_arrow, expr_ty, target_ty
            );
        }
        if std::env::var("DCC_DBG_CHAIN").is_ok()
            && (field.name == "pKeyInfo" || field.name == "pSorter" || field.name == "aSortFlags")
        {
            let sname = |t: &Type| -> String {
                match t {
                    Type::Struct(n, _, _, _, _) | Type::Union(n, _, _, _, _) => n.to_string(),
                    _ => crate::ast::type_kind_summary(t),
                }
            };
            let shape = |e: &Expr| -> &'static str {
                match e {
                    Expr::Member { is_arrow, .. } => {
                        if *is_arrow {
                            "M->"
                        } else {
                            "M."
                        }
                    },
                    Expr::Ident { .. } => "id",
                    Expr::Deref { .. } => "deref",
                    Expr::Index { .. } => "idx",
                    _ => "other",
                }
            };
            eprintln!("[CHAIN] {} field={} arrow={} expr_ty={} target={} off={:?} fty={} obj_shape={} obj_ty={} vm={}",
                self.current_func_name, field.name, is_arrow,
                crate::ast::type_kind_summary(&expr_ty), sname(&target_ty),
                field_info.as_ref().map(|f| f.offset),
                field_info.as_ref().map(|f| crate::ast::type_kind_summary(&f.ty)).unwrap_or_default(),
                shape(expr),
                crate::ast::type_kind_summary(&expr.ty()), vm_off_done);
        }
        if !vm_off_done {
            if let Some(ref f) = field_info {
                // dst 在 ModRM.r/m 上（`81 /0 id`），扩展位是 REX.B；写 0x44(REX.R)
                // 会把 /0 抬成 /8 = 未定义操作码。实测 `4c 81 c4` 被 objdump 读成
                // `rex.WR add $0x1,%rsp`。
                // 字段偏移超过 disp32 (超大结构体, 991014-1) 时 add_reg_byte_offset
                // 自动改走 movabs+add；放得下时字节与旧手写路径一致。
                self.add_reg_byte_offset(dst, f.offset as i64);
            }
        }
        // 3. 加载成员值 (位域 vs 普通)
        //
        // 段前缀：`p->a` / `q[i].a` / `p->a.b` 的基址可能是 `__seg_gs` 指针，而地址只是
        // 在普通算术后加上去的偏移 —— 前缀必须贴在**每一笔**访存前，故先算一次、各站点复用。
        let seg = self.seg_prefix_of_base(expr);
        // 数组字段 (如 decNumber 的 Unit lsu[1]): 值上下文中衰减为
        // 首元素地址 — dst 已持有该地址, 不得再按元素大小加载值,
        // 否则 `p = s->arr` 会把 arr[0] 的值当作地址.
        let field_is_array = match &field_info {
            Some(f) => matches!(f.ty, Type::Array(_, _)),
            None => matches!(ty, Type::Array(_, _)),
        };
        if !field_is_array {
            if let Some(ref f) = field_info {
                if let Some(bw) = f.bit_width {
                    // 位域读取: 加载容器 → 右移 → 掩码
                    // 容器宽度取真实存储单元（可能大于声明类型: 小类型位域被打包进
                    // 大单元的 高半时），否则只加载低字节再右移会把字段抹成 0。
                    let container_size = f.bitfield_unit_size_in(struct_fields);
                    // 加载容器值：自反 ModRM（同一个号既在 reg 又在 r/m）+ rm==4/5
                    // SIB/ disp8 规则，全部收收在 `emit_load_self_typed` 里（单一真源，
                    // 理由见那个入口的注释）。
                    self.emit_seg(seg);
                    if matches!(container_size, 1 | 2 | 4 | 8) {
                        // 位域容器一律按无符号取回（符号扩展由下面的位宽自己管）。
                        self.emit_load_self_typed(container_size, false, dst);
                    }
                    // SSO 大端：容器按大端解释后再移位（布局已把小端语系的
                    // bit_offset 镜像到高位起始，两者合起来与 GCC 一致）。
                    if sso {
                        self.emit_sso_byteswap(dst, container_size);
                    }
                    // 右移 bit_offset 位
                    if f.bit_offset > 0 {
                        // `C1 /5 ib` (shr dst, imm8, B64): dst 在 r/m → REX.B.
                        // 走 Bucket T 强制 C1 形式构造器 (即使 imm=1 也发 4 字节).
                        self.emit_insn(&Insn::shift_reg_imm8_c1_b64(
                            0b101,
                            dst,
                            f.bit_offset as u8,
                        ));
                    }
                    // 掩码: and dst, (1 << bw) - 1
                    if bw < 64 {
                        let mask: u64 = if bw == 64 { u64::MAX } else { (1u64 << bw) - 1 };
                        // imm32 在 REX.W 下会符号扩展到 64 位,
                        // 所以 >0x7FFFFFFF 的掩码不能用 imm32 编码
                        // (例如 bw=32 时 mask=0xFFFFFFFF 会被
                        // 符号扩展为 0xFFFFFFFFFFFFFFFF, 变成 no-op).
                        if mask <= 0x7FFFFFFF {
                            // 32 位有符号 imm32 可安全编码 (81 /4 id, B64).
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(4, dst, mask as i64));
                        } else {
                            // >32 位掩码: movabs tmp, mask; and dst, tmp
                            // 使用 rcx 作为临时寄存器 (如 dst==rcx 则用 rdx)
                            let tmp = if dst != 1 { 1 } else { 2 }; // rcx or rdx
                                                                    // movabs tmp, imm64: Bucket T 强制 B8+rd 形式 (不能走 mov_imm
                                                                    // C7 /0 符号扩展短形式, 否则高 32 位 mask 会被截断).
                            self.emit_insn(&Insn::movabs_reg_imm64(tmp, mask));
                            // and dst, tmp: tmp 在 reg 字段(REX.R), dst 在 r/m(REX.B).
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::And,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                tmp,
                            ));
                        }
                    }
                    // 有符号位域: 符号扩展
                    // 枚举位域符号性: GCC 对全部枚举值非负的 enum
                    // 取 unsigned int 作兼容类型, 此时位域按无符号
                    // 解释 (不得符号扩展); 含负值则为 int.
                    let is_unsigned = match &f.ty {
                        Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                        | Type::UShort
                        | Type::UChar
                        | Type::Bool => true,
                        Type::Enum(_, values, underlying) => match underlying {
                            Some(u) => !Self::is_signed_int(&u.base),
                            None => values.iter().all(|(_, v)| *v >= 0),
                        },
                        // `_BitInt` 位域的符号性只看它自己的 `unsigned`：
                        // `-funsigned-bitfields` 对它无效（bitint-34）。
                        Type::BitInt { unsigned, .. } => *unsigned,
                        _ => false,
                    };
                    if !is_unsigned && bw < 64 {
                        let sign_bit: u64 = 1u64 << (bw - 1);
                        let inv_mask: u64 = !((1u64 << bw) - 1);
                        if sign_bit <= 0xFFFFFFFF {
                            // 32 位符号位: 可用 imm32 编码 (REX.W F7 /0 id, B64).
                            // test dst, sign_bit.
                            self.emit_insn(&Insn::test_rm_reg_imm32_b64(dst, sign_bit as i64));
                            // jz +7 (跳过符号扩展): rel8 短跳, 固定偏移.
                            self.emit_insn(&Insn::short_jump_rel8(0x74, 0x07));
                            // or dst, inv_mask (填充高位, 81 /1 id, B64).
                            self.emit_insn(&Insn::alu_rm_reg_imm32_b64(1, dst, inv_mask as i64));
                        } else {
                            // >32 位: 用临时寄存器 (rcx/rdx)
                            let tmp = if dst != 1 { 1 } else { 2 };
                            // movabs tmp, sign_bit: Bucket T 强制 B8+rd 形式.
                            self.emit_insn(&Insn::movabs_reg_imm64(tmp, sign_bit));
                            // test dst, tmp: tmp 在 reg(REX.R), dst 在 r/m(REX.B).
                            self.emit_insn(&Insn::test_rm_reg(
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                tmp,
                            ));
                            // jz +N (跳过 movabs + or)
                            // movabs tmp, inv_mask (2+8=10 bytes) + or (3 bytes) = 13 bytes.
                            self.emit_insn(&Insn::short_jump_rel8(0x74, 13));
                            // movabs tmp, inv_mask.
                            self.emit_insn(&Insn::movabs_reg_imm64(tmp, inv_mask));
                            // or dst, tmp: tmp 在 reg(REX.R), dst 在 r/m(REX.B).
                            self.emit_insn(&Insn::alu_rm_reg_reg(
                                crate::codegen::x86_64::opcode::AluOp::Or,
                                crate::codegen::shared::asm_operand::Width::B64,
                                dst,
                                tmp,
                            ));
                        }
                    }
                } else if let Type::Complex(inner) = &f.ty {
                    // 复数字段: 按 complex rvalue 统一约定物化到
                    // result_off (rax=地址)。不能按标量加载到 dst —
                    // spill/比较端把 rax 当源地址 rep movsb, 标量加载
                    // 会让它以位模式值为指针 (foo().x 段错误)。
                    let isz = inner.base.size();
                    let result_off = self.complex_result_off();
                    self.mov(6, dst); // rsi = 字段地址
                    self.emit_lea_r13(7, result_off); // rdi = 物化槽
                    self.mov_imm(1, (isz * 2) as i128);
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // cld; rep movsb
                    if matches!(inner.base, Type::Float | Type::Double | Type::LongDouble) {
                        // 浮点 inner 结果约定: xmm0 = 实部
                        let pfx = if matches!(inner.base, Type::Float) {
                            0xF3u8
                        } else {
                            0xF2u8
                        };
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
                    }
                    self.emit_lea_r13(0, result_off);
                } else {
                    // 普通字段: 直接加载
                    let size = f.ty.size();
                    // float/double/long double 字段: 只加载到 xmm0
                    // 不能同时做 GP 加载，否则会把浮点位模式当整数写入 dst，
                    // 后续 mixed-type 比较（如 float > int）会错误地把该
                    // 位模式当作整数值用 cvtsi2ss 转换成浮点数。
                    if matches!(
                        f.ty,
                        Type::Float | Type::Double | Type::LongDouble | Type::Float128
                    ) {
                        // 单一真源：long double 必须 `fld tbyte [dst]`（旧写法
                        // movsd 只读 16 字节槽的低 8 字节，依赖“高 8 字节为 0
                        // 且就是 f64 位型”的旧不变量）。
                        // binary128 同理：movups 整 16 字节，只读低 8 字节会丢高半。
                        self.emit_seg(seg);
                        self.emit_load_scalar_float_at(&f.ty, dst);
                        // SSO 大端的 float/double：位模式按整数翻转（不解释数值）。
                        // long double / binary128 与 GCC 同类（对 XFmode 本就
                        // 报 unsupported），不处理。
                        if sso {
                            self.emit_sso_byteswap_xmm0(&f.ty);
                        }
                    } else if matches!(f.ty, Type::Int128 | Type::UInt128) {
                        // __int128 字段: 值模型 = (dst = 低 64, rdx = 高 64),
                        // 与 Ident/全局路径 (`gen_int128_load`) 同构。旧的
                        // "仅 1/2/4/8 发加载" 分支对 16 字节形状**不发任何
                        // 字节** —— dst 里留着的是成员地址本身, 低半读成垃圾
                        // (pr92904: 联合里读 `u.b` 得 404370 而非真值)。
                        self.emit_seg(seg);
                        self.gen_int128_load_at(dst, dst);
                        if sso {
                            self.emit_sso_byteswap_i128(dst, 2);
                        }
                    } else {
                        let is_signed = !matches!(
                            &f.ty,
                            Type::Bool
                                | Type::UChar
                                | Type::UShort
                                | Type::UInt
                                | Type::ULong
                                | Type::ULongLong
                                | Type::UInt128
                                | Type::BitInt { unsigned: true, .. }
                        );
                        self.emit_seg(seg);
                        // 按类型装载（自反 ModRM 的 REX/SIB 规则单源，见
                        // `emit_load_self_typed`）；非 1/2/4/8 的形状以前也不发任何字节。
                        if matches!(size, 1 | 2 | 4 | 8) {
                            self.emit_load_self_typed(size, is_signed, dst);
                        }
                        // SSO 只作用于整数/浮点标量：GCC 对 SSO 结构体的**指针**
                        // 字段不反转（实测 gcc 14：`char *p` 内存仍为小端）。
                        if sso && !matches!(f.ty, Type::Ptr(_)) {
                            self.emit_sso_byteswap(dst, size);
                        }
                    }
                }
            } else {
                let size = ty.size();
                // float/double/long double 字段: 只加载到 xmm0
                // 不能同时做 GP 加载，否则会把浮点位模式当整数写入 dst，
                // 后续 mixed-type 比较（如 float > int）会错误地把该
                // 位模式当作整数值用 cvtsi2ss 转换成浮点数。
                if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                    // 同上：单一真源，long double 走 `fld tbyte`，binary128 走 movups。
                    self.emit_seg(seg);
                    self.emit_load_scalar_float_at(ty, dst);
                    if sso {
                        self.emit_sso_byteswap_xmm0(ty);
                    }
                } else if matches!(ty, Type::Int128 | Type::UInt128) {
                    // 同上：字段信息缺失时 __int128 也要按两半加载
                    // (与上方 field_info 分支同构)。
                    self.emit_seg(seg);
                    self.gen_int128_load_at(dst, dst);
                    if sso {
                        self.emit_sso_byteswap_i128(dst, 2);
                    }
                } else {
                    let is_signed = !matches!(
                        ty,
                        Type::Bool
                            | Type::UChar
                            | Type::UShort
                            | Type::UInt
                            | Type::ULong
                            | Type::ULongLong
                            | Type::UInt128
                    );
                    self.emit_seg(seg);
                    // 同上：字段信息查不到时的那份同形代码，也收敛到同一个入口
                    // （以前两处各抄一遍字节，就是「同一个事实有两份副本」的现场）。
                    if matches!(size, 1 | 2 | 4 | 8) {
                        self.emit_load_self_typed(size, is_signed, dst);
                    }
                    // 同上：指针字段不参与 SSO 字节序反转。
                    if sso && !matches!(ty, Type::Ptr(_)) {
                        self.emit_sso_byteswap(dst, size);
                    }
                }
            }
        }
    }

    /// gen_expr 中 Expr::Ident arm 的搬迁体, 逐字复制, 未改逻辑。
    pub fn gen_expr_ident_rvalue(&mut self, e: &Expr, name: &Ident, ty: &Type, dst: u8) {
        if matches!(ty, Type::Array(_, _)) {
            // 数组标识符在值上下文中衰减为首元素地址 (C 数组到指针
            // 转换): int *p = arr; / return arr; / x ? arr1 : arr2。
            // 此前直接 gen_expr 会误读 a[0] 的值 (mov 而非 lea)。
            return self.gen_expr_decay(e, dst);
        }
        if matches!(ty, Type::Func(_, _)) && !self.var_map.contains_key(name.name.as_str()) {
            // 函数名作为值: 退化为函数地址
            // 沿作用域链解析嵌套函数引用 (支持兄弟/祖先定义的嵌套函数)
            if let Some((unique, hops, offs)) = self.resolve_nested_func_ref(&name.name) {
                // trampoline 地址 (hops>0 时经静态链访问定义父帧)
                self.load_trampoline_addr(dst, &unique, hops, &offs);
            } else {
                let effective_name = self
                    .nested_func_renames
                    .get(&self.current_func_name)
                    .and_then(|m| m.get(name.name.as_str()))
                    .cloned()
                    .unwrap_or_else(|| name.name.to_string());
                self.emit_func_addr(dst, &effective_name);
            }
        } else if matches!(ty, Type::Vector(_, _)) {
            // 向量变量: 标量逐元素加载到帧临时区 slot 0
            self.gen_vector_load(e);
        } else if self.is_global_not_local(&name.name) && matches!(ty, Type::Int128 | Type::UInt128)
        {
            self.gen_int128_load(&name.name);
            if dst != 0 {
                self.mov(dst, 0);
            }
        } else if self.is_global_not_local(&name.name) {
            // 浮点全局变量加载到 xmm0 (浮点值约定, 同局部变量);
            // 整数路径 emit_global_load 会把 double 装进 GP 寄存器,
            // 与 gen_float_binop 期望的 xmm0 不符 (TLS/普通全局都受影响)
            if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
                || matches!(ty, Type::Imaginary(_))
            {
                self.emit_global_float_load(&name.name, ty);
            } else if matches!(ty, Type::Complex(_)) {
                // _Complex 全局变量: 加载实部和虚部到帧临时区
                // rax 指向结果区, 供后续 spill_complex_operand 使用
                let inner_sz = match ty {
                    Type::Complex(ref inner) => inner.size(),
                    _ => 8,
                };
                let total_sz = inner_sz * 2;
                // 统一物化到 result_off (dcc complex rvalue 约定:
                // result_off 内存对 + xmm0 实部 + rax=地址),
                // 消费端 (gen_complex_part 非 lvalue 分支等) 按
                // result_off 读取; 旧目标 vector_temp_base 与
                // 消费端约定错位。
                let result_off = self.complex_result_off();
                let is_float_inner = matches!(
                    ty,
                    Type::Complex(ref inner)
                        if matches!(inner.base, Type::Float | Type::Double | Type::LongDouble)
                );
                let inner = match ty {
                    Type::Complex(ref c) => c.base.clone(),
                    _ => Type::Double,
                };
                if is_float_inner {
                    // long double 内层: 每个分量按 80-bit tbyte 加载到 st(0),
                    // 直接 fstp 落 result_off 的 16 字节槽;
                    // float/double 内层: global → xmm0 → movss/movsd 落槽。
                    if matches!(inner, Type::LongDouble) {
                        self.emit_global_float_load_x87_offset(&name.name, 0, &inner);
                        self.emit_x87_fstp_at(13, result_off as i32, &inner);
                        self.emit_global_float_load_x87_offset(&name.name, inner_sz as i32, &inner);
                        self.emit_x87_fstp_at(13, (result_off + inner_sz as i64) as i32, &inner);
                    } else {
                        let pfx = if matches!(inner, Type::Float) { 0xF3u8 } else { 0xF2u8 };
                        // 加载实部: global → xmm0 → [r13+result_off]
                        self.emit_global_float_load_to_xmm(0, &name.name, &inner);
                        self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x11], result_off);
                        // 加载虚部: global+inner_sz → xmm0 → [r13+result_off+inner_sz]
                        self.emit_global_float_load_to_xmm_offset(
                            0,
                            &name.name,
                            inner_sz as i32,
                            &inner,
                        );
                        self.emit_xmm0_r13_disp(
                            &[pfx, 0x41, 0x0F, 0x11],
                            result_off + inner_sz as i64,
                        );
                    }
                } else {
                    // 整数 complex 全局: 加载 16 字节到临时区
                    self.emit_global_addr(0, &name.name);
                    // rax = global addr, 拷贝到临时区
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
                    self.emit_lea_r13(7, result_off); // rdi = r13 + result_off
                    self.mov_imm(1, total_sz as i128);
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
                    self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb));
                    // cld; rep movsb
                }
                self.emit_lea_r13(0, result_off);
            } else {
                self.emit_global_load(dst, &name.name);
            }
        } else if matches!(ty, Type::Complex(_))
            && !(self.current_func_is_nested && self.upvar_offsets.contains_key(name.name.as_str()))
        {
            // _Complex 局部变量: 物化整体到 result_off (统一 rvalue
            // 约定: result_off 内存对 + xmm0 实部 + rax=地址)。
            // 旧实现落 mov_from_stack 按标量 8B 读, 实部/虚部全错。
            let inner_sz = match ty {
                Type::Complex(ref inner) => inner.size(),
                _ => 8,
            };
            let total_sz = inner_sz * 2;
            let result_off = self.complex_result_off();
            let src_off = self.var_offset(&name.name);
            self.emit_lea_r13(6, src_off); // rsi = &var
            self.emit_lea_r13(7, result_off); // rdi = result_off
            self.mov_imm(1, total_sz as i128);
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::Cld));
            self.emit_insn(&Insn::noarg(crate::codegen::x86_64::opcode::NoArgOp::RepMovsb)); // cld; rep movsb
            let pfx = if matches!(ty, Type::Complex(ref inner) if matches!(inner.base, Type::Float))
            {
                0xF3u8
            } else {
                0xF2u8
            };
            self.emit_xmm0_r13_disp(&[pfx, 0x41, 0x0F, 0x10], result_off);
            self.emit_lea_r13(0, result_off);
        } else if matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
            || matches!(ty, Type::Imaginary(_))
        {
            self.gen_float_load(&name.name, ty);
        } else if self.current_func_is_nested
            && self.upvar_offsets.contains_key(name.name.as_str())
            && matches!(ty, Type::Int128 | Type::UInt128)
        {
            let parent_off = self
                .upvar_offsets
                .get(name.name.as_str())
                .copied()
                .unwrap_or(0);
            self.load_upvar(0, parent_off, 8, &name.name);
            self.load_upvar(2, parent_off + 8, 8, &name.name);
            if dst != 0 {
                self.mov(dst, 0);
            }
        } else if self.current_func_is_nested && self.upvar_offsets.contains_key(name.name.as_str())
        {
            let parent_off = self
                .upvar_offsets
                .get(name.name.as_str())
                .copied()
                .unwrap_or(0);
            self.load_upvar(dst, parent_off, ty.size(), &name.name);
        } else {
            // __int128 变量加载 (两个 64 位槽)
            if matches!(ty, Type::Int128 | Type::UInt128) {
                let off = self.var_offset(&name.name);
                self.load_stack(dst, off); // low 64 bits
                self.load_stack(2, off + 8); // high 64 bits → rdx
                if dst != 0 { /* rax already set */ }
            } else {
                self.mov_from_stack(dst, &name.name);
            }
        }
        // 整数提升: char/short → int
        if ty.is_int() {
            self.gen_int_promote(dst, ty);
        }
    }
}
