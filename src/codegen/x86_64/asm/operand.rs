// src/codegen/x86_64/asm/operand.rs
// Inline assembly operand parsing and representation for x86_64 backend

/// Assembly register base constants
pub const ASM_BASE_RIP: u8 = 255;
/// 无基址（`disp(,%idx,scale)` 的空 base 位；编码成 SIB base=101 + disp32）。
/// 与 `ASM_BASE_RIP` 的区别是后者表示 `(%rip)` 的 PC 相对寻址。
pub const ASM_BASE_NONE: u8 = 254;
pub const ASM_REG_XMM: u8 = 128;
pub const ASM_REG_YMM: u8 = 129;
pub const ASM_REG_ZMM: u8 = 130;
pub const ASM_REG_TMM: u8 = 131;
pub const ASM_REG_K: u8 = 132;
pub const ASM_REG_CR: u8 = 133;
pub const ASM_REG_DR: u8 = 134;
pub const ASM_REG_MMX: u8 = 135;
pub const ASM_REG_ST: u8 = 136;

/// Assembly operand types parsed from AT&T syntax
#[derive(Debug, Clone, PartialEq)]
pub enum AsmOperand {
    None,
    Reg(u8, u8), // (index, size_bits)
    Mem {
        disp: i32,
        base: u8,
        index: Option<u8>,
        scale: u8,
    },
    Sym(String),          // Symbol reference
    SymDisp(String, i32), // Symbol with displacement（RIP 相对，PC32 重定位）
    /// 符号位移 + 寄存器基址/索引：`sym(%rax)`、`sym(,%rdi,8)`、`16+sym(%rax)`。
    ///
    /// 这类操作数的地址是「符号的**绝对地址**(R_X86_64_32S) + base + index*scale」，
    /// 绝无 RIP 相对语义 —— GAS 对 `sym(%reg)` 发的是 32S 重定位而不是 PC32。
    /// 旧解析把符号位移一律折成 `SymDisp`（只发 PC32 + `(%rip)`），base/index
    /// 被静默丢掉：内核 `arch/x86/kernel/kvm.c` 的
    /// `movq __per_cpu_offset(,%rdi,8), %rax` / `cmpb $0, 16+steal_time(%rax)`
    /// 因此编成 `0x0(%rip)` 两条，-smp 2 启动时在 `mark_readonly` 阶段 #PF panic。
    SymMem {
        sym: String,
        addend: i32,
        base: u8, // ASM_BASE_NONE = 无基址（绝对 disp32）
        index: Option<u8>,
        scale: u8,
    },
    Imm(i64), // Immediate value
    Seg(u8),  // Segment code
    SegMem {
        seg: u8,
        disp: i32,
        base: u8,
        index: Option<u8>,
        scale: u8,
    },
}

/// 把内存操作数的 `disp` 字段解成一个**纯数值**：十进制/十六进制字面量，或 GAS 允许的
/// 四则式（`0*8`、`5*8`、`(4+1)*8`、`-8`）。解不出来返回 `None`，即这不是数值位移（是个符号）。
///
/// 为什么必须有这一条：`arch/x86/lib/csum-copy_64.S:41` 的 `movq %rbx, 0*8(%rsp)` 以前在
/// `parse::<i32>()` 上失败，就整串被当成一个**名叫 `0*8` 的符号**（`SymDisp`），后果有两层：
///   1. 寻址彻底错 —— `SymDisp` 只发 RIP-relative，base `%rsp` 被默默丢掉；
///   2. 链接期 `undefined reference to '0*8'`（实测全树 7 处，站点在 `csum_partial` 附近，
///      间隔 7 字节 = 一条 mov/lea 的长度，止于 `3*8`）。
/// 立即数那一支（`$~0xfa1e0ff3`）早已用 `eval_pure_numeric_arith` 做同一件事，位移却不作；
/// 本函数把两边拉平。带标识符的式子（`foo+1`）仍走 `SymDisp` 兼底，不能当数值折掉。
pub(crate) fn fold_asm_disp_number(s: &str) -> Option<i32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i32::from_str_radix(hex, 16).ok();
    }
    if let Ok(v) = t.parse::<i32>() {
        return Some(v);
    }
    crate::codegen::x86_64::codegen::Codegen::eval_pure_numeric_arith(t)
        .and_then(|v| i32::try_from(v).ok())
}

