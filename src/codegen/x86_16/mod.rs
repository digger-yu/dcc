// src/codegen/x86_16/mod.rs —— `-m16`（i386 机器模型 + `.code16gcc`）后端。
//
// 设计见 docs/x86-16-backend-plan.md 与
// .trae/documents/dcc-architecture-performance-refactor-plan.md §4.9（W46–W48）。
//
// 本后端是**新增**路径：只有 `Target.code16 == true` 时由 registry 路由进来。
// x86_64 的既有一切产物不受影响；`-m32` 仍由 driver 报 E0319。
//
// 目录职责：
//   mod.rs      本文件：Codegen 状态、符号/重定位登记、标签
//   insn.rs     指令编码（默认操作数 16 / 32 位操作 0x66；默认地址 16 / 32 位寻址 0x67）
//   codegen.rs  AST 直译：函数帧、语句、表达式、调用
//   asm.rs      内联汇编（boot 的有限清单；未覆盖助记符硬错，不透传 GAS）
//   backend.rs  Backend trait 实现
//   object.rs   ELF32/EM_386/ET_REL 打包
//   tests.rs    黄金字节与布局断言

pub mod asm;
pub mod backend;
pub mod codegen;
pub mod insn;
#[cfg(test)]
mod inventory;
pub mod object;
#[cfg(test)]
mod tests;

use crate::codegen::shared::asm_source::AsmPassthroughRecord;
use crate::codegen::shared::elf;
use crate::diagnostics::{Diagnostic, Span};
use crate::target::Target;
use std::collections::{BTreeMap, HashMap};

/// `.text` 固定节下标。
pub const SEC_TEXT: u16 = 1;
/// `.rodata` 固定节下标。
pub const SEC_RODATA: u16 = 2;
/// `.data` 固定节下标。
pub const SEC_DATA: u16 = 3;
/// `.bss` 固定节下标（`SHT_NOBITS`）。
pub const SEC_BSS: u16 = 4;
/// 第一个自定义节的下标（`.inittext` / `.videocards` …）。
pub const SEC_CUSTOM_BASE: u16 = 5;

/// 自定义节（`__section("...")` 的函数/变量）。
///
/// 与三个内置节一样参与符号/重定位；`relocs` 里的 offset 是节内偏移。
#[derive(Clone)]
pub struct ExtraSection {
    pub name: String,
    pub data: Vec<u8>,
    pub ty: u32,
    pub flags: u32,
    pub align: u64,
    pub relocs: Vec<elf::ElfRela>,
}

/// `-m16` 代码生成器的全部状态。
///
/// `compile()` 只填节字节 / 符号 / 重定位；`build_object()` 只做 ELF32 打包。
pub struct Codegen {
    pub target: Target,
    pub relocatable: bool,
    pub source_name: String,

    pub code: Vec<u8>,
    pub rodata: Vec<u8>,
    pub data: Vec<u8>,
    pub bss_size: u64,

    /// 符号表（顺序即 `ElfRela::sym_index` 的基址）。
    pub symbols: Vec<elf::ElfSym>,
    /// 名字 → **1-based** 符号下标（与 ELF32 写者的 `sym_index` 约定一致）。
    pub sym_index: HashMap<String, u32>,

    /// `.rel.text` / `.rel.rodata` / `.rel.data`（REL，加数写在被修补字段里）。
    pub relocations: Vec<elf::ElfRela>,
    pub rodata_relocations: Vec<elf::ElfRela>,
    pub data_relocations: Vec<elf::ElfRela>,

    /// 自定义节（`.inittext`、`.videocards` 等），下标从 [`SEC_CUSTOM_BASE`] 起。
    pub extra_sections: Vec<ExtraSection>,
    /// 自定义节名 → 节下标。
    pub section_ids: HashMap<String, u16>,

    pub diagnostics: Vec<Diagnostic>,
    pub func_sizes: BTreeMap<String, u64>,

    pub asm_passthrough: Vec<AsmPassthroughRecord>,
    pub asm_passthrough_regions: Vec<(u64, Vec<String>)>,

