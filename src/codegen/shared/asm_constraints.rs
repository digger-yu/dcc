// src/codegen/asm_constraints.rs - 非 x86 后端共享 inline asm 约束解析
//
// 为 AArch64 / RISC-V / MIPS / ARM 后端提供:
// - 约束字符串解析 (输出/输入/匹配/多重/inout)
// - 调用者保存寄存器池分配
// - 增强版模板占位符替换 (使用架构实际寄存器名)
// - 架构特定模板修饰符 (%a / %P / %l / %c / %w / %x 等)

// ---------------------------------------------------------------------------
// 架构寄存器定义
// ---------------------------------------------------------------------------

/// 单个可分配寄存器
#[derive(Clone, Debug)]
pub struct AllocReg {
    /// 寄存器编号 (硬件编码)
    pub idx: u8,
    /// 32 位名称 (w0, a0, $t0, r0)
    pub name32: &'static str,
    /// 64 位名称 (x0, a0, $t0, r0) — 与 32 位相同时可复用
    pub name64: &'static str,
}

/// 架构寄存器池
pub struct ArchRegPool {
    /// 调用者保存 (scratch) GP 寄存器, 按分配优先级排列
    pub scratch_gp: Vec<AllocReg>,
}

/// AArch64 调用者保存: x0–x15 (x0 返回值, x1–x7 参数, x8 间接结果)
pub fn aarch64_reg_pool() -> ArchRegPool {
    let regs: Vec<AllocReg> = (0..=15u8)
        .map(|i| AllocReg {
            idx: i,
            name32: aarch64_w_name(i),
            name64: aarch64_x_name(i),
        })
        .collect();
    ArchRegPool { scratch_gp: regs }
}

/// RISC-V 调用者保存: a0–a7 (x10–x17), t0–t6 (x5–x7, x28–x31)
pub fn riscv64_reg_pool() -> ArchRegPool {
    let mut regs = Vec::new();
    // a0–a7
    for i in 0..8u8 {
        regs.push(AllocReg {
            idx: 10 + i,
            name32: riscv_abi_name(10 + i),
            name64: riscv_abi_name(10 + i),
        });
    }
    // t0–t6
    for &x in &[5u8, 6, 7, 28, 29, 30, 31] {
        regs.push(AllocReg {
            idx: x,
            name32: riscv_abi_name(x),
            name64: riscv_abi_name(x),
        });
    }
    ArchRegPool { scratch_gp: regs }
}

/// MIPS O32 调用者保存: $t0–$t9 ($8–$15, $24–$25), $v0/$v1 ($2–$3)
pub fn mips_reg_pool() -> ArchRegPool {
    let mut regs = Vec::new();
    // $v0, $v1
    for &x in &[2u8, 3] {
        regs.push(AllocReg {
            idx: x,
            name32: mips_reg_name(x),
            name64: mips_reg_name(x),
        });
    }
    // $t0–$t7
    for i in 0..8u8 {
        regs.push(AllocReg {
            idx: 8 + i,
            name32: mips_reg_name(8 + i),
            name64: mips_reg_name(8 + i),
        });
    }
    // $t8, $t9
    for &x in &[24u8, 25] {
        regs.push(AllocReg {
            idx: x,
            name32: mips_reg_name(x),
            name64: mips_reg_name(x),
        });
    }
    ArchRegPool { scratch_gp: regs }
}

/// ARM AAPCS 调用者保存: r0–r3 (参数/返回值), r12 (ip)
pub fn arm_reg_pool() -> ArchRegPool {
    let regs: Vec<AllocReg> = [0u8, 1, 2, 3, 12]
        .iter()
        .map(|&i| AllocReg {
            idx: i,
            name32: arm_reg_name(i),
            name64: arm_reg_name(i),
        })
        .collect();
    ArchRegPool { scratch_gp: regs }
}

// ---------------------------------------------------------------------------
// 寄存器名称辅助
// ---------------------------------------------------------------------------

fn aarch64_x_name(i: u8) -> &'static str {
    match i {
        0 => "x0",
        1 => "x1",
        2 => "x2",
        3 => "x3",
        4 => "x4",
        5 => "x5",
        6 => "x6",
        7 => "x7",
        8 => "x8",
        9 => "x9",
        10 => "x10",
        11 => "x11",
        12 => "x12",
        13 => "x13",
        14 => "x14",
        15 => "x15",
        16 => "x16",
        17 => "x17",
        18 => "x18",
        19 => "x19",
        20 => "x20",
        21 => "x21",
        22 => "x22",
        23 => "x23",
        24 => "x24",
        25 => "x25",
        26 => "x26",
        27 => "x27",
        28 => "x28",
        29 => "x29",
        30 => "x30",
        31 => "sp",
        _ => "xzr",
    }
}

fn aarch64_w_name(i: u8) -> &'static str {
    match i {
        0 => "w0",
        1 => "w1",
        2 => "w2",
        3 => "w3",
        4 => "w4",
        5 => "w5",
        6 => "w6",
        7 => "w7",
        8 => "w8",
        9 => "w9",
        10 => "w10",
        11 => "w11",
        12 => "w12",
        13 => "w13",
        14 => "w14",
        15 => "w15",
        16 => "w16",
        17 => "w17",
        18 => "w18",
        19 => "w19",
        20 => "w20",
        21 => "w21",
        22 => "w22",
        23 => "w23",
        24 => "w24",
        25 => "w25",
        26 => "w26",
        27 => "w27",
        28 => "w28",
        29 => "w29",
        30 => "w30",
        31 => "wsp",
        _ => "wzr",
    }
}

fn riscv_abi_name(x: u8) -> &'static str {
    match x {
        0 => "zero",
        1 => "ra",
        2 => "sp",
        3 => "gp",
        4 => "tp",
        5 => "t0",
        6 => "t1",
        7 => "t2",
        8 => "s0",
        9 => "s1",
        10 => "a0",
        11 => "a1",
        12 => "a2",
        13 => "a3",
        14 => "a4",
        15 => "a5",
        16 => "a6",
        17 => "a7",
        18 => "s2",
        19 => "s3",
        20 => "s4",
        21 => "s5",
        22 => "s6",
        23 => "s7",
        24 => "s8",
        25 => "s9",
        26 => "s10",
        27 => "s11",
        28 => "t3",
        29 => "t4",
        30 => "t5",
        31 => "t6",
        _ => "??",
    }
}

fn mips_reg_name(r: u8) -> &'static str {
    match r {
        0 => "$zero",
        1 => "$at",
        2 => "$v0",
        3 => "$v1",
        4 => "$a0",
        5 => "$a1",
        6 => "$a2",
        7 => "$a3",
        8 => "$t0",
        9 => "$t1",
        10 => "$t2",
        11 => "$t3",
        12 => "$t4",
        13 => "$t5",
        14 => "$t6",
        15 => "$t7",
        16 => "$s0",
        17 => "$s1",
        18 => "$s2",
        19 => "$s3",
        20 => "$s4",
        21 => "$s5",
        22 => "$s6",
        23 => "$s7",
        24 => "$t8",
        25 => "$t9",
        26 => "$k0",
        27 => "$k1",
        28 => "$gp",
        29 => "$sp",
        30 => "$fp",
        31 => "$ra",
        _ => "$??",
    }
}

fn arm_reg_name(r: u8) -> &'static str {
    match r {
        0 => "r0",
        1 => "r1",
        2 => "r2",
        3 => "r3",
        4 => "r4",
        5 => "r5",
        6 => "r6",
        7 => "r7",
        8 => "r8",
        9 => "r9",
        10 => "r10",
        11 => "fp",
        12 => "ip",
        13 => "sp",
        14 => "lr",
        15 => "pc",
        _ => "r?",
    }
}

