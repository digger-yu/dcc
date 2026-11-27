// src/codegen/x86_16/asm.rs —— code16 内联汇编。
//
// 方案 D7：**不支持的助记符硬错**（E0361），绝不静默透传 GAS —— 内核链上没有
// GAS 兜底。覆盖范围是 `arch/x86/boot` 的真实清单：
//   * 段寄存器：`movw %N,%%fs/%gs/%es`、`movw %%ds/%fs/%gs,%0`、
//     `mov{b,w,l} %%fs/%gs:%1,%0`、`mov{b,w,l} %1,%%fs/%gs:%0`
//   * 端口 I/O：`in{b,w,l}` / `out{b,w,l}`（`a`/`Nd` 约束、`%b/%w` 修饰符）
//   * CPU/控制：`cpuid`、`rdmsr`、`wrmsr`、`mov %%crN,%0`、`mov %0,%%crN`、
//     `pause`、`cli`/`sti`/`hlt`、`int $N`
//   * 描述符表 / far call：`lgdtl`、`lidtl`、`lcallw *mem`
//   * 位操作：`btl`、`btsl`（`m`/`Ir`、`+m`）
//   * x87：`fninit`、`fnstsw m16`、`fnstcw m16`
//   * 字符串/视频：`repe cmpsb`、`rep stosl`、`stosw`、`pushw %es`、`popw %es`、
//     `shrw %cx`、`jnc 1f` + 数字局部标签
//   * 标志：`pushfl`/`popfl`、`push`/`pop`/`mov`/`xor` 的寄存器形态
//
// 操作数由 GCC 约束串解析：`a/b/c/d/S/D` 固定寄存器，`m` 走内存，
// `r/g` 走临时寄存器，`i/I/n/N` 走立即数，`0..9` 匹配前面的操作数，
// `=@cc*` 是标志输出。编码器只发 32 位 GPR / A32 寻址。

use super::codegen::Ctx;
use super::insn::*;
use crate::ast::Expr;
use crate::diagnostics::{Diagnostic, Span};
use std::collections::HashMap;

/// 解析开头的段名（接受 `fs:` / `%fs` / `%%fs`），返回 (段号, 余下文本)。
fn parse_seg(s: &str) -> Option<(u8, &str)> {
    let r = s
        .strip_prefix("%%")
        .or_else(|| s.strip_prefix('%'))
        .unwrap_or(s);
    for (name, seg) in [
        ("fs", SEG_FS),
        ("gs", SEG_GS),
        ("ds", SEG_DS),
        ("es", SEG_ES),
        ("ss", SEG_SS),
    ] {
        if let Some(rest) = r.strip_prefix(name) {
            return Some((seg, rest));
        }
    }
    None
}

/// 约束里的条件码后缀（`=@ccnz` → ne 的编码 5）。
fn cc_output(constraint: &str) -> Option<u8> {
    let c = constraint.strip_prefix("=@cc").or_else(|| {
        constraint
            .strip_prefix("+@cc")
            .or_else(|| constraint.strip_prefix("@cc"))
    })?;
    Some(match c {
        "e" | "z" => 4,
        "ne" | "nz" => 5,
        "b" | "c" | "nae" => 2,
        "ae" | "nb" | "nc" => 3,
        "be" | "na" => 6,
        "a" | "nbe" => 7,
        "s" => 8,
        "ns" => 9,
        "p" | "pe" => 10,
        "np" | "po" => 11,
        "l" | "nge" => 0xc,
        "ge" | "nl" => 0xd,
        "le" | "ng" => 0xe,
        "g" | "nle" => 0xf,
        _ => 4,
    })
}

/// 约束里的固定寄存器字母（a/b/c/d/S/D）。`m`/`i` 类约束不参与。
fn fixed_reg(constraint: &str) -> Option<u8> {
    if constraint.contains('m') || constraint.contains('@') {
        return None;
    }
    if constraint
        .bytes()
        .any(|b| matches!(b, b'i' | b'I' | b'n' | b'N' | b'g'))
    {
        return None;
    }
    for b in constraint.bytes() {
        match b {
            b'a' => return Some(EAX),
            b'b' => return Some(EBX),
            b'c' => return Some(ECX),
            b'd' => return Some(EDX),
            b'S' => return Some(ESI),
            b'D' => return Some(EDI),
            _ => {},
        }
    }
    None
}

fn matching_index(constraint: &str) -> Option<usize> {
    let digits: String = constraint
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn is_memory_constraint(c: &str) -> bool {
    c.contains('m') && fixed_reg(c).is_none()
}

fn is_immediate_constraint(c: &str) -> bool {
    !c.contains('m')
        && !c.contains('r')
        && !c.contains('g')
        && c.bytes().any(|b| matches!(b, b'i' | b'I' | b'n' | b'N'))
}

#[derive(Clone, Copy, Debug)]
enum Loc {
    Reg(u8),
    Mem { base: u8, disp: i32 },
    Imm(i128),
}

struct Op<'e> {
    expr: &'e Expr,
    constraint: String,
    loc: Loc,
    input: bool,
    output: bool,
    cc: Option<u8>,
    assigned: bool,
}