    /// 下一个局部标签号。
    pub next_label: u32,
    /// 已绑定的标签位置（当前输出缓冲内的绝对偏移）。
    pub label_pos: HashMap<u32, usize>,
    /// 待回填的跳转：`(位移字段位置, 标签号, 种类)`。
    ///
    /// 种类：`0` = `jmp`，`0x80 | cc` = `jcc`。数组层（[`Self::relax_jumps`]）
    /// 靠它把最长的 rel32 形态缩成 rel16/rel8，并算出删除 `jmp → 下一条` 后的
    /// 位置映射。
    pub fixups: Vec<(usize, u32, u8)>,

    /// 字符串常量池：字节内容 → 符号名（`.rodata` 内去重）。
    pub string_pool: HashMap<Vec<u8>, String>,
    /// 匿名常量（如字符串）的序号。
    pub next_anon: u32,

    /// 各节的最小对齐（写入节头 `sh_addralign`）。
    pub rodata_align: u64,
    pub data_align: u64,
    pub bss_align: u64,

    /// `register ... asm("esp")` 形式的全局寄存器变量：名字 → 寄存器号。
    pub reg_vars: HashMap<String, u8>,

    /// 尺寸剖析（`DCC_M16_PROF=1`）：当前记账标签与 `(标签, 类别) → (字节, 指令)` 计数。
    ///
    /// 只为定位尺寸预算服务，不参与任何发射决策。
    pub prof_on: bool,
    pub prof_tag: &'static str,
    pub prof: std::collections::BTreeMap<(&'static str, &'static str), (u64, u64)>,
}

impl Codegen {
    /// 切换尺寸剖析标签（`prof_on` 为假时是空操作）。
    #[inline]
    pub fn tag(&mut self, t: &'static str) -> &'static str {
        let prev = self.prof_tag;
        if self.prof_on {
            self.prof_tag = t;
        }
        prev
    }

    #[inline]
    pub(crate) fn prof_bytes(&mut self, n: u64) {
        if self.prof_on {
            let e = self.prof.entry((self.prof_tag, "B")).or_insert((0, 0));
            e.0 += n;
        }
    }

    #[inline]
    pub(crate) fn prof_insn(&mut self) {
        if self.prof_on {
            let e = self.prof.entry((self.prof_tag, "I")).or_insert((0, 0));
            e.1 += 1;
        }
    }

    pub fn prof_dump(&self) {
        if !self.prof_on {
            return;
        }
        let mut rows: Vec<(&&str, u64, u64)> = self
            .prof
            .iter()
            .filter(|(k, _)| k.1 == "B")
            .map(|(k, v)| {
                let insn = self.prof.get(&(k.0, "I")).map(|x| x.1).unwrap_or(0);
                (&k.0, v.0, insn)
            })
            .collect();
        rows.sort_by_key(|(t, b, _)| (-(*b as i64), **t));
        eprintln!("PROF bytes by tag:");
        for (t, b, i) in rows {
            eprintln!("  {:26} {:7} B {:6} insn", t, b, i);
        }
    }
}

impl Codegen {
    pub fn new(target: Target, relocatable: bool, source_name: String) -> Self {
        Self {
            target,
            relocatable,
            source_name,
            code: Vec::new(),
            rodata: Vec::new(),
            data: Vec::new(),
            bss_size: 0,
            symbols: Vec::new(),
            sym_index: HashMap::new(),
            relocations: Vec::new(),
            rodata_relocations: Vec::new(),
            data_relocations: Vec::new(),
            extra_sections: Vec::new(),
            section_ids: HashMap::new(),
            diagnostics: Vec::new(),
            func_sizes: BTreeMap::new(),
            asm_passthrough: Vec::new(),
            asm_passthrough_regions: Vec::new(),
            next_label: 0,
            label_pos: HashMap::new(),
            fixups: Vec::new(),
            string_pool: HashMap::new(),
            next_anon: 0,
            rodata_align: 1,
            data_align: 1,
            bss_align: 1,
            reg_vars: HashMap::new(),
            prof_on: std::env::var_os("DCC_M16_PROF").is_some(),
            prof_tag: "",
            prof: std::collections::BTreeMap::new(),
        }
    }