// ---------------------------------------------------------------------------
// 约束分类
// ---------------------------------------------------------------------------

/// 约束类型
#[derive(Clone, Debug, PartialEq)]
pub enum ConstraintKind {
    /// `"=r"` 纯输出到寄存器
    OutputReg,
    /// `"=m"` 纯输出到内存
    OutputMem,
    /// `"+r"` 读写寄存器
    InOutReg,
    /// `"+m"` 读写内存
    InOutMem,
    /// `"r"` 输入寄存器
    InputReg,
    /// `"m"` 输入内存
    InputMem,
    /// `"i"` 立即数
    Immediate,
    /// `"0".."9"` 匹配约束 (复用另一操作数寄存器)
    Matched(usize),
    /// `"memory"` clobber — 编译器屏障
    MemoryClobber,
    /// `"cc"` clobber — 条件码
    CcClobber,
    /// x86 固定寄存器约束 (a/b/c/d/S/D/q/Q)
    /// 包含约束字母和对应的固定寄存器索引 (None 表示从池中分配)
    FixedReg { letter: char, fixed_reg: Option<u8> },
    /// 其他 / 未知
    Other,
}

/// 已解析的单个操作数信息
#[derive(Clone, Debug)]
pub struct ResolvedOperand {
    /// 在全部操作数列表中的位置索引 (输出在前, 输入在后)
    pub index: usize,
    /// 约束分类
    pub kind: ConstraintKind,
    /// 分配的寄存器 (如果有)
    pub reg: Option<AllocReg>,
    /// 是否为输出 (含 inout)
    pub is_output: bool,
    /// 是否为输入 (含 inout)
    pub is_input: bool,
    /// 原始约束字符串
    pub constraint: String,
    /// 操作数名称 (如果有)
    pub name: Option<String>,
}

// ---------------------------------------------------------------------------
// 约束解析
// ---------------------------------------------------------------------------

/// 具名匹配约束 `[name]`（GCC 语法）：输入侧写成 `"[a]"` 表示「与名为 a 的
/// 操作数同一寄存器/位置」，也可带备选如 `"[a],m"`。
///
/// 返回名字（去掉 `[` `]` 与前导 `=`/`+`/`&`/`%` 修饰）。不是具名匹配返回 None。
///
/// 为什么必须在所有字母判定之前拦：旧实现按字母扫约束，`[a]` 会被当成固定
/// 寄存器 `a`(=rax)，`[i]` 被当成立即数 —— pr20314-2.c 的 12 个 `"=r"` 输出 +
/// 12 个 `"[a]"..."[l]"` 输入因此被算成 24 个 GP 操作数。
pub fn matching_constraint_name(c: &str) -> Option<&str> {
    let t = c.trim();
    let t = t.trim_start_matches(['=', '+', '&', '%']);
    let t = t.trim_start();
    let t = t.strip_prefix('[')?;
    let end = t.find(']')?;
    Some(&t[..end])
}

/// 约束是否把操作数**当内存对象**（`"m"` / 带 `m` 且没有寄存器备选 / `"+m"`）。
///
/// 单一真源：x86_64 发射层的两个副本（`asm/constraint.rs`、`asm/expansion.rs`）
/// 与 SSA 往返（`ssa/build.rs` 降级成地址、`ssa/expr_rebuild.rs` 把地址包回左值）
/// 必须用同一份判据。两边口径一旦分叉，IR 里存的是值还是地址就没人说得清 ——
/// 错的那一侧会把 `movl %0,%1` 写进一个帧槽而不是 MMIO（报告 §5.27）。
pub fn constraint_prefers_memory(constraint: &str, is_inout: bool) -> bool {
    if constraint.is_empty() {
        return false;
    }
    // 具名匹配 = 复用寄存器，不当作内存操作数。
    if matching_constraint_name(constraint).is_some() {
        return false;
    }
    let letters: Vec<char> = constraint
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .collect();
    let has_m = letters.contains(&'m');
    let has_r = letters
        .iter()
        .any(|c| matches!(c, 'r' | 'R' | 'q' | 'Q' | 'a' | 'b' | 'c' | 'd' | 'S' | 'D'));
    // "p" 表示内存地址, 但仍需填入寄存器 (地址本身), 不当作内存操作数直接替换
    if has_m && (!has_r || is_inout) {
        return true;
    }
    letters == vec!['m']
}

/// 约束里**只有**立即数类字母（没有任何寄存器/内存类备选）。
///
/// GCC 对这种约束的要求是「操作数必须是编译期常量」，给不出常量就直接报
/// `impossible constraint in 'asm'`；而带 `r`/`m`/`g` 备选的（`"Nm"`、`"irm"`）
/// 才有落成寄存器/内存的余地，不能算「只立即数」。分开这两类才能既守住常量约定，
/// 又不把本来合法的约束误报。
///
/// 单一真源：x86_64 发射层用它决定是否硬失败，`opt.rs` 的函数体内联用它挑出
/// 「必须把实参代回操作数」的位置 —— 两处口径必须一致，否则一边当常量、
/// 另一边当寄存器，内联就只能修好一半。
pub fn constraint_is_immediate_only(constraint: &str) -> bool {
    // 具名匹配不是立即数（`[i]` 里的 `i` 是名字，不是约束字母）。
    if matching_constraint_name(constraint).is_some() {
        return false;
    }
    const IMM: &[char] = &[
        'i', 'n', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'X', 'E', 'F', 'G', 'H',
    ];
    let letters: Vec<char> = constraint
        .chars()
        .filter(|c| c.is_ascii_alphabetic() && !matches!(c, '=' | '+'))
        .collect();
    !letters.is_empty() && letters.iter().all(|c| IMM.contains(c))
}

/// 立即数类字母在 x86 上的**取值范围**（gcc `config/i386/constraints.md` 口径）。
///
/// `i`/`n` 是「任意常量」，不在表里；返回 `None` 的字母意思是「本表不管它」，
/// 保持旧行为（`X/E/F/G/H` 是浮点常量类）。
///
/// 这张表存在的理由是一次实测事故：内核 `init_rt_rq` 的
/// `__set_bit(MAX_RT_PRIO /*100*/, array->bitmap)`，约束是 `"Ir"`。`I` 只接 0..31，
/// gcc 于是把 100 放进寄存器 ⇒ `bts %r,%m`，由 CPU 按 `nr/64*8` 调整地址；
/// dcc 当时无视范围当 `i` 代成 `$100` ⇒ `btsq $100,(%rax)` 由 CPU 按 `imm & 63`
/// 取位、**不做地址调整** ⇒ 置的是第 36 位（100 & 63）。RT 队列的 prio 36 正是
/// 空队列，于是启动 3 秒后 `pick_next_rt_entity` 的 `WARN_ON_ONCE(list_empty(queue))`
/// 必响，并在 WARN 报告路径上打穿任务栈。
pub fn immediate_letter_range(letter: char) -> Option<(i128, i128)> {
    Some(match letter {
        'I' => (0, 31),          // 32 位移位量
        'J' => (0, 63),          // 64 位移位量
        'K' => (0xff, 0xff),     // 恰好 0xff
        'L' => (0xffff, 0xffff), // 恰好 0xffff
        'M' => (0, 3),           // lea 的 scale
        'N' => (0, 255),         // out 的端口号
        'O' => (0, 0x7fff_ffff), // imm31
        _ => return None,
    })
}