const SCRATCH_ORDER: [u8; 6] = [EBX, ESI, EDI, EDX, ECX, EAX];

fn pick_scratch(used: &[bool; 8]) -> Option<u8> {
    SCRATCH_ORDER.iter().copied().find(|&r| !used[r as usize])
}

/// 取操作数引用 `%0` / `%b0` / `%w0` / `%k0` / `*%0` 里的下标。
fn operand_index(s: &str) -> Option<usize> {
    let s = s.trim();
    let s = s.strip_prefix('*').unwrap_or(s);
    let s = s.strip_prefix('%').unwrap_or(s);
    let s = s.strip_prefix("%%").unwrap_or(s);
    let s = s.trim_start_matches(['b', 'w', 'k']);
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// 按顶层逗号切分操作数（本后端的模板里没有嵌套逗号）。
fn split_operands(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            },
            _ => {},
        }
    }
    let last = s[start..].trim();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

impl<'a> Ctx<'a> {
    /// 计算内联汇编内存操作数的**地址**，留在 EAX。
    /// `"m"(*ptr)` 在 AST 里是 `Deref(ptr)`；其他形态取 lvalue 地址。
    fn asm_mem_addr(&mut self, e: &Expr) {
        if let Expr::Deref { e: inner, .. } = e {
            self.eval(inner);
        } else {
            self.emit_addr(e);
        }
    }