    pub fn diag(&mut self, code: &'static str, msg: String, span: &Span) {
        self.diagnostics
            .push(Diagnostic::err(code, msg, span.clone()));
    }

    /// 取得（必要时创建）一个符号下标（1-based，可直接写进 `r_info` 的高位）。
    /// 未定义符号的 `section = SHN_UNDEF`。
    pub fn symbol(&mut self, name: &str, ty: u8) -> u32 {
        if let Some(&i) = self.sym_index.get(name) {
            // 若先前只是 UND 占位而这次知道它是函数/对象，补上类型。
            let slot = (i as usize) - 1;
            if self.symbols[slot].ty == elf::STT_NOTYPE && ty != elf::STT_NOTYPE {
                self.symbols[slot].ty = ty;
            }
            return i;
        }
        self.symbols.push(elf::ElfSym {
            name: name.to_string(),
            section: elf::SHN_UNDEF,
            value: 0,
            size: 0,
            bind: elf::STB_GLOBAL,
            ty,
            visibility: elf::STV_DEFAULT,
        });
        let idx = self.symbols.len() as u32;
        self.sym_index.insert(name.to_string(), idx);
        idx
    }

    /// 定义当前 TU 内的符号（函数/全局），返回 1-based 下标。
    pub fn define_symbol(
        &mut self,
        name: &str,
        section: u16,
        value: u64,
        size: u64,
        bind: u8,
        ty: u8,
    ) -> u32 {
        self.symbols.push(elf::ElfSym {
            name: name.to_string(),
            section,
            value,
            size,
            bind,
            ty,
            visibility: elf::STV_DEFAULT,
        });
        let idx = self.symbols.len() as u32;
        self.sym_index.insert(name.to_string(), idx);
        idx
    }

    pub fn add_reloc(&mut self, offset: u64, sym_index: u32, rel_type: u32) {
        self.relocations.push(elf::ElfRela {
            offset,
            sym_index,
            rel_type,
            addend: 0,
        });
    }

    /// 定义（或复用）一个数据对象符号。
    ///
    /// 复用是必要的：同一 TU 里 `extern T x;` 之后又有 `T x = …;` 时，先前的
    /// 引用已经用 `symbol()` 占了一个 UND 槽；再追加一个同名定义会在同一个
    /// 对象里留下两个同名符号，链接器可能把重定位接到 UND 那个。
    pub fn define_object_symbol(
        &mut self,
        name: &str,
        section: u16,
        value: u64,
        size: u64,
        bind: u8,
        ty: u8,
    ) -> u32 {
        if let Some(&i) = self.sym_index.get(name) {
            let slot = (i as usize) - 1;
            let s = &mut self.symbols[slot];
            s.section = section;
            s.value = value;
            s.size = size;
            s.bind = bind;
            s.ty = ty;
            return i;
        }
        self.define_symbol(name, section, value, size, bind, ty)
    }

    /// 取得（必要时创建）一个自定义节的下标。`flags` 按 GCC 的语义：
    /// 代码节 `SHF_ALLOC|SHF_EXECINSTR`，数据节 `SHF_ALLOC|SHF_WRITE`。
    pub fn ensure_section(&mut self, name: &str, ty: u32, flags: u32, align: u64) -> u16 {
        if let Some(&id) = self.section_ids.get(name) {
            let idx = (id - SEC_CUSTOM_BASE) as usize;
            if let Some(sec) = self.extra_sections.get_mut(idx) {
                sec.align = sec.align.max(align.max(1));
            }
            return id;
        }
        let id = SEC_CUSTOM_BASE + self.extra_sections.len() as u16;
        self.extra_sections.push(ExtraSection {
            name: name.to_string(),
            data: Vec::new(),
            ty,
            flags,
            align: align.max(1),
            relocs: Vec::new(),
        });
        self.section_ids.insert(name.to_string(), id);
        id
    }