/// 约束里有没有「任意常量」类字母（`i`/`n`）：有它才允许符号/重定位立即数。
pub fn constraint_takes_any_immediate(constraint: &str) -> bool {
    if matching_constraint_name(constraint).is_some() {
        return false;
    }
    constraint
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .any(|c| matches!(c, 'i' | 'n'))
}

/// 整型立即数 `v` 能不能落在该约束的立即数备选里。
///
/// 判据：带 `i`/`n` 的约束一律可以；否则逐个受限字母过范围。表里没有的字母
/// （浮点常量类）按「管不着」处理 —— 这条函数只在「约束含立即数类字母」时被问。
pub fn immediate_value_fits(constraint: &str, v: i128) -> bool {
    if constraint_takes_any_immediate(constraint) {
        return true;
    }
    let mut ranged = false;
    for c in constraint.chars().filter(|c| c.is_ascii_alphabetic()) {
        if let Some((lo, hi)) = immediate_letter_range(c) {
            ranged = true;
            if v >= lo && v <= hi {
                return true;
            }
        }
    }
    // 一个受限字母都没有（纯 X/E/F/G/H）时保持旧行为。
    !ranged
}

/// [`immediate_value_fits`] 的文本版：`eval_asm_operand` 给出的是十进制/符号串。
///
/// 解析不出整数（符号、字符串 label）时不按整数判：只有 `i`/`n` 才允许符号立即数
/// —— 这正是 `bts $符号` 那种形态；受限字母（`I`/`N`/`O`…）接符号在 gcc 里就是
/// impossible constraint。
pub fn immediate_text_fits(constraint: &str, text: &str) -> bool {
    let t = text.trim().strip_prefix('$').unwrap_or(text.trim());
    let parsed = if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("-0x")) {
        let neg = t.starts_with('-');
        i128::from_str_radix(hex, 16)
            .ok()
            .map(|v| if neg { -v } else { v })
    } else {
        t.parse::<i128>().ok()
    };
    match parsed {
        Some(v) => immediate_value_fits(constraint, v),
        None => constraint_takes_any_immediate(constraint),
    }
}

/// 解析单个约束字符串
pub fn parse_single_constraint(c: &str) -> ConstraintKind {
    let c = c.trim();
    if c.is_empty() {
        return ConstraintKind::Other;
    }
    // 具名匹配 `[name]`: 名字到操作数下标的映射在 `resolve_asm_operands` 里建；
    // 这里只能报 Other，绝不能落到下面的字母表 —— `[a]` 会被 contains('a')
    // 误判成固定寄存器 rax。
    if matching_constraint_name(c).is_some() {
        return ConstraintKind::Other;
    }
    // memory / cc clobber
    if c == "memory" {
        return ConstraintKind::MemoryClobber;
    }
    if c == "cc" {
        return ConstraintKind::CcClobber;
    }
    // 匹配约束: 纯数字
    if c.chars().all(|ch| ch.is_ascii_digit()) && !c.is_empty() {
        if let Ok(n) = c.parse::<usize>() {
            return ConstraintKind::Matched(n);
        }
    }
    let first = c.chars().next().unwrap();
    match first {
        // '%' 前缀: 可交换操作数标记, 跳过前缀解析剩余部分
        '%' => {
            let rest = &c[1..];
            if rest.is_empty() {
                return ConstraintKind::Other;
            }
            // 递归解析去掉 '%' 后的约束
            parse_single_constraint(rest)
        },
        // '&' 前缀: early-clobber 标记, 跳过前缀解析剩余部分
        '&' => {
            let rest = &c[1..];
            if rest.is_empty() {
                return ConstraintKind::Other;
            }
            // 递归解析去掉 '&' 后的约束
            parse_single_constraint(rest)
        },
        '=' => {
            let rest = &c[1..];
            match rest.chars().next() {
                Some('r') => ConstraintKind::OutputReg,
                Some('m') => ConstraintKind::OutputMem,
                // 'a'/'b'/'c'/'d'/'S'/'D'/'q'/'Q' 等固定寄存器约束与其余
                // 未知字符一样按寄存器处理
                _ => ConstraintKind::OutputReg,
            }
        },
        '+' => {
            let rest = &c[1..];
            match rest.chars().next() {
                Some('r') => ConstraintKind::InOutReg,
                Some('m') => ConstraintKind::InOutMem,
                // 'a'/'b'/'c'/'d'/'S'/'D'/'q'/'Q' 等固定寄存器约束与其余
                // 未知字符一样按寄存器处理
                _ => ConstraintKind::InOutReg,
            }
        },
        'r' => ConstraintKind::InputReg,
        'q' => ConstraintKind::FixedReg {
            letter: 'q',
            fixed_reg: None,
        },
        'Q' => ConstraintKind::FixedReg {
            letter: 'Q',
            fixed_reg: None,
        },
        'a' => ConstraintKind::FixedReg {
            letter: 'a',
            fixed_reg: Some(0),
        },
        'b' => ConstraintKind::FixedReg {
            letter: 'b',
            fixed_reg: Some(3),
        },
        'c' => ConstraintKind::FixedReg {
            letter: 'c',
            fixed_reg: Some(1),
        },
        'd' => ConstraintKind::FixedReg {
            letter: 'd',
            fixed_reg: Some(2),
        },
        'S' => ConstraintKind::FixedReg {
            letter: 'S',
            fixed_reg: Some(6),
        },
        'D' => ConstraintKind::FixedReg {
            letter: 'D',
            fixed_reg: Some(7),
        },
        'p' => ConstraintKind::InputReg, // 合法地址 → 按寄存器处理
        'm' => ConstraintKind::InputMem,
        'i' => ConstraintKind::Immediate,
        'g' => ConstraintKind::InputReg,  // "g" 通用 → 按寄存器处理
        'n' => ConstraintKind::Immediate, // "n" 已知整数常量
        'X' => ConstraintKind::Immediate, // "X" 任意常量
        // 多重约束: 取第一个有效选项
        _ if c.len() > 1 => {
            // 例如 "rm" → 取 'r'
            if c.contains('r') {
                ConstraintKind::InputReg
            } else if c.contains('m') {
                ConstraintKind::InputMem
            } else if c.contains('i') || c.contains('n') {
                ConstraintKind::Immediate
            } else if c.contains('a')
                || c.contains('b')
                || c.contains('c')
                || c.contains('d')
                || c.contains('S')
                || c.contains('D')
                || c.contains('q')
                || c.contains('Q')
            {
                // x86 固定寄存器约束在多重约束中
                let letter = c
                    .chars()
                    .find(|ch| matches!(ch, 'a' | 'b' | 'c' | 'd' | 'S' | 'D' | 'q' | 'Q'))
                    .unwrap();
                let fixed = match letter {
                    'a' => Some(0),
                    'b' => Some(3),
                    'c' => Some(1),
                    'd' => Some(2),
                    'S' => Some(6),
                    'D' => Some(7),
                    _ => None,
                };
                ConstraintKind::FixedReg {
                    letter,
                    fixed_reg: fixed,
                }
            } else {
                ConstraintKind::Other
            }
        },
        _ => ConstraintKind::Other,
    }
}