/// Parse AT&T string operand into AsmOperand structure
pub fn parse_asm_operand_str(s: &str) -> AsmOperand {
    let s = s.trim();
    if s.is_empty() {
        return AsmOperand::None;
    }

    // Strip segment prefix: %gs:... / gs:... / %gs / gs (must be before other checks)
    let (s, seg) = strip_asm_seg_prefix(s);
    let s = s.trim();

    if s.is_empty() {
        return if let Some(sc) = seg {
            AsmOperand::Seg(sc)
        } else {
            AsmOperand::None
        };
    }

    // Indirect prefix *: jmp *%rax, call *symbol, jmp *(%rax), etc.
    if let Some(rest) = s.strip_prefix('*') {
        let inner = parse_asm_operand_str(rest);
        return wrap_indirect(inner);
    }

    // Immediate: $N
    if let Some(rest) = s.strip_prefix('$') {
        let rest = rest.trim();
        if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
            if let Ok(v) = i64::from_str_radix(hex, 16) {
                return AsmOperand::Imm(v);
            }
            // 满宽常量（0xFFFF_FFFF_FFFF_FFFF）：按 64 位补码折回 i64。
            if let Ok(v) = u64::from_str_radix(hex, 16) {
                return AsmOperand::Imm(v as i64);
            }
        } else if let Ok(v) = rest.parse::<i64>() {
            return AsmOperand::Imm(v);
        } else if let Ok(v) = rest.parse::<u64>() {
            // 超 i64 的十进制字面量（`add $18446744073709551615, %0` = -1）：
            // GAS 按宽度截成补码，不收 u64 会打成「符号」→ ALU 编不出来。
            return AsmOperand::Imm(v as i64);
        }
        // 常量表达式形式的立即数（`$~0xfa1e0ff3`）：与 `constraint.rs` 里那份解析器同一口径。
        if let Some(v) = crate::codegen::x86_64::codegen::Codegen::eval_pure_numeric_arith(rest) {
            return AsmOperand::Imm(v);
        }
        // $label (e.g., $1f, $1b) - local label reference
        return AsmOperand::Sym(rest.to_string());
    }

    // Register: %reg or bare rax/rbx, etc.
    if s.starts_with('%') {
        if let Some((idx, sz)) = parse_asm_reg(s) {
            return AsmOperand::Reg(idx, sz);
        }
        return AsmOperand::None;
    }

    if let Some((idx, sz)) = parse_asm_reg(&format!("%{}", s)) {
        return AsmOperand::Reg(idx, sz);
    }

    // Memory: disp(%base,%idx,scale) or (%reg) or symbol(%rip)
    if s.contains('(') {
        let inner = parse_asm_mem(s);
        return match (seg, inner) {
            (
                Some(sc),
                AsmOperand::Mem {
                    disp,
                    base,
                    index,
                    scale,
                },
            ) => AsmOperand::SegMem {
                seg: sc,
                disp,
                base,
                index,
                scale,
            },
            (_, other) => other,
        };
    }

    // Segment prefix + symbol (e.g., `gs:symbol` which is rare; treat as symbol)
    // Symbol name (global tag reference) + segment prefix → segment prefix follows to emit phase
    let sym = strip_asm_comment(s).trim().to_string();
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

/// Strip segment prefix from string
fn strip_asm_seg_prefix(s: &str) -> (&str, Option<u8>) {
    let s = s.trim_start();
    let (head, rest) = if let Some(after) = s.strip_prefix('%') {
        // Find first non-alphabetic character as head/rest split
        let pos = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        (&after[..pos], &after[pos..])
    } else {
        let pos = s
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(s.len());
        (&s[..pos], &s[pos..])
    };

    if let Some((code, _pfx)) = parse_asm_seg(head) {
        if let Some(after_colon) = rest.strip_prefix(':') {
            return (after_colon, Some(code));
        }
        // Standalone segment name: entire s has been consumed as segment name
        if rest.is_empty() {
            return ("", Some(code));
        }
    }

    (s, None)
}

