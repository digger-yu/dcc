// src/codegen/x86_64/emit/expr/compound.rs
// 复合/组合表达式 codegen (gen_expr 中的 Expr::Comma / Expr::Cond / ComplexLit /
// CompoundLit / InitList rvalue arm)。
//
// 本文件由 mod.rs 逐字搬迁而来 (batch F3~F8): arm body 原样剪切进 `impl Codegen`
// 新方法, 缩进层级与 gen_expr 内层 match 完全一致, 语义 diff 为 0。
// 旧影子 `gen_compound_expr` / `gen_ternary_operator` 自由函数 (unimplemented!
// 占位, 与生产 Cond arm 的 emit_truth_flags 约定不一致) 已按"以生产代码为准"作废。

use crate::ast::{Expr, InitItem, Type};
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::{AggDst, BinOp, Codegen, JumpKind, UnOp};

impl Codegen {
    /// gen_expr Comma 分支 (batch F3 逐字搬迁: Expr::Comma arm)。
    pub fn gen_expr_comma(&mut self, e: &Expr, dst: u8) {
        if let Expr::Comma { l, r, .. } = e {
            // 逗号运算符: 求值 lhs 丢弃, 求值 rhs 结果放入 dst
            self.gen_expr(l, Self::EVAL_BASE);
            self.gen_expr(r, dst);
        }
    }

    /// gen_expr 三元条件分支 (batch F4 逐字搬迁: Expr::Cond arm)。
    pub fn gen_expr_cond(&mut self, e: &Expr, dst: u8) {
        if let Expr::Cond {
            cond, then_, else_, ..
        } = e
        {
            let ty = e.ty();
            // 聚合三元 (`c ? s1 : s2`) 的值是一整个对象, 装不进 rax(:rdx)。
            // 交付形态与复合字面量 / 链式赋值 / 语句表达式同一条轴
            // (`rvalue_is_buffer_addr`): 选中支整块拷进帧内临时槽, dst = 槽地址。
            // 旧分发把两支按标量落进 dst, 只有首个 8 字节是真数据, 其余是残值:
            // lemon parser 的
            // `yymsp[-10].minor.yy0 = (…n==0 ? yymsp[-7].minor.yy0 : yymsp[-6].minor.yy0);`
            // 于是把 `Token.n` 留成垃圾, sqlite3 的 CREATE TRIGGER 按 7.9MB
            // 调 sqlite3DbStrNDup (段错误或假 OOM)。
            if Self::cond_materializes_aggregate(&ty) {
                let slot = self.alloc_sret_slot(ty.size());
                let agg = AggDst::Local {
                    off: slot,
                    vla: None,
                };
                let le = self.fresh_label();
                let lend = self.fresh_label();
                self.gen_cond_jump_to(cond, &le, false);
                self.gen_aggregate_assign_to(&agg, &ty, then_);
                self.jmp_rel32(&lend, JumpKind::Jmp);
                self.label(&le);
                self.gen_aggregate_assign_to(&agg, &ty, else_);
                self.label(&lend);
                self.emit_lea_r13(dst, slot);
                return;
            }
            // 窄切片 if-conversion：`c ? a : b` 里「单比较 + 纯标量叶子」这一族
            // 不再发 jcc，而是 `cmp` 之后用 `cmov` 选值（见 `try_gen_expr_cond_cmov`）。
            // 返回 true 表示整条已经发完，调用方直接走人。
            if self.try_gen_expr_cond_cmov(cond, then_, else_, &ty, dst) {
                return;
            }
            let le = self.fresh_label();
            let lend = self.fresh_label();
            let then_ty = then_.ty();
            let else_ty = else_.ty();
            self.gen_cond_jump_to(cond, &le, false);
            self.gen_expr(then_, dst);
            // 两支类型不同时必须各自归一到 `?:` 的结果类型。旧版直接落 dst，
            // `e ? e : 4.0 < -c` 的 int 分支把 0/1 留在 rax 而 xmm0 仍是 4.0，
            // 于是 -0.0 分支被误判为真（pr126637 运行期死循环）。
            self.convert_implicit_value_in_reg(dst, &ty, &then_ty);
            self.jmp_rel32(&lend, JumpKind::Jmp);
            self.label(&le);
            self.gen_expr(else_, dst);
            self.convert_implicit_value_in_reg(dst, &ty, &else_ty);
            self.label(&lend);
        }
    }