/// Check if a constraint string is supported by the compiler.
/// Returns None if supported, or Some(reason) if unsupported.
/// P0-5: early validation rejects unsupported operand patterns
/// before codegen, producing clear error messages.
///
/// Extended constraint coverage: accepts all GCC single-letter
/// constraints plus common multi-letter architecture-specific
/// constraints. Unknown constraints are accepted with a fallback
/// to register allocation, matching GCC's permissive behavior.
pub fn validate_constraint(c: &str) -> Option<String> {
    let c = c.trim();
    if c.is_empty() {
        return Some("empty constraint".to_string());
    }
    // Supported clobbers
    if c == "memory" || c == "cc" || c == "gcc" {
        return None;
    }
    // Matched constraints: pure digits
    if c.chars().all(|ch| ch.is_ascii_digit()) && !c.is_empty() {
        return None;
    }
    let first = c.chars().next().unwrap();
    match first {
        '=' | '+' | '&' | '%' => {
            // Output/inout/early-clobber/commutative prefix:
            // validate the remaining constraint letter(s)
            let rest = &c[1..];
            if rest.is_empty() {
                return None; // bare prefix accepted
            }
            // Recurse on the remainder (without prefix)
            validate_constraint(rest)
        }
        // Supported single-letter constraints (all architectures)
        // Generic:
        'r' | 'm' | 'i' | 'g' | 'n' | 'X' | 'o' | 'V' | 'p' | 's' |
        'E' | 'F' | 'w' | 'x' | 'y' | 't' | 'u' | 'q' | 'Q' |
        // x86 specific:
        'a' | 'b' | 'c' | 'd' | 'S' | 'D' |
        // x86 integer constant ranges:
        'I' | 'J' | 'K' | 'L' | 'M' | 'N' | 'O' | 'P' |
        // x86 SSE/AVX:
        'Y' | 'Z' |
        // ARM/AArch64 specific:
        'l' | 'h' | 'k' | 'G' | 'H' |
        // RISC-V specific:
        'v' |
        // MIPS specific:
        'B' | 'C' | 'T' | 'U' | 'R' |
        // Commonly seen in kernel code:
        'e' | 'f' | 'j' | 'z' => None,
        // Multi-character constraints: accept if any known letter present
        _ if c.len() > 1 => {
            let known = "rmignXoVpsEtwxytabcdSUQqIJKLMNOPYZvlhkGHejfzBCR";
            if c.chars().any(|ch| known.contains(ch)) {
                None
            } else if c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
                // Accept any alphanumeric constraint as architecture-specific
                None
            } else {
                Some(format!("unsupported constraint '{}'", c))
            }
        }
        // Any single alphanumeric letter is accepted as an
        // architecture-specific constraint (fallback)
        _ if first.is_ascii_alphabetic() => None,
        _ => Some(format!("unsupported constraint '{}'", c)),
    }
}

/// Validate all output and input constraints for an inline asm statement.
/// Returns a list of error messages for unsupported constraints.
pub fn validate_asm_constraints(
    output_constraints: &[String],
    input_constraints: &[String],
) -> Vec<String> {
    let mut errors = Vec::new();
    for c in output_constraints {
        if let Some(reason) = validate_constraint(c) {
            errors.push(format!("output constraint '{}': {}", c, reason));
        }
    }
    for c in input_constraints {
        if let Some(reason) = validate_constraint(c) {
            errors.push(format!("input constraint '{}': {}", c, reason));
        }
    }
    errors
}

/// 解析全部操作数约束, 分配寄存器
pub fn resolve_asm_operands(
    output_constraints: &[String],
    input_constraints: &[String],
    output_names: &[Option<String>],
    input_names: &[Option<String>],
    pool: &ArchRegPool,
) -> Vec<ResolvedOperand> {
    let mut result = Vec::new();
    let mut used_regs: Vec<u8> = Vec::new();
    let n_outputs = output_constraints.len();

    // 具名匹配约束 `[name]` → 同名操作数的全局下标（输出在前、输入在后）。
    let mut name_index: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (i, n) in output_names.iter().enumerate() {
        if let Some(n) = n.as_deref() {
            name_index.entry(n).or_insert(i);
        }
    }
    for (i, n) in input_names.iter().enumerate() {
        if let Some(n) = n.as_deref() {
            name_index.entry(n).or_insert(n_outputs + i);
        }
    }
    let named_kind = |c: &str| -> Option<ConstraintKind> {
        matching_constraint_name(c)
            .and_then(|n| name_index.get(n))
            .map(|&i| ConstraintKind::Matched(i))
    };

    // 第一遍: 处理输出
    for (i, c) in output_constraints.iter().enumerate() {
        let kind = named_kind(c).unwrap_or_else(|| parse_single_constraint(c));
        let mut op = ResolvedOperand {
            index: i,
            kind: kind.clone(),
            reg: None,
            is_output: true,
            is_input: matches!(kind, ConstraintKind::InOutReg | ConstraintKind::InOutMem),
            constraint: c.clone(),
            name: output_names.get(i).cloned().flatten(),
        };
        match &kind {
            ConstraintKind::OutputReg | ConstraintKind::InOutReg => {
                if let Some(r) = alloc_reg(pool, &used_regs) {
                    used_regs.push(r.idx);
                    op.reg = Some(r);
                }
            },
            ConstraintKind::FixedReg { fixed_reg, .. } => {
                // 固定寄存器约束: 尝试分配指定寄存器, 或从池中分配
                if let Some(fixed_idx) = fixed_reg {
                    if let Some(r) = pool.scratch_gp.iter().find(|r| r.idx == *fixed_idx) {
                        used_regs.push(r.idx);
                        op.reg = Some(r.clone());
                    } else if let Some(r) = alloc_reg(pool, &used_regs) {
                        used_regs.push(r.idx);
                        op.reg = Some(r);
                    }
                } else if let Some(r) = alloc_reg(pool, &used_regs) {
                    used_regs.push(r.idx);
                    op.reg = Some(r);
                }
            },
            _ => {},
        }
        result.push(op);
    }

    // 第二遍: 处理输入 (含匹配约束)
    for (i, c) in input_constraints.iter().enumerate() {
        let kind = named_kind(c).unwrap_or_else(|| parse_single_constraint(c));
        let mut op = ResolvedOperand {
            index: n_outputs + i,
            kind: kind.clone(),
            reg: None,
            is_output: false,
            is_input: true,
            constraint: c.clone(),
            name: input_names.get(i).cloned().flatten(),
        };
        match &kind {
            ConstraintKind::InputReg | ConstraintKind::InOutReg => {
                if let Some(r) = alloc_reg(pool, &used_regs) {
                    used_regs.push(r.idx);
                    op.reg = Some(r);
                }
            }
            ConstraintKind::FixedReg { fixed_reg, .. } => {
                if let Some(fixed_idx) = fixed_reg {
                    if let Some(r) = pool.scratch_gp.iter().find(|r| r.idx == *fixed_idx) {
                        used_regs.push(r.idx);
                        op.reg = Some(r.clone());
                    } else if let Some(r) = alloc_reg(pool, &used_regs) {
                        used_regs.push(r.idx);
                        op.reg = Some(r);
                    }
                } else if let Some(r) = alloc_reg(pool, &used_regs) {
                    used_regs.push(r.idx);
                    op.reg = Some(r);
                }
            }
            ConstraintKind::Matched(target)
                // 复用目标操作数的寄存器
                if *target < result.len() => {
                    if let Some(ref r) = result[*target].reg {
                        op.reg = Some(r.clone());
                    }
                }
            _ => {}
        }
        result.push(op);
    }

    result
}

/// 从寄存器池分配一个未使用的寄存器
fn alloc_reg(pool: &ArchRegPool, used: &[u8]) -> Option<AllocReg> {
    pool.scratch_gp
        .iter()
        .find(|r| !used.contains(&r.idx))
        .cloned()
}