/// Parse segment register name → (seg_code, prefix_byte)
/// seg_code for modrm reg field: 0=ES,1=CS,2=SS,3=DS,4=FS,5=GS
/// prefix_byte for mov/push segment prefix
fn parse_asm_seg(name: &str) -> Option<(u8, u8)> {
    // GAS 的寄存器/段名不区分大小写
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

/// Parse AT&T register name → (reg_index, size_bits)
fn parse_asm_reg(name: &str) -> Option<(u8, u8)> {
    // GAS 的寄存器名不区分大小写（内核源里真的出现过 `%Zmm14`），先折成小写再查表；
    // 符号名不走这个函数，不会被误折。
    let n_lower = name.strip_prefix('%').unwrap_or(name).to_ascii_lowercase();
    let n = n_lower.as_str();
    match n {
        // General purpose registers
        "rax" | "eax" | "ax" | "al" | "ah" => Some((0, 64)),
        "rbx" | "ebx" | "bx" | "bl" | "bh" => Some((3, 64)),
        "rcx" | "ecx" | "cx" | "cl" | "ch" => Some((1, 64)),
        "rdx" | "edx" | "dx" | "dl" | "dh" => Some((2, 64)),
        "rsi" | "esi" | "si" | "sil" => Some((6, 64)),
        "rdi" | "edi" | "di" | "dil" => Some((7, 64)),
        "rsp" | "esp" | "sp" | "spl" => Some((4, 64)),
        "rbp" | "ebp" | "bp" | "bpl" => Some((5, 64)),
        // R8-R15
        "r8" | "r8d" | "r8w" | "r8b" => Some((8, 64)),
        "r9" | "r9d" | "r9w" | "r9b" => Some((9, 64)),
        "r10" | "r10d" | "r10w" | "r10b" => Some((10, 64)),
        "r11" | "r11d" | "r11w" | "r11b" => Some((11, 64)),
        "r12" | "r12d" | "r12w" | "r12b" => Some((12, 64)),
        "r13" | "r13d" | "r13w" | "r13b" => Some((13, 64)),
        "r14" | "r14d" | "r14w" | "r14b" => Some((14, 64)),
        "r15" | "r15d" | "r15w" | "r15b" => Some((15, 64)),
        // APX EGPR r16-r31
        "r16" | "r16d" | "r16w" | "r16b" => Some((16, 64)),
        "r17" | "r17d" | "r17w" | "r17b" => Some((17, 64)),
        "r18" | "r18d" | "r18w" | "r18b" => Some((18, 64)),
        "r19" | "r19d" | "r19w" | "r19b" => Some((19, 64)),
        "r20" | "r20d" | "r20w" | "r20b" => Some((20, 64)),
        "r21" | "r21d" | "r21w" | "r21b" => Some((21, 64)),
        "r22" | "r22d" | "r22w" | "r22b" => Some((22, 64)),
        "r23" | "r23d" | "r23w" | "r23b" => Some((23, 64)),
        "r24" | "r24d" | "r24w" | "r24b" => Some((24, 64)),
        "r25" | "r25d" | "r25w" | "r25b" => Some((25, 64)),
        "r26" | "r26d" | "r26w" | "r26b" => Some((26, 64)),
        "r27" | "r27d" | "r27w" | "r27b" => Some((27, 64)),
        "r28" | "r28d" | "r28w" | "r28b" => Some((28, 64)),
        "r29" | "r29d" | "r29w" | "r29b" => Some((29, 64)),
        "r30" | "r30d" | "r30w" | "r30b" => Some((30, 64)),
        "r31" | "r31d" | "r31w" | "r31b" => Some((31, 64)),
        // RIP
        "rip" => Some((ASM_BASE_RIP, 64)),
        // XMM/YMM/ZMM vector registers
        // (Rust 不允许字符串范围 pattern, 用 guard + 显式上界表达原语义)
        name if name.starts_with("xmm") => {
            let idx = n[3..].parse::<u8>().ok()?;
            if idx > 15 {
                return None;
            }
            Some((idx, ASM_REG_XMM))
        },
        name if name.starts_with("ymm") => {
            let idx = n[3..].parse::<u8>().ok()?;
            if idx > 15 {
                return None;
            }
            Some((idx, ASM_REG_YMM))
        },
        name if name.starts_with("zmm") => {
            let idx = n[3..].parse::<u8>().ok()?;
            if idx > 31 {
                return None;
            }
            Some((idx, ASM_REG_ZMM))
        },
        // AMX tile registers
        name if name.starts_with("tmm") => {
            let idx = n[3..].parse::<u8>().ok()?;
            if idx > 7 {
                return None;
            }
            Some((idx, ASM_REG_TMM))
        },
        // AVX-512 mask registers
        name if name.starts_with('k') => {
            let idx = n[1..].parse::<u8>().ok()?;
            if idx > 7 {
                return None;
            }
            Some((idx, ASM_REG_K))
        },
        // Control registers
        name if name.starts_with("cr") => {
            let idx = n[2..].parse::<u8>().ok()?;
            if idx > 8 {
                return None;
            }
            Some((idx, ASM_REG_CR))
        },
        // Debug registers
        name if name.starts_with("dr") || name.starts_with("db") => {
            let idx = n[2..].parse::<u8>().ok()?;
            if idx > 7 {
                return None;
            }
            Some((idx, ASM_REG_DR))
        },
        // MMX registers
        name if name.starts_with("mm") => {
            let idx = n[2..].parse::<u8>().ok()?;
            if idx > 7 {
                return None;
            }
            Some((idx, ASM_REG_MMX))
        },
        // x87 FPU stack registers
        "st" | "st(0)" => Some((0, ASM_REG_ST)),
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

/// Parse AT&T memory operand
pub(crate) fn parse_asm_mem(s: &str) -> AsmOperand {
    // `(sym)(%rip)`：GAS 允许把符号包在括号里。内核 `__WARN_bug_entry()` 的
    // `lea (2f)(%rip), %reg` 正是这种形状（`2:` 在 `__bug_table` 段）。旧解析把
    // 第一个 `(...)` 当寄存器间接，inner 变成 `sym)(%rip`，`parse_asm_reg` 失败后
    // 回落到默认 `%rbp`，符号被整个丢掉 —— 实测 WARN 传给 `__WARN_trap` 的
    // bug_entry 指针恒为 0，`report_bug_entry()` 解引用空指针二次 #PF。
    // 这里识别「首个括号组不是寄存器」且紧跟 `(%rip)` 的形式，按符号 PC32 处理。
    if let Some(stripped) = s.strip_prefix('(') {
        if let Some(close) = stripped.find(')') {
            let head = stripped[..close].trim();
            let tail = stripped[close + 1..].trim();
            // head 必须是符号样子的名字：纯数字 `(8)(%rip)` 是绝对地址，
            // 不能当符号发重定位。
            let symbol_like = head
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '.' || c == '_' || c == '$');
            if symbol_like
                && !head.starts_with('%')
                && parse_asm_reg(head).is_none()
                && tail.starts_with('(')
                && tail.ends_with(')')
            {
                let base = tail[1..tail.len() - 1].trim();
                if base == "%rip" || base == "rip" {
                    return AsmOperand::SymDisp(head.to_string(), 0);
                }
            }
        }
    }

    // Format: [disp](%base[,%idx[,scale]])
    // 位移本身可以带括号：内核 `lib/raid/xor/x86/xor-sse.c` 的 `OFFS(x)` 宏展开成
    // `16*(0 + 1)(%[p1])`。以前按「第一个 `(`」切分，`(0 + 1)` 被当成寻址组，disp
    // 只剩 `16*` 折叠失败 → 整串退成 SymDisp（base 丢失，或直接判定非法操作数）。
    // 改为从末尾向前找与收尾 `)` 配对的 `(`，那才是寻址组的开头。
    let paren_pos = if s.ends_with(')') {
        let bytes = s.as_bytes();
        let mut depth = 0i32;
        let mut start = s.len();
        for i in (0..bytes.len()).rev() {
            match bytes[i] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        start = i;
                        break;
                    }
                },
                _ => {},
            }
        }
        start
    } else {
        s.len()
    };
    let disp_str = s[..paren_pos].trim();
    let rest = &s[paren_pos..];

    // 没有寻址组（`rest` 为空）：只有两种情况——纯符号（`mov sym, %rax`）或纯数值
    // 绝对地址。前者保持旧行为（`SymDisp`，链接期按 RIP 相对 PC32 兼底），后者继续
    // 不作支持（返回 None，由调用方报不支持），都不在本函数扩大语义。
    if !(rest.starts_with('(') && rest.ends_with(')')) {
        if !disp_str.is_empty() && fold_asm_disp_number(disp_str).is_none() {
            return AsmOperand::SymDisp(disp_str.to_string(), 0);
        }
        return AsmOperand::None;
    }

    // 括号内寻址组：`base[,index[,scale]]`。空 base（`(,%rax,8)`）是**无基址**
    // （绝对 disp32 + index*scale），不是 rbp —— 旧实现 `unwrap_or((5, 64))` 把它
    // 默认成 `%rbp`，`jmp *tbl(,%rax,8)` 一类形态会静默算错地址。
    let (base, index, scale) = parse_asm_mem_regs(&rest[1..rest.len() - 1]);

    if !disp_str.is_empty() {
        // 纯数值位移（包含 `0*8`、`(4+1)*8` 这类四则式）留在 `Mem{disp, base, …}` 形式里；
        // 判据与 `$N` 那一条同源，见 [`fold_asm_disp_number`]。
        if let Some(v) = fold_asm_disp_number(disp_str) {
            return AsmOperand::Mem {
                disp: v,
                base,
                index,
                scale,
            };
        }
        // 符号位移：拆成 (符号, 常数加数)。
        let (sym, addend) = split_symbolic_disp(disp_str);
        if base == ASM_BASE_RIP {
            // `sym(%rip)` / `16+sym(%rip)`：RIP 相对，保留既有 PC32 路径
            // （`push_asm_symdisp_rel`）。
            let name = if addend == 0 { sym } else { format!("{sym}{addend:+}") };
            return AsmOperand::SymDisp(name, 0);
        }
        // `sym(%reg)` / `16+sym(%reg)` / `sym(,%idx,scale)`：符号的**绝对地址**
        // （R_X86_64_32S）+ base + index*scale。这台路径绝不能发 PC32。
        return AsmOperand::SymMem {
            sym,
            addend,
            base,
            index,
            scale,
        };
    }

    AsmOperand::Mem {
        disp: 0,
        base,
        index,
        scale,
    }
}