    /// 三元的 `cmp + cmov` if-conversion（窄切片，-O2 起、`DCC_IFCONV=0` 可关）。
    ///
    /// 产物目标：`a < b ? a : b` 由
    /// `cmp; jge L; mov a; jmp E; L: mov b; E:` 变成 `cmp; mov b; mov a,%t; cmovl %t`
    /// —— 一条条件跳转与一条 `jmp` 消失，也不再有分支预测失败点。gcc -O2 对同一个
    /// 形状就是 `cmp; mov; mov; cmov`（有符号 `int` 经提升后 3 条），指令数不增。
    ///
    /// 判据全是**形态**，逐条都写了「不满足会怎样」：
    ///
    /// * 结果类型 4/8 字节整数或指针。`_Bool` 排除：它的归一化要发 `test`
    ///   （`convert_implicit_value_in_reg` 的 Bool 臂），会把 cmp 的 flags 清掉；
    ///   `__int128` 排除：值在 `rax:rdx` 一对里，一条 `cmov` 搬不完；1/2 字节的
    ///   窄整型在本后端经 `?:` 的提升就落到 `int`，这里不另开口子。
    /// * 条件必须**求值成 GP 里的标量**（`cmp_flags_types_ok`）。`&&`/`||`/`!` 不接：
    ///   它们现在的产物是「短路 + jcc」，材料化成 0/1 再 `test` 反而更长。
    /// * 两支都是纯标量叶子（字面量 / 名字 / 转换套出来的叶子）。cmov 要求两支都
    ///   求值，所以「读一次」必须没有可观察性：volatile 局部、**文件作用域对象**
    ///   （限定符记在 `VarDecl::quals` 上，这一层看不到）、以及带调用的支一律不接。
    /// * `dst` 不是两支里任何变量的**家**：本形状先写 `dst ← else`，哪一支读着
    ///   `dst` 里的家，就先被那一写盖掉。
    ///
    /// 寄存器纪律：**不向池要新号**，只用本层右操作数暂存号
    /// （`pick_rhs_stage_avoiding`，跳过 `dst` 与外层正占着的号）——那是后端本来
    /// 就「求值窗口内可自由改写」的那格 scratch，不占序言、不占帧。取号必须在
    /// 条件求值**之后**（条件里可能有调用，会毁掉 caller-saved 号）。真的取不到号
    /// 时退回分支形状，但**复用刚算出的条件码**发跳转，绝不把条件再求值一次。
    ///
    /// 两条**逐位等价**的理由（这是敢直接搬位的依据，不是"看起来对"）：
    ///   * 两支都用与旧路径完全相同的 `gen_expr` + `convert_implicit_value_in_reg`
    ///     序列物化，只是目的地换成了 `tmp`。同一条指令流写到不同号上，写多少位
    ///     （32 位写清零高半、`movsxd` 写满 64 位）由指令本身决定，与目的号无关，
    ///     所以 `tmp` 的位型 = 旧路径落在 `dst` 上的位型。
    ///   * `cmov` 用 **B64**：它原样复制 `tmp` 的 64 位，其中「序列没写的高位」在
    ///     两边是同一个值（32 位写已清零），因此与旧路径的 `mov dst, ...` 逐位相同。
    ///     不用 B32 是故意的：那会把「序列已写满 64 位」的情形（`movsxd`）截回零扩展。
    ///
    /// flags 纪律：cmp/test 与 `cmov` 之间只夹两支取值（`mov`/`movsx`/`movzx` 一族，
    /// 都不写 flags），条件码在 `gen_cond_flags` 返回时就已经取走，不依赖 `last_cmp`。
    fn try_gen_expr_cond_cmov(
        &mut self,
        cond: &Expr,
        then_: &Expr,
        else_: &Expr,
        ty: &Type,
        dst: u8,
    ) -> bool {
        if !ifconv_on() || self.opt_level < 2 {
            return false;
        }
        // 结果类型：标量 GP 能整字搬的 4/8 字节整数或指针。
        let res_ok = (Self::is_integer_type(ty)
            && matches!(ty.size(), 4 | 8)
            && !matches!(ty, Type::Int128 | Type::UInt128 | Type::Bool))
            || matches!(ty, Type::Ptr(_));
        if !res_ok || crate::ast::type_has_volatile(ty) {
            return false;
        }
        // 条件的值必须是 GP 里的标量（比较表达式恒为 `int`，真值形则是整型/指针）。
        if !Self::cmp_flags_types_ok(&cond.ty()) {
            return false;
        }
        // `&&`/`||`/`!` 不接：它们现在的产物是「短路 + jcc」，材料化成 0/1 再
        // `test` 反而更长（多一条 setcc 与一条 jmp）。
        match cond {
            Expr::Binop {
                op: BinOp::AndAnd | BinOp::OrOr,
                ..
            } => {
                return false;
            },
            Expr::Unary { op: UnOp::Not, .. } => {
                return false;
            },
            _ => {},
        }
        // 两支都得是无副作用叶子；`volatile` 的读写次数本形状会改变。
        if !Self::ifconv_leaf_ok(then_) || !Self::ifconv_leaf_ok(else_) {
            return false;
        }
        if self.ifconv_leaf_unsafe(then_, dst) || self.ifconv_leaf_unsafe(else_, dst) {
            return false;
        }
        // 条件只求值一次，结果直接是条件码：比较臂会把 `cmp` 的条件码交出来；
        // 交不出来（折叠成常量、`&&`/调用等走材料化的形状）时值已在 `EVAL_BASE`
        // 里，按分支语境同一座 `emit_truth_flags` 现取标志位，条件码为「非零」。
        let cc = match self.gen_cond_flags(cond) {
            Some(c) => c,
            None => {
                self.emit_truth_flags(&cond.ty());
                crate::codegen::x86_64::opcode::CondCode::Ne
            },
        };
        // 取号必须在条件求值**之后**：条件里可能有调用，会毁掉 caller-saved 号。
        let tmp = self
            .reg_bank
            .pick_rhs_stage_avoiding(dst, self.stage_reserved)
            .filter(|&t| t != dst);
        let Some(tmp) = tmp else {
            // 没有可借的号：退回分支形状，但**条件已经算完**，flags 就在手里 ——
            // 用刚拿到的条件码发跳转，不再求值第二次（所以条件带副作用也安全）。
            let Some(kind) = Self::jump_kind_for_cc(cc.inverse()) else {
                return false;
            };
            let l_else = self.fresh_label();
            let l_end = self.fresh_label();
            self.jmp_rel32(&l_else, kind);
            let then_ty = then_.ty();
            self.gen_expr(then_, dst);
            self.convert_implicit_value_in_reg(dst, ty, &then_ty);
            self.jmp_rel32(&l_end, JumpKind::Jmp);
            self.label(&l_else);
            let else_ty = else_.ty();
            self.gen_expr(else_, dst);
            self.convert_implicit_value_in_reg(dst, ty, &else_ty);
            self.label(&l_end);
            return true;
        };
        // 顺序与 gcc 一致：else 落 dst，then 落 tmp，条件成立时 cmov 覆盖。
        let else_ty = else_.ty();
        self.gen_expr(else_, dst);
        self.convert_implicit_value_in_reg(dst, ty, &else_ty);
        let then_ty = then_.ty();
        self.gen_expr(then_, tmp);
        self.convert_implicit_value_in_reg(tmp, ty, &then_ty);
        self.emit_insn(&Insn::cmovcc_reg_reg(
            cc,
            crate::codegen::shared::asm_operand::Width::B64,
            dst,
            tmp,
        ));
        true
    }