    fn build_asm_ops<'e>(
        &mut self,
        outputs: &'e [Expr],
        output_constraints: &[String],
        inputs: &'e [Expr],
        input_constraints: &[String],
    ) -> Result<Vec<Op<'e>>, String> {
        let mut ops: Vec<Op<'e>> = Vec::with_capacity(outputs.len() + inputs.len());
        for (i, c) in output_constraints.iter().enumerate() {
            let expr = outputs
                .get(i)
                .ok_or_else(|| "x86-16 asm: missing output operand".to_string())?;
            ops.push(Op {
                expr,
                constraint: c.clone(),
                loc: Loc::Imm(0),
                input: c.contains('+'),
                output: true,
                cc: cc_output(c),
                assigned: false,
            });
        }
        for (i, c) in input_constraints.iter().enumerate() {
            let expr = inputs
                .get(i)
                .ok_or_else(|| "x86-16 asm: missing input operand".to_string())?;
            ops.push(Op {
                expr,
                constraint: c.clone(),
                loc: Loc::Imm(0),
                input: true,
                output: false,
                cc: None,
                assigned: false,
            });
        }

        let mut used = [false; 8];
        // 第一遍：固定寄存器 + 立即数
        for op in ops.iter_mut() {
            if op.cc.is_some() {
                continue;
            }
            if let Some(r) = fixed_reg(&op.constraint) {
                op.loc = Loc::Reg(r);
                op.assigned = true;
                used[r as usize] = true;
            } else if is_immediate_constraint(&op.constraint) {
                // 约束允许寄存器回退（`Ir`/`Nd` 等）：常量就用立即数，
                // 非常量留给第三遍分配临时寄存器。
                if let Ok(v) = crate::const_eval::eval(op.expr) {
                    op.loc = Loc::Imm(v);
                    op.assigned = true;
                }
            }
        }
        // 第二遍：匹配约束继承目标位置
        for i in 0..ops.len() {
            if let Some(d) = matching_index(&ops[i].constraint) {
                if d >= i {
                    return Err(format!("x86-16 asm: invalid matching constraint '{}'", d));
                }
                ops[i].loc = ops[d].loc;
                ops[i].assigned = ops[d].assigned;
            }
        }
        // 第三遍：临时寄存器 / 内存基址
        for op in ops.iter_mut() {
            if op.cc.is_some() || op.assigned {
                continue;
            }
            let r = pick_scratch(&used)
                .ok_or_else(|| "x86-16 asm: out of scratch registers".to_string())?;
            used[r as usize] = true;
            op.loc = if is_memory_constraint(&op.constraint) {
                Loc::Mem { base: r, disp: 0 }
            } else {
                Loc::Reg(r)
            };
            op.assigned = true;
        }
        Ok(ops)
    }

    /// 把输入值/地址装进分配的寄存器。
    ///
    /// 快路径（不落栈）：
    /// * `Loc::Reg(r)` + 可静态寻址 / 常量 → 直接 `mov m, %r` / `mov $imm, %r`；
    /// * `Loc::Mem{base}` + 可静态寻址 → 直接 `lea m, %base`（`"m"(*ptr)` 走
    ///   「把 ptr 装进 base」）。
    /// 旧形态统一 `eval → push → pop %r`，每个操作数多 4 字节（实测 a20.o 的
    /// `movw %0,%%fs` 因此变成 14 字节，而直接落库只要 6 字节）。
    fn asm_load_inputs(&mut self, ops: &[Op<'_>]) -> Result<(), String> {
        // 只有真正走过「eval → push」的操作数才需要回弹；快路径不占栈。
        let mut pushed = vec![false; ops.len()];
        for (i, op) in ops.iter().enumerate() {
            if !op.input {
                continue;
            }
            match op.loc {
                Loc::Reg(r) => {
                    if let Some(v) = self.ci(op.expr) {
                        self.cg.mov_r32_imm(r, v);
                        continue;
                    }
                    if let Some(m) = self.simple_mem(op.expr) {
                        let ty = op.expr.ty().clone();
                        self.mem_load_to(m, &ty, r);
                        continue;
                    }
                    self.eval(op.expr);
                    self.cg.push32(EAX);
                    pushed[i] = true;
                },
                Loc::Mem { base, .. } => {
                    if let Some(m) = self.simple_mem(op.expr) {
                        self.enc_lea(m, base);
                        continue;
                    }
                    // `"m"(*ptr)`：把指针值装进 base 就是它的地址。
                    if let Expr::Deref { e: inner, .. } = op.expr {
                        if let Some(m) = self.simple_mem(inner) {
                            let ty = inner.ty().clone();
                            self.mem_load_to(m, &ty, base);
                            continue;
                        }
                    }
                    self.asm_mem_addr(op.expr);
                    self.cg.push32(EAX);
                    pushed[i] = true;
                },
                Loc::Imm(_) => {},
            }
        }
        // 先弹地址（后压的），再弹数值（先压的）。
        for (i, op) in ops.iter().enumerate().rev() {
            if !pushed[i] {
                continue;
            }
            if let Loc::Mem { base, .. } = op.loc {
                self.cg.pop32(base);
            }
        }
        for (i, op) in ops.iter().enumerate().rev() {
            if !pushed[i] {
                continue;
            }
            if let Loc::Reg(r) = op.loc {
                self.cg.pop32(r);
            }
        }
        Ok(())
    }

    /// 把输出寄存器/标志写回 C 对象。
    ///
    /// 目标可静态寻址时**直接落库**（`mov %eax,-x(%bp)` 4 字节）；旧形态是
    /// 「`push 值` → `lea 地址` → `mov %ecx,%eax` → `pop %eax` → `mov (%ecx),%eax`」
    /// 共 15 字节。不可静态寻址的才退回旧路径。
    fn asm_store_outputs(&mut self, ops: &[Op<'_>]) -> Result<(), String> {
        // 1) 标志输出：先 `setcc`，再按目标宽度落库（只置/读 EFLAGS，不影响寄存器）。
        for op in ops {
            if !op.output {
                continue;
            }
            let Some(cc) = op.cc else { continue };
            self.cg.setcc_al(cc);
            self.cg.movzbl_al();
            if let Some(m) = self.simple_mem(op.expr) {
                let n = op.expr.ty().size();
                let n = if n >= 4 {
                    4
                } else if n == 2 {
                    2
                } else {
                    1
                };
                self.enc_store(m, n, EAX);
            } else {
                self.cg.push32(EAX);
                self.emit_addr(op.expr);
                self.cg.mov_rr32(ECX, EAX);
                self.cg.pop32(EAX);
                let ty = op.expr.ty().clone();
                self.store_to_ecx(&ty);
            }
        }
        // 2) 寄存器输出：静态目标直接存，其余沿用「先全部入栈、再逐个落库」。
        let mut pushed = 0usize;
        for op in ops {
            if !op.output || op.cc.is_some() {
                continue;
            }
            let Loc::Reg(r) = op.loc else { continue };
            if let Some(m) = self.simple_mem(op.expr) {
                let n = op.expr.ty().size();
                let n = if n >= 4 {
                    4
                } else if n == 2 {
                    2
                } else {
                    1
                };
                self.enc_store(m, n, r);
                continue;
            }
            self.cg.push32(r);
            pushed += 1;
        }
        let _ = pushed;
        for op in ops.iter().rev() {
            if !op.output || op.cc.is_some() {
                continue;
            }
            if !matches!(op.loc, Loc::Reg(_)) {
                continue;
            }
            if self.simple_mem(op.expr).is_some() {
                continue;
            }
            self.emit_addr(op.expr);
            self.cg.mov_rr32(ECX, EAX);
            self.cg.pop32(EAX);
            // 宽度按目标 C 对象类型（asm 只处理标量）。
            let n = op.expr.ty().size();
            match n {
                1 => self.cg.mov_mem_r8(ECX, 0, EAX),
                2 => self.cg.mov_mem_r16(ECX, 0, EAX),
                _ => self.cg.mov_mem_r32(ECX, 0, EAX),
            }
        }
        Ok(())
    }

    /// 发射 `asm!` 模板（inventory 覆盖的助记符子集）。
    ///
    /// `Error = Diagnostic` 是刻意的：内联汇编的失败要带 `span` 与 `E0361`，
    /// 整条 codegen 错误链都复用这一个类型，不为单个入口装箱（同
    /// `parser::enter_recursion` 的口径）。
    #[allow(clippy::result_large_err)]
    pub(super) fn emit_inline_asm(
        &mut self,
        asm_str: &str,
        outputs: &[Expr],
        output_constraints: &[String],
        inputs: &[Expr],
        input_constraints: &[String],
        span: &Span,
    ) -> Result<(), Diagnostic> {
        // 内联汇编可能碰 %ebx：`SCRATCH_ORDER` 第一个就是 `EBX`，而且模板正文
        // 直接写 `%%ebx`/`%%bx` 的（`mov %%cr0,%%ebx`、`mov %cr3,...` 等）也不在少数。
        // 判据必须保守：错过一次就是静默销掉调用者的 %ebx。
        let ops = match self.build_asm_ops(outputs, output_constraints, inputs, input_constraints) {
            Ok(o) => o,
            Err(msg) => return Err(Diagnostic::err("E0361", msg, span.clone())),
        };
        let asm_uses_ebx = asm_str.contains("ebx")
            || asm_str.contains("%bx")
            || asm_str.contains("%bl")
            || asm_str.contains("%bh")
            || ops.iter().any(|o| match o.loc {
                Loc::Reg(r) => r == EBX,
                Loc::Mem { base, .. } => base == EBX,
                Loc::Imm(_) => false,
            });
        if asm_uses_ebx {
            self.clobber_ebx();
        }
        if let Err(msg) = self.asm_load_inputs(&ops) {
            return Err(Diagnostic::err("E0361", msg, span.clone()));
        }
        let mut labels: HashMap<String, usize> = HashMap::new();
        let mut fixups: Vec<(usize, String)> = Vec::new();
        for raw in asm_str.split(['\n', ';']) {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Err(msg) = self.emit_asm_line(line, &ops, &mut labels, &mut fixups) {
                return Err(Diagnostic::err("E0361", msg, span.clone()));
            }
        }
        for (pos, name) in fixups {
            let Some(&target) = labels.get(&name) else {
                return Err(Diagnostic::err(
                    "E0361",
                    format!("x86-16 asm: unresolved local label '{}'", name),
                    span.clone(),
                ));
            };
            let rel = target as i64 - (pos as i64 + 1);
            if !(-128..=127).contains(&rel) {
                return Err(Diagnostic::err(
                    "E0361",
                    format!("x86-16 asm: local jump '{}' out of range", name),
                    span.clone(),
                ));
            }
            self.cg.code[pos] = rel as i8 as u8;
        }
        if let Err(msg) = self.asm_store_outputs(&ops) {
            return Err(Diagnostic::err("E0361", msg, span.clone()));
        }
        Ok(())
    }

    fn op_loc(ops: &[Op<'_>], s: &str) -> Result<Loc, String> {
        let idx =
            operand_index(s).ok_or_else(|| format!("x86-16 asm: bad operand reference '{}'", s))?;
        ops.get(idx)
            .map(|o| o.loc)
            .ok_or_else(|| format!("x86-16 asm: operand %{} out of range", idx))
    }

    fn reg_of(ops: &[Op<'_>], s: &str) -> Result<u8, String> {
        match Self::op_loc(ops, s)? {
            Loc::Reg(r) => Ok(r),
            _ => Err(format!("x86-16 asm: operand '{}' must be a register", s)),
        }
    }

    fn emit_asm_line(
        &mut self,
        line: &str,
        ops: &[Op<'_>],
        labels: &mut HashMap<String, usize>,
        fixups: &mut Vec<(usize, String)>,
    ) -> Result<(), String> {
        // 数字局部标签（`1:`，可与后续指令同行：`1: rep stosl`）
        if let Some(colon) = line.find(':') {
            let (name, after) = line.split_at(colon);
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()) {
                labels.insert(name.trim().to_string(), self.cg.code.len());
                let rest = after[1..].trim();
                if rest.is_empty() {
                    return Ok(());
                }
                return self.emit_asm_line(rest, ops, labels, fixups);
            }
        }
        // 统一空白，便于逐条匹配（boot 的模板是固定字符串）。
        let t = line.split_whitespace().collect::<Vec<_>>().join(" ");

        // ---- 段寄存器装载 ----
        if let Some(rest) = t.strip_prefix("movw ") {
            let ops_text = split_operands(rest);
            // 带 `:` 的是 `%fs/%gs` 覆盖的内存模板（`movw %%fs:%1,%0` /
            // `movw %1,%%fs:%0`），必须留给下面的段覆盖分支；否则这里会把
            // 它误当成 `mov %fs,%ax` / `mov %ax,%fs`，静默丢掉内存访问。
            if ops_text.len() == 2 && !ops_text.iter().any(|p| p.contains(':')) {
                // movw %N,%%fs
                if let Some((seg, _)) = parse_seg(ops_text[1]) {
                    let v = Self::op_loc(ops, ops_text[0])?;
                    let r = match v {
                        Loc::Reg(r) => r,
                        Loc::Mem { base, .. } => {
                            self.cg.mov_r16_mem(EAX, base, 0);
                            EAX
                        },
                        Loc::Imm(i) => {
                            self.cg.mov_r16_imm(EAX, i as u16);
                            EAX
                        },
                    };
                    self.cg.mov_seg_from_r16(seg, r);
                    return Ok(());
                }
                // movw %%ds,%0
                if let Some((seg, _)) = parse_seg(ops_text[0]) {
                    self.cg.mov_r16_from_seg(EAX, seg);
                    self.cg.push32(EAX);
                    self.emit_addr(
                        ops[operand_index(ops_text[1]).ok_or("x86-16 asm: bad output")?].expr,
                    );
                    self.cg.mov_rr32(ECX, EAX);
                    self.cg.pop32(EAX);
                    self.cg.mov_mem_r16(ECX, 0, EAX);
                    return Ok(());
                }
            }
        }

        // ---- 段覆盖：装载 mov{b,w,l} %%fs:%1,%0 ----
        for (mnemonic, width) in [("movb", 8u8), ("movw", 16), ("movl", 32)] {
            let pref = format!("{mnemonic} %%");
            if let Some(rest) = t.strip_prefix(&pref) {
                if let Some((seg, body)) = parse_seg(rest) {
                    // 期望形态 `fs:%1,%0`
                    if let Some(ops_text) = body.strip_prefix(':') {
                        let parts = split_operands(ops_text);
                        if parts.len() == 2 {
                            let mem = &ops
                                [operand_index(parts[0]).ok_or("x86-16 asm: bad memory input")?]
                            .expr;
                            let out_idx =
                                operand_index(parts[1]).ok_or("x86-16 asm: bad output")?;
                            let out = &ops[out_idx].expr;
                            self.asm_mem_addr(mem);
                            self.cg.mov_rr32(ECX, EAX);
                            self.cg.seg_mov_reg_mem(seg, width, EAX, ECX, 0);
                            self.cg.push32(EAX);
                            self.emit_addr(out);
                            self.cg.mov_rr32(ECX, EAX);
                            self.cg.pop32(EAX);
                            match width {
                                8 => self.cg.mov_mem_r8(ECX, 0, EAX),
                                16 => self.cg.mov_mem_r16(ECX, 0, EAX),
                                _ => self.cg.mov_mem_r32(ECX, 0, EAX),
                            }
                            return Ok(());
                        }
                    }
                }
            }

            // ---- 段覆盖：存储 mov{b,w,l} %1,%%fs:%0 ----
            let pref = format!("{mnemonic} ");
            if let Some(rest) = t.strip_prefix(&pref) {
                let parts = split_operands(rest);
                if parts.len() == 2 {
                    if let Some((seg, body)) = parts[1].strip_prefix("%%").and_then(parse_seg) {
                        if let Some(memref) = body.strip_prefix(':') {
                            let mem_idx =
                                operand_index(memref).ok_or("x86-16 asm: bad memory output")?;
                            let val_idx =
                                operand_index(parts[0]).ok_or("x86-16 asm: bad value input")?;
                            let mem = &ops[mem_idx].expr;
                            let val = &ops[val_idx].expr;
                            self.eval(val);
                            self.cg.push32(EAX);
                            self.asm_mem_addr(mem);
                            self.cg.mov_rr32(ECX, EAX);
                            self.cg.pop32(EAX);
                            self.cg.seg_mov_mem_reg(seg, width, ECX, 0, EAX);
                            return Ok(());
                        }
                    }
                }
            }
        }

        // ---- 端口 I/O ----
        for (mn, width) in [("outb", 8u8), ("outw", 16), ("outl", 32)] {
            if t.starts_with(&format!("{mn} ")) {
                let parts = split_operands(&t[mn.len()..]);
                if parts.len() == 2 {
                    let val = Self::op_loc(ops, parts[0])?;
                    let port = Self::op_loc(ops, parts[1])?;
                    match val {
                        Loc::Reg(r) => {
                            if r != EAX {
                                self.cg.mov_rr32(EAX, r);
                            }
                        },
                        Loc::Imm(i) => self.cg.mov_r32_imm(EAX, i as i32),
                        Loc::Mem { base, .. } => self.cg.mov_r32_mem(EAX, base, 0),
                    }
                    match port {
                        Loc::Imm(p) if (0..=0xff).contains(&p) => self.cg.out_imm8(width, p as u8),
                        Loc::Imm(p) => {
                            // x86 的 `out imm8` 只有 8 位端口号；>0xFF 必须走 DX。
                            self.cg.mov_r32_imm(EDX, p as i32);
                            self.cg.out_dx(width);
                        },
                        Loc::Reg(r) => {
                            if r != EDX {
                                self.cg.mov_rr32(EDX, r);
                            }
                            self.cg.out_dx(width);
                        },
                        Loc::Mem { base, .. } => {
                            self.cg.mov_r32_mem(EDX, base, 0);
                            self.cg.out_dx(width);
                        },
                    }
                    return Ok(());
                }
            }
        }
        for (mn, width) in [("inb", 8u8), ("inw", 16), ("inl", 32)] {
            if t.starts_with(&format!("{mn} ")) {
                let parts = split_operands(&t[mn.len()..]);
                if parts.len() == 2 {
                    let port = Self::op_loc(ops, parts[0])?;
                    let out_idx = operand_index(parts[1]).ok_or("x86-16 asm: bad output")?;
                    let out = &ops[out_idx].expr;
                    match port {
                        Loc::Imm(p) if (0..=0xff).contains(&p) => self.cg.in_imm8(width, p as u8),
                        Loc::Imm(p) => {
                            self.cg.mov_r32_imm(EDX, p as i32);
                            self.cg.in_dx(width);
                        },
                        Loc::Reg(r) => {
                            if r != EDX {
                                self.cg.mov_rr32(EDX, r);
                            }
                            self.cg.in_dx(width);
                        },
                        Loc::Mem { base, .. } => {
                            self.cg.mov_r32_mem(EDX, base, 0);
                            self.cg.in_dx(width);
                        },
                    }
                    match width {
                        8 => {
                            if crate::codegen::x86_16::codegen::ty_is_signed_pub(&out.ty()) {
                                self.cg.movsbl_al();
                            } else {
                                self.cg.movzbl_al();
                            }
                        },
                        16 => {
                            if crate::codegen::x86_16::codegen::ty_is_signed_pub(&out.ty()) {
                                self.cg.movswl_ax();
                            } else {
                                self.cg.movzwl_ax();
                            }
                        },
                        _ => {},
                    }
                    self.cg.push32(EAX);
                    self.emit_addr(out);
                    self.cg.mov_rr32(ECX, EAX);
                    self.cg.pop32(EAX);
                    match out.ty().size() {
                        1 => self.cg.mov_mem_r8(ECX, 0, EAX),
                        2 => self.cg.mov_mem_r16(ECX, 0, EAX),
                        _ => self.cg.mov_mem_r32(ECX, 0, EAX),
                    }
                    return Ok(());
                }
            }
        }

        // ---- 带段前缀的重复字符串指令 ----
        //
        // boot.h 的 memcmp_fs/memcmp_gs 是 `fs repe cmpsb` / `gs repe cmpsb`。
        // GAS 在 `.code16` 下的编码顺序是「段前缀 + F3 + A6」（实测 `64 F3 A6`）。
        // 只认这一个模板；其他 `fs/gs` 组合留给一般分支按助记符报 E0361。
        if let Some((seg, body)) = parse_seg(&t) {
            let body = body.trim();
            if matches!(body, "repe cmpsb" | "rep cmpsb" | "repz cmpsb") {
                self.cg.repe_cmpsb_seg(seg);
                return Ok(());
            }
        }

        // ---- 一般指令 ----
        let mut parts = t.splitn(2, ' ');
        let mn = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("");
        let args = split_operands(rest);
        match mn {
            "cpuid" => {
                self.cg.cpuid();
                Ok(())
            },
            "rdmsr" => {
                self.cg.rdmsr();
                Ok(())
            },
            "wrmsr" => {
                self.cg.wrmsr();
                Ok(())
            },
            "fninit" => {
                self.cg.fninit();
                Ok(())
            },
            "pushfl" => {
                self.cg.pushfl();
                Ok(())
            },
            "popfl" => {
                self.cg.popfl();
                Ok(())
            },
            "cli" => {
                self.cg.cli();
                Ok(())
            },
            "sti" => {
                self.cg.sti();
                Ok(())
            },
            "hlt" => {
                self.cg.hlt();
                Ok(())
            },
            "cld" => {
                self.cg.u8b(0xfc);
                Ok(())
            },
            "pause" => {
                self.cg.pause();
                Ok(())
            },
            "stosw" => {
                self.cg.stosw();
                Ok(())
            },
            "int" => {
                let n = rest.trim().trim_start_matches('$');
                let v: u8 = n
                    .parse()
                    .map_err(|_| format!("x86-16 asm: bad int operand '{}'", n))?;
                self.cg.int_imm8(v);
                Ok(())
            },
            "push" => {
                let r = Self::reg_of(ops, args.first().copied().unwrap_or(""))?;
                self.cg.push32(r);
                Ok(())
            },
            "pop" => {
                let r = Self::reg_of(ops, args.first().copied().unwrap_or(""))?;
                self.cg.pop32(r);
                Ok(())
            },
            "pushw" => {
                let seg = parse_seg(args.first().copied().unwrap_or(""))
                    .map(|(s, _)| s)
                    .ok_or("x86-16 asm: pushw expects a segment register")?;
                if seg == SEG_ES {
                    self.cg.pushw_es();
                    Ok(())
                } else {
                    Err(format!("x86-16 asm: unsupported pushw segment {}", seg))
                }
            },
            "popw" => {
                let seg = parse_seg(args.first().copied().unwrap_or(""))
                    .map(|(s, _)| s)
                    .ok_or("x86-16 asm: popw expects a segment register")?;
                if seg == SEG_ES {
                    self.cg.popw_es();
                    Ok(())
                } else {
                    Err(format!("x86-16 asm: unsupported popw segment {}", seg))
                }
            },
            "shrw" => {
                let a = args.first().copied().unwrap_or("");
                // boot 的唯一形态是 `shrw %%cx`（移 1 位）。别的寄存器不能被
                // 静默当成 ECX：那会改错寄存器。
                let text = a.trim_start_matches('%');
                let ok = text.eq_ignore_ascii_case("cx")
                    || matches!(Self::op_loc(ops, a), Ok(Loc::Reg(ECX)));
                if !ok {
                    return Err(format!(
                        "x86-16 asm: only 'shrw %%cx' is supported, got '{}'",
                        a
                    ));
                }
                self.cg.shr_r16_1(ECX);
                Ok(())
            },
            "mov" => self.emit_asm_mov(ops, &args),
            "xor" => {
                let dst = Self::reg_of(ops, args.get(1).copied().unwrap_or(""))?;
                let src = Self::reg_of(ops, args.first().copied().unwrap_or(""))?;
                self.cg.xor_rr(dst, src);
                Ok(())
            },
            "fnstsw" => {
                match Self::op_loc(ops, args.first().copied().unwrap_or(""))? {
                    Loc::Mem { base, disp } => {
                        self.cg.fnstsw_m16(base, disp);
                        Ok(())
                    },
                    _ => Err("x86-16 asm: fnstsw expects memory".to_string()),
                }
            },
            "fnstcw" => {
                match Self::op_loc(ops, args.first().copied().unwrap_or(""))? {
                    Loc::Mem { base, disp } => {
                        self.cg.fnstcw_m16(base, disp);
                        Ok(())
                    },
                    _ => Err("x86-16 asm: fnstcw expects memory".to_string()),
                }
            },
            "lgdtl" => match Self::op_loc(ops, args.first().copied().unwrap_or(""))? {
                Loc::Mem { base, disp } => {
                    self.cg.lgdt_m(base, disp);
                    Ok(())
                },
                _ => Err("x86-16 asm: lgdtl expects memory".to_string()),
            },
            "lidtl" => match Self::op_loc(ops, args.first().copied().unwrap_or(""))? {
                Loc::Mem { base, disp } => {
                    self.cg.lidt_m(base, disp);
                    Ok(())
                },
                _ => Err("x86-16 asm: lidtl expects memory".to_string()),
            },
            "lcallw" => {
                let a = args.first().copied().unwrap_or("");
                match Self::op_loc(ops, a)? {
                    Loc::Mem { base, disp } => {
                        self.cg.lcall_m(base, disp);
                        Ok(())
                    },
                    _ => Err("x86-16 asm: lcallw expects memory".to_string()),
                }
            },
            "repe" | "repz" => {
                if args.first().copied().unwrap_or("") == "cmpsb" {
                    self.cg.repe_cmpsb();
                    Ok(())
                } else {
                    Err(format!("x86-16 asm: unsupported '{} {:?}'", mn, args))
                }
            },
            "rep" => {
                match args.first().copied().unwrap_or("") {
                    "stosb" => {
                        self.cg.rep_stosb();
                        Ok(())
                    },
                    "stosw" => {
                        self.cg.rep_stosw();
                        Ok(())
                    },
                    "stosl" => {
                        self.cg.rep_stosl();
                        Ok(())
                    },
                    "movsb" => {
                        self.cg.rep_movsb();
                        Ok(())
                    },
                    "movsw" => {
                        self.cg.rep_movsw();
                        Ok(())
                    },
                    "movsl" => {
                        self.cg.rep_movsl();
                        Ok(())
                    },
                    _ => Err(format!("x86-16 asm: unsupported 'rep {:?}'", args)),
                }
            },
            // `asm/asm.h::rip_rel_ptr` 在 64 位内核里是 `leaq sym(%rip)`。
            // 16 位模式没有 RIP 相对寻址（它是 x86-64 才有的），boot 的 16 位
            // 语料也没有实例化这个 inline；这里给出明确降级，而不是泛化报错。
            "leaq" if rest.contains("%rip") => Err(
                "x86-16 asm: 'leaq sym(%rip)' is not encodable in 16-bit mode \
                 (RIP-relative addressing is x86-64 only); boot does not instantiate \
                 rip_rel_ptr(), so this is an explicit E0361 degrade"
                    .to_string(),
            ),
            "divl" => {
                match Self::op_loc(ops, args.first().copied().unwrap_or(""))? {
                    Loc::Mem { base, disp } => {
                        self.cg.div_mem32(base, disp);
                        Ok(())
                    },
                    Loc::Reg(r) => {
                        self.cg.div_r(r);
                        Ok(())
                    },
                    Loc::Imm(_) => Err("x86-16 asm: divl operand must not be immediate".to_string()),
                }
            },
            "btl" | "btsl" => {
                let base = Self::op_loc(ops, args.get(1).copied().unwrap_or(""))?;
                let index = Self::op_loc(ops, args.first().copied().unwrap_or(""))?;
                let is_bts = mn == "btsl";
                match (base, index) {
                    (Loc::Mem { base, disp }, Loc::Imm(i)) => {
                        if is_bts {
                            self.cg.bts_imm_mem(base, disp, i as u8);
                        } else {
                            self.cg.bt_imm_mem(base, disp, i as u8);
                        }
                        Ok(())
                    },
                    (Loc::Mem { base, disp }, Loc::Reg(r)) => {
                        if is_bts {
                            self.cg.bts_r_mem(base, disp, r);
                        } else {
                            self.cg.bt_r_mem(base, disp, r);
                        }
                        Ok(())
                    },
                    (Loc::Reg(b), Loc::Reg(r)) => {
                        if is_bts {
                            self.cg.bts_r_r(b, r);
                        } else {
                            self.cg.bt_r_r(b, r);
                        }
                        Ok(())
                    },
                    _ => Err(format!("x86-16 asm: unsupported {} operands", mn)),
                }
            },
            "jnc" => {
                let label = rest.trim().trim_end_matches('f').trim_end_matches('b');
                self.cg.jcc_short(3, 0);
                let pos = self.cg.code.len() - 1;
                fixups.push((pos, label.to_string()));
                Ok(())
            },
            other => Err(format!(
                "x86-16 asm: unsupported instruction '{}' (no GAS passthrough by design, see E0361)",
                other
            )),
        }
    }

    fn emit_asm_mov(&mut self, ops: &[Op<'_>], args: &[&str]) -> Result<(), String> {
        if args.len() != 2 {
            return Err("x86-16 asm: mov expects 2 operands".to_string());
        }
        let cr_of = |s: &str| -> Option<u8> {
            s.trim()
                .trim_start_matches("%%")
                .strip_prefix("cr")
                .and_then(|d| d.parse().ok())
        };
        if let Some(cr) = cr_of(args[0]) {
            let r = Self::reg_of(ops, args[1])?;
            self.cg.mov_r32_from_cr(cr, r);
            return Ok(());
        }
        if let Some(cr) = cr_of(args[1]) {
            let r = Self::reg_of(ops, args[0])?;
            self.cg.mov_cr_from_r32(cr, r);
            return Ok(());
        }
        let src = Self::op_loc(ops, args[0])?;
        let dst = Self::op_loc(ops, args[1])?;
        match (src, dst) {
            (Loc::Reg(s), Loc::Reg(d)) => {
                self.cg.mov_rr32(d, s);
                Ok(())
            },
            (Loc::Imm(i), Loc::Reg(d)) => {
                self.cg.mov_r32_imm(d, i as i32);
                Ok(())
            },
            (Loc::Mem { base, disp }, Loc::Reg(d)) => {
                self.cg.mov_r32_mem(d, base, disp);
                Ok(())
            },
            (Loc::Reg(s), Loc::Mem { base, disp }) => {
                self.cg.mov_mem_r32(base, disp, s);
                Ok(())
            },
            _ => Err("x86-16 asm: unsupported mov operand pair".to_string()),
        }
    }
}