/// 解析寻址组内部（`(` 与 `)` 之间）的 `base[,index[,scale]]` 三元组。
/// 空 base → [`ASM_BASE_NONE`]（无基址，绝对 disp32）；空 index → 无索引。
fn parse_asm_mem_regs(inner: &str) -> (u8, Option<u8>, u8) {
    let parts: Vec<&str> = inner.split(',').collect();
    let base_str = parts.first().map(|s| s.trim()).unwrap_or("");
    let base = if base_str == "%rip" || base_str == "rip" {
        ASM_BASE_RIP
    } else if base_str.is_empty() {
        ASM_BASE_NONE
    } else {
        parse_asm_reg(base_str).map(|(r, _)| r).unwrap_or(5)
    };
    let mut idx: Option<u8> = None;
    if parts.len() > 1 {
        let idx_str = parts[1].trim();
        if !idx_str.is_empty() {
            idx = parse_asm_reg(idx_str).map(|(r, _)| r);
        }
    }
    let mut scale: u8 = 1;
    if parts.len() > 2 {
        scale = parts[2].trim().parse::<u8>().unwrap_or(1);
    }
    (base, idx, scale)
}

/// 把位移串拆成 `(符号名, 常数加数)`。
///
/// 只接受「至多一个标识符项 + 任意个纯数值项」的线性组合：`16+steal_time` →
/// `("steal_time", 16)`，`foo-8` → `("foo", -8)`，`foo` → `("foo", 0)`。
/// 两个标识符或系数不是 1（`foo*8`）时退回「整串作符号名」（链接期报未定义符号，
/// 不静默错值）。调用方保证整串不是纯数值（已经过 [`fold_asm_disp_number`]）。
fn split_symbolic_disp(s: &str) -> (String, i32) {
    let is_ident = |t: &str| -> bool {
        let mut cs = t.chars();
        match cs.next() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '.' || c == '$' => {},
            _ => return false,
        }
        t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$')
    };
    let mut sym: Option<String> = None;
    let mut addend: i32 = 0;
    let mut sign = 1i32;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    // 用 `+`/`-` 切项；首项的负号由 sign 吸收。
    let mut i = 0usize;
    let mut do_term = |term: &str, sign: i32| -> bool {
        let t = term.trim();
        if t.is_empty() {
            return false;
        }
        if let Some(v) = fold_asm_disp_number(t) {
            addend = addend.saturating_add(sign.saturating_mul(v));
            return true;
        }
        if is_ident(t) && sym.is_none() {
            sym = Some(t.to_string());
            return true;
        }
        false
    };
    while i < bytes.len() {
        match bytes[i] {
            b'+' | b'-' => {
                let t = &s[start..i];
                if !do_term(t, sign) {
                    return (s.trim().to_string(), 0);
                }
                sign = if bytes[i] == b'-' { -1 } else { 1 };
                start = i + 1;
            },
            _ => {},
        }
        i += 1;
    }
    if !do_term(&s[start..], sign) {
        return (s.trim().to_string(), 0);
    }
    match sym {
        Some(name) => (name, addend),
        None => (s.trim().to_string(), 0),
    }
}