    /// if-conversion 的两支白名单：字面量 / 标量名 / 转换套出来的标量叶子。
    ///
    /// 判据与 `scalar_load_shape` 同族但更窄：这里不接 `Member`/`Deref`/`Index`，
    /// 因为两支都要**无条件**求值 —— 一旦其中一支是访存链，`dst` 与 `tmp` 的
    /// 先后次序就要重排，代价与收益不成比例。
    fn ifconv_leaf_ok(e: &Expr) -> bool {
        match e {
            Expr::Int { .. } | Expr::Char { .. } => true,
            Expr::Ident { ty, .. } => Self::ifconv_scalar_ty_ok(ty),
            Expr::Cast { ty, e: inner, .. } => {
                Self::ifconv_scalar_ty_ok(ty) && Self::ifconv_leaf_ok(inner)
            },
            _ => false,
        }
    }

    /// 叶子本身能装进一个 GP 寄存器整字：整数/指针/`_Bool`，排除 128 位与 volatile。
    fn ifconv_scalar_ty_ok(ty: &Type) -> bool {
        (Self::is_integer_type(ty) || matches!(ty, Type::Ptr(_)))
            && !matches!(ty, Type::Int128 | Type::UInt128)
            && !crate::ast::type_has_volatile(ty)
    }

    /// 这支叶子在 if-conversion 下**不安全**的三条理由（见 `try_gen_expr_cond_cmov`）：
    ///
    /// 1. `volatile` 局部：本形状把「读一次」变成「两支都读」；
    /// 2. 文件作用域对象：`volatile`/`_Atomic`/段限定记在 `VarDecl::quals` 上，而
    ///    `Expr::Ident` 只带名字与类型 —— 后端在这一层**判不了**，一律按可观察处理
    ///    （宁可少折一条，不能静默多读一次：实测 `c ? v1 : v2` 的 `volatile int`
    ///    全局会漏过去，产物里两支都被读了）；
    /// 3. 名字的家正好是 `dst`：本形状先写 `dst`，那支就读到自己的新值了。
    fn ifconv_leaf_unsafe(&self, e: &Expr, dst: u8) -> bool {
        match e {
            Expr::Ident { name, .. } => {
                let n = name.name.as_str();
                self.volatile_locals.contains_key(n)
                    || self.is_global_not_local(n)
                    || self.name_homed_in(n, dst)
            },
            Expr::Cast { e: inner, .. } => self.ifconv_leaf_unsafe(inner, dst),
            _ => false,
        }
    }