// ---------------------------------------------------------------------------
// 增强版模板替换
// ---------------------------------------------------------------------------

/// 解析标签后的偏移表达式 (支持复杂表达式)
///
/// 支持的形式:
/// - `+N` / `-N` (十进制/十六进制数字)
/// - `+symbol` / `-symbol` (标识符)
/// - `+(expr)` / `-(expr)` (括号表达式)
/// - 链式运算: `+a-b+0x10`
///
/// 返回解析后的新位置索引。
fn parse_label_offset_expr(chars: &[char], mut pos: usize, result: &mut String) -> usize {
    let len = chars.len();
    while pos < len && (chars[pos] == '+' || chars[pos] == '-') {
        let sign = chars[pos];
        result.push(sign);
        pos += 1;
        if pos >= len {
            break;
        }
        // 括号表达式: +(expr)
        if chars[pos] == '(' {
            result.push('(');
            pos += 1;
            let mut depth = 1;
            while pos < len && depth > 0 {
                if chars[pos] == '(' {
                    depth += 1;
                } else if chars[pos] == ')' {
                    depth -= 1;
                    if depth == 0 {
                        result.push(')');
                        pos += 1;
                        break;
                    }
                }
                result.push(chars[pos]);
                pos += 1;
            }
            continue;
        }
        // 数字 (十进制或十六进制 0x...)
        if chars[pos].is_ascii_digit() {
            let start = pos;
            // 检查是否是 0x 前缀
            if chars[pos] == '0'
                && pos + 1 < len
                && (chars[pos + 1] == 'x' || chars[pos + 1] == 'X')
            {
                pos += 2;
                while pos < len && chars[pos].is_ascii_hexdigit() {
                    pos += 1;
                }
            } else {
                while pos < len && chars[pos].is_ascii_digit() {
                    pos += 1;
                }
            }
            let num: String = chars[start..pos].iter().collect();
            result.push_str(&num);
            continue;
        }
        // 标识符 (符号名)
        if chars[pos].is_ascii_alphabetic() || chars[pos] == '_' || chars[pos] == '.' {
            let start = pos;
            while pos < len
                && (chars[pos].is_ascii_alphanumeric() || chars[pos] == '_' || chars[pos] == '.')
            {
                pos += 1;
            }
            let ident: String = chars[start..pos].iter().collect();
            result.push_str(&ident);
            continue;
        }
        // 无法识别的字符, 停止解析
        // 回滚 sign 字符 (已经推入 result)
        break;
    }
    pos
}

/// 架构类型 (用于选择寄存器名格式和修饰符语义)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AsmArch {
    AArch64,
    RiscV64,
    Mips,
    Arm,
}

/// 增强版 asm 模板占位符替换:
/// - `%%` → `%`
/// - `%N` → 实际寄存器名 (按操作数索引)
/// - `%[name]` → 按名称查找后替换为寄存器名
/// - `%lN` / `%l[name]` → asm goto 标签名
/// - 架构特定修饰符:
///   - AArch64: `%wN` → w-reg, `%xN` → x-reg
///   - RISC-V: 无特殊修饰符
///   - MIPS: `%N` → $reg
///   - ARM: 无特殊修饰符
pub fn resolve_asm_template_enhanced(
    asm_str: &str,
    operands: &[ResolvedOperand],
    output_names: &[Option<String>],
    input_names: &[Option<String>],
    goto_labels: &[(String, String)], // (label_name, resolved_name)
    arch: AsmArch,
    use_64bit: bool,
) -> String {
    let s = strip_asm_quotes(asm_str);
    let mut result = String::new();
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            match chars[i + 1] {
                // %% → %
                '%' => {
                    result.push('%');
                    i += 2;
                },
                // %[name] → 按名称查找
                '[' => {
                    if let Some(end) = chars[i + 2..].iter().position(|&c| c == ']') {
                        let name: String = chars[i + 2..i + 2 + end].iter().collect();
                        // 在操作数中查找
                        let all_names: Vec<&Option<String>> =
                            output_names.iter().chain(input_names.iter()).collect();
                        for (idx, n) in all_names.iter().enumerate() {
                            if n.as_ref().map(|s| s.as_str()) == Some(&name) {
                                if let Some(op) = operands.get(idx) {
                                    result.push_str(&format_reg(op, arch, use_64bit, None));
                                } else {
                                    result.push_str(&format!("%{}", idx));
                                }
                                break;
                            }
                        }
                        i += 2 + end + 1;
                    } else {
                        result.push(chars[i]);
                        i += 1;
                    }
                },
                // %l → asm goto 标签
                'l' if i + 2 < chars.len() => {
                    if chars[i + 2] == '[' {
                        // %l[name]
                        if let Some(end) = chars[i + 3..].iter().position(|&c| c == ']') {
                            let name: String = chars[i + 3..i + 3 + end].iter().collect();
                            let resolved = goto_labels
                                .iter()
                                .find(|(n, _)| n == &name)
                                .map(|(_, r)| r.clone())
                                .unwrap_or_else(|| name.clone());
                            result.push_str(&resolved);
                            let mut new_i = i + 3 + end + 1;
                            // Support complex label expressions: %l[name]±offset
                            new_i = parse_label_offset_expr(&chars, new_i, &mut result);
                            i = new_i;
                        } else {
                            result.push(chars[i]);
                            i += 1;
                        }
                    } else if chars[i + 2].is_ascii_digit() {
                        // %lN
                        let num_start = i + 2;
                        let mut num_end = num_start;
                        while num_end < chars.len() && chars[num_end].is_ascii_digit() {
                            num_end += 1;
                        }
                        let idx_str: String = chars[num_start..num_end].iter().collect();
                        if let Ok(idx) = idx_str.parse::<usize>() {
                            if let Some((_, resolved)) = goto_labels.get(idx) {
                                result.push_str(resolved);
                            } else {
                                result.push_str(&format!(".Lasm_label_{}", idx));
                            }
                        }
                        let mut new_i = num_end;
                        // Support complex label expressions: %lN±offset
                        new_i = parse_label_offset_expr(&chars, new_i, &mut result);
                        i = new_i;
                    } else {
                        result.push(chars[i]);
                        i += 1;
                    }
                },
                // %c[label] → strip immediate prefix, resolve to label name
                'c' if i + 2 < chars.len() && chars[i + 2] == '[' => {
                    if let Some(end) = chars[i + 3..].iter().position(|&c| c == ']') {
                        let name: String = chars[i + 3..i + 3 + end].iter().collect();
                        // Check if it's a goto label
                        let resolved = goto_labels
                            .iter()
                            .find(|(n, _)| n == &name)
                            .map(|(_, r)| r.clone())
                            .unwrap_or_else(|| name.clone());
                        result.push_str(&resolved);
                        i += 3 + end + 1;
                    } else {
                        result.push(chars[i]);
                        i += 1;
                    }
                },
                // 架构特定修饰符
                'w' | 'x' if arch == AsmArch::AArch64 && i + 2 < chars.len() => {
                    let modifier = chars[i + 1];
                    if chars[i + 2] == '[' {
                        // %w[name] / %x[name]
                        if let Some(end) = chars[i + 3..].iter().position(|&c| c == ']') {
                            let name: String = chars[i + 3..i + 3 + end].iter().collect();
                            let all_names: Vec<&Option<String>> =
                                output_names.iter().chain(input_names.iter()).collect();
                            for (idx, n) in all_names.iter().enumerate() {
                                if n.as_ref().map(|s| s.as_str()) == Some(&name) {
                                    if let Some(op) = operands.get(idx) {
                                        let force64 = modifier == 'x';
                                        result.push_str(&format_reg(op, arch, force64, None));
                                    }
                                    break;
                                }
                            }
                            i += 3 + end + 1;
                        } else {
                            result.push(chars[i]);
                            i += 1;
                        }
                    } else if chars[i + 2].is_ascii_digit() {
                        // %wN / %xN
                        let num_start = i + 2;
                        let mut num_end = num_start;
                        while num_end < chars.len() && chars[num_end].is_ascii_digit() {
                            num_end += 1;
                        }
                        let idx_str: String = chars[num_start..num_end].iter().collect();
                        if let Ok(idx) = idx_str.parse::<usize>() {
                            let force64 = modifier == 'x';
                            if let Some(op) = operands.get(idx) {
                                result.push_str(&format_reg(op, arch, force64, None));
                            } else {
                                result.push_str(&format!("%{}", idx));
                            }
                        }
                        i = num_end;
                    } else {
                        result.push(chars[i]);
                        i += 1;
                    }
                },
                // %cN → 立即数 (去前缀)
                'c' if i + 2 < chars.len() && chars[i + 2].is_ascii_digit() => {
                    let num_start = i + 2;
                    let mut num_end = num_start;
                    while num_end < chars.len() && chars[num_end].is_ascii_digit() {
                        num_end += 1;
                    }
                    let idx_str: String = chars[num_start..num_end].iter().collect();
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if let Some(op) = operands.get(idx) {
                            result.push_str(&format_reg(op, arch, use_64bit, Some('c')));
                        } else {
                            result.push_str(&format!("%{}", idx));
                        }
                    }
                    i = num_end;
                },
                // %N → 寄存器名
                c if c.is_ascii_digit() => {
                    let num_start = i + 1;
                    let mut num_end = num_start;
                    while num_end < chars.len() && chars[num_end].is_ascii_digit() {
                        num_end += 1;
                    }
                    let idx_str: String = chars[num_start..num_end].iter().collect();
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        if let Some(op) = operands.get(idx) {
                            result.push_str(&format_reg(op, arch, use_64bit, None));
                        } else {
                            result.push_str(&format!("%{}", idx));
                        }
                    }
                    i = num_end;
                },
                _ => {
                    result.push(chars[i]);
                    i += 1;
                },
            }
        } else {
            result.push(chars[i]);
            i += 1;
        }
    }
    result
}

