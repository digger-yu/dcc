//! 扩展门控（`docs/design/riscv-backend-completion-plan.md` 的 P0-7 / C2）：`required-ext ⊆ -march`，否则 `E0316`。
//!
//! ## 为什么必须放在**唯一发射出口**上
//!
//! 后端能生成的指令分布在 200+ 个 `emit_*` 助手里，靠"每个 helper 自己标一下
//! 用了哪个扩展"必然漏；一漏就是新的静默源（`-march=rv64i` 下照样发 `fadd.d`，
//! 到 QEMU/硬核上才炸）。所以门控只认两件事：
//!
//! 1. **可用集**：`Target` 的 `-march`（无则按 triple 的 psABI 默认 `rv64imafdc`
//!    + `zicsr` + `zifencei`）。
//! 2. **需求集**：`emit_insn()` 里对**每条编码后的字**解码 —— 位型判据来自
//!    ISA 手册的 opcode / funct3 / funct7 表，期望值全部由
//!    `riscv64-linux-gnu-as` 汇编后反查得到（见本文件 `tests`）。
//!
//! 解码采用"**只对识别出的位型记账**"的策略：认不出来的一律当基础 I 处理、
//! 不记账。宁可漏报（等于现状），绝不误报 —— 误报会把合法构建直接打断。
//!
//! ## 不门控的部分（有意为之）
//!
//! `ecall`/`ebreak`/`mret`/`wfi`/`sfence.vma` 属特权态，出现在用户态程序里
//! 本身就是错的，报"缺扩展"会误导；`cbo.*`（Zicbom/Zicboz）与 `fence` 的
//! 各 hint 变体目前后端不主动发射，也先不判。

use std::collections::BTreeMap;

use crate::target::Target;

/// 一条指令可能要求的最小扩展集合中的成员。
///
/// 只收"会因为 `-march` 不同而缺失"的族；基础 I 不在其中（永远可用）。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Ext {
    M,
    A,
    F,
    D,
    Q,
    C,
    V,
    Zba,
    Zbb,
    Zbs,
    Zbc,
    Zicond,
    Zicsr,
    Zifencei,
}

impl Ext {
    /// 诊断里展示的名字（`-march` 写法）。
    pub(crate) fn name(self) -> &'static str {
        match self {
            Ext::M => "m",
            Ext::A => "a",
            Ext::F => "f",
            Ext::D => "d",
            Ext::Q => "q",
            Ext::C => "c",
            Ext::V => "v",
            Ext::Zba => "zba",
            Ext::Zbb => "zbb",
            Ext::Zbs => "zbs",
            Ext::Zbc => "zbc",
            Ext::Zicond => "zicond",
            Ext::Zicsr => "zicsr",
            Ext::Zifencei => "zifencei",
        }
    }

    /// 拼回 `-march` 串时要加的片段（单字母扩展直接接在基础 ISA 后面，
    /// 多字母扩展要用 `_` 分隔）。
    fn march_fragment(self) -> &'static str {
        match self {
            Ext::M => "m",
            Ext::A => "a",
            Ext::F => "f",
            Ext::D => "d",
            Ext::Q => "q",
            Ext::C => "c",
            Ext::V => "v",
            Ext::Zba => "_zba",
            Ext::Zbb => "_zbb",
            Ext::Zbs => "_zbs",
            Ext::Zbc => "_zbc",
            Ext::Zicond => "_zicond",
            Ext::Zicsr => "_zicsr",
            Ext::Zifencei => "_zifencei",
        }
    }

    /// 这类指令在 C 里通常由什么生成 —— 让 E0316 的 hint 能直接指路。
    fn origin(self) -> &'static str {
        match self {
            Ext::M => "整数乘除/取余（mul/div/rem）",
            Ext::A => "原子操作（`__atomic_*` / `__sync_*`）",
            Ext::F => "float 运算或 float 形参",
            Ext::D => "double 运算或 double 形参",
            Ext::Q => "long double 运算",
            Ext::C => "压缩指令（RVC）",
            Ext::V => "向量内建",
            Ext::Zba | Ext::Zbb | Ext::Zbs | Ext::Zbc => "位操作内建（`__builtin_clz` 等）",
            Ext::Zicond => "条件置零（czero.eqz/nez）",
            Ext::Zicsr => "CSR 访问（`fenv.h` 的 fe* 系列）",
            Ext::Zifencei => "指令缓存同步（`fence.i` / `__builtin___clear_cache`）",
        }
    }
}