    /// 这个名字的家是否是 GP 的 `dst` 号（三张表：函数内家 / 文件作用域绑定 / 后端自选）。
    fn name_homed_in(&self, name: &str, dst: u8) -> bool {
        let is_dst = |loc: &crate::location::Location| {
            matches!(
                loc,
                crate::location::Location::Reg(r)
                    if r.bank == crate::location::RegBank::Gp && r.n == dst
            )
        };
        self.homes
            .get(name)
            .map(|(l, _)| is_dst(l))
            .unwrap_or(false)
            || self
                .global_homes
                .get(name)
                .map(|(l, _)| is_dst(l))
                .unwrap_or(false)
            || self.auto_homes.get(name).map(is_dst).unwrap_or(false)
    }

    /// gen_expr 复合字面量分支 (batch F7 逐字搬迁: Expr::CompoundLit arm)。
    /// (type){...}: 栈上分配可变内存, 初始化后返回地址到 dst。
    pub fn gen_expr_compound_lit(&mut self, e: &Expr, dst: u8) {
        if let Expr::CompoundLit { ty, inits, span } = e {
            if let Type::Vector(elem_ty, n) = ty {
                self.gen_vector_init_rvalue(inits, &elem_ty.base, *n, 0);
                let vec_size = elem_ty.base.size() * n;
                let temp_off = self.vector_temp_base(0, vec_size);
                self.emit_lea_r13(dst, temp_off);
                return;
            }
            // 复合字面量: (type){...} - 在栈上分配可变内存, 初始化后返回地址
            // 用唯一名称注册到 var_map, 复用 register_var 的栈分配逻辑。名字后缀用发射序
            // 而不是 `pos()`（已发射字节数），见 `Codegen::next_late_site` 的注释。
            let compound_name = format!("__compound_lit_{}", self.next_late_site());
            if std::env::var_os("DCC_LATE_ALLOC").is_some() {
                eprintln!(
                    "CFLIT func={} at {}:{} ty={:?} slots={}",
                    self.current_func_name,
                    span.line,
                    span.col,
                    ty,
                    Self::var_alloc_slots(ty)
                );
            }
            let base_offset = self.register_var(&compound_name, ty);
            // 生成初始化代码
            self.gen_init_list_at(base_offset, ty, inits);
            // dst = r13 + base_offset (compound lit address)
            self.emit_lea_r13(dst, base_offset);
        }
    }

    /// gen_expr 初始化列表 rvalue 分支 (batch F7 逐字搬迁: Expr::InitList arm)。
    /// 向量 / 标量 brace 初始化 / 不支持类型 (ud2) 三路由。
    pub fn gen_expr_init_list(&mut self, e: &Expr, dst: u8) {
        if let Expr::InitList { inits, .. } = e {
            if let Type::Vector(elem_ty, n) = e.ty() {
                self.gen_vector_init_rvalue(inits, &elem_ty.base, n, 0);
                // rax 指向临时槽, 供后续 aggregate_assign 使用
                let vec_size = elem_ty.base.size() * n;
                let temp_off = self.vector_temp_base(0, vec_size);
                self.emit_lea_r13(0, temp_off);
            } else if e.ty().is_arith() || e.ty().is_ptr() || matches!(e.ty(), Type::Bool) {
                // 标量初始化列表 (如 `int x = {1};` 或带 brace 的复合字面量):
                // 第一个元素就是要赋的值, 后续 (C99 6.7.8/11) 只能是 0
                if let Some(first) = inits.first() {
                    let v = match first {
                        InitItem::Expr(ex) => ex,
                        InitItem::Designated { value, .. } => value,
                    };
                    self.gen_expr(v, dst);
                } else {
                    self.mov_imm(dst, 0);
                }
            } else {
                self.expr_warn(
                    e,
                    &format!(
                        "codegen unsupported InitList rvalue for {:?}; emitted as ud2",
                        e.ty()
                    ),
                );
                self.emit_insn(&Insn::ud2()); // ud2
                self.mov_imm(dst, 0);
            }
        }
    }