    /// 把字符串常量放进 `.rodata`（按字节内容去重），返回其符号下标。
    pub fn rodata_string_symbol(&mut self, bytes: &[u8]) -> u32 {
        if let Some(name) = self.string_pool.get(bytes) {
            if let Some(&idx) = self.sym_index.get(name) {
                return idx;
            }
        }
        let name = format!(".LC{}", self.next_anon);
        self.next_anon += 1;
        let off = self.rodata.len() as u64;
        self.rodata.extend_from_slice(bytes);
        let idx = self.define_symbol(
            &name,
            SEC_RODATA,
            off,
            bytes.len() as u64,
            elf::STB_LOCAL,
            elf::STT_OBJECT,
        );
        self.string_pool.insert(bytes.to_vec(), name);
        idx
    }

    /// 在指定节里按对齐追加一块字节，返回节内偏移。
    pub fn append_to_section(&mut self, section: u16, align: u64, bytes: &[u8]) -> u64 {
        match section {
            SEC_TEXT => {
                self.align_code(align as usize);
                let off = self.code.len() as u64;
                self.code.extend_from_slice(bytes);
                off
            },
            SEC_RODATA => {
                self.rodata_align = self.rodata_align.max(align.max(1));
                while !(self.rodata.len() as u64).is_multiple_of(align.max(1)) {
                    self.rodata.push(0);
                }
                let off = self.rodata.len() as u64;
                self.rodata.extend_from_slice(bytes);
                off
            },
            SEC_DATA => {
                self.data_align = self.data_align.max(align.max(1));
                while !(self.data.len() as u64).is_multiple_of(align.max(1)) {
                    self.data.push(0);
                }
                let off = self.data.len() as u64;
                self.data.extend_from_slice(bytes);
                off
            },
            SEC_BSS => {
                self.bss_align = self.bss_align.max(align.max(1));
                while !self.bss_size.is_multiple_of(align.max(1)) {
                    self.bss_size += 1;
                }
                let off = self.bss_size;
                self.bss_size += bytes.len() as u64;
                off
            },
            _ => {
                let idx = (section - SEC_CUSTOM_BASE) as usize;
                let sec = &mut self.extra_sections[idx];
                sec.align = sec.align.max(align.max(1));
                while !(sec.data.len() as u64).is_multiple_of(align.max(1)) {
                    sec.data.push(0);
                }
                let off = sec.data.len() as u64;
                sec.data.extend_from_slice(bytes);
                off
            },
        }
    }

    /// 当前输出缓冲的长度（`compile_function` 切换自定义节时也一致）。
    pub fn cur_len(&self) -> usize {
        self.code.len()
    }

    pub fn new_label(&mut self) -> u32 {
        let l = self.next_label;
        self.next_label += 1;
        l
    }

    pub fn bind_label(&mut self, label: u32) {
        self.label_pos.insert(label, self.code.len());
    }

    /// 删除 `[at, at+len)` 这一段已发出的指令字节，并把所有落在其后的
    /// 已记录位置（标签、重定位、跳转 fixup）向前平移。
    ///
    /// 用途：函数级尾声才知道「这个函数到底动不动 %ebx」。序言先按最保守的
    /// 形态把 `66 53`（`push %ebx`）发出去，函数体发完发现 %ebx 根本没被碰过
    /// （实测 172 个 setup 函数里 130 个如此），就把序言/尾声那一对 push/pop
    /// 删掉（每个函数 4 字节）。删除点都在函数内部（≥ `start`），所以随后的
    /// `relax_jumps(start)` 仍然成立。
    pub fn delete_code(&mut self, at: usize, len: usize) {
        self.code.drain(at..at + len);
        let end = at + len;
        for v in self.label_pos.values_mut() {
            if *v >= end {
                *v -= len;
            }
        }
        for r in self.relocations.iter_mut() {
            let off = r.offset as usize;
            if off >= end {
                r.offset = (off - len) as u64;
            }
        }
        for f in self.fixups.iter_mut() {
            if f.0 >= end {
                f.0 -= len;
            }
        }
    }