/// 从 `Target` 求可用扩展集合。
///
/// 口径必须与 `elf_attributes::isa()` 一致：显式 `-march` 优先，否则用
/// `riscv64-*-linux-gnu` 的 psABI 默认 `imafdc` + `zicsr` + `zifencei`。
/// 不一致会导致"attribute 说 rv64i、门控以为有 f"这种自我矛盾。
pub(crate) fn available(t: &Target) -> Vec<Ext> {
    let mut avail: Vec<Ext> = Vec::new();

    // 显式 -march：拆成「单字母段 + z* 段」。psABI 的写法是
    // `rv64imafdc_zba_zbb`，首段是单字母集合，其余段是 z* 扩展。
    let isa = t
        .march
        .as_deref()
        .and_then(|m| {
            ["rv128", "rv64", "rv32"]
                .iter()
                .find_map(|p| m.strip_prefix(p))
        })
        .map(|s| s.to_string());

    let Some(isa) = isa else {
        // 没有 -march（或非 rvNN 形式）：按 triple 默认。
        avail.extend([
            Ext::M,
            Ext::A,
            Ext::F,
            Ext::D,
            Ext::C,
            Ext::Zicsr,
            Ext::Zifencei,
        ]);
        if t.riscv_has_b {
            avail.extend([Ext::Zba, Ext::Zbb, Ext::Zbs, Ext::Zbc]);
        }
        if t.riscv_has_v {
            avail.push(Ext::V);
        }
        return avail;
    };

    let mut segs = isa.split('_');
    // 首段：基础 ISA + 单字母扩展（`g` 展开成 imafd + zicsr + zifencei）
    if let Some(first) = segs.next() {
        for c in first.chars() {
            match c {
                'm' => avail.push(Ext::M),
                'a' => avail.push(Ext::A),
                'f' => avail.push(Ext::F),
                'd' => avail.push(Ext::D),
                'q' => avail.push(Ext::Q),
                'c' => avail.push(Ext::C),
                'v' => avail.push(Ext::V),
                'b' => avail.extend([Ext::Zba, Ext::Zbb, Ext::Zbs, Ext::Zbc]),
                'g' => {
                    avail.extend([Ext::M, Ext::A, Ext::F, Ext::D, Ext::Zicsr, Ext::Zifencei]);
                },
                _ => {},
            }
        }
    }
    // 其余段：z* 扩展（可能带版本号，如 `zbb1p0`）
    for seg in segs {
        let name: String = seg
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        match name.as_str() {
            "zba" => avail.push(Ext::Zba),
            "zbb" => avail.push(Ext::Zbb),
            "zbs" => avail.push(Ext::Zbs),
            "zbc" => avail.push(Ext::Zbc),
            "zicond" => avail.push(Ext::Zicond),
            "zicsr" => avail.push(Ext::Zicsr),
            "zifencei" => avail.push(Ext::Zifencei),
            _ => {},
        }
    }
    avail.sort();
    avail.dedup();
    avail
}