/// 格式化操作数的寄存器名
fn format_reg(
    op: &ResolvedOperand,
    arch: AsmArch,
    use_64bit: bool,
    modifier: Option<char>,
) -> String {
    match &op.reg {
        Some(r) => {
            let name = if use_64bit { r.name64 } else { r.name32 };
            match modifier {
                Some('c') => {
                    // 立即数形式: 去掉架构前缀
                    match arch {
                        AsmArch::Mips => name.to_string(), // $t0 → $t0
                        _ => name.to_string(),
                    }
                },
                _ => name.to_string(),
            }
        },
        None => {
            // 无寄存器分配, 保持 %N 形式
            format!("%{}", op.index)
        },
    }
}

/// 去除 asm 字符串引号
pub fn strip_asm_quotes(s: &str) -> &str {
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_range_follows_letter_semantics() {
        // `I` = 0..31：内核 `__set_bit(MAX_RT_PRIO=100, …)` 的 `"Ir"` 正是这一形。
        assert!(immediate_value_fits("Ir", 31));
        assert!(!immediate_value_fits("Ir", 32));
        assert!(!immediate_value_fits("Ir", 100));
        // `i`/`n` 是任意常量，不受范围约束。
        assert!(immediate_value_fits("i", 100));
        assert!(!immediate_value_fits("Ir", 1000));
        assert!(immediate_value_fits("rn", 1000));
        // `N` = 0..255，`O` = 0..0x7fffffff。
        assert!(immediate_value_fits("N", 255));
        assert!(!immediate_value_fits("N", 256));
        assert!(immediate_value_fits("O", 0x7fff_ffff));
        assert!(!immediate_value_fits("O", 0x8000_0000));
        // 非整数文本（符号）只有 `i`/`n` 接。
        assert!(immediate_text_fits("i", "__once_key"));
        assert!(!immediate_text_fits("Ir", "__once_key"));
        // 十进制/十六进制/负号都要认。
        assert!(!immediate_text_fits("I", "0x64"));
        assert!(immediate_text_fits("J", "$63"));
        assert!(immediate_text_fits("K", "255"));
        assert!(!immediate_text_fits("K", "254"));
    }

    #[test]
    fn parse_output_reg_constraint() {
        assert_eq!(parse_single_constraint("=r"), ConstraintKind::OutputReg);
    }

    #[test]
    fn parse_input_reg_constraint() {
        assert_eq!(parse_single_constraint("r"), ConstraintKind::InputReg);
    }

    #[test]
    fn parse_inout_reg_constraint() {
        assert_eq!(parse_single_constraint("+r"), ConstraintKind::InOutReg);
    }

    #[test]
    fn parse_matched_constraint() {
        assert_eq!(parse_single_constraint("0"), ConstraintKind::Matched(0));
        assert_eq!(parse_single_constraint("3"), ConstraintKind::Matched(3));
    }

    #[test]
    fn parse_memory_clobber() {
        assert_eq!(parse_single_constraint("memory"), ConstraintKind::MemoryClobber);
    }

    #[test]
    fn parse_cc_clobber() {
        assert_eq!(parse_single_constraint("cc"), ConstraintKind::CcClobber);
    }

    #[test]
    fn parse_multi_constraint() {
        assert_eq!(parse_single_constraint("rm"), ConstraintKind::InputReg);
        assert_eq!(parse_single_constraint("ri"), ConstraintKind::InputReg);
    }

    #[test]
    fn aarch64_reg_pool_alloc() {
        let pool = aarch64_reg_pool();
        assert!(pool.scratch_gp.len() >= 16);
        assert_eq!(pool.scratch_gp[0].name64, "x0");
        assert_eq!(pool.scratch_gp[0].name32, "w0");
    }

    #[test]
    fn riscv64_reg_pool_alloc() {
        let pool = riscv64_reg_pool();
        assert!(pool.scratch_gp.len() >= 15);
        assert_eq!(pool.scratch_gp[0].name64, "a0");
    }

    #[test]
    fn mips_reg_pool_alloc() {
        let pool = mips_reg_pool();
        assert!(pool.scratch_gp.len() >= 12);
        assert_eq!(pool.scratch_gp[0].name32, "$v0");
    }

    #[test]
    fn arm_reg_pool_alloc() {
        let pool = arm_reg_pool();
        assert_eq!(pool.scratch_gp.len(), 5);
        assert_eq!(pool.scratch_gp[0].name32, "r0");
    }

    #[test]
    fn resolve_simple_output_input() {
        let pool = aarch64_reg_pool();
        let ops =
            resolve_asm_operands(&["=r".to_string()], &["r".to_string()], &[None], &[None], &pool);
        assert_eq!(ops.len(), 2);
        assert!(ops[0].is_output);
        assert!(ops[0].reg.is_some());
        assert!(ops[1].is_input);
        assert!(ops[1].reg.is_some());
        // 两个操作数应分配不同寄存器
        assert_ne!(ops[0].reg.as_ref().unwrap().idx, ops[1].reg.as_ref().unwrap().idx);
    }

    #[test]
    fn resolve_matched_constraint() {
        let pool = aarch64_reg_pool();
        let ops =
            resolve_asm_operands(&["=r".to_string()], &["0".to_string()], &[None], &[None], &pool);
        assert_eq!(ops.len(), 2);
        // 匹配约束应复用 output 的寄存器
        assert_eq!(ops[0].reg.as_ref().unwrap().idx, ops[1].reg.as_ref().unwrap().idx);
    }

    #[test]
    fn template_substitution_basic() {
        let pool = aarch64_reg_pool();
        let ops =
            resolve_asm_operands(&["=r".to_string()], &["r".to_string()], &[None], &[None], &pool);
        let result = resolve_asm_template_enhanced(
            "\"mov %0, %1\"",
            &ops,
            &[None],
            &[None],
            &[],
            AsmArch::AArch64,
            false,
        );
        // %0 和 %1 应被替换为实际寄存器名
        assert!(!result.contains("%0"));
        assert!(!result.contains("%1"));
        assert!(result.contains("w")); // w0, w1 等
    }

    #[test]
    fn template_substitution_named() {
        let pool = aarch64_reg_pool();
        let ops = resolve_asm_operands(
            &["=r".to_string()],
            &["r".to_string()],
            &[Some("out".to_string())],
            &[Some("in".to_string())],
            &pool,
        );
        let result = resolve_asm_template_enhanced(
            "\"mov %[out], %[in]\"",
            &ops,
            &[Some("out".to_string())],
            &[Some("in".to_string())],
            &[],
            AsmArch::AArch64,
            false,
        );
        assert!(!result.contains("%[out]"));
        assert!(!result.contains("%[in]"));
    }

    #[test]
    fn template_percent_escape() {
        let ops: Vec<ResolvedOperand> = vec![];
        let result = resolve_asm_template_enhanced(
            "\"100%%\"",
            &ops,
            &[],
            &[],
            &[],
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains("100%"));
    }

    #[test]
    fn strip_asm_quotes_works() {
        assert_eq!(strip_asm_quotes("\"hello\""), "hello");
        assert_eq!(strip_asm_quotes("hello"), "hello");
        assert_eq!(strip_asm_quotes("\"\""), "");
    }

    #[test]
    fn validate_constraint_supported() {
        // Common supported constraints
        assert!(validate_constraint("r").is_none());
        assert!(validate_constraint("m").is_none());
        assert!(validate_constraint("i").is_none());
        assert!(validate_constraint("g").is_none());
        assert!(validate_constraint("n").is_none());
        assert!(validate_constraint("=r").is_none());
        assert!(validate_constraint("=m").is_none());
        assert!(validate_constraint("+r").is_none());
        assert!(validate_constraint("+m").is_none());
        assert!(validate_constraint("memory").is_none());
        assert!(validate_constraint("cc").is_none());
        assert!(validate_constraint("0").is_none());
        assert!(validate_constraint("3").is_none());
        assert!(validate_constraint("rm").is_none());
    }

    #[test]
    fn validate_constraint_unsupported() {
        // Empty string is unsupported
        assert!(validate_constraint("").is_some());
        // Non-alphanumeric special characters
        assert!(validate_constraint("#").is_some());
        assert!(validate_constraint("*").is_some());
        // Prefix-only without remainder is accepted (bare prefix)
        assert!(validate_constraint("=").is_none());
        assert!(validate_constraint("+").is_none());
    }

    #[test]
    fn validate_asm_constraints_batch_no_errors_for_known() {
        // All constraints are now accepted with extended coverage
        let errors = validate_asm_constraints(
            &["=r".to_string(), "ZH".to_string()],
            &["r".to_string(), "WL".to_string()],
        );
        // ZH contains H (ARM), WL contains L (ARM) - all known
        assert_eq!(errors.len(), 0);
    }

    #[test]
    fn validate_asm_constraints_batch_rejects_special_chars() {
        let errors = validate_asm_constraints(
            &["=r".to_string(), "##".to_string()],
            &["r".to_string(), "**".to_string()],
        );
        assert_eq!(errors.len(), 2);
        assert!(errors[0].contains("##"));
        assert!(errors[1].contains("**"));
    }

    // -----------------------------------------------------------------------
    // x86 特定寄存器约束测试
    // -----------------------------------------------------------------------

    #[test]
    fn parse_x86_fixed_reg_a() {
        // 'a' → eax/rax (reg 0)
        assert_eq!(
            parse_single_constraint("a"),
            ConstraintKind::FixedReg {
                letter: 'a',
                fixed_reg: Some(0)
            }
        );
    }

    #[test]
    fn parse_x86_fixed_reg_b() {
        // 'b' → ebx/rbx (reg 3)
        assert_eq!(
            parse_single_constraint("b"),
            ConstraintKind::FixedReg {
                letter: 'b',
                fixed_reg: Some(3)
            }
        );
    }

    #[test]
    fn parse_x86_fixed_reg_c() {
        // 'c' → ecx/rcx (reg 1)
        assert_eq!(
            parse_single_constraint("c"),
            ConstraintKind::FixedReg {
                letter: 'c',
                fixed_reg: Some(1)
            }
        );
    }

    #[test]
    fn parse_x86_fixed_reg_d() {
        // 'd' → edx/rdx (reg 2)
        assert_eq!(
            parse_single_constraint("d"),
            ConstraintKind::FixedReg {
                letter: 'd',
                fixed_reg: Some(2)
            }
        );
    }

    #[test]
    fn parse_x86_fixed_reg_s() {
        // 'S' → esi/rsi (reg 6)
        assert_eq!(
            parse_single_constraint("S"),
            ConstraintKind::FixedReg {
                letter: 'S',
                fixed_reg: Some(6)
            }
        );
    }

    #[test]
    fn parse_x86_fixed_reg_d_cap() {
        // 'D' → edi/rdi (reg 7)
        assert_eq!(
            parse_single_constraint("D"),
            ConstraintKind::FixedReg {
                letter: 'D',
                fixed_reg: Some(7)
            }
        );
    }

    #[test]
    fn parse_x86_q_constraint() {
        // 'q' → byte-addressable regs (a/b/c/d), no fixed index
        assert_eq!(
            parse_single_constraint("q"),
            ConstraintKind::FixedReg {
                letter: 'q',
                fixed_reg: None
            }
        );
    }

    #[test]
    fn parse_x86_q_cap_constraint() {
        // 'Q' → broader byte-addressable regs, no fixed index
        assert_eq!(
            parse_single_constraint("Q"),
            ConstraintKind::FixedReg {
                letter: 'Q',
                fixed_reg: None
            }
        );
    }

    #[test]
    fn parse_x86_address_constraint() {
        // 'p' → valid address → treated as InputReg
        assert_eq!(parse_single_constraint("p"), ConstraintKind::InputReg);
    }

    #[test]
    fn parse_x86_output_fixed_reg() {
        // '=a' → output with eax/rax
        assert_eq!(parse_single_constraint("=a"), ConstraintKind::OutputReg);
        // '=b' → output with ebx/rbx
        assert_eq!(parse_single_constraint("=b"), ConstraintKind::OutputReg);
        // '=S' → output with esi/rsi
        assert_eq!(parse_single_constraint("=S"), ConstraintKind::OutputReg);
        // '=D' → output with edi/rdi
        assert_eq!(parse_single_constraint("=D"), ConstraintKind::OutputReg);
    }

    #[test]
    fn parse_x86_inout_fixed_reg() {
        // '+a' → inout with eax/rax
        assert_eq!(parse_single_constraint("+a"), ConstraintKind::InOutReg);
        // '+c' → inout with ecx/rcx
        assert_eq!(parse_single_constraint("+c"), ConstraintKind::InOutReg);
        // '+d' → inout with edx/rdx
        assert_eq!(parse_single_constraint("+d"), ConstraintKind::InOutReg);
        // '+q' → inout with byte reg
        assert_eq!(parse_single_constraint("+q"), ConstraintKind::InOutReg);
    }

    #[test]
    fn parse_x86_multi_constraint_with_fixed() {
        // "am" → multi-constraint with 'a' → FixedReg
        let kind = parse_single_constraint("am");
        match kind {
            ConstraintKind::FixedReg { letter, fixed_reg } => {
                assert_eq!(letter, 'a');
                assert_eq!(fixed_reg, Some(0));
            },
            _ => panic!("expected FixedReg, got {:?}", kind),
        }
    }

    #[test]
    fn validate_x86_fixed_reg_constraints() {
        // All x86 fixed register constraints should be valid
        assert!(validate_constraint("a").is_none());
        assert!(validate_constraint("b").is_none());
        assert!(validate_constraint("c").is_none());
        assert!(validate_constraint("d").is_none());
        assert!(validate_constraint("S").is_none());
        assert!(validate_constraint("D").is_none());
        assert!(validate_constraint("q").is_none());
        assert!(validate_constraint("Q").is_none());
        assert!(validate_constraint("p").is_none());
        // Output/inout variants
        assert!(validate_constraint("=a").is_none());
        assert!(validate_constraint("=b").is_none());
        assert!(validate_constraint("+c").is_none());
        assert!(validate_constraint("+d").is_none());
        assert!(validate_constraint("=S").is_none());
        assert!(validate_constraint("=D").is_none());
        assert!(validate_constraint("=q").is_none());
        assert!(validate_constraint("=Q").is_none());
    }

    #[test]
    fn resolve_x86_fixed_reg_output() {
        // Use aarch64 pool as a generic pool for testing resolve logic
        let pool = aarch64_reg_pool();
        let ops = resolve_asm_operands(
            &["=r".to_string()],
            &["a".to_string()], // input with 'a' → fixed reg 0
            &[None],
            &[None],
            &pool,
        );
        assert_eq!(ops.len(), 2);
        // Input 'a' should try to find reg 0 in pool (x0 has idx=0)
        let input_op = &ops[1];
        assert!(input_op.is_input);
        assert!(input_op.reg.is_some());
        assert_eq!(input_op.reg.as_ref().unwrap().idx, 0);
    }

    #[test]
    fn resolve_x86_fixed_reg_all_letters() {
        let pool = aarch64_reg_pool();
        // Test that each fixed reg constraint resolves to the expected index
        let constraints = vec![
            ("a", 0u8), // eax → reg 0
            ("c", 1),   // ecx → reg 1
            ("d", 2),   // edx → reg 2
            ("b", 3),   // ebx → reg 3
            ("S", 6),   // esi → reg 6
            ("D", 7),   // edi → reg 7
        ];
        for (c_str, expected_idx) in constraints {
            let ops = resolve_asm_operands(&[], &[c_str.to_string()], &[], &[None], &pool);
            assert_eq!(ops.len(), 1, "constraint '{}'", c_str);
            let reg_idx = ops[0].reg.as_ref().unwrap().idx;
            assert_eq!(
                reg_idx, expected_idx,
                "constraint '{}': expected reg {}, got {}",
                c_str, expected_idx, reg_idx
            );
        }
    }

    #[test]
    fn resolve_x86_q_allocates_from_legacy_pool() {
        let pool = aarch64_reg_pool();
        let ops = resolve_asm_operands(&[], &["q".to_string()], &[], &[None], &pool);
        assert_eq!(ops.len(), 1);
        // 'q' has no fixed_reg, so it gets first available from pool
        assert!(ops[0].reg.is_some());
    }

    // --- Early-clobber (&) and commutative (%) prefix tests ---

    #[test]
    fn parse_early_clobber_output() {
        // "=&r" → early-clobber output register
        assert_eq!(parse_single_constraint("=&r"), ConstraintKind::OutputReg);
    }

    #[test]
    fn parse_early_clobber_bare() {
        // "&" alone → Other (no constraint letter after prefix)
        assert_eq!(parse_single_constraint("&"), ConstraintKind::Other);
    }

    #[test]
    fn parse_commutative_prefix() {
        // "%0" → commutative + matched constraint
        assert_eq!(parse_single_constraint("%0"), ConstraintKind::Matched(0));
    }

    #[test]
    fn parse_commutative_with_reg() {
        // "%r" → commutative + input register
        assert_eq!(parse_single_constraint("%r"), ConstraintKind::InputReg);
    }

    #[test]
    fn parse_early_clobber_inout() {
        // "&+r" → early-clobber + inout register
        assert_eq!(parse_single_constraint("&+r"), ConstraintKind::InOutReg);
    }

    #[test]
    fn validate_early_clobber_accepted() {
        assert!(validate_constraint("=&r").is_none());
        assert!(validate_constraint("=&m").is_none());
    }

    #[test]
    fn validate_commutative_accepted() {
        assert!(validate_constraint("%r").is_none());
        assert!(validate_constraint("%0").is_none());
    }

    // --- Complex asm goto label expression tests ---

    #[test]
    fn label_expr_hex_offset() {
        // %l0+0x10 → label + hex offset
        let goto_labels = vec![("out".to_string(), ".Lgoto0".to_string())];
        let result = resolve_asm_template_enhanced(
            "\"jmp %l0+0x10\"",
            &[],
            &[],
            &[],
            &goto_labels,
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains(".Lgoto0+0x10"));
    }

    #[test]
    fn label_expr_symbol_offset() {
        // %l[label]+my_symbol → label + symbol offset
        let goto_labels = vec![("done".to_string(), ".Lgoto_done".to_string())];
        let result = resolve_asm_template_enhanced(
            "\"lea %l[done]+my_offset(%rip), %rax\"",
            &[],
            &[],
            &[],
            &goto_labels,
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains(".Lgoto_done+my_offset"));
    }

    #[test]
    fn label_expr_chained_arithmetic() {
        // %l0+8-4 → label + chained arithmetic
        let goto_labels = vec![("err".to_string(), ".Lgoto_err".to_string())];
        let result = resolve_asm_template_enhanced(
            "\"jmp %l0+8-4\"",
            &[],
            &[],
            &[],
            &goto_labels,
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains(".Lgoto_err+8-4"));
    }

    #[test]
    fn label_expr_parenthesized() {
        // %l[label]+(a+b) → label + parenthesized expression
        let goto_labels = vec![("target".to_string(), ".Ltgt".to_string())];
        let result = resolve_asm_template_enhanced(
            "\"jmp %l[target]+(base+off)\"",
            &[],
            &[],
            &[],
            &goto_labels,
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains(".Ltgt+(base+off)"));
    }

    #[test]
    fn label_expr_named_decimal_offset() {
        // %l[name]+16 → named label + decimal offset
        let goto_labels = vec![("skip".to_string(), ".Lskip".to_string())];
        let result = resolve_asm_template_enhanced(
            "\"jmp %l[skip]+16\"",
            &[],
            &[],
            &[],
            &goto_labels,
            AsmArch::AArch64,
            false,
        );
        assert!(result.contains(".Lskip+16"));
    }
}