    /// gen_expr 复数字面量分支 (batch F9 逐字搬迁: Expr::ComplexLit arm)。
    pub fn gen_expr_complex_lit(&mut self, e: &Expr, _dst: u8) {
        match e {
            Expr::ComplexLit { real, imag, ty, .. } => {
                // C99 虚数字面量 (4.0i / 3j): 实部 → xmm0, 整个复数对写入
                // 帧临时区 result_off (与 gen_complex_binop 结果布局一致),
                // 供后续整体赋值 / __real__ / __imag__ 读取。
                let inner = match ty {
                    Type::Complex(i) => i.base.clone(),
                    _ => Type::Double,
                };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                if matches!(inner, Type::Float | Type::Double | Type::LongDouble | Type::Float128) {
                    self.gen_float_imm_load(*real, &inner); // xmm0 = 实部
                    self.gen_float_store_at(result_off, &inner);
                    self.gen_float_imm_load(*imag, &inner); // xmm0 = 虚部
                    self.gen_float_store_at(result_off + inner_sz, &inner);
                    // 实部重新载入结果通道 (结果约定)。SSE 内型 (f/d/_Float128)
                    // 这一步是 `movss/movsd/movupd xmm0, [rip+c]`，无副作用；
                    // `long double` 的值通道是 **x87 st(0)**，`gen_float_imm_load`
                    // 发的是 `fldt`（压栈），而这里没有任何消费方会把 st(0) 弹掉
                    // —— 分量握手全走 result_off 内存对。于是每求值一个复数字面量
                    // 就永久漏 1 枚 x87 栈项（8 项满后回绕，后续 `fstpt` 写出
                    // 0xFFFFC000… 的 indefinite 值）。实测 `_Complex long double`
                    // s3.c = 11+12i 的虚部读到 -nan；连续 6 个复数字面量赋值后
                    // 触发（compat/struct-by-value-18 的 testva 第三分量）。
                    if !self.float_in_st0(&inner) {
                        self.gen_float_imm_load(*real, &inner);
                    }
                } else {
                    // 整数内型 (_Complex int/short/char):
                    // 实部/虚部按类型宽度存储, 避免 store_stack(8B)
                    // 在 isz < 8 时覆盖相邻虚部槽.
                    self.mov_imm(0, real.as_f64() as i128);
                    self.emit_store(0, result_off, inner_sz as usize);
                    self.mov_imm(0, imag.as_f64() as i128);
                    self.emit_store(0, result_off + inner_sz, inner_sz as usize);
                    self.mov_imm(0, real.as_f64() as i128);
                }
                // rax = 指向 complex 值 (spill_complex_operand / 整体赋值
                // 从 rax rep movsb 物化; 浮点路径 rax 已被 imm 加载破坏)
                self.emit_lea_r13(0, result_off);
            },
            Expr::ComplexIntLit { real, imag, ty, .. } => {
                // 整型虚数字面量 (3j / 9007199254740993j): 分量是精确
                // i128，按类型宽度直存，严禁经 f64 中转（|i| >= 2^53 丢精度）。
                let inner = match ty {
                    Type::Complex(i) => i.base.clone(),
                    other => other.clone(),
                };
                let inner_sz = inner.size() as i64;
                let result_off = self.complex_result_off();
                self.mov_imm(0, *real);
                self.emit_store(0, result_off, inner_sz as usize);
                self.mov_imm(0, *imag);
                self.emit_store(0, result_off + inner_sz, inner_sz as usize);
                self.mov_imm(0, *real);
                self.emit_lea_r13(0, result_off);
            },
            _ => {},
        }
    }
}

/// 三元 `cmp + cmov` if-conversion 的开关（默认开；`DCC_IFCONV=0` 关）。
///
/// 与 `DCC_ADDR_FOLD` 同形：读一次缓存，A/B 两臂各跑一遍进程即可逐字节对比。
fn ifconv_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("DCC_IFCONV")
            .map(|s| s != "0")
            .unwrap_or(true)
    })
}