/// 单条 32 位编码所需的扩展；`None` = 基础 RV64I 或无法识别。
///
/// 判据（ISA 手册 + 汇编器反查）：
/// - `0x07`/`0x27` LOAD-FP/STORE-FP：funct3 `001`=Zfh、`010`=F、`011`=D、`100`=Q
/// - `0x43/0x47/0x4b/0x4f` 融合乘加：funct2(bits 26:25) 同上的 0/1/2/3 序
/// - `0x53` OP-FP：fmt = funct7[1:0]（bits 26:25）
/// - `0x2f` AMO（含 lr/sc）→ A
/// - `0x57` OP-V → V
/// - `0x33` OP：funct7 `0x01`=M、`0x05`（clmul* → Zbc，min/max → Zbb）、
///   `0x20`=Zbb、`0x10`=Zba、`0x14/0x24/0x34`=Zbs、`0x07`=Zicond
/// - `0x13` OP-IMM：funct7 `0x30`=Zbb、`0x14`(funct3=001 bseti / 101 orc.b)、
///   `0x24`(bclri / bexti)、`0x34`(binvi)
/// - `0x1b` OP-IMM-32：funct7 `0x04`=Zba（slli.uw）、`0x30`=Zbb、`0x20`=Zbb
/// - `0x3b` OP-32：`0x01`=M、`0x30`=Zbb（rolw/rorw）、`0x04`（add.uw/slli.uw→Zba，
///   zext.h→Zbb）、`0x10`=Zba（sh*add.uw）
/// - `0x0f` MISC-MEM：funct3 `001`=Zifencei（fence.i）
/// - `0x73` SYSTEM：funct3≠0 → Zicsr
pub(crate) fn required(word: u32) -> Option<Ext> {
    // 低 2 位不是 0b11 ⇒ 16 位压缩指令
    if word & 0b11 != 0b11 {
        return Some(Ext::C);
    }
    let op = word & 0x7f;
    let f3 = (word >> 12) & 0x7;
    let f7 = (word >> 25) & 0x7f;
    let fmt = (word >> 25) & 0x3; // OP-FP 的浮点宽度字段
    match op {
        // LOAD-FP / STORE-FP
        0x07 | 0x27 => match f3 {
            1 => Some(Ext::F), // flh/fsh —— 实际属 Zfh；Zfh 蕴含 F，按 F 记不误报
            2 => Some(Ext::F),
            3 => Some(Ext::D),
            4 => Some(Ext::Q),
            _ => None,
        },
        // FMADD/FMSUB/FNMSUB/FNMADD：funct2 = bits[26:25]
        0x43 | 0x47 | 0x4b | 0x4f => match fmt {
            0 => Some(Ext::F),
            1 => Some(Ext::D),
            2 => Some(Ext::F), // Zfh
            _ => Some(Ext::Q),
        },
        // OP-FP
        0x53 => match fmt {
            0 => Some(Ext::F),
            1 => Some(Ext::D),
            2 => Some(Ext::F), // Zfh
            _ => Some(Ext::Q),
        },
        // AMO（amo*/lr/sc）
        0x2f => Some(Ext::A),
        // OP-V
        0x57 => Some(Ext::V),
        // OP
        0x33 => match f7 {
            0x01 => Some(Ext::M),
            0x05 => match f3 {
                1..=3 => Some(Ext::Zbc), // clmul/clmulr/clmulh
                _ => Some(Ext::Zbb),     // min/minu/max/maxu
            },
            // funct7=0x20 在 OP 里还有基础 I 的 sub(funct3=000)/sra(101)，
            // 只有 100/110/111 才是 andn/orn/xnor —— 不加 funct3 判别会把
            // 每条 `sub` 都误判成缺 Zbb。
            0x20 => match f3 {
                4 | 6 | 7 => Some(Ext::Zbb),
                _ => None,
            },
            0x30 => Some(Ext::Zbb),               // rol/ror
            0x10 => Some(Ext::Zba),               // sh1add/sh2add/sh3add
            0x14 | 0x24 | 0x34 => Some(Ext::Zbs), // bset/bclr/binv/bext
            0x07 => Some(Ext::Zicond),            // czero.eqz/czero.nez
            _ => None,
        },
        // OP-IMM
        0x13 => match f7 {
            0x30 => Some(Ext::Zbb), // clz/ctz/cpop/sext.b/sext.h/zext.h
            0x14 => match f3 {
                1 => Some(Ext::Zbs), // bseti
                _ => Some(Ext::Zbb), // orc.b
            },
            0x24 => Some(Ext::Zbs), // bclri / bexti
            0x34 => Some(Ext::Zbs), // binvi
            _ => None,
        },
        // OP-IMM-32
        0x1b => match f7 {
            0x04 => Some(Ext::Zba), // slli.uw
            // funct7=0x20 是基础 I 的 sraiw，不能判 Zbb
            0x30 => Some(Ext::Zbb), // clzw/ctzw/cpopw
            _ => None,
        },
        // OP-32
        0x3b => match f7 {
            0x01 => Some(Ext::M),   // mulw/divw/divuw/remw/remuw
            0x30 => Some(Ext::Zbb), // rolw/rorw
            0x20 => match f3 {
                4 | 6 | 7 => Some(Ext::Zbb), // 与 OP 同理：排除 subw/sraw
                _ => None,
            },
            0x04 => match f3 {
                4 => Some(Ext::Zbb), // zext.h
                _ => Some(Ext::Zba), // add.uw / slli.uw
            },
            0x10 => Some(Ext::Zba), // sh1add.uw/sh2add.uw/sh3add.uw
            _ => None,
        },
        // MISC-MEM：fence / fence.i
        0x0f => match f3 {
            1 => Some(Ext::Zifencei),
            _ => None,
        },
        // SYSTEM：funct3=0 是 ecall/ebreak/mret/wfi（特权态，不门控）
        0x73 => {
            if f3 != 0 {
                Some(Ext::Zicsr)
            } else {
                None
            }
        },
        _ => None,
    }
}