/// Mark AsmOperand as indirect (jmp/call *x meaning)
fn wrap_indirect(inner: AsmOperand) -> AsmOperand {
    // Indirect Reg → keep Reg, recognize in emit phase (jmp *%rax = jmp %rax)
    // Indirect Mem → keep Mem
    // Indirect Sym → mark as SymDisp(sym, 0)表示间接跳转
    match inner {
        AsmOperand::Sym(name) => AsmOperand::SymDisp(name, 0),
        other => other, // Reg/Mem return as-is
    }
}

/// Strip assembly comment from string
pub fn strip_asm_comment(s: &str) -> &str {
    s.split('#').next().unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `arch/x86/lib/csum-copy_64.S` 那一族 `N*8(%rsp)` 位移必须是 `Mem`，不能变成一个
    /// 名叫 `0*8` 的「符号」。两层危害都钉住：数值对（`3*8` = 24）与 base 不得被丢。
    ///
    /// 另含带括号的四则位移：内核 `lib/raid/xor/x86/xor-sse.c` 的 `OFFS(x)` 宏展开成
    /// `16*(0+1)(%r12)`，寻址组必须从末尾配对，不能按第一个 `(` 切分。
    #[test]
    fn arithmetic_displacement_folds_and_keeps_base_register() {
        let rsp = parse_asm_reg("%rsp").map(|(r, _)| r).unwrap();
        for (text, want) in [("0*8(%rsp)", 0i32), ("3*8(%rsp)", 24), ("5*8(%rsp)", 40)] {
            match parse_asm_operand_str(text) {
                AsmOperand::Mem { disp, base, .. } => {
                    assert_eq!((disp, base), (want, rsp), "{text} 应折成 {want}(%rsp)");
                },
                other => panic!("{text} 解析成了 {other:?}，不是 Mem（base 被丢了就是寻址错误）"),
            }
        }
        // 带括号的位移四则式：`16*(0+1)(%r12)` 必须折成 disp=16、base=r12。
        let r12 = parse_asm_reg("%r12").map(|(r, _)| r).unwrap();
        for (text, want) in [
            ("16*(0 + 1)(%r12)", 16i32),
            ("(4+1)*8(%rsp)", 40),
            ("(8)(%rsp)", 8),
        ] {
            match parse_asm_operand_str(text) {
                AsmOperand::Mem { disp, base, .. } => {
                    let want_base = if text.contains("r12") { r12 } else { rsp };
                    assert_eq!((disp, base), (want, want_base), "{text} 应折成 {want}");
                },
                other => panic!("{text} 解析成了 {other:?}，不是 Mem"),
            }
        }
        assert_eq!(fold_asm_disp_number("(4+1)*8"), Some(40));
    }

    /// 满宽立即数按 64 位补码收下：内核 `lib/crypto/x86/curve25519.h` 的常数时间 cswap
    /// 写 `add $18446744073709551615, %0`（= -1），GAS 按宽度截断；不收 u64 就退成
    /// 符号，整个 ALU 编不出来（`unsupported ALU operand pattern`）。
    #[test]
    fn full_width_immediate_folds_to_twos_complement() {
        assert_eq!(parse_asm_operand_str("$18446744073709551615"), AsmOperand::Imm(-1));
        assert_eq!(parse_asm_operand_str("$0xffffffffffffffff"), AsmOperand::Imm(-1));
        assert_eq!(parse_asm_operand_str("$9223372036854775808"), AsmOperand::Imm(i64::MIN));
    }

    /// 真符号位移仍走 `SymDisp` 兼底：不能把 `foo+1` 当数值折成 `1`（那是静默错值）。
    #[test]
    fn symbolic_displacement_still_falls_back_to_symdisp() {
        assert!(matches!(
            parse_asm_operand_str("foo+1(%rip)"),
            AsmOperand::SymDisp(s, _) if s == "foo+1"
        ));
        // 纯数值与四则式都能折；带标识符、溢出 i32、空串都不能折。
        assert_eq!(fold_asm_disp_number("8"), Some(8));
        assert_eq!(fold_asm_disp_number("0x10"), Some(16));
        assert_eq!(fold_asm_disp_number("2*8"), Some(16));
        assert_eq!(fold_asm_disp_number("foo*8"), None);
        assert_eq!(fold_asm_disp_number(""), None);
        assert_eq!(fold_asm_disp_number("99999999999999"), None);
    }

    /// `sym(%reg)` / `16+sym(%reg)` / `sym(,%idx,scale)` 必须保留 base/index，
    /// 走 `SymMem`（链接期 32S 绝对重定位）；绝不能退化成只发 PC32 的 `SymDisp`。
    /// 旧行为把这三条全折成 `SymDisp("…", 0)`，base/index 静默丢失 ——
    /// 内核 `arch/x86/kernel/kvm.c` 的 PV_VCPU_PREEMPTED_ASM 因此编成 `0x0(%rip)`，
    /// `-smp 2` 启动时在 `mark_readonly` 阶段 #PF panic。
    #[test]
    fn symbolic_mem_with_register_base_keeps_base_and_index() {
        let rax = parse_asm_reg("%rax").map(|(r, _)| r).unwrap();
        let rdi = parse_asm_reg("%rdi").map(|(r, _)| r).unwrap();
        let rsi = parse_asm_reg("%rsi").map(|(r, _)| r).unwrap();

        match parse_asm_operand_str("16+steal_time(%rax)") {
            AsmOperand::SymMem {
                sym,
                addend,
                base,
                index,
                scale,
            } => {
                assert_eq!(
                    (sym.as_str(), addend, base, index, scale),
                    ("steal_time", 16, rax, None, 1),
                    "`16+steal_time(%rax)` 必须拆出符号/加数/基址"
                );
            },
            other => panic!("解析成了 {other:?}，不是 SymMem（base 被丢了就是寻址错误）"),
        }

        match parse_asm_operand_str("__per_cpu_offset(,%rdi,8)") {
            AsmOperand::SymMem {
                sym,
                addend,
                base,
                index,
                scale,
            } => {
                assert_eq!(
                    (sym.as_str(), addend, base, index, scale),
                    ("__per_cpu_offset", 0, ASM_BASE_NONE, Some(rdi), 8),
                    "空 base 是**无基址**（SIB base=5 + disp32），不是 rbp"
                );
            },
            other => panic!("解析成了 {other:?}，不是 SymMem"),
        }

        // 符号在前、常数在后，同样拆对。
        match parse_asm_operand_str("other-8(,%rsi,4)") {
            AsmOperand::SymMem {
                sym,
                addend,
                base,
                index,
                scale,
            } => {
                assert_eq!(
                    (sym.as_str(), addend, base, index, scale),
                    ("other", -8, ASM_BASE_NONE, Some(rsi), 4)
                );
            },
            other => panic!("解析成了 {other:?}，不是 SymMem"),
        }

        // `(%reg)` 无位移仍然是数值 0 位移的 Mem（不能被本次修改波及）。
        assert!(matches!(
            parse_asm_operand_str("(%rax)"),
            AsmOperand::Mem {
                disp: 0,
                base,
                index: None,
                ..
            } if base == rax
        ));
    }
}
