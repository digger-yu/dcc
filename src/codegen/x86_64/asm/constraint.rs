//! asm/constraint.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan §3.1 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::asm_source::AsmPassthroughRecord;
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
    pub(crate) fn asm_constraint_is_address(constraint: &str) -> bool {
        constraint.chars().any(|c| c == 'p')
    }
    pub(crate) fn asm_constraint_is_gp(constraint: &str) -> bool {
        let letters: Vec<char> = constraint
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        letters
            .iter()
            .any(|c| matches!(c, 'r' | 'R' | 'q' | 'Q' | 'a' | 'b' | 'c' | 'd' | 'S' | 'D'))
    }
    pub(crate) fn asm_constraint_is_immediate(constraint: &str) -> bool {
        constraint
            .chars()
            .any(|c| matches!(c, 'i' | 'n' | 'I' | 'N' | 'M' | 'X' | 'E'))
    }
    /// 约束里**只有**立即数类字母（没有任何寄存器/内存类备选）。
    ///
    /// 判据本体在 `codegen::shared::asm_constraints`，与 `opt.rs` 内联时的操作数
    /// 代回共用同一口径（那里必须知道哪个操作数「非要常量不可」）。
    pub(crate) fn asm_constraint_is_immediate_only(constraint: &str) -> bool {
        crate::codegen::shared::asm_constraints::constraint_is_immediate_only(constraint)
    }
    /// 判据本体在 `codegen::shared::asm_constraints`：SSA 往返（`ssa/build.rs` 把
    /// 这类操作数降级成**地址**、`ssa/expr_rebuild.rs` 再把地址包回左值）读的是
    /// 同一份表。发射层若在这里另留一份副本，下游一旦只改一边，IR 里的值/地址
    /// 语义就分叉（报告 §5.27）。
    pub(crate) fn asm_constraint_prefers_memory(constraint: &str, is_inout: bool) -> bool {
        crate::codegen::shared::asm_constraints::constraint_prefers_memory(constraint, is_inout)
    }
    pub(crate) fn asm_constraint_wants_mmx(constraint: &str) -> bool {
        let core = constraint.trim_start_matches(['=', '+', '&']);
        if core.contains('{') {
            return false;
        }
        core.chars()
            .filter(|c| c.is_ascii_alphabetic())
            .any(|c| c == 'y')
    }
    pub(crate) fn asm_constraint_wants_x87(constraint: &str) -> Option<u8> {
        let core = constraint.trim_start_matches(['=', '+', '&']);
        if core.contains('{') {
            return None;
        }
        let letters: Vec<char> = core.chars().filter(|c| c.is_ascii_alphabetic()).collect();
        if letters.contains(&'t') {
            return Some(0);
        }
        if letters.contains(&'u') {
            return Some(1);
        }
        if letters.contains(&'f') {
            return Some(0);
        }
        None
    }
    pub(crate) fn asm_constraint_wants_xmm(constraint: &str) -> Option<u8> {
        let letters: Vec<char> = constraint
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        if letters.contains(&'x') {
            // 默认 128 位; "Yt" 是 xmm, "Xf" 是 32 位, "Yx" 是 64 位
            return Some(128);
        }
        if letters.contains(&'Y') {
            return Some(128);
        }
        None
    }
    /// Returns true if `ty` can legally be bound to an SSE (xmm) register
    /// constraint. SysV long double and complex long double are x87-only
    /// types; gcc rejects them with "inconsistent operand constraints".
    pub(crate) fn asm_type_allows_xmm(ty: &Type) -> bool {
        match ty {
            Type::LongDouble => false,
            Type::Complex(inner) | Type::Imaginary(inner) => {
                !matches!(inner.base, Type::LongDouble)
            },
            _ => true,
        }
    }
    pub(crate) fn asm_imm_needs_parens(s: &str) -> bool {
        let s = s.strip_prefix('$').unwrap_or(s);
        if s.is_empty() {
            return false;
        }
        // 跳过首字符 (可能是负号或数字), 然后检查是否有运算符
        let bytes = s.as_bytes();
        for b in bytes.iter().skip(1) {
            match b {
                b'+' | b'-' | b'*' | b'/' | b'|' | b'&' | b'^' => return true,
                _ => {},
            }
        }
        false
    }
    /// 静态可求值的 lvalue 地址（`符号 + 常量字节偏移`）。
    ///
    /// 只认「全局对象 → 常量字段偏移」这条链：`pv_ops.cpu.irq_disable` 这类
    /// `"m" (array.op)` 操作数在 GCC 里就展开成 `sym+off(%rip)`，是**不带寄存器、
    /// 不带前缀**的 6 字节内存操作数。指针基（`->`）、下标、VLA 结构体都返回
    /// `None`，保持原来的取址路径（地址进 scratch 寄存器，模板里用 `(%reg)`）。
    ///
    /// 为什么必须有它：`call *%[paravirt_opptr]` 的 operand 就是这种形状，
    /// 落到寄存器形式会编成 `call *(%rbx)` —— 语义对、字节形状错，内核
    /// `alt_replace_call()` 只认 `ff 15 disp32`（§5.32）。
    fn asm_static_sym_addr(&self, e: &Expr) -> Option<(String, i64)> {
        match e {
            Expr::Ident { name, .. } => {
                if self.is_global_not_local(&name.name) {
                    Some((self.resolve_global_key(&name.name).to_string(), 0))
                } else {
                    None
                }
            },
            // `*(&obj)` 的退化形态：左值地址就是 `&obj` 的值。
            Expr::Deref { e, .. } => self.asm_static_ptr_value(e),
            Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                // `base.f` 的地址 = base 的地址 + 偏移；`p->f` 的地址 = p 的**值** + 偏移。
                // 两种形态在 SSA 重建后的地址链上都会出现：`"m"(pv_ops.cpu.a)` 内联后是
                // `&(&pv_ops.cpu)->a`（`MemberAddr{obj: _t}` 的 obj 被内联成 `AddrOf{Member}`，
                // `is_arrow` 为真）。静态链只沿「全局对象 → 常量字段」走，指针变量在
                // `asm_static_ptr_value` 里就断开了，不会误把加载值当符号地址。
                let (sym, off) = if *is_arrow {
                    self.asm_static_ptr_value(expr)?
                } else {
                    self.asm_static_sym_addr(expr)?
                };
                let target_ty =
                    self.resolve_complete_struct_ty(Self::member_target_ty(expr.ty(), *is_arrow));
                if target_ty.has_vla() {
                    return None;
                }
                let foff = match &target_ty {
                    Type::Struct(_, fields, _, _) | Type::Union(_, fields, _, false) => {
                        find_field(fields, &field.name).map(|(f, extra)| f.offset + extra)?
                    },
                    _ => return None,
                };
                Some((sym, off + foff as i64))
            },
            _ => None,
        }
    }
    /// `e` 作为**指针值**时的静态形态（`符号 + 常量字节偏移`）。
    ///
    /// 与 [`Self::asm_static_sym_addr`]（左值取址）分工：SSA 把 `"m"` 操作数降级成
    /// **地址**、重建时包回 `*addr`（`ssa/build.rs::lower_lvalue_addr` →
    /// `InstKind::AddrOf` → `Expr::AddrOf`），所以发射层看到的是 `Deref{ e: AddrOf{…} }`。
    /// 地址表达式的值就是「取址」的结果，递归回左值链即可。
    ///
    /// 只认**真正静态**的形状：裸 `Ident` 一律不认 —— 指针**变量**的 `Ident` 值是
    /// 一次加载（且是 `"m"(*p)` 语义），把它当成符号地址就是静默错值。指针值形态的
    /// 变量（`&x` / 数组名 / 函数名）在 SSA 里都会带上 `AddrOf`，故不需要裸 Ident。
    fn asm_static_ptr_value(&self, e: &Expr) -> Option<(String, i64)> {
        match e {
            Expr::AddrOf { e, .. } => self.asm_static_sym_addr(e),
            // 指针到指针的转型不改变地址值。
            Expr::Cast { e, .. } => self.asm_static_ptr_value(e),
            _ => None,
        }
    }
    /// 内存操作数（`"m"` / `"+m"`）的地址形态。
    ///
    /// `dst` 是调用方预分配并已登记所有权的地址暂存号（见
    /// `build_asm_operand_map` 的预扫描）：地址必须在整条 asm 期间活着，
    /// 模板里直接展开成 `(%reg)`。
    ///
    /// `allow_static_rip` 只在操作数是**间接跳转目标**（`call *%N` / `jmp *%N`）
    /// 时为真：那是 `sym+off(%rip)` 唯一确定正确的场景（§5.32）。per-cpu 的
    /// `"m"`（`mov %1,%%gs:%0`、`xadd %%q1,%0`）不能静态化：段前缀会作用到
    /// 符号的链接地址上，且 xadd/mov 的编码分支只认寄存器/内存形态。
    pub(crate) fn asm_memory_operand_str(
        &mut self,
        expr: &Expr,
        dst: u8,
        allow_static_rip: bool,
    ) -> Option<String> {
        // 命名地址空间（`CONFIG_CC_HAS_NAMED_AS`）下，percpu 模板里**没有** `%%gs:`，
        // 段前缀只剩操作数类型上的 `__seg_gs`/`__seg_fs`。丢掉它就是静默访错内存；
        // 补前缀必须和普通 load/store 走同一入口（`lvalue_seg_prefix`），否则
        // `p[i]`/`q->a`/cast 这些「基址带段」的形状会各漏一层。
        //
        // 前缀一旦存在就**不能**走静态 `sym(%rip)` 形态：`SegMem` 只能表示
        // `disp(%reg)`，放不下符号位移；`%gs:sym(%rip)` 会被 mini-asm 解析成
        // 段+零位移，正是 §5.84 里 `xadd` 报 `unsupported xadd operand pattern` 的来源。
        // 改为把地址 lea 进暂存寄存器，发 `%gs:(%reg)`，语义等价。
        let seg = self
            .lvalue_seg_prefix(expr)
            // 表达式本身要是还留着指针形态（`"m"` 操作数也可能是 `*p` 的地址值），
            // 再看一眼它的 pointee 段标注。
            .or_else(|| Self::ptr_seg_prefix(&expr.ty()))
            .map(|b| if b == 0x65 { "%gs:" } else { "%fs:" });
        if let Expr::Ident { name, .. } = expr {
            // 局部优先: 与全局同名的参数/局部变量必须走栈槽而非 rip
            if self.is_global_not_local(&name.name) {
                // static local 的符号键是函数限定唯一名 (.LslN.func.x),
                // 必须经 resolve_global_key 解析后才能命中 sym_index
                let key = self.resolve_global_key(&name.name).to_string();
                if let Some(seg) = seg {
                    self.emit_global_addr(dst, &name.name);
                    return Some(format!("{seg}(%{})", Self::gp_reg_name(dst)?));
                }
                return Some(format!("{key}(%rip)"));
            }
            let off = self.var_offset(&name.name);
            return Some(format!("{off}(%r13)"));
        }
        // 全局对象的常量字段链：直接发 `sym+off(%rip)`，与 GCC 同形。
        // 寄存器形式（`(%rbx)`）语义等价，但 `call *(%rbx)` 会让内核 alternatives
        // 的 ALT_FLAG_DIRECT_CALL 站点对不上字节形状（§5.32）。
        if allow_static_rip && seg.is_none() {
            if let Some((sym, off)) = self.asm_static_sym_addr(expr) {
                return Some(if off != 0 {
                    format!("{sym}{off:+}(%rip)")
                } else {
                    format!("{sym}(%rip)")
                });
            }
        }
        let reg = Self::gp_reg_name(dst).unwrap_or("r12");
        // 模板里展开成 AT&T 内存引用：寄存器名**必须带 `%`**。旧写法
        // `format!("({reg})")` 把 `lock incl %0` 渲染成 `lock incl (rbx)`，
        // GAS 会把 `rbx` 当符号：`-S` 文本路径与直发字节就此不一致
        // （§5.20 的 `cmpxchg16b (%rbx)` 现场）。
        // SSA 往返之后 `"m"` 操作数是 `*addr`（地址在 IR 里，见上面的
        // `lower_lvalue_addr`）：先看**地址**是否静态可求值（`&全局对象`、其常量
        // 字段链、数组名/函数名衰减）。能定就直接发 `sym+off(%rip)`，与 GCC 同形；
        // 定不了再退回「地址进 scratch 寄存器」的旧路径（语义等价，只是字节形状不同）。
        if allow_static_rip && seg.is_none() {
            if let Expr::Deref { e, .. } = expr {
                if let Some((sym, off)) = self.asm_static_ptr_value(e) {
                    return Some(if off != 0 {
                        format!("{sym}{off:+}(%rip)")
                    } else {
                        format!("{sym}(%rip)")
                    });
                }
            }
        }
        // 指针解引用/转型: 解引用地址就是指针值本身, 走右值求值.
        if let Expr::Deref { e, .. } | Expr::Cast { e, .. } = expr {
            self.gen_expr(e, dst);
            return Some(format!("{}(%{reg})", seg.unwrap_or("")));
        }
        // 成员/下标: 必须走 lvalue 取址路径. `gen_expr` 的约定是**取值**,
        // 旧实现把字段值当成 `(%reg)` 里的地址去解引用: 内核
        // `atomic_inc(&css->online_cnt)` 的 `"+m"(v->counter)` 实测编成
        // `movslq (%r12),%r12; lock incl (%r12)`, r12=0 → CR2=0, 启动期
        // triple fault. 取址只有 `gen_lvalue_addr` 这一条正确路径.
        if matches!(expr, Expr::Member { .. } | Expr::Index { .. }) {
            if !self.gen_lvalue_addr(expr, dst) {
                return None;
            }
            return Some(format!("{}(%{reg})", seg.unwrap_or("")));
        }
        None
    }
    pub(crate) fn asm_mmx_name(idx: usize) -> &'static str {
        const NAMES: [&str; 8] = ["mm0", "mm1", "mm2", "mm3", "mm4", "mm5", "mm6", "mm7"];
        NAMES[idx % 8]
    }
    pub(crate) fn asm_operand_has_non_gpr_reg(op: &AsmOperand) -> bool {
        matches!(op, AsmOperand::Reg(_, sz) if !Self::asm_reg_is_gpr(*sz))
    }
    pub(crate) fn asm_operands_have_non_gpr_regs(ops: &[&AsmOperand]) -> bool {
        ops.iter().any(|op| Self::asm_operand_has_non_gpr_reg(op))
    }
    pub(crate) fn asm_parse_cc_constraint(constraint: &str) -> Option<&str> {
        let s = constraint.trim_start_matches(['=', '+', '&']);
        s.strip_prefix("@cc").filter(|rest| !rest.is_empty())
    }
    pub(crate) fn asm_parse_explicit_reg(constraint: &str) -> Option<ExplicitRegInfo> {
        let start = constraint.find('{')?;
        let end = constraint.find('}')?;
        if end <= start + 1 {
            return None;
        }
        let name = &constraint[start + 1..end];
        Self::parse_explicit_reg_name(name)
    }
    pub(crate) fn asm_pick_sub_constraint(constraint: &str, prefer_memory: bool) -> &'static str {
        let letters: Vec<char> = constraint
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect();
        if prefer_memory && letters.contains(&'m') {
            return "m";
        }
        if letters.contains(&'r') {
            return "r";
        }
        if letters.contains(&'m') {
            return "m";
        }
        // 立即数约束: i (任意) / n / I/J/K/L/M/N/O (位移量) / X / E/F/G/H (浮点常量)
        if letters.iter().any(|c| {
            matches!(
                c,
                'i' | 'n'
                    | 'I'
                    | 'J'
                    | 'K'
                    | 'L'
                    | 'M'
                    | 'N'
                    | 'O'
                    | 'X'
                    | 'E'
                    | 'F'
                    | 'G'
                    | 'H'
                    | 's'
            )
        }) {
            return "i";
        }
        if letters.contains(&'g') {
            return "g";
        }
        "r"
    }
    pub(crate) fn asm_raw_operand(val: &str) -> String {
        if let Some(stripped) = val.strip_prefix('%') {
            stripped.to_string()
        } else if let Some(stripped) = val.strip_prefix('$') {
            stripped.to_string()
        } else {
            val.to_string()
        }
    }
    pub(crate) fn asm_reg_is_gpr(sz: u8) -> bool {
        sz <= 64
    }
    pub(crate) fn asm_reg_modifier_subst(val: &str, modifier: char) -> Option<String> {
        // 本方法与 `asm/expansion.rs` 那份以前是逐字相同的两条实现（同一事实两处写），
        // 修非寄存器操作数那一条时只要其中一份改了就会漂。现在就一条实现：这一份只转发。
        crate::codegen::x86_64::asm::expansion::asm_reg_modifier_subst(val, modifier)
    }
    pub(crate) fn asm_rel32_symbol(&mut self, label: &str, opcode_len: u64) {
        let disp_off = self.pos() - 4;
        let at = disp_off + 4 - opcode_len;
        self.pending.push(PendingJump {
            at,
            target: label.to_string(),
            kind: JumpKind::Jmp,
            disp_offset: disp_off,
            next_ip: disp_off + 4,
            is_push_imm: false,
        });
    }
    pub(crate) fn asm_src_pos(&self) -> (String, u32) {
        let line = self.current_asm_src_line;
        if line == 0 || self.line_map.is_empty() {
            return (self.source_name.clone(), line);
        }
        // 二分查找最后一个 out_start <= line 的区间
        let idx = self.line_map.partition_point(|s| s.out_start <= line);
        if let Some(ls) = idx.checked_sub(1).and_then(|i| self.line_map.get(i)) {
            if line < ls.out_start + ls.count {
                return (ls.file.clone(), ls.src_start + (line - ls.out_start));
            }
            // 未严格命中 (宏展开/缓存回放): 保留行号, 回填文件归属
            return (ls.file.clone(), line);
        }
        // line 小于 line_map[0].out_start: 预处理输出起始的预写入行
        if let Some(first) = self.line_map.first() {
            return (first.file.clone(), first.src_start.max(1));
        }
        (self.source_name.clone(), line)
    }
    pub(crate) fn asm_symbolic_operand(val: &str) -> bool {
        val.chars()
            .next()
            .is_some_and(|c| c == '.' || c == '_' || c.is_ascii_alphabetic())
            && Self::parse_asm_reg(&format!("%{val}")).is_none()
    }
    pub(crate) fn asm_symbol_is_function(&self, name: &str) -> bool {
        self.asm_func_symbols.contains(name) || self.global_asm_exports.contains(name)
    }
    pub(crate) fn asm_symbol_name(raw: &str) -> String {
        raw.trim()
            .trim_end_matches(',')
            .trim_matches('"')
            .to_string()
    }
    /// 内联汇编某一行的编码被本后端拒收。
    ///
    /// 旧实现叫 `asm_warn` 但实际 push 的是 `E0311` Error, 把“这个缺陷意味着
    /// 什么”的判定留在最底层。现在只记事实: 诊断由
    /// `asm_source::passthrough_diagnostics` 统一生成, 是否降级由
    /// `codegen::emit()` 根据 `--asm-fallback` 统一决定。
    pub(crate) fn asm_reject(&mut self, msg: &str) {
        let (file, line) = self.asm_src_pos();
        let ordinal = self.current_asm_line;
        crate::codegen::shared::asm_source::note_backend_reject(
            self,
            crate::codegen::shared::asm_source::AsmIsa::X86_64,
            msg,
            ordinal,
            &file,
            line,
        );
    }
    pub(crate) fn asm_xmm_name(idx: usize) -> &'static str {
        const NAMES: [&str; 16] = [
            "xmm0", "xmm1", "xmm2", "xmm3", "xmm4", "xmm5", "xmm6", "xmm7", "xmm8", "xmm9",
            "xmm10", "xmm11", "xmm12", "xmm13", "xmm14", "xmm15",
        ];
        NAMES[idx % 16]
    }
    pub(crate) fn parse_asm_constraint_flags(constraint: &str) -> (bool, bool, bool, Option<u32>) {
        let mut is_output = false;
        let mut is_inout = false;
        let mut early = false;
        let mut match_digit: Option<u32> = None;
        let mut s = constraint.trim();
        while !s.is_empty() {
            match s.chars().next() {
                Some('=') => {
                    is_output = true;
                    s = &s[1..];
                },
                Some('+') => {
                    is_output = true;
                    is_inout = true;
                    s = &s[1..];
                },
                Some('&') => {
                    early = true;
                    s = &s[1..];
                },
                Some('%') => {
                    s = &s[1..];
                },
                Some(c) if c.is_ascii_digit() => {
                    let mut val: u32 = 0;
                    while let Some(d) = s.chars().next() {
                        if !d.is_ascii_digit() {
                            break;
                        }
                        val = val.wrapping_mul(10).wrapping_add(d.to_digit(10).unwrap());
                        s = &s[1..];
                    }
                    match_digit = Some(val);
                },
                _ => break,
            }
        }
        (is_output, is_inout, early, match_digit)
    }
    pub(crate) fn parse_asm_data_expr(
        expr: &str,
        locals: &AsmLocalLabels,
        line_idx: usize,
        numeric_label_map: &std::collections::HashMap<String, String>,
    ) -> AsmDataExprValue {
        let expr = expr.trim();
        if expr.is_empty() {
            return (0, None, None);
        }
        // 宏留下的外层括号先剥掉（`(1b) - .` 里的 `(1b)`），否则下面所有「这是不是一串纯数」
        // /「这是不是一个数字标签引用」的判据都会被括号挡住（理由见 [`strip_outer_parens`]）。
        let expr = Self::strip_outer_parens(expr);
        // 纯数字算术表达式 (含括号、*、+、-): 在交给 find_expr_operator 之前先
        // 尝试求值. 典型样本: `.altinstructions` 里 `.long (20*32+ 2)` — 整个
        // 表达式是一个"无符号名"的立即数, 但因为带括号/星号, 老代码会把它整串
        // 当 symbol 名发出去, 链接时报 undefined reference to '(20*32+ 2)'.
        if let Some(v) = Self::eval_pure_numeric_arith(expr) {
            return (v, None, None);
        }
        // 一个符号 + 若干部常数 + 一个「当前地址 `.`」的形，例如
        // `arch/x86/include/asm/runtime-const.h` 的 `.long 1b - 8 - .`（以及
        // `.long 1b - 1 - .`）。`find_expr_operator` 只拆一个二元运算符，遇到这种链
        // 会在最后一个 `-` 处切成 `1b - 8` 与 `.`，于是把整个 `1b - 8` 当成符号名发出去
        // ——实测链接报 `undefined reference to '1b - 8'`（站点 `runtime_ptr_USER_PTR_MAX`）。
        // 这里先把项剥开：只允许**一个**非数值、非 `.` 的项，其余全是常数或 `.`，
        // 并把常数带符号累加成重定位的 addend（`.` 由 PC32 本身承担，贡献 0）。
        if let Some((sym_text, addend)) = Self::split_relative_terms(expr) {
            let sym = Self::resolve_asm_data_symbol(&sym_text, locals, line_idx, numeric_label_map);
            return (0, Some((sym, shared_elf::R_X86_64_PC32, addend)), None);
        }
        // 查找 '-' 和 '+' 操作符 (不在引号/括号内)
        let (expr_before, op, expr_after) = Self::find_expr_operator(expr);
        if let Some(op) = op {
            let left = expr_before.trim();
            let right = expr_after.trim();
            // symbol - . → PC32, addend=0
            if right == "." {
                let sym = Self::resolve_asm_data_symbol(left, locals, line_idx, numeric_label_map);
                return (0, Some((sym, shared_elf::R_X86_64_PC32, 0)), None);
            }
            // symbol + N → PC32, addend=N (PIC-compatible)
            if op == '+' {
                if let Ok(n) = right.parse::<i64>() {
                    let sym =
                        Self::resolve_asm_data_symbol(left, locals, line_idx, numeric_label_map);
                    return (0, Some((sym, shared_elf::R_X86_64_PC32, n)), None);
                }
            }
            // symbol - number → PC32 with negative addend
            // symbol - symbol → compute difference if both labels are known
            if op == '-' {
                if let Ok(n) = right.parse::<i64>() {
                    let sym =
                        Self::resolve_asm_data_symbol(left, locals, line_idx, numeric_label_map);
                    return (0, Some((sym, shared_elf::R_X86_64_PC32, -n)), None);
                }
                // Both operands are symbols: **一律**延后结算（调用方落一条
                // `DeferredPushsectionFixup`，由 `resolve_deferred_pushsection_fixups`
                // 用最终标号表求差）。
                //
                // 旧写法在这里就地查一张「全量标号坐标表」，于是每个数据伪指令行都得
                // 让调用方先重建整张表：`emit_pushsection_data` 里那句
                // `let labels_adj = self.asm_label_coords();` 是**逐行**执行的，复杂度
                // O(行数 × 标号数)。实测 7.1 内核 `.vmlinux.export.c`（14 000 个导出
                // 符号、4.2 万个自定义节、5.6 万行 asm）在这一步吃了 20 分钟，perf 里
                // 23% 在 `asm_label_coords` 的 HashMap 重建、19% 在 SipHash、15% 在
                // memcmp、12% 在 malloc。延后结算的算术与原来逐位相同（同一张表、同一个
                // `(lv as i64) - (rv as i64)`），只是把查表挪到全部标号都已定义之后。
                let left_sym =
                    Self::resolve_asm_data_symbol(left, locals, line_idx, numeric_label_map);
                let right_sym =
                    Self::resolve_asm_data_symbol(right, locals, line_idx, numeric_label_map);
                return (0, None, Some((left_sym, right_sym)));
            }
        }
        // 纯符号引用 (无算术) → PC32 (PIC-compatible, 避免 R_X86_64_32 绝对重定位)
        let (val, is_sym) = Self::parse_asm_expr_atom(expr, locals, line_idx, numeric_label_map);
        if is_sym {
            let sym = Self::resolve_asm_data_symbol(expr, locals, line_idx, numeric_label_map);
            return (0, Some((sym, shared_elf::R_X86_64_PC32, 0)), None);
        }
        (val, None, None)
    }
    fn parse_asm_expr_atom(
        expr: &str,
        _locals: &AsmLocalLabels,
        _line_idx: usize,
        _numeric_label_map: &std::collections::HashMap<String, String>,
    ) -> (i64, bool) {
        let expr = expr.trim();
        if expr == "." {
            return (0, false);
        }
        // 数字标签引用: Nb 或 Nf
        if expr.len() >= 2 {
            let last = expr.as_bytes()[expr.len() - 1];
            if last == b'b' || last == b'f' {
                let num_str = &expr[..expr.len() - 1];
                if num_str.chars().all(|c| c.is_ascii_digit()) && !num_str.is_empty() {
                    return (0, true); // 符号引用
                }
            }
        }
        // 纯数字。十六进制必须按 **u64** 宽度接受: `0xdeadbeefcafebabe` 这类 64 位全宽
        // 常量超过 `i64::MAX`, 旧实现 `i64::from_str_radix` 直接失败 ⇒ 落到「其他符号名」
        // 分支, 于是 `.quad 0xdeadbeefcafebabe` 变成一条**针对数字文本的符号引用**。
        // GAS 把它当绝对量编码, 不产生任何重定位 —— 这里必须与 GAS 一致。
        if let Some(v) = Self::parse_asm_number(expr) {
            return (v, false);
        }
        // 其他符号名
        if !expr.is_empty() {
            return (0, true);
        }
        (0, false)
    }

    /// asm 数据伪指令里的数值字面量: 十进制(可带符号) 与 0x/0X 十六进制。
    /// 十六进制按 u64 接受后再按位当作 i64 (GAS 对 `.quad` 的处理口径),
    /// 因此「看起来像数字」的串一律**不会**被误判成符号名。
    pub(crate) fn parse_asm_number(expr: &str) -> Option<i64> {
        let expr = expr.trim();
        if expr.is_empty() {
            return None;
        }
        if let Some(hex) = expr.strip_prefix("0x").or_else(|| expr.strip_prefix("0X")) {
            if let Ok(v) = u64::from_str_radix(hex, 16) {
                return Some(v as i64);
            }
            return None;
        }
        if let Ok(v) = expr.parse::<i64>() {
            return Some(v);
        }
        // 无符号十进制 (0..u64::MAX) 也是合法常量, 例如 `.quad 18446744073709551615`。
        expr.parse::<u64>().ok().map(|v| v as i64)
    }

    /// 求值"纯数字算术表达式": 仅由数字、空白、括号以及 + - * 组成 (GAS 对
    /// `.long (20*32+ 2)` 这类 CPU 位号宏的立即数展开). 遇到任何字母/下划线
    /// 或其他符号直接返回 None, 让上层走 symbol ± number 路径.
    ///
    /// 手写一个最小 Pratt parser (优先级: `*` > `+` `-`, 支持括号). 不引入
    /// 外部依赖. 返回 None 当表达式含非数字 token 或求值失败.
    pub(crate) fn eval_pure_numeric_arith(expr: &str) -> Option<i64> {
        let s = expr.trim();
        if s.is_empty() {
            return None;
        }
        // 前置过滤：允许「纯数 + 运算符」，不允许符号引用。
        // 字母只能属于一个数字字面量：`0x`/`0X` 后的十六进制数字、`0b`/`0B` 后的二进制
        // 数字，以及 C 的整型后缀（`U`/`L`/`UL`/`ULL`…）。旧实现只放行「紧跟在 0 后面的
        // x/X/b/B」，于是 `0xfa1e0ff3` 里的 `f`/`a`/`e` 被当成符号引用 ⇒ 整条表达式折不出来
        // （内核 `asm/ibt.h` 的 `mov $~0xfa1e0ff3, %[endbr]` 就是这一形状，当时整条 mov
        // 被当成不可编码）。
        //
        // 后缀这一条来自 `__stringify(_Q_LOCKED_VAL)`：`_Q_LOCKED_VAL` 是
        // `(1U << _Q_LOCKED_OFFSET)`，被 stringify 后内联汇编里就是字面文本
        // `mov $(1U << 0),%eax`（`arch/x86/include/asm/qspinlock_paravirt.h` 的
        // `PV_UNLOCK_ASM`）。不收 `U` 就整串落到「符号」分支，产物里出现名为
        // `(1U << 0)` 的未定义符号。
        // 带标识符的式子（`foo+1`）仍必须拒，否则错值会静默进产物。
        {
            let bytes = s.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() {
                    // 整个整数字面量（含 0x/0b 前缀与 C 后缀）一次跳过
                    let mut j = i;
                    if c == b'0' && j + 1 < bytes.len() && matches!(bytes[j + 1], b'x' | b'X') {
                        let radix = 16u32;
                        j += 2;
                        let start = j;
                        while j < bytes.len() && (bytes[j] as char).to_digit(radix).is_some() {
                            j += 1;
                        }
                        if j == start {
                            return None;
                        }
                    } else if c == b'0'
                        && j + 1 < bytes.len()
                        && matches!(bytes[j + 1], b'b' | b'B')
                    {
                        let radix = 2u32;
                        j += 2;
                        let start = j;
                        while j < bytes.len() && (bytes[j] as char).to_digit(radix).is_some() {
                            j += 1;
                        }
                        if j == start {
                            return None;
                        }
                    } else {
                        while j < bytes.len() && bytes[j].is_ascii_digit() {
                            j += 1;
                        }
                    }
                    let after = Self::skip_int_suffix(bytes, j);
                    i = after;
                    continue;
                }
                if c.is_ascii_whitespace() || b"()-+*/%&|^~!<>".contains(&c) {
                    i += 1;
                    continue;
                }
                return None;
            }
        }
        let bytes = s.as_bytes();
        let mut pos: usize = 0;
        Self::parse_arith_expr(bytes, &mut pos)
    }

    /// 整数表达式入口：按 C 的优先级从低到高逐层拆。
    /// `|` → `^` → `&` → `==/!=` → 比较 → 移位 → 加减 → 乘除模 → 原子。
    ///
    /// 为什么要整条链：内核 `__ex_table` 的 type 字段就是
    /// `(17 | ((0) << 16)) + (.Lregnr << 8)`（见 `asm/directive.rs` 里宏展开后的样子），
    /// 只认 `+ - *` 的旧版算不出来 ⇒ 第三个字不发 ⇒ `ld -r vmlinux.o` 后 objtool 报
    /// 「__ex_table size not a multiple of 12」。
    fn parse_arith_expr(b: &[u8], pos: &mut usize) -> Option<i64> {
        Self::parse_bitor(b, pos)
    }

    /// 跳过整数字面量末尾的 C 整型后缀（`U`/`L`/`UL`/`LU`/`ULL`…）。
    ///
    /// 只接受「至多一个 `U`、至多两个 `L`」；再多就停在原地，剩下的字符由
    /// [`Self::eval_pure_numeric_arith`] 的前置过滤按非法字符拒掉（不会静默折错值）。
    fn skip_int_suffix(b: &[u8], mut pos: usize) -> usize {
        let mut seen_u = false;
        let mut l_count = 0u8;
        while pos < b.len() {
            match b[pos] {
                b'u' | b'U' if !seen_u => {
                    seen_u = true;
                    pos += 1;
                },
                b'l' | b'L' if l_count < 2 => {
                    l_count += 1;
                    pos += 1;
                },
                _ => break,
            }
        }
        pos
    }

    fn parse_bitor(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_bitxor(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            if *pos >= b.len() || b[*pos] != b'|' || b[*pos..].starts_with(b"||") {
                return Some(lhs);
            }
            *pos += 1;
            lhs |= Self::parse_bitxor(b, pos)?;
        }
    }

    fn parse_bitxor(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_bitand(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            if *pos >= b.len() || b[*pos] != b'^' {
                return Some(lhs);
            }
            *pos += 1;
            lhs ^= Self::parse_bitand(b, pos)?;
        }
    }

    fn parse_bitand(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_equality(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            if *pos >= b.len() || b[*pos] != b'&' || b[*pos..].starts_with(b"&&") {
                return Some(lhs);
            }
            *pos += 1;
            lhs &= Self::parse_equality(b, pos)?;
        }
    }

    fn parse_equality(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_relational(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            let eq = if b[*pos..].starts_with(b"==") {
                true
            } else if b[*pos..].starts_with(b"!=") {
                false
            } else {
                return Some(lhs);
            };
            *pos += 2;
            let rhs = Self::parse_relational(b, pos)?;
            // GAS 的关系/相等运算为真时给 **-1**（全 1），为假时给 0——不是 C 的 1。
            // 内核 ALTERNATIVE 的补齐公式 `.skip -(((新长)-(旧长)) > 0) * (...)` 正好依赖
            // 这一点：拿 -1 时 `-(-1)*(X)` = X（该补多少补多少）；按 C 的 1 算就成了 -X，
            // 负数又会被 GAS 当「负重复数」忽略 ⇒ 该补的一个不补（`.byte 773b-771b`
            // 算成 0，objtool 报 empty alternative entry）。实测对比 GAS 与 gcc 产物定下。
            lhs = if (lhs == rhs) == eq { -1 } else { 0 };
        }
    }

    fn parse_relational(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_shift(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            let rest = &b[*pos..];
            let (op, take) = if rest.starts_with(b"<=") {
                (1u8, 2usize)
            } else if rest.starts_with(b">=") {
                (2u8, 2usize)
            } else if rest.first() == Some(&b'<') {
                (3u8, 1usize)
            } else if rest.first() == Some(&b'>') {
                (4u8, 1usize)
            } else {
                return Some(lhs);
            };
            *pos += take;
            let rhs = Self::parse_shift(b, pos)?;
            // 真值同 GAS：成立给 -1，不成立给 0。
            lhs = match op {
                1 => i64::from(lhs <= rhs) * -1,
                2 => i64::from(lhs >= rhs) * -1,
                3 => i64::from(lhs < rhs) * -1,
                _ => i64::from(lhs > rhs) * -1,
            };
        }
    }

    fn parse_shift(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_addsub(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            let rest = &b[*pos..];
            let left = rest.starts_with(b"<<");
            let right = rest.starts_with(b">>");
            if !left && !right {
                return Some(lhs);
            }
            *pos += 2;
            let n = Self::parse_addsub(b, pos)?;
            let n = u32::try_from(n).unwrap_or(64).min(64);
            lhs = if left { lhs << n } else { lhs >> n };
        }
    }

    /// 加 / 减层（在移位之下、乘除模之上）。
    fn parse_addsub(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_arith_term(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            if *pos >= b.len() {
                return Some(lhs);
            }
            let op = b[*pos];
            if op != b'+' && op != b'-' {
                return Some(lhs);
            }
            *pos += 1;
            let rhs = Self::parse_arith_term(b, pos)?;
            lhs = if op == b'+' {
                lhs.checked_add(rhs)?
            } else {
                lhs.checked_sub(rhs)?
            };
        }
    }

    fn parse_arith_term(b: &[u8], pos: &mut usize) -> Option<i64> {
        let mut lhs = Self::parse_arith_atom(b, pos)?;
        loop {
            Self::skip_ws(b, pos);
            if *pos >= b.len() || (b[*pos] != b'*' && b[*pos] != b'%' && b[*pos] != b'/') {
                return Some(lhs);
            }
            let op = b[*pos];
            *pos += 1;
            let rhs = Self::parse_arith_atom(b, pos)?;
            lhs = match op {
                b'*' => lhs.checked_mul(rhs)?,
                b'%' => {
                    if rhs == 0 {
                        return None;
                    }
                    lhs % rhs
                },
                _ => {
                    if rhs == 0 {
                        return None;
                    }
                    lhs / rhs
                },
            };
        }
    }

    fn parse_arith_atom(b: &[u8], pos: &mut usize) -> Option<i64> {
        Self::skip_ws(b, pos);
        if *pos >= b.len() {
            return None;
        }
        match b[*pos] {
            b'(' => {
                *pos += 1;
                let v = Self::parse_arith_expr(b, pos)?;
                Self::skip_ws(b, pos);
                if *pos >= b.len() || b[*pos] != b')' {
                    return None;
                }
                *pos += 1;
                Some(v)
            },
            b'-' => {
                *pos += 1;
                let v = Self::parse_arith_atom(b, pos)?;
                Some(v.checked_neg()?)
            },
            b'+' => {
                *pos += 1;
                Self::parse_arith_atom(b, pos)
            },
            b'~' => {
                *pos += 1;
                let v = Self::parse_arith_atom(b, pos)?;
                Some(!v)
            },
            c if c.is_ascii_digit() => {
                // 0x / 0b 前缀（内核宏里的 type 常数就是十六进制为主）
                if c == b'0' && *pos + 1 < b.len() && matches!(b[*pos + 1], b'x' | b'X') {
                    *pos += 2;
                    let start = *pos;
                    while *pos < b.len() && (b[*pos] as char).is_ascii_hexdigit() {
                        *pos += 1;
                    }
                    if start == *pos {
                        return None;
                    }
                    let v =
                        i64::from_str_radix(std::str::from_utf8(&b[start..*pos]).ok()?, 16).ok()?;
                    // C 整型后缀（`0x1U`/`0x1UL`…）：值不变，只把后缀吃掉
                    *pos = Self::skip_int_suffix(b, *pos);
                    return Some(v);
                }
                if c == b'0' && *pos + 1 < b.len() && matches!(b[*pos + 1], b'b' | b'B') {
                    *pos += 2;
                    let start = *pos;
                    while *pos < b.len() && (b[*pos] == b'0' || b[*pos] == b'1') {
                        *pos += 1;
                    }
                    if start == *pos {
                        return None;
                    }
                    let v =
                        i64::from_str_radix(std::str::from_utf8(&b[start..*pos]).ok()?, 2).ok()?;
                    *pos = Self::skip_int_suffix(b, *pos);
                    return Some(v);
                }
                let start = *pos;
                while *pos < b.len() && b[*pos].is_ascii_digit() {
                    *pos += 1;
                }
                let v = std::str::from_utf8(&b[start..*pos])
                    .ok()?
                    .parse::<i64>()
                    .ok()?;
                // `1U` / `1UL` / `1ULL`：内核 `_Q_LOCKED_VAL` 经 `__stringify` 后就是
                // `(1U << 0)` 这一形（见 [`Self::eval_pure_numeric_arith`] 的注释）。
                *pos = Self::skip_int_suffix(b, *pos);
                Some(v)
            },
            _ => None,
        }
    }

    fn skip_ws(b: &[u8], pos: &mut usize) {
        while *pos < b.len() && b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
    }
    pub(crate) fn parse_asm_imm_token(s: &str) -> Option<i64> {
        // 与数据伪指令共用同一份数值判据 (旧写法只按 i64 解 16 进制,
        // 与 `parse_asm_expr_atom` 不一致 ⇒ 同一个字面量在不同路径一边是立即数、
        // 一边是符号)。
        Self::parse_asm_number(s.trim().trim_end_matches(','))
    }
    fn parse_asm_mem(s: &str) -> AsmOperand {
        // 只有一份实现: `operand.rs::parse_asm_mem`。这里曾经逐字复制了一份，
        // 两份就漂移了 —— 位移切分修在 operand.rs，发射路径却走这一份，
        // `lib/raid/xor/x86/xor-sse.c` 的 `16*(0 + 1)(%[p1])` 继续报
        // `unsupported sse arith operand pattern`。委托后不再重复维护。
        super::operand::parse_asm_mem(s)
    }
    pub(crate) fn parse_asm_named_label(line: &str) -> Option<&str> {
        let line = AsmLocalLabels::strip_asm_comment(line).trim();
        let (label, _) = line.split_once(':')?;
        let label = label.trim();
        if label.is_empty()
            || label.chars().all(|c| c.is_ascii_digit())
            || Self::is_asm_directive(label)
            || label.contains([' ', '\t', '%', '(', ')'])
            || label
                .chars()
                .next()
                .map(|c| c.is_ascii_digit())
                .unwrap_or(false)
        {
            return None;
        }
        Some(label)
    }
    pub(crate) fn parse_asm_operand_str(s: &str) -> AsmOperand {
        let s = s.trim();
        if s.is_empty() {
            return AsmOperand::None;
        }
        // 段前缀剥离: %gs:... / gs:... / 单独的 %gs / gs (必须在其他检查之前)
        let (s, seg) = Self::strip_asm_seg_prefix(s);
        let s = s.trim();
        if s.is_empty() {
            return if let Some(sc) = seg {
                AsmOperand::Seg(sc)
            } else {
                AsmOperand::None
            };
        }
        // 间接前缀 *: jmp *%rax, call *symbol, jmp *(%rax) 等
        if let Some(rest) = s.strip_prefix('*') {
            let inner = Self::parse_asm_operand_str(rest);
            return Self::wrap_indirect(inner);
        }
        // 立即数: $N
        if let Some(rest) = s.strip_prefix('$') {
            let rest = rest.trim();
            if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
                if let Ok(v) = i64::from_str_radix(hex, 16) {
                    return AsmOperand::Imm(v);
                }
                // 0xFFFF_FFFF_FFFF_FFFF 这类满宽常量：按 64 位补码折回 i64。
                if let Ok(v) = u64::from_str_radix(hex, 16) {
                    return AsmOperand::Imm(v as i64);
                }
            } else if let Ok(v) = rest.parse::<i64>() {
                return AsmOperand::Imm(v);
            } else if let Ok(v) = rest.parse::<u64>() {
                // 超 i64 的十进制字面量：内核 `lib/crypto/x86/curve25519.h` 的
                // 常数时间 cswap 写 `add $18446744073709551615, %0`（即 -1），
                // GAS 按宽度截成补码；不收 u64 就退成 Sym → 整条 ALU 编不出来。
                return AsmOperand::Imm(v as i64);
            }
            // 常量表达式形式的立即数：内核 `arch/x86/include/asm/ibt.h` 的
            // `mov $~0xfa1e0ff3, %[endbr]`（先把取反折成常量再取补）就是这一形状。
            // 折不出再当成符号引用。
            if let Some(v) = Self::eval_pure_numeric_arith(rest) {
                return AsmOperand::Imm(v);
            }
            // $label (e.g. $1f, $1b) — local label reference
            return AsmOperand::Sym(rest.to_string());
        }
        // 寄存器: %reg 或裸 rax/rbx 等
        if s.starts_with('%') {
            if let Some((idx, sz)) = Self::parse_asm_reg(s) {
                return AsmOperand::Reg(idx, sz);
            }
            return AsmOperand::None;
        }
        if let Some((idx, sz)) = Self::parse_asm_reg(&format!("%{s}")) {
            return AsmOperand::Reg(idx, sz);
        }
        // 内存: disp(%base,%idx,scale) 或 (%reg) 或 symbol(%rip)
        if s.contains('(') {
            let inner = Self::parse_asm_mem(s);
            return if let (
                Some(sc),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) = (seg, &inner)
            {
                AsmOperand::SegMem {
                    seg: sc,
                    disp: *disp,
                    base: *base,
                    index: *index,
                    scale: *scale,
                }
            } else {
                inner
            };
        }
        // 段前缀 + 符号 (例如 `gs:symbol` 实际罕见; 当作符号)
        // 符号名 (全局标签引用) + 段前缀 → 段前缀跟随到 emit 阶段
        let sym = AsmLocalLabels::strip_asm_comment(s).trim().to_string();
        if let Some(sc) = seg {
            return AsmOperand::SegMem {
                seg: sc,
                disp: 0,
                base: ASM_BASE_RIP,
                index: None,
                scale: 1,
            };
        }
        AsmOperand::Sym(sym)
    }
    /// 数据表达式里是否出现「当前地址 `.`」这一项（引号内不算）。
    ///
    /// 重定位类型要靠它选：`X - .` 是 PC 相对（宽度决定 PC32/PC64），`X + N` 是绝对。
    /// `.` 必须独立成一个项，所以 `1.5`、`.Lx` 这种带点的名字不算。
    pub(crate) fn asm_expr_has_current_addr(expr: &str) -> bool {
        let b = expr.as_bytes();
        let mut in_quote = false;
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c == b'"' {
                in_quote = !in_quote;
                i += 1;
                continue;
            }
            if in_quote {
                i += 1;
                continue;
            }
            if c == b'.' {
                let prev_ok =
                    i == 0 || matches!(b[i - 1], b' ' | b'\t' | b'+' | b'-' | b'(' | b',');
                let next_ok = i + 1 >= b.len()
                    || matches!(b[i + 1], b' ' | b'\t' | b'+' | b'-' | b')' | b',' | b'*');
                if prev_ok && next_ok {
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    pub(crate) fn parse_asm_pc_relative_long(expr: &str) -> Option<(String, i64)> {
        let expr = expr.trim();
        let (left, right) = expr.split_once('-')?;
        let symbol = left.trim();
        if symbol.is_empty() || symbol == "." {
            return None;
        }
        let right = right.trim().replace(' ', "");
        let addend = match right.as_str() {
            "." => 0,
            "(.+4)" => -4,
            r if r.starts_with('.') => {
                let n = r.strip_prefix(".+")?.parse::<i64>().ok()?;
                -n
            },
            r => -r.parse::<i64>().ok()?,
        };
        Some((symbol.to_string(), addend))
    }
    pub(crate) fn parse_asm_quoted_string(s: &str) -> String {
        let s = s.trim();
        if let Some(stripped) = s.strip_prefix('"') {
            let end = stripped.find('"').unwrap_or(stripped.len());
            let inner = &stripped[..end];
            let mut result = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('n') => result.push('\n'),
                        Some('t') => result.push('\t'),
                        Some('\\') => result.push('\\'),
                        Some('"') => result.push('"'),
                        Some('0') => result.push('\0'),
                        Some(other) => {
                            result.push('\\');
                            result.push(other);
                        },
                        None => result.push('\\'),
                    }
                } else {
                    result.push(c);
                }
            }
            return result;
        }
        s.to_string()
    }
    fn parse_asm_reg(name: &str) -> Option<(u8, u8)> {
        // GAS 的寄存器名不区分大小写（内核源里出现过 `%Zmm14`），折成小写再查表。
        let n_lower = name.strip_prefix('%').unwrap_or(name).to_ascii_lowercase();
        let n = n_lower.as_str();
        match n {
            "rax" => Some((0, 64)),
            "eax" => Some((0, 32)),
            "ax" => Some((0, 16)),
            "al" => Some((0, 8)),
            "ah" => Some((0, 8)),
            "rbx" => Some((3, 64)),
            "ebx" => Some((3, 32)),
            "bx" => Some((3, 16)),
            "bl" => Some((3, 8)),
            "bh" => Some((3, 8)),
            "rcx" => Some((1, 64)),
            "ecx" => Some((1, 32)),
            "cx" => Some((1, 16)),
            "cl" => Some((1, 8)),
            "ch" => Some((1, 8)),
            "rdx" => Some((2, 64)),
            "edx" => Some((2, 32)),
            "dx" => Some((2, 16)),
            "dl" => Some((2, 8)),
            "dh" => Some((2, 8)),
            "rsi" => Some((6, 64)),
            "esi" => Some((6, 32)),
            "si" => Some((6, 16)),
            "sil" => Some((6, 8)),
            "rdi" => Some((7, 64)),
            "edi" => Some((7, 32)),
            "di" => Some((7, 16)),
            "dil" => Some((7, 8)),
            "rsp" => Some((4, 64)),
            "esp" => Some((4, 32)),
            "sp" => Some((4, 16)),
            "spl" => Some((4, 8)),
            "rbp" => Some((5, 64)),
            "ebp" => Some((5, 32)),
            "bp" => Some((5, 16)),
            "bpl" => Some((5, 8)),
            "r8" => Some((8, 64)),
            "r8d" => Some((8, 32)),
            "r8w" => Some((8, 16)),
            "r8b" => Some((8, 8)),
            "r9" => Some((9, 64)),
            "r9d" => Some((9, 32)),
            "r9w" => Some((9, 16)),
            "r9b" => Some((9, 8)),
            "r10" => Some((10, 64)),
            "r10d" => Some((10, 32)),
            "r10w" => Some((10, 16)),
            "r10b" => Some((10, 8)),
            "r11" => Some((11, 64)),
            "r11d" => Some((11, 32)),
            "r11w" => Some((11, 16)),
            "r11b" => Some((11, 8)),
            "r12" => Some((12, 64)),
            "r12d" => Some((12, 32)),
            "r12w" => Some((12, 16)),
            "r12b" => Some((12, 8)),
            "r13" => Some((13, 64)),
            "r13d" => Some((13, 32)),
            "r13w" => Some((13, 16)),
            "r13b" => Some((13, 8)),
            "r14" => Some((14, 64)),
            "r14d" => Some((14, 32)),
            "r14w" => Some((14, 16)),
            "r14b" => Some((14, 8)),
            "r15" => Some((15, 64)),
            "r15d" => Some((15, 32)),
            "r15w" => Some((15, 16)),
            "r15b" => Some((15, 8)),
            // APX EGPR r16-r31
            "r16" => Some((16, 64)),
            "r16d" => Some((16, 32)),
            "r16w" => Some((16, 16)),
            "r16b" => Some((16, 8)),
            "r17" => Some((17, 64)),
            "r17d" => Some((17, 32)),
            "r17w" => Some((17, 16)),
            "r17b" => Some((17, 8)),
            "r18" => Some((18, 64)),
            "r18d" => Some((18, 32)),
            "r18w" => Some((18, 16)),
            "r18b" => Some((18, 8)),
            "r19" => Some((19, 64)),
            "r19d" => Some((19, 32)),
            "r19w" => Some((19, 16)),
            "r19b" => Some((19, 8)),
            "r20" => Some((20, 64)),
            "r20d" => Some((20, 32)),
            "r20w" => Some((20, 16)),
            "r20b" => Some((20, 8)),
            "r21" => Some((21, 64)),
            "r21d" => Some((21, 32)),
            "r21w" => Some((21, 16)),
            "r21b" => Some((21, 8)),
            "r22" => Some((22, 64)),
            "r22d" => Some((22, 32)),
            "r22w" => Some((22, 16)),
            "r22b" => Some((22, 8)),
            "r23" => Some((23, 64)),
            "r23d" => Some((23, 32)),
            "r23w" => Some((23, 16)),
            "r23b" => Some((23, 8)),
            "r24" => Some((24, 64)),
            "r24d" => Some((24, 32)),
            "r24w" => Some((24, 16)),
            "r24b" => Some((24, 8)),
            "r25" => Some((25, 64)),
            "r25d" => Some((25, 32)),
            "r25w" => Some((25, 16)),
            "r25b" => Some((25, 8)),
            "r26" => Some((26, 64)),
            "r26d" => Some((26, 32)),
            "r26w" => Some((26, 16)),
            "r26b" => Some((26, 8)),
            "r27" => Some((27, 64)),
            "r27d" => Some((27, 32)),
            "r27w" => Some((27, 16)),
            "r27b" => Some((27, 8)),
            "r28" => Some((28, 64)),
            "r28d" => Some((28, 32)),
            "r28w" => Some((28, 16)),
            "r28b" => Some((28, 8)),
            "r29" => Some((29, 64)),
            "r29d" => Some((29, 32)),
            "r29w" => Some((29, 16)),
            "r29b" => Some((29, 8)),
            "r30" => Some((30, 64)),
            "r30d" => Some((30, 32)),
            "r30w" => Some((30, 16)),
            "r30b" => Some((30, 8)),
            "r31" => Some((31, 64)),
            "r31d" => Some((31, 32)),
            "r31w" => Some((31, 16)),
            "r31b" => Some((31, 8)),
            "rip" => Some((ASM_BASE_RIP, 64)),
            "xmm0" => Some((0, ASM_REG_XMM)),
            "xmm1" => Some((1, ASM_REG_XMM)),
            "xmm2" => Some((2, ASM_REG_XMM)),
            "xmm3" => Some((3, ASM_REG_XMM)),
            "xmm4" => Some((4, ASM_REG_XMM)),
            "xmm5" => Some((5, ASM_REG_XMM)),
            "xmm6" => Some((6, ASM_REG_XMM)),
            "xmm7" => Some((7, ASM_REG_XMM)),
            "xmm8" => Some((8, ASM_REG_XMM)),
            "xmm9" => Some((9, ASM_REG_XMM)),
            "xmm10" => Some((10, ASM_REG_XMM)),
            "xmm11" => Some((11, ASM_REG_XMM)),
            "xmm12" => Some((12, ASM_REG_XMM)),
            "xmm13" => Some((13, ASM_REG_XMM)),
            "xmm14" => Some((14, ASM_REG_XMM)),
            "xmm15" => Some((15, ASM_REG_XMM)),
            // ymm/zmm：VEX/EVEX 256/512 位向量寄存器
            "ymm0" => Some((0, ASM_REG_YMM)),
            "ymm1" => Some((1, ASM_REG_YMM)),
            "ymm2" => Some((2, ASM_REG_YMM)),
            "ymm3" => Some((3, ASM_REG_YMM)),
            "ymm4" => Some((4, ASM_REG_YMM)),
            "ymm5" => Some((5, ASM_REG_YMM)),
            "ymm6" => Some((6, ASM_REG_YMM)),
            "ymm7" => Some((7, ASM_REG_YMM)),
            "ymm8" => Some((8, ASM_REG_YMM)),
            "ymm9" => Some((9, ASM_REG_YMM)),
            "ymm10" => Some((10, ASM_REG_YMM)),
            "ymm11" => Some((11, ASM_REG_YMM)),
            "ymm12" => Some((12, ASM_REG_YMM)),
            "ymm13" => Some((13, ASM_REG_YMM)),
            "ymm14" => Some((14, ASM_REG_YMM)),
            "ymm15" => Some((15, ASM_REG_YMM)),
            "zmm0" => Some((0, ASM_REG_ZMM)),
            "zmm1" => Some((1, ASM_REG_ZMM)),
            "zmm2" => Some((2, ASM_REG_ZMM)),
            "zmm3" => Some((3, ASM_REG_ZMM)),
            "zmm4" => Some((4, ASM_REG_ZMM)),
            "zmm5" => Some((5, ASM_REG_ZMM)),
            "zmm6" => Some((6, ASM_REG_ZMM)),
            "zmm7" => Some((7, ASM_REG_ZMM)),
            "zmm8" => Some((8, ASM_REG_ZMM)),
            "zmm9" => Some((9, ASM_REG_ZMM)),
            "zmm10" => Some((10, ASM_REG_ZMM)),
            "zmm11" => Some((11, ASM_REG_ZMM)),
            "zmm12" => Some((12, ASM_REG_ZMM)),
            "zmm13" => Some((13, ASM_REG_ZMM)),
            "zmm14" => Some((14, ASM_REG_ZMM)),
            "zmm15" => Some((15, ASM_REG_ZMM)),
            "zmm16" => Some((16, ASM_REG_ZMM)),
            "zmm17" => Some((17, ASM_REG_ZMM)),
            "zmm18" => Some((18, ASM_REG_ZMM)),
            "zmm19" => Some((19, ASM_REG_ZMM)),
            "zmm20" => Some((20, ASM_REG_ZMM)),
            "zmm21" => Some((21, ASM_REG_ZMM)),
            "zmm22" => Some((22, ASM_REG_ZMM)),
            "zmm23" => Some((23, ASM_REG_ZMM)),
            "zmm24" => Some((24, ASM_REG_ZMM)),
            "zmm25" => Some((25, ASM_REG_ZMM)),
            "zmm26" => Some((26, ASM_REG_ZMM)),
            "zmm27" => Some((27, ASM_REG_ZMM)),
            "zmm28" => Some((28, ASM_REG_ZMM)),
            "zmm29" => Some((29, ASM_REG_ZMM)),
            "zmm30" => Some((30, ASM_REG_ZMM)),
            "zmm31" => Some((31, ASM_REG_ZMM)),
            // AMX tile 寄存器 (tmm0–tmm7)
            "tmm0" => Some((0, ASM_REG_TMM)),
            "tmm1" => Some((1, ASM_REG_TMM)),
            "tmm2" => Some((2, ASM_REG_TMM)),
            "tmm3" => Some((3, ASM_REG_TMM)),
            "tmm4" => Some((4, ASM_REG_TMM)),
            "tmm5" => Some((5, ASM_REG_TMM)),
            "tmm6" => Some((6, ASM_REG_TMM)),
            "tmm7" => Some((7, ASM_REG_TMM)),
            // AVX-512 mask 寄存器 (k0–k7)
            "k0" => Some((0, ASM_REG_K)),
            "k1" => Some((1, ASM_REG_K)),
            "k2" => Some((2, ASM_REG_K)),
            "k3" => Some((3, ASM_REG_K)),
            "k4" => Some((4, ASM_REG_K)),
            "k5" => Some((5, ASM_REG_K)),
            "k6" => Some((6, ASM_REG_K)),
            "k7" => Some((7, ASM_REG_K)),
            // 控制寄存器 (内核 read_crN/write_crN)
            "cr0" => Some((0, ASM_REG_CR)),
            "cr1" => Some((1, ASM_REG_CR)),
            "cr2" => Some((2, ASM_REG_CR)),
            "cr3" => Some((3, ASM_REG_CR)),
            "cr4" => Some((4, ASM_REG_CR)),
            "cr5" => Some((5, ASM_REG_CR)),
            "cr6" => Some((6, ASM_REG_CR)),
            "cr7" => Some((7, ASM_REG_CR)),
            "cr8" => Some((8, ASM_REG_CR)),
            // 调试寄存器 (GAS 用 drN 与 dbN 皆可)
            "dr0" => Some((0, ASM_REG_DR)),
            "dr1" => Some((1, ASM_REG_DR)),
            "dr2" => Some((2, ASM_REG_DR)),
            "dr3" => Some((3, ASM_REG_DR)),
            "dr4" => Some((4, ASM_REG_DR)),
            "dr5" => Some((5, ASM_REG_DR)),
            "dr6" => Some((6, ASM_REG_DR)),
            "dr7" => Some((7, ASM_REG_DR)),
            "db0" => Some((0, ASM_REG_DR)),
            "db1" => Some((1, ASM_REG_DR)),
            "db2" => Some((2, ASM_REG_DR)),
            "db3" => Some((3, ASM_REG_DR)),
            "db4" => Some((4, ASM_REG_DR)),
            "db5" => Some((5, ASM_REG_DR)),
            "db6" => Some((6, ASM_REG_DR)),
            "db7" => Some((7, ASM_REG_DR)),
            // MMX 寄存器 (mm0–mm7)
            "mm0" => Some((0, ASM_REG_MMX)),
            "mm1" => Some((1, ASM_REG_MMX)),
            "mm2" => Some((2, ASM_REG_MMX)),
            "mm3" => Some((3, ASM_REG_MMX)),
            "mm4" => Some((4, ASM_REG_MMX)),
            "mm5" => Some((5, ASM_REG_MMX)),
            "mm6" => Some((6, ASM_REG_MMX)),
            "mm7" => Some((7, ASM_REG_MMX)),
            // x87 FPU 栈寄存器 (AT&T 语法)
            "st" => Some((0, ASM_REG_ST)),
            "st(0)" => Some((0, ASM_REG_ST)),
            "st(1)" => Some((1, ASM_REG_ST)),
            "st(2)" => Some((2, ASM_REG_ST)),
            "st(3)" => Some((3, ASM_REG_ST)),
            "st(4)" => Some((4, ASM_REG_ST)),
            "st(5)" => Some((5, ASM_REG_ST)),
            "st(6)" => Some((6, ASM_REG_ST)),
            "st(7)" => Some((7, ASM_REG_ST)),
            _ => None,
        }
    }
    pub(crate) fn parse_asm_seg(name: &str) -> Option<(u8, u8)> {
        // GAS 的段名不区分大小写
        let n = name.strip_prefix('%').unwrap_or(name).to_ascii_lowercase();
        match n.as_str() {
            "es" => Some((0, 0x26)),
            "cs" => Some((1, 0x2E)),
            "ss" => Some((2, 0x36)),
            "ds" => Some((3, 0x3E)),
            "fs" => Some((4, 0x64)),
            "gs" => Some((5, 0x65)),
            _ => None,
        }
    }
    pub(crate) fn parse_clobber_registers(
        clobbers: &[String],
    ) -> (
        std::collections::HashSet<u8>, // GP 寄存器索引
        std::collections::HashSet<u8>, // XMM 寄存器索引
        u8,                            // x87 clobber 计数
    ) {
        let mut gp_set = std::collections::HashSet::new();
        let mut xmm_set = std::collections::HashSet::new();
        let mut x87_count: u8 = 0;

        for c in clobbers {
            let name = c.trim().to_lowercase();
            // cc / memory: 特殊 clobber, 不进寄存器池
            if name == "cc" || name == "memory" {
                continue;
            }
            // x87: "st" / "st(0)".."st(7)"
            if name == "st" || name.starts_with("st(") {
                x87_count = x87_count.saturating_add(1);
                continue;
            }
            // xmm0..xmm15
            if let Some(idx) = name.strip_prefix("xmm") {
                if let Ok(n) = idx.parse::<u8>() {
                    if n < 16 {
                        xmm_set.insert(n);
                    }
                }
                continue;
            }
            // GP 寄存器 (所有子宽度: eax/rax/ax/al/ah 等都映射到同一物理寄存器)
            if let Some((reg_idx, _bits, _sname)) = Self::parse_reg_name_bits(&name) {
                gp_set.insert(reg_idx);
                continue;
            }
            // 未知 clobber: 静默忽略 (GCC 兼容: 允许未知 clobber 字符串)
        }

        (gp_set, xmm_set, x87_count)
    }
    /// 把 `sym - 8 - .` 这类「一个符号 + 若干常数项 + 可选的 `.`」拆成 (符号项文本, addend)。
    ///
    /// 返回 `None` 的三种情况（都交给原有路径，不改它们的行为）：表达式里根本没有 `.` 项
    /// （不是 PC 相对形状）、符号项多于一个、或某个项既不是数也不是符号。
    /// 符号项本身可以是 `1b`/`1f` 这种数字标号，由 `resolve_asm_data_symbol` 改名。
    fn split_relative_terms(expr: &str) -> Option<(String, i64)> {
        let mut terms: Vec<(char, String)> = Vec::new();
        let mut sign = '-';
        let mut cur = String::new();
        let mut depth = 0i32;
        for ch in expr.chars() {
            match ch {
                '(' => {
                    depth += 1;
                    cur.push(ch);
                },
                ')' => {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                    cur.push(ch);
                },
                '+' | '-' if depth == 0 => {
                    let t = cur.trim().to_string();
                    if !t.is_empty() {
                        terms.push((sign, t));
                    } else if !terms.is_empty() {
                        // 一元负号紧跟在运算符后（`a - -1`）：不猜，交给原路径
                        return None;
                    }
                    sign = ch;
                    cur.clear();
                },
                _ => cur.push(ch),
            }
        }
        let tail = cur.trim().to_string();
        if !tail.is_empty() {
            terms.push((sign, tail));
        }
        // 必须有 `.` 项，否则不是这个形状（例如 `sym - other_sym`）
        if !terms.iter().any(|(_, t)| t == ".") {
            return None;
        }
        let mut sym: Option<String> = None;
        let mut addend: i64 = 0;
        for (sign, term) in terms {
            let t = term.trim();
            if t == "." {
                continue;
            }
            let value = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                i64::from_str_radix(hex, 16).ok()
            } else {
                t.parse::<i64>().ok()
            };
            match value {
                Some(v) => {
                    if sign == '-' {
                        addend -= v;
                    } else {
                        addend += v;
                    }
                },
                None => {
                    if sym.is_some() {
                        // 两个符号项：不是本形状
                        return None;
                    }
                    sym = Some(t.to_string());
                },
            }
        }
        Some((sym?, addend))
    }

    /// 剥掉成对的外层括号：`(1b)` → `1b`、`((a))` → `a`；`(a)+(b)` 这种首尾不配对的不动。
    ///
    /// 为什么需要它：内核的数据伪指令几乎都带着宏留下的括号 ——
    /// `_ASM_EXTABLE(from, to)` 展开就是 `.long (1b) - .` 与 `.long (2b) - .`。GAS 把括号
    /// 当分组照样解析，而以前本文件直接拿整串当符号名：`1b` 因外面套着 `( )` 认不出
    /// 数字标签，于是发一个名叫 `(1b)` 的 UND GLOBAL 符号 —— `__ex_table` 每一条都指向
    /// 不存在的位置（实测 `arch/x86/kernel/ldt.o`：链接期 objtool 报
    /// `special: can't find orig instruction`，而真正严重的是运行期的异常表整个是错的）。
    fn strip_outer_parens(s: &str) -> &str {
        let mut t = s.trim();
        while t.starts_with('(') && t.ends_with(')') && t.len() >= 2 {
            let inner = &t[1..t.len() - 1];
            // 只有这一对括号确实把整串包住时才剥：扫内部时深度不能转负（那意味着
            // 遇到一个不属于本对的 `)`，例如 `(a)+(b)`），结束时必须回到 0。
            let mut depth = 0i32;
            let mut wrapped = true;
            for c in inner.chars() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth < 0 {
                            wrapped = false;
                            break;
                        }
                    },
                    _ => {},
                }
            }
            if !wrapped || depth != 0 {
                break;
            }
            t = inner.trim();
        }
        t
    }
    fn resolve_asm_data_symbol(
        expr: &str,
        locals: &AsmLocalLabels,
        line_idx: usize,
        numeric_label_map: &std::collections::HashMap<String, String>,
    ) -> String {
        let expr = Self::strip_outer_parens(expr.trim());
        // 数字标签: Nb 或 Nf
        if expr.len() >= 2 {
            let last = expr.as_bytes()[expr.len() - 1];
            if last == b'b' || last == b'f' {
                let num_str = &expr[..expr.len() - 1];
                if num_str.chars().all(|c| c.is_ascii_digit()) && !num_str.is_empty() {
                    // 通过 locals 查找内部名
                    let num: u32 = num_str.parse().unwrap_or(0);
                    if let Some(name) = locals.resolve(num, last as char, line_idx) {
                        return name.to_string();
                    }
                    // 回退到 numeric_label_map
                    if let Some(name) = numeric_label_map.get(num_str) {
                        return name.clone();
                    }
                    return format!(".Lasm_local_0_{}_0", num_str);
                }
            }
        }
        expr.to_string()
    }
}

// asm_source 的数据容器接入 (x86_64 只实现基础面)。
//
// x86_64 的 -S 文本由反汇编自己刚编码的字节得到, 不保存用户 asm 原文容器,
// 因此只实现 AsmOutcomeSink 而不实现 AsmStmtSink —— 能力差异留在类型上,
// 不用空实现掩盖。
impl crate::codegen::shared::asm_source::AsmOutcomeSink for Codegen {
    fn pc(&self) -> u64 {
        self.code.len() as u64
    }
    fn push_code(&mut self, bytes: &[u8]) {
        // 走 `emit` 而不是直接追写 `self.code`：「一条指令被发出去了」必须只有一个出口，
        // 否则任何以「上一次发射」为依据的事实（如求值落点的持有记录）在这里会被静默绕过。
        self.emit_insn(&Insn::raw(bytes));
    }
    fn save_passthrough_region(&mut self, pc: u64, lines: Vec<String>) {
        self.asm_passthrough_regions.push((pc, lines));
    }
    fn add_passthrough_records(&mut self, recs: Vec<AsmPassthroughRecord>) {
        self.asm_passthrough.extend(recs);
    }
}