/// 累计"实际发射了哪些扩展"，并在收尾时与可用集比对。
#[derive(Debug, Default)]
pub(crate) struct ExtGate {
    avail: Vec<Ext>,
    /// Ext → 首次出现的代码偏移（诊断里能指个大概位置）
    used: BTreeMap<Ext, usize>,
}

impl ExtGate {
    pub(crate) fn new(avail: Vec<Ext>) -> Self {
        ExtGate {
            avail,
            used: BTreeMap::new(),
        }
    }

    pub(crate) fn available(&self) -> &[Ext] {
        &self.avail
    }

    /// 某扩展是否可用 —— 代码生成做"要不要用这条指令"的决策时**只能问这里**。
    /// 否则会出现"门控以为没开 C、`emit_addi` 却照压不误"的两套事实。
    pub(crate) fn has(&self, e: Ext) -> bool {
        self.avail.contains(&e)
    }

    /// 记账一条已经编码的指令字。
    pub(crate) fn note_word(&mut self, word: u32, code_len: usize) {
        if let Some(e) = required(word) {
            self.used.entry(e).or_insert(code_len);
        }
    }

    /// 已用但不可用的扩展，按枚举序（稳定的诊断输出）。
    pub(crate) fn missing(&self) -> Vec<Ext> {
        self.used
            .keys()
            .copied()
            .filter(|e| !self.avail.contains(e))
            .collect()
    }