    pub fn record_fixup(&mut self, disp_pos: usize, label: u32, kind: u8) {
        self.fixups.push((disp_pos, label, kind));
    }

    /// 回填本函数（或整段代码）内的 rel32 跳转。
    ///
    /// `Result<(), ()>`：只有「全部标签已绑定 / 有目标缺失」两种结局，调用方
    /// 只判成败（失败即整函数退回 rel32 并报 E0361），不需要区分原因。
    #[allow(clippy::result_unit_err)]
    pub fn apply_fixups(&mut self) -> Result<(), ()> {
        let fixups = std::mem::take(&mut self.fixups);
        for (disp_pos, label, _kind) in fixups {
            let Some(&target) = self.label_pos.get(&label) else {
                return Err(());
            };
            let next = disp_pos + 4;
            let rel = target as i64 - next as i64;
            let rel = i32::try_from(rel).map_err(|_| ())?;
            self.code[disp_pos..disp_pos + 4].copy_from_slice(&rel.to_le_bytes());
        }
        Ok(())
    }

    pub fn align_code(&mut self, align: usize) {
        let a = align.max(1);
        while !self.code.len().is_multiple_of(a) {
            self.code.push(0x90);
        }
    }

    /// 把本函数内的跳转缩到最短形态，并删除「`jmp` 紧跟目标」的空跳。
    ///
    /// 发射时一律用最长的 rel32（`66 E9 cd` / `66 0F 8x cd`），因为反向跳转的
    /// 目标还没绑定；函数体发完、所有标签都已绑定后才可能定宽。三档形态：
    ///
    /// | 形态 | `jmp` | `jcc` |
    /// |------|-------|-------|
    /// | rel8 | `EB cb` (2) | `7x cb` (2) |
    /// | rel16 | `E9 cw` (3) | `0F 8x cw` (4) |
    /// | rel32 | `66 E9 cd` (6) | `66 0F 8x cd` (7) |
    ///
    /// `jmp` 的 rel 为 0 时整条删掉（宽度 0）：`if` / `?:` / `&&` 的汇合点大量
    /// 产生这种尾巴，一条 6 字节。
    ///
    /// 宽度变化会移动后续所有标签，所以用不动点迭代：每轮按当前宽度重算位置、
    /// 重定每条的宽度，直到不变。最后重建 `code`，并把落在 `start` 之后的
    /// 重定位/标签/asm 区域偏移重新映射。
    ///
    /// `Result<(), ()>`：与 [`Self::apply_fixups`] 同口径，调用方只判成败。
    #[allow(clippy::result_unit_err)]
    pub fn relax_jumps(&mut self, start: usize) -> Result<(), ()> {
        const MAX_ITERS: usize = 16;
        let fixups = std::mem::take(&mut self.fixups);
        if fixups.is_empty() {
            return Ok(());
        }
        // 站点：(指令起点, 标签, cc（None=jmp）, 旧长度, 当前宽度)
        struct Site {
            s: usize,
            label: u32,
            cc: Option<u8>,
            old: usize,
            w: usize,
            del: bool,
        }
        let mut sites: Vec<Site> = Vec::with_capacity(fixups.len());
        for &(disp_pos, label, kind) in &fixups {
            let form = if kind == 0 {
                disp_pos.checked_sub(2).map(|s| (s, None, 6usize))
            } else {
                disp_pos
                    .checked_sub(3)
                    .map(|s| (s, Some(kind & 0x0f), 7usize))
            };
            // 任何不自洽的站点都退回原 rel32 形态（把 fixups 还回去）。
            let Some((s, cc, old)) = form else {
                self.fixups = fixups;
                return Err(());
            };
            if s < start || disp_pos + 4 > self.code.len() || !self.label_pos.contains_key(&label) {
                self.fixups = fixups;
                return Err(());
            }
            sites.push(Site {
                s,
                label,
                cc,
                old,
                w: if cc.is_none() { 3 } else { 4 },
                del: false,
            });
        }
        sites.sort_by_key(|x| x.s);
        // 位置映射：p 之前所有站点的宽度差之和。
        let map = |sites: &[Site], p: usize| -> i64 {
            let mut d = 0i64;
            for x in sites {
                if x.s < p {
                    d += x.w as i64 - x.old as i64;
                } else {
                    break;
                }
            }
            p as i64 + d
        };
        let mut iter = 0;
        loop {
            iter += 1;
            let mut changed = false;
            for i in 0..sites.len() {
                if sites[i].del {
                    continue;
                }
                let s_new = map(&sites, sites[i].s);
                let t_old = self.label_pos[&sites[i].label];
                let t_new = map(&sites, t_old);
                // 空跳删除（只对 jmp）。
                if sites[i].cc.is_none() && t_new == s_new + sites[i].w as i64 {
                    sites[i].w = 0;
                    sites[i].del = true;
                    changed = true;
                    continue;
                }
                let rel = t_new - (s_new + sites[i].w as i64);
                let want = if (-128..=127).contains(&rel) {
                    2
                } else if (-32768..=32767).contains(&rel) {
                    if sites[i].cc.is_none() {
                        3
                    } else {
                        4
                    }
                } else if sites[i].cc.is_none() {
                    6
                } else {
                    7
                };
                if want != sites[i].w {
                    sites[i].w = want;
                    changed = true;
                }
            }
            if !changed || iter >= MAX_ITERS {
                break;
            }
        }
        // 重建 code：按站点顺序搬运非跳转字节，再写入跳转编码。
        let end = self.code.len();
        let mut out: Vec<u8> = Vec::with_capacity(end);
        out.extend_from_slice(&self.code[..start]);
        let mut cur = start;
        for x in &sites {
            out.extend_from_slice(&self.code[cur..x.s]);
            cur = x.s + x.old;
            let s_new = map(&sites, x.s);
            let t_new = map(&sites, self.label_pos[&x.label]);
            debug_assert_eq!(out.len() as i64, s_new);
            let rel = t_new - (s_new + x.w as i64);
            match (x.cc, x.w) {
                (_, 0) => {},
                (None, 2) => {
                    out.push(0xeb);
                    out.push(rel as i8 as u8);
                },
                (None, 3) => {
                    out.push(0xe9);
                    out.extend_from_slice(&(rel as i16).to_le_bytes());
                },
                (None, _) => {
                    out.push(0x66);
                    out.push(0xe9);
                    out.extend_from_slice(&(rel as i32).to_le_bytes());
                },
                (Some(cc), 2) => {
                    out.push(0x70 | (cc & 0x0f));
                    out.push(rel as i8 as u8);
                },
                (Some(cc), 4) => {
                    out.push(0x0f);
                    out.push(0x80 | (cc & 0x0f));
                    out.extend_from_slice(&(rel as i16).to_le_bytes());
                },
                (Some(cc), _) => {
                    out.push(0x66);
                    out.push(0x0f);
                    out.push(0x80 | (cc & 0x0f));
                    out.extend_from_slice(&(rel as i32).to_le_bytes());
                },
            }
        }
        out.extend_from_slice(&self.code[cur..]);
        debug_assert_eq!(out.len() as i64, map(&sites, end));
        self.code = out;
        // 把所有落在 `start` 之后的已记录位置重新映射。
        for v in self.label_pos.values_mut() {
            if *v >= start {
                *v = map(&sites, *v) as usize;
            }
        }
        for r in self.relocations.iter_mut() {
            let off = r.offset as usize;
            if off >= start {
                r.offset = map(&sites, off) as u64;
            }
        }
        for (base, _) in self.asm_passthrough_regions.iter_mut() {
            let off = *base as usize;
            if off >= start {
                *base = map(&sites, off) as u64;
            }
        }
        Ok(())
    }
}