    /// 生成诊断（每个 TU 一条，列出全部缺失扩展）。
    pub(crate) fn diagnostics(
        &self,
        march: Option<&str>,
        span: crate::diagnostics::Span,
    ) -> Vec<crate::diagnostics::Diagnostic> {
        let missing = self.missing();
        if missing.is_empty() {
            return Vec::new();
        }
        let names: Vec<&str> = missing.iter().map(|e| e.name()).collect();
        let origins: Vec<&str> = missing.iter().map(|e| e.origin()).collect();
        let march_str = march.unwrap_or("<triple 默认>");
        let mut diag = crate::diagnostics::Diagnostic::err(
            "E0316",
            format!(
                "生成的机器码需要 RISC-V 扩展 [{}]，但 -march={} 未启用",
                names.join(", "),
                march_str
            ),
            span,
        );
        // 单字母扩展直接接在基础 ISA 后（rv64i + mafd = rv64imafd），
        // 多字母扩展必须用 `_` 分隔（rv64gc_zbb），两者不能混拼。
        let mut letters = String::new();
        let mut zexts = String::new();
        for e in &missing {
            match e {
                Ext::Zba
                | Ext::Zbb
                | Ext::Zbs
                | Ext::Zbc
                | Ext::Zicond
                | Ext::Zicsr
                | Ext::Zifencei => {
                    zexts.push('_');
                    zexts.push_str(e.name());
                },
                _ => letters.push_str(e.name()),
            }
        }
        let _ = Ext::march_fragment; // 保留：单条扩展的规范写法，供后续内联汇编门控复用
        let base = march.and_then(|m| m.split('_').next()).unwrap_or("rv64");
        diag.hint = Some(format!(
            "这些指令来自：{}。用 -march={}{}{} 重新编译（-march=rv64gc 亦可）",
            origins.join("、"),
            base,
            letters,
            zexts
        ));
        vec![diag]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::TargetTriple;

    /// 期望值全部来自 `riscv64-linux-gnu-as -march=rv64gc_zba_zbb_zbs_zbc_zicond`
    /// 汇编后用 objdump 反查的真实机器码。
    #[test]
    fn decode_real_encodings() {
        let cases: &[(u32, Option<Ext>, &str)] = &[
            (0x00c5_f553, Some(Ext::F), "fadd.s"),
            (0x02c5_f553, Some(Ext::D), "fadd.d"),
            (0x0001_2507, Some(Ext::F), "flw"),
            (0x00a1_2027, Some(Ext::F), "fsw"),
            (0x6ac5_f543, Some(Ext::D), "fmadd.d"),
            (0xe205_0553, Some(Ext::D), "fmv.x.d"),
            (0xa2c5_a553, Some(Ext::D), "feq.d"),
            (0x02c5_c533, Some(Ext::M), "div"),
            (0x02c5_c53b, Some(Ext::M), "divw"),
            (0x02c5_8533, Some(Ext::M), "mul"),
            (0x00b6_352f, Some(Ext::A), "amoadd.d"),
            (0x1005_b52f, Some(Ext::A), "lr.d"),
            (0x18b6_352f, Some(Ext::A), "sc.d"),
            (0x0025_9573, Some(Ext::Zicsr), "fsrm/csrrw"),
            (0x0015_a573, Some(Ext::Zicsr), "csrrs"),
            (0x0000_100f, Some(Ext::Zifencei), "fence.i"),
            (0x0ff0_000f, None, "fence"),
            (0x6005_9513, Some(Ext::Zbb), "clz"),
            (0x6025_9513, Some(Ext::Zbb), "cpop"),
            (0x6015_9513, Some(Ext::Zbb), "ctz"),
            (0x2875_d513, Some(Ext::Zbb), "orc.b"),
            (0x28c5_9533, Some(Ext::Zbs), "bset"),
            (0x2835_9513, Some(Ext::Zbs), "bseti"),
            (0x48c5_d533, Some(Ext::Zbs), "bext"),
            (0x20c5_a533, Some(Ext::Zba), "sh1add"),
            (0x20c5_e53b, Some(Ext::Zba), "sh3add.uw"),
            (0x0835_951b, Some(Ext::Zba), "slli.uw"),
            (0x0ac5_9533, Some(Ext::Zbc), "clmul"),
            (0x0ac5_b533, Some(Ext::Zbc), "clmulh"),
            (0x0ec5_d533, Some(Ext::Zicond), "czero.eqz"),
            (0x60c5_9533, Some(Ext::Zbb), "rol"),
            (0x60c5_953b, Some(Ext::Zbb), "rolw"),
            (0x0ac5_c533, Some(Ext::Zbb), "min"),
            (0x40c5_f533, Some(Ext::Zbb), "andn"),
            (0x0805_c53b, Some(Ext::Zbb), "zext.h"),
            (0x00c5_8533, None, "add"),
            (0x2502, Some(Ext::C), "c.fld（压缩）"),
        ];
        for &(word, want, name) in cases {
            assert_eq!(required(word), want, "{name} (0x{word:08x}) 解码不符");
        }
    }

    #[test]
    fn march_parsing() {
        let mk = |m: &str| -> Vec<Ext> {
            let mut t = Target::resolve(&TargetTriple::parse("riscv64-unknown-linux-gnu").unwrap());
            t.apply_march(m);
            available(&t)
        };
        // rv64gc = imafd + c + zicsr + zifencei
        let gc = mk("rv64gc");
        for e in [
            Ext::M,
            Ext::A,
            Ext::F,
            Ext::D,
            Ext::C,
            Ext::Zicsr,
            Ext::Zifencei,
        ] {
            assert!(gc.contains(&e), "rv64gc 应含 {}", e.name());
        }
        assert!(!gc.contains(&Ext::Zbb));
        // rv64i：什么都没有
        let i = mk("rv64i");
        assert!(!i.contains(&Ext::F) && !i.contains(&Ext::M) && !i.contains(&Ext::C));
        // 多字母扩展
        let z = mk("rv64imafdc_zbb_zbs");
        assert!(z.contains(&Ext::Zbb) && z.contains(&Ext::Zbs));
        assert!(!z.contains(&Ext::Zba) && !z.contains(&Ext::Zbc));
        // 单字母 b = 整套 Zb*
        let b = mk("rv64gcb");
        for e in [Ext::Zba, Ext::Zbb, Ext::Zbs, Ext::Zbc] {
            assert!(b.contains(&e), "rv64gcb 应含 {}", e.name());
        }
    }

    #[test]
    fn missing_reports_only_absent() {
        let gate = {
            let mut g = ExtGate::new(vec![Ext::M, Ext::F, Ext::D]);
            g.note_word(0x02c5_c533, 0); // div → M（可用）
            g.note_word(0x00c5_f553, 4); // fadd.s → F（可用）
            g.note_word(0x00b6_352f, 8); // amoadd → A（缺）
            g.note_word(0x0ff0_000f, 12); // fence → 基础，不记
            g
        };
        assert_eq!(gate.missing(), vec![Ext::A]);
        let diags = gate.diagnostics(Some("rv64imfd"), crate::diagnostics::Span::unknown());
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code, "E0316");
        assert!(diags[0].msg.contains('a'), "{}", diags[0].msg);
    }
}
