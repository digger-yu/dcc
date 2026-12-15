//! elf/output.rs —— 自历史完整实现（git 28a9063 单文件 Codegen）按职责簇恢复的模块。
//! 仅移动/可见性调整，不改语义（backend_refactor_plan 原则 1）。
#![allow(clippy::all)]
#![allow(unused_imports)]
use crate::ast::*;
use crate::codegen::shared::elf as shared_elf;
use crate::codegen::shared::elf::*;
use crate::codegen::shared::*;
use crate::codegen::x86_64::asm::*;
use crate::codegen::x86_64::insn::Insn;
use crate::codegen::x86_64::opcode::X86_64Opcode;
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

/// 序言后 `%r13` 与 DWARF **CFA** 的关系：CFI 定的是 `CFA = rsp + 本值`，而 `push r13`
/// 后 `r13` 就是当时的 rsp，所以 **r13 = CFA - 本值**（无 frame_pointer 16，有则 24）。
///
/// 为什么抽成一个函数：CFI 与 DWARF 的 `DW_OP_fbreg` 算的是同一个数。两处各写一份
/// `if frame_pointer {24} else {16}` 的话，改序言就只修一侧 —— 那调试器拿到的偏移会
/// 整体上跳 8 字节，而从产物上看不出来（与 那族「同一事实多套判据」同形状）。
pub(crate) fn cfa_frame_offset(frame_pointer: bool) -> u64 {
    if frame_pointer {
        24
    } else {
        16
    }
}

impl Codegen {
    /// 通用「遍历字节区间 → 按 pc 输出 GAS 行」辅助函数.
    ///
    /// 与老路径 `disassemble_range` 的差别:
    /// - 按 pc 顺序逐条调用 `disassemble_one_at` (解码单条指令);
    /// - 在每条指令**之前**插入该 pc 处的 labels / directives (与老 disassemble_range
    ///   循环语义完全一致);
    /// - 失败/越界走 `.byte` 兜底 (与老路径一致, 避免静默跳过).
    ///
    /// `bytes` / `base_offset` 与 `disassemble_range` 同语义: `bytes` 是本段的**切片**,
    /// `base_offset` 是它在 self.code 里的起点 (labels/calls/data 表的键用的是
    /// 全 self.code 的绝对偏移). 所以函数内部计算 `off = base_offset + pos as u64`.
    ///
    /// 拆分出这个 helper 的原因: output.rs / ifunc.rs / 未来 v2 渲染器都需要同一
    /// 段逻辑. 集中在一处修改, 别处只传切片.
    pub(crate) fn render_byte_range(
        bytes: &[u8],
        start: usize,
        end: usize,
        base_offset: u64,
        labels: &BTreeMap<u64, Vec<&str>>,
        directives: &BTreeMap<u64, Vec<&str>>,
        calls: &HashMap<u64, String>,
        data: &HashMap<u64, String>,
    ) -> String {
        use crate::codegen::x86_64::render_one::disassemble_one_at;
        let mut out = String::new();
        let mut pos = start;
        while pos < end && pos < bytes.len() {
            let off = base_offset + pos as u64;
            if let Some(names) = labels.get(&off) {
                for n in names {
                    out.push_str(n);
                    out.push_str(":\n");
                }
            }
            if let Some(lines) = directives.get(&off) {
                for line in lines {
                    out.push('\t');
                    out.push_str(line);
                    out.push('\n');
                }
            }
            match disassemble_one_at(bytes, pos, base_offset, calls, data, labels) {
                Some((len, text)) if len > 0 => {
                    out.push('\t');
                    out.push_str(&text);
                    out.push('\n');
                    pos += len;
                },
                _ => {
                    // `.byte` 兜底 —— 与老 disassemble_range 同语义.
                    let mut byte_strs: Vec<String> = Vec::new();
                    let mut p = pos;
                    let end_pos = (pos + 1).min(bytes.len());
                    while p < end_pos {
                        byte_strs.push(format!("0x{:02x}", bytes[p]));
                        p += 1;
                    }
                    out.push('\t');
                    out.push_str(".byte ");
                    out.push_str(&byte_strs.join(", "));
                    out.push('\n');
                    pos += 1;
                },
            }
        }
        out
    }

    pub fn build_asm_output(&self, prog: &Program) -> String {
        use crate::codegen::x86_64::render_one as tables;

        let mut out = String::new();
        out.push_str(&format!("\t.file \"{}\"\n", self.source_name));

        // Disassembly-only rendering path (legacy fallback for -S)
        use std::collections::BTreeMap;
        let labels = tables::label_map(self.labels.iter().map(|(n, o)| (o, n.as_str())));
        let directives =
            tables::directive_map(self.asm_directives_at.iter().map(|(o, l)| (o, l.as_str())));

        // 真闭环: gas_text_map 不再来自预反推. 直接由 insn_records 携带.
        // 主循环用 gas_text_by_pc = 来自 insn_records 的 gas_text, 长度也从 record 推.
        let mut gas_text_map: std::collections::HashMap<u64, String> =
            std::collections::HashMap::new();
        let mut gas_len_map: std::collections::HashMap<u64, usize> =
            std::collections::HashMap::new();
        for (pc, insn) in &self.insn_records {
            if let Some(g) = &insn.gas_text {
                // 长度: 类型化变体的字节由 op.encode() 现场算 (insn.bytes 为空);
                // Raw 变体的字节也由 encode() 返回 (Raw::bytes 存 op 内).
                let len = insn.encode_bytes().map(|b| b.len()).unwrap_or(0);
                gas_text_map.insert(*pc, g.clone());
                gas_len_map.insert(*pc, len.max(1));
            }
        }
        // 内联汇编块 (asm_insn_log) 独立于 insn_records.
        // emit_asm_instr 在发射时用 raw_with_gas 存了用户原文, 但**没有**
        // emit_insn, 所以没有进 insn_records. 必须在此单独补进 gas_text_map,
        // 否则 -S 渲染这些位置时走到 disasm 反推 (输出 "/* raw */" 或不对应原文).
        //
        // 更微妙的是: emit_asm_mov 内部对一条 mov 用了多次 emit_insn (opcode / modrm /
        // disp 各一次), 每次都单独 push 一条 (pc, Insn::raw) 到 insn_records.
        // 所以 asm_insn_log 里那条 (pc_start, rec) 覆盖了 insn_records 里连续 N 条
        // 单字节记录的**范围**. 我们把 asm_insn_log 反推成 [pc_start, pc_end) 区间,
        // 区间内的 insn_records 全部用用户原文覆盖.
        if std::env::var_os("DCC_DEBUG_GAS_FILL").is_some() {
            eprintln!("[GAS-FILL] asm_insn_log entries: {}", self.asm_insn_log.len());
        }
        // 先收集 asm_insn_log 覆盖的所有 [pc_start, pc_end) 区间, 后续反汇编回填要跳过这些 pc,
        // 否则反汇编回填会把 insn_records 里 opcode 切片的 "/* raw */" 重新覆写掉正确的 gas_text.
        let mut p11_ranges: Vec<(u64, u64)> = Vec::new();
        for i in 0..self.asm_insn_log.len() {
            let (pc, insn) = &self.asm_insn_log[i];
            let Some(g) = &insn.gas_text else { continue };
            if std::env::var_os("DCC_DEBUG_GAS_FILL").is_some() {
                eprintln!("[GAS-FILL] log[{i}] pc={pc} gas={g:?}");
            }
            // 计算本条 asm 指令覆盖的字节区间 [pc, pc_end).
            // bytes 即 Raw::bytes, 是本次 emit_asm_instr 发射的整段.
            let Some(self_bytes) = insn.encode_bytes() else {
                continue;
            };
            let pc_end = pc + self_bytes.len() as u64;
            // 区间起点直接登记.
            gas_text_map.insert(*pc, g.clone());
            gas_len_map.insert(*pc, self_bytes.len());
            // 区间内的其它 pc (opcode/modrm/disp 被 emit_insn 切成的单字节 record)
            // 全部标记为 "已被父指令覆盖", 避免渲染主循环对它们单独 disasm 出
            //  "/* raw */". 具体做法: 在 [pc+1, pc_end) 每个 pc 写一条 "" 文本,
            // 渲染主循环遇到 "" 时跳过 (见主循环代码).
            for p in (*pc + 1)..pc_end {
                gas_text_map.entry(p).or_insert_with(|| String::new());
                gas_len_map.entry(p).or_insert(1);
            }
            p11_ranges.push((*pc, pc_end));
        }
        let in_p11_range = |pc: u64| p11_ranges.iter().any(|(s, e)| pc >= *s && pc < *e);
        // 反汇编回填: 对所有「insn_records 里存在但没有 gas_text」的记录, 在渲染前
        // 一次性补 gas_text. 两级 fallback:
        //   1) 类型化变体 (Lea/AluRm/MovExt/...) → 直接调 op.render() 现场生成
        //      (已证明 render 无损).
        //   2) Raw 变体 (发射点未带 mnemonic) → 走 disassemble_one_at 反推字节.
        //
        // 目的: 让渲染主循环 100% 走 gas_text_by_pc 命中路径, 逐步下线 disasm.
        for (pc, insn) in &self.insn_records {
            if insn.gas_text.is_some() {
                continue;
            }
            // 该 pc 已有非空文本（inline asm 原文 / 已补好的指令）时不得覆盖：
            // 反推结果会把 `lock cmpxchg16b (%r12)` 这类用户原文冲掉。
            if gas_text_map.get(pc).map(|t| !t.is_empty()).unwrap_or(false) {
                continue;
            }
            // asm_insn_log 已覆盖了 [pc_start, pc_end) 区间. insn_records 里
            // 那些被切成 opcode/modrm/disp 的单字节 Raw 记录不应该再被反汇编回填处理,
            // 否则 "/* raw */" 会把用户原文覆写掉.
            if in_p11_range(*pc) {
                continue;
            }
            let bytes = match insn.encode_bytes() {
                Some(b) => b,
                None => continue,
            };
            // 第一级: op.render() (类型化变体).
            let render_text = insn.op.render();
            // `render()` 对手写 Raw（无 mnemonic）返回占位符 `/* raw */`：它不是文本，
            // 当成成功会让这条记录再也走不到下面的反汇编兜底，`-S` 里整条指令变成
            // 注释（实测 sqlite 有 986 条，包括 va_arg 的 `cmp $48,%eax`）。
            if !render_text.is_empty() && render_text != "?" && render_text != "/* raw */" {
                gas_text_map.insert(*pc, render_text.clone());
                gas_len_map.insert(*pc, bytes.len().max(1));
                continue;
            }
            // 第二级: disassemble_one_at 反推 (Raw 兜底).
            if *pc as usize + bytes.len() > self.code.len() {
                continue;
            }
            // 注意: 这里 base_offset 必须用本函数的 text_start, 否则 disasm_calls /
            // labels 用绝对地址, 而 disassemble_one_at 内部 `off = base + pos` 算出
            // off 与 disasm_calls 里存的键对不上 (差了函数 text_start 个字节).
            // 在 build_asm_output 里没有统一 base; insn_records 的 pc 就是绝对地址,
            // 所以这里传 base=0, pos=*pc as usize. 这样 off = *pc, 与 disasm_calls
            // 里存的键 (at + 1, 也是绝对地址) 匹配.
            match tables::disassemble_one_at(
                &self.code,
                *pc as usize,
                0,
                &self.disasm_calls,
                &self.disasm_data,
                &labels,
            ) {
                Some((len, text)) if len == bytes.len() => {
                    gas_text_map.insert(*pc, text);
                    gas_len_map.insert(*pc, bytes.len());
                },
                _ => {},
            }
        }

        // 常量池引用在字节里只有 disp32；`-S` 是对已编码字节的反向渲染，不知道
        // 重定位就只能印 `0(%rip)`（指向 rip+0，能汇编但语义错）或占位符
        // `<sym>(%rip)`（根本不是合法操作数）。用发射期记下的 (pc, rodata_offset)
        // 换成 `.LC<off>(%rip)`，并在下面 `.rodata` 转储里补同名标号。
        for (pc, off) in self.float_refs.iter().chain(self.x87_float_refs.iter()) {
            if let Some(t) = gas_text_map.get_mut(pc) {
                if t.contains("(%rip)") {
                    *t = rewrite_rip_operand(t, *off);
                }
            }
        }
        // 字符串字面量同理：`string_refs` 按**内容**定址，最终偏移查 `string_pool`。
        // 这里的形态是 `leaq 0, %rax`（LEA 的 rip 形式在文本里丢了），要整段重写。
        let mut string_pool_offs: Vec<u64> = Vec::new();
        for (pc, data) in self.string_refs.iter() {
            let Some(&off) = self.string_pool.get(data) else {
                continue;
            };
            string_pool_offs.push(off);
            if let Some(t) = gas_text_map.get_mut(pc) {
                if t.contains("(%rip)") {
                    *t = rewrite_rip_operand(t, off);
                } else {
                    *t = rewrite_rip_lea(t, off);
                }
            }
        }

        let mut funcs = Vec::new();
        Self::collect_all_funcs(prog, &mut funcs);
        // 嵌套函数的真源名字是 prescan 分配的唯一名 (如 `inner_parent.0`),
        // 而 collect_all_funcs 只返回原始名 `inner` —— labels / func_asm_layout
        // 都以唯一名为键, 不并入唯一名会导致嵌套函数体被静默跳过 (ELF 路径用
        // nested_funcs.keys() 枚举, 不踩这个坑). 与 elf/symbols.rs:106 对齐.
        for nested_name in self.nested_funcs.keys() {
            if !funcs.iter().any(|n| n == nested_name) {
                funcs.push(nested_name.clone());
            }
        }
        funcs.sort_by_key(|name| self.labels.get(name).copied().unwrap_or(u64::MAX));

        let mut sections: Vec<String> = vec![".text".to_string()];
        for name in &funcs {
            if let Some(layout) = self.func_asm_layout.get(name) {
                if layout.section != ".text" && !sections.contains(&layout.section) {
                    sections.push(layout.section.clone());
                }
            }
        }

        for sec_name in &sections {
            if sec_name == ".text" {
                out.push_str("\t.text\n.Ldcc_text:\n");
            } else {
                let flags = self.gas_section_flags(sec_name);
                out.push_str(&format!("\t.section {sec_name},\"{flags}\"\n"));
            }

            if sec_name == ".text" {
                let custom_starts: std::collections::HashSet<u64> = self
                    .func_asm_layout
                    .values()
                    .filter(|l| l.section != ".text")
                    .map(|l| l.text_start)
                    .collect();
                let prologue_labels: BTreeMap<u64, Vec<&str>> = labels
                    .iter()
                    .filter(|(off, _)| !custom_starts.contains(off))
                    .map(|(off, names)| (*off, names.clone()))
                    .collect();
                let first_text = funcs
                    .iter()
                    .filter_map(|n| self.func_asm_layout.get(n))
                    .filter(|l| l.section == ".text")
                    .map(|l| l.text_start)
                    .min()
                    .unwrap_or(self.code.len() as u64);
                if first_text > 0 {
                    out.push_str(&Self::render_byte_range(
                        &self.code,
                        0,
                        first_text as usize,
                        0,
                        &prologue_labels,
                        &directives,
                        &self.disasm_calls,
                        &self.disasm_data,
                    ));
                }
            }

            for name in &funcs {
                let layout = match self.func_asm_layout.get(name) {
                    Some(l) => l,
                    None => continue,
                };
                if layout.section != *sec_name {
                    continue;
                }
                let is_static = prog
                    .decls
                    .iter()
                    .any(|d| matches!(d, Decl::Func(f) if f.name.name == *name && f.is_static));
                let is_ifunc = prog.decls.iter().any(|d| {
                    matches!(d, Decl::Func(f) if f.name.name == *name
                            && (f.ifunc_resolver.is_some() || !f.target_clones.is_empty()))
                });
                if !is_static {
                    out.push_str(&format!("\t.globl {name}\n"));
                }
                let sym_type = if is_ifunc {
                    "@gnu_indirect_function"
                } else {
                    "@function"
                };
                out.push_str(&format!("\t.type {name}, {}\n", sym_type));
                if self.emit_cfi {
                    out.push_str("\t.cfi_startproc\n");
                }
                // 透传区域: 这些行 dcc 编不出来, 因此**没有字节**、只有文本。
                // 它们必须按记录时的 pc 插回渲染流 —— 否则 `-c` 降级成 `-S` 后
                // 会静默丢掉整条内联汇编 (正是本方案要消灭的缺陷)。
                let mut regions: Vec<(usize, &Vec<String>)> = self
                    .asm_passthrough_regions
                    .iter()
                    .filter_map(|(pc, lines)| {
                        let off = (*pc).checked_sub(layout.text_start)? as usize;
                        (off <= layout.bytes.len()).then_some((off, lines))
                    })
                    .collect();
                regions.sort_by_key(|(off, _)| *off);

                // 真闭环: 主循环改为「先按 insn_records 走」.
                //
                // 思路: insn_records 是发射时记录的 (pc, Insn) 完整清单, 每条 Insn
                // 带 gas_text 与原始字节 (Raw::bytes). 渲染时:
                //   1. 按 pc 顺序遍历本函数区间内的 insn_records;
                //   2. 对每条记录, 若有 gas_text, 直接输出 (字节长度由 Raw::bytes 给,
                //      与发射时一致; patch_callee_saves 只会在「未使用寄存器」时把 mov→nop,
                //      那条 mov 的 gas_text 我们在 helper 里没填 (fallback), 会走 disasm
                //      路径; 若填了 gas_text 而它恰好被 patch 成 nop, 我们需要
                //      检查 code[p] 首字节是否 0x90 且整条被 nop 填充, 若是则改写为 nop).
                //   3. 若没有 gas_text, 走 disassemble_one_at 拿 (len, text) —— 与老行为
                //      完全一致.
                //   4. insn_records 之间的 gap (对齐 nop/padding) 也走 disasm.
                //
                // 字节快照不受影响: 我们只改 -S 文本生成, 不改 self.code.
                let base = layout.text_start;
                let end_abs = base + layout.bytes.len() as u64;
                // 先收集本函数区间内的 (pc, insn) 并按 pc 排序 (理论上已经有序, 但防御).
                let mut recs: Vec<(u64, &Insn)> = self
                    .insn_records
                    .iter()
                    .filter(|(pc, _)| *pc >= base && *pc < end_abs)
                    .map(|(pc, insn)| (*pc, insn))
                    .collect();
                recs.sort_by_key(|(pc, _)| *pc);

                // 真闭环: gas_text_by_pc 来自 pre-built gas_text_map
                // (渲染前一次性反推好). 关键: gas_text_map 的 key 是**整条指令的
                // 起始 pc** (扫描 code 时逐指令前进得到), 不是单字节 record 的 pc.
                // 所以 gas_text_by_pc 要**直接**从 gas_text_map 复制本函数区间内的条目,
                // 不能按 insn_records 过滤 —— 否则只有 record 起点命中, 中段字节全部 fallback.
                let func_start_abs = base;
                let func_end_abs = base + layout.bytes.len() as u64;
                let mut gas_text_by_pc: std::collections::HashMap<u64, &str> =
                    std::collections::HashMap::new();
                for (pc, g) in &gas_text_map {
                    if *pc >= func_start_abs && *pc < func_end_abs {
                        gas_text_by_pc.insert(*pc, g.as_str());
                    }
                }
                // 合并 record 自带的 gas_text (若有).
                for (pc, insn) in &recs {
                    if let Some(g) = &insn.gas_text {
                        gas_text_by_pc.entry(*pc).or_insert(g.as_str());
                    }
                }
                use crate::codegen::x86_64::render_one::disassemble_one_at;
                let disasm_one = |pos: usize, out: &mut String| -> usize {
                    match disassemble_one_at(
                        &layout.bytes,
                        pos,
                        base,
                        &self.disasm_calls,
                        &self.disasm_data,
                        &labels,
                    ) {
                        Some((len, text)) if len > 0 => {
                            out.push('\t');
                            out.push_str(&text);
                            out.push('\n');
                            len
                        },
                        _ => {
                            // .byte 兜底.
                            let mut byte_strs: Vec<String> = Vec::new();
                            for p in pos..(pos + 1).min(layout.bytes.len()) {
                                byte_strs.push(format!("0x{:02x}", layout.bytes[p]));
                            }
                            out.push('\t');
                            out.push_str(".byte ");
                            out.push_str(&byte_strs.join(", "));
                            out.push('\n');
                            1
                        },
                    }
                };

                let dis = |from: usize, to: usize, out: &mut String| {
                    let mut pos = from;
                    while pos < to && pos < layout.bytes.len() {
                        let off_abs = base + pos as u64;
                        // 1) labels/directives 前置.
                        if let Some(names) = labels.get(&off_abs) {
                            for n in names {
                                out.push_str(n);
                                out.push_str(":\n");
                            }
                        }
                        if let Some(lines) = directives.get(&off_abs) {
                            for line in lines {
                                out.push('\t');
                                out.push_str(line);
                                out.push('\n');
                            }
                        }
                        // 2) 主路径: gas_text_by_pc 命中. 若被 patch_callee_saves 改成全 nop,
                        //    则不能用 gas_text (语义已变). patch_callee_saves 把 3 字节 mov
                        //    改成 4 个 0x90. 此时该指令的 gas_text 是原 mov 的文本, 不能用.
                        //    判定: 若 gas_text 对应的 disasm 长度 (gas_len_map) 与 code 中
                        //    实际的 nop 序列长度不一致, 说明被 patch 过. 简单做法: 直接用
                        //    gas_text, 因为 disasm_one 已经把 nop 解码为 "nop", 我们这里
                        //    也用 gas_text 对应的 "mov %rsp,%r13" 会失真. 所以跳过:
                        //    首字节 0x90 且 gas_text 不是 "nop" 开头 → 跳过.
                        let first_byte_is_nop = layout.bytes[pos] == 0x90;
                        let gas_is_nop = gas_text_by_pc
                            .get(&off_abs)
                            .map(|g| g.starts_with("nop"))
                            .unwrap_or(false);
                        if let Some(g) = gas_text_by_pc.get(&off_abs) {
                            // 若首字节是 nop 但 gas_text 不是 nop (说明被 patch 过), 跳过.
                            // 若首字节是 nop 且 gas_text 也是 nop, 用 gas_text (虽然 disasm
                            // 已经给出了正确文本, 但我们这里直接用 gas_text 也一样).
                            let skip = first_byte_is_nop && !gas_is_nop;
                            // 空 gas_text 是 asm_insn_log 区间内的占位符
                            // (opcode/modrm/disp 被切成的中间字节), 不输出用户原文,
                            // 落到 fallback disasm_one 由反推结果接管 (通常就是 "nop" /
                            // 续接字节), 长度由 disasm 自行解码.
                            let empty = g.is_empty();
                            if !skip && !empty {
                                let len = gas_len_map.get(&off_abs).copied().unwrap_or(1).max(1);
                                out.push('\t');
                                out.push_str(g);
                                out.push('\n');
                                pos += len;
                                continue;
                            }
                            // skip / empty: 落到下面的 disasm_one 路径, 由反推负责输出和 pos 前进.
                        }
                        // 3) fallback: 无 gas_text 或被 patch 成 nop, 走 disasm_one 输出.
                        let mut fb_out = String::new();
                        let len = disasm_one(pos, &mut fb_out);
                        out.push_str(&fb_out);
                        pos += len;
                    }
                };

                let mut cursor = 0usize;
                for (off, lines) in &regions {
                    if *off > cursor {
                        dis(cursor, *off, &mut out);
                        cursor = *off;
                    }
                    for l in lines.iter() {
                        out.push_str(&format!("\t{l}\n"));
                    }
                    // passthrough 不占字节, cursor 不动。
                }
                if cursor < layout.bytes.len() {
                    dis(cursor, layout.bytes.len(), &mut out);
                }
                if self.emit_cfi {
                    out.push_str("\t.cfi_endproc\n");
                }
                out.push_str(&format!("\t.size {name}, .-{name}\n"));
            }
        }

        // __attribute__((alias)): emit .set directives for alias symbols
        for decl in &prog.decls {
            match decl {
                Decl::Func(f) => {
                    if let Some(ref alias_target) = f.alias_name {
                        out.push_str(&format!("\t.globl {}\n", f.name.name));
                        out.push_str(&format!("\t.set {}, {}\n", f.name.name, alias_target));
                    }
                },
                Decl::Var(v) => {
                    if let Some(ref alias_target) = v.alias_name {
                        out.push_str(&format!("\t.globl {}\n", v.name.name));
                        out.push_str(&format!("\t.set {}, {}\n", v.name.name, alias_target));
                    }
                },
                _ => {},
            }
        }

        // __attribute__((target_clones(...))): IFUNC 基名 = 它自己的 resolver
        //
        // 旧行为：给每个变体发一条 `.set <variant>, <base>`（因为它们本来就是基名的
        // 别名）。新行为下变体各自有真实函数体（由上面的 `funcs` 循环渲染），基名反而
        // **没有体** —— 它的值是 `ifunc::emit_resolver_body` 合成的 `<base>.resolver`。
        // 与 `.o` 侧 `elf/rel_symbols.rs` 的 `ifunc_defs` 那一段同一个口径。
        for decl in &prog.decls {
            if let Decl::Func(f) = decl {
                if f.target_clones.is_empty() || f.body.is_some() {
                    continue;
                }
                let base = self.resolve_asm_label(&f.name.name).to_string();
                let resolver = ifunc::resolver_sym(&base);
                if !self.labels.contains_key(&resolver) {
                    continue; // 合成没跑（报错提前终止），不发指向不存在符号的 .set
                }
                if !f.is_static {
                    out.push_str(&format!("\t.globl {base}\n"));
                } else if f.is_weak {
                    out.push_str(&format!("\t.weak {base}\n"));
                }
                out.push_str(&format!("\t.set {base}, {resolver}\n"));
                out.push_str(&format!("\t.type {base}, @gnu_indirect_function\n"));
            }
        }

        // `__attribute__((ifunc("r")))`：同形，值指向声明里那个 resolver。
        for decl in &prog.decls {
            let Decl::Func(f) = decl else { continue };
            let Some(resolver) = f.ifunc_resolver.clone() else {
                continue;
            };
            if f.body.is_some() || !f.target_clones.is_empty() {
                continue; // 有体形状由上面的函数体循环负责；target_clones 已有自家用法
            }
            let base = self.resolve_asm_label(&f.name.name).to_string();
            let r = self.resolve_asm_label(&resolver).to_string();
            if !self.labels.contains_key(&r) {
                continue; // 不指不存在符号（rel_symbols 那边已逐条报诊）
            }
            if !f.is_static {
                out.push_str(&format!("\t.globl {base}\n"));
            }
            out.push_str(&format!("\t.set {base}, {r}\n"));
            out.push_str(&format!("\t.type {base}, @gnu_indirect_function\n"));
        }

        // .rodata section: floating-point literals and string constants
        if !self.rodata.is_empty() {
            out.push_str("\t.section .rodata\n.Ldcc_rodata:\n");
            // 被引用到的常量池偏移必须有标号，否则上面的 `.LC<off>(%rip)` 是未定义符号。
            let mut pool: std::collections::BTreeSet<u64> = std::collections::BTreeSet::new();
            for (_, off) in self.float_refs.iter().chain(self.x87_float_refs.iter()) {
                if (*off as usize) < self.rodata.len() {
                    pool.insert(*off);
                }
            }
            for off in &string_pool_offs {
                if (*off as usize) < self.rodata.len() {
                    pool.insert(*off);
                }
            }
            let mut i = 0usize;
            while i < self.rodata.len() {
                if pool.contains(&(i as u64)) {
                    out.push_str(&format!(".LC{i}:\n"));
                }
                // 标号必须落在它自己的字节上：池偏移不一定是 8 的倍数（如 4、31），
                // 按 8 切块会跳过它们。遇到块内的下一个标号就提前收口。
                let mut end = (i + 8).min(self.rodata.len());
                for p in pool.range((i as u64 + 1)..) {
                    if (*p as usize) < end {
                        end = *p as usize;
                    }
                    break;
                }
                let bytes: Vec<String> = self.rodata[i..end]
                    .iter()
                    .map(|b| format!("0x{:02x}", b))
                    .collect();
                out.push_str(&format!("\t.byte {}\n", bytes.join(", ")));
                i = end;
            }
        }

        // `.data` / `.bss` / TLS：`-c` 由 ELF writer 打包，`-S` 过去完全不写这两个节，
        // 于是整 TU（含全局变量）的 `.s` 能汇编、不能链接（`undefined reference to
        // sqlite3Stat` 一类）。这里按 ELF 符号表的节号（3=.data, 4=.bss, 5=.tdata,
        // 6=.tbss）把节内容按**精确偏移**展开成标号 + 字节，偏移由对象布局决定，
        // 所以不需要逐个符号猜对齐。
        // `.data` / `.bss` / TLS：`-c` 由 ELF writer 打包，`-S` 过去完全不写这些节，
        // 于是整 TU（含全局变量）的 `.s` 能汇编、不能链接（`undefined reference to
        // sqlite3Stat` 一类）。按符号表节号（3=.data, 4=.bss, 5=.tdata, 6=.tbss）
        // 把节内容按**精确偏移**展开成标号 + 字节，偏移由对象布局决定，不需要逐个
        // 符号猜对齐。TLS 两节用 GAS 的 `.section` 形态。
        let mut idx_name: std::collections::HashMap<u32, &str> = std::collections::HashMap::new();
        for (name, idx) in &self.sym_index {
            idx_name.insert(*idx, name.as_str());
        }
        render_data_section(
            &mut out,
            ".data",
            3,
            &self.symbols,
            &self.data_section,
            self.data_align,
            &self.data_relocations,
            &idx_name,
            &labels,
        );
        render_data_section(
            &mut out,
            ".bss",
            4,
            &self.symbols,
            &[],
            self.bss_align,
            &[],
            &idx_name,
            &labels,
        );
        render_data_section(
            &mut out,
            ".tdata",
            5,
            &self.symbols,
            &self.tdata_section,
            self.data_align,
            &[],
            &idx_name,
            &labels,
        );
        render_data_section(
            &mut out,
            ".tbss",
            6,
            &self.symbols,
            &[],
            self.bss_align,
            &[],
            &idx_name,
            &labels,
        );

        // 合成体（`__dcc_cpu_indicator_init` / `<f>.resolver`）：与上面事件路径同一个
        // 口径。它们不在 `prog.decls` 里，`collect_all_funcs` 看不到；不渲染的话
        // `-S` 出来的 `.set compute, compute.resolver` 会指向一个汇编器里不存在
        // 符号（实测：`as /tmp/tc.s` rc=0 但 `compute.resolver` 变成 UND）。
        out.push_str(&self.render_ifunc_synth_asm());

        // 临时统计: DCC_GAS_STATS=1 时打印发射点 top 50 与全局 hit rate.
        if std::env::var_os("DCC_GAS_STATS").is_some() {
            let mut v: Vec<(&String, &usize)> = self.emit_insn_stats.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            eprintln!("=== EMIT-TOP {} entries ===", v.len());
            for (k, n) in v.iter().take(50) {
                eprintln!("  {n:5}  {k}");
            }
            let total: usize = self.emit_insn_gas_hits.values().sum();
            let with_gas = self.emit_insn_gas_hits.get(&true).copied().unwrap_or(0);
            eprintln!(
                "=== EMIT-TOTAL total={total} has_gas={with_gas} ({:.1}%) ===",
                if total > 0 {
                    with_gas as f64 / total as f64 * 100.0
                } else {
                    0.0
                }
            );
        }

        out
    }
    pub fn build_cfi_ops(&self) -> Vec<u8> {
        // uleb128 编码 (借用 debug::write_uleb128 但不导出, 这里 inline)
        fn enc_uleb128(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                out.push(b);
                if v == 0 {
                    break;
                }
            }
        }
        let mut ops = Vec::new();
        // CFA = rsp + 16 (无 frame_pointer) / rsp + 24 (有 frame_pointer)
        let cfa_off: u32 =
            crate::codegen::x86_64::elf::output::cfa_frame_offset(self.target.frame_pointer) as u32;
        // DW_CFA_def_cfa (0x0c) uleb128(rsp=7) uleb128(offset)
        ops.push(0x0c);
        enc_uleb128(&mut ops, 7);
        enc_uleb128(&mut ops, cfa_off as u64);
        // r13 (reg 13) saved at CFA-16 -> factor 2
        ops.push(0x80 | 13);
        enc_uleb128(&mut ops, 2);
        // %rip (reg 16) saved at CFA-8 -> factor 1
        ops.push(0x80 | 16);
        enc_uleb128(&mut ops, 1);
        // rbp (reg 6) saved at CFA-24 -> factor 3, only with frame_pointer
        if self.target.frame_pointer {
            ops.push(0x80 | 6);
            enc_uleb128(&mut ops, 3);
        }
        ops
    }
    pub(crate) fn emit_instrument_func_enter(&mut self) {
        // 获取当前函数地址 (lea rdi, [rip+0])
        // 实际地址需要回补到函数起始位置
        let lea_pos = self.pos();
        self.emit_insn(&Insn::raw_bytes(&[0x48, 0x8D, 0x3D, 0x00, 0x00, 0x00, 0x00])); // lea rdi, [rip+disp32]
                                                                                       // LEA 是直接 RIP-relative 寻址, 用 PC32 重定位
        self.pending_func_addr_rels
            .push((lea_pos + 3, self.current_func_name.clone(), true));

        // 获取调用者地址: 返回地址在 [r13+8]
        // (call 压入返回地址 → push r13 后 r13 指向 saved r13 →
        //  返回地址就在 r13+8, 无论中间 sub rsp 多少都不变)
        self.emit_insn(&Insn::mov_rm_mem(
            true,
            crate::codegen::shared::asm_operand::Width::B64,
            6,
            13,
            8,
        )); // mov rsi, [r13+8]

        // call __cyg_profile_func_enter
        self.call_label("__cyg_profile_func_enter");
    }
    pub(crate) fn emit_instrument_func_exit(&mut self) {
        // 获取当前函数地址 (lea rdi, [rip+0])
        let lea_pos = self.pos();
        self.emit_insn(&Insn::raw_bytes(&[0x48, 0x8D, 0x3D, 0x00, 0x00, 0x00, 0x00])); // lea rdi, [rip+disp32]
                                                                                       // LEA 是直接 RIP-relative 寻址, 用 PC32 重定位
        self.pending_func_addr_rels
            .push((lea_pos + 3, self.current_func_name.clone(), true));

        // 获取调用者地址: 返回地址在 [r13+8]
        self.emit_insn(&Insn::mov_rm_mem(
            true,
            crate::codegen::shared::asm_operand::Width::B64,
            6,
            13,
            8,
        )); // mov rsi, [r13+8]

        // call __cyg_profile_func_exit
        self.call_label("__cyg_profile_func_exit");
    }
    pub(crate) fn emit_mcount_loc_entry(&mut self, call_pc: u64, _func_name: &str) {
        // Record the position; actual section data and relocation
        // are emitted during ELF finalization.
        self.mcount_loc_entries.push(call_pc);
    }
    /// 把一条指令编进**非可执行** pushsection。
    ///
    /// 完全复用可执行 pushsection 那套机制，而不另写一套坐标算式：
    /// `open_exec_pushsection` → 照常 `emit_asm_line`（写进 `self.code`，.text 坐标）
    /// → `close_exec_pushsection` 把这段整块按节对齐追到目标节尾部、在 `.text` 里留下洞
    /// 并登记 `pushsection_code_ranges`。于是重定位搬迁、标号坐标、对齐都与
    /// `.altinstr_replacement` 走同一条路（`close` 对 size==0 的区间本来就会早退，
    /// 所以「这一行其实没产生字节」也不会留出一个空洞）。
    ///
    /// 逐条 open/close 是故意的：中间出现的标号行走上面的数据分支，它按
    /// `data.len()` 登记坐标；而 `close` 已经把刚才那段字节追进去了，两边自然对得上。
    fn encode_insn_into_data_pushsection(
        &mut self,
        trimmed: &str,
        sec_idx: usize,
        locals: &AsmLocalLabels,
        line_idx: usize,
    ) {
        let subbed = locals.substitute(trimmed, line_idx);
        self.current_asm_line = line_idx + 1;
        self.open_exec_pushsection(sec_idx);
        self.emit_asm_line(&subbed);
        self.close_exec_pushsection();
    }

    pub(crate) fn emit_pushsection_data(
        &mut self,
        trimmed: &str,
        sec_idx: usize,
        locals: &AsmLocalLabels,
        line_idx: usize,
        numeric_label_map: &std::collections::HashMap<String, String>,
    ) {
        // 标签定义 (N: 或 name:)
        if let Some(rest) = trimmed.strip_suffix(':') {
            let label = rest.trim();
            // 数字局部标签（`912:`）不在这里按原文登记：调用方已经用
            // `locals.name_at(i)` 给出唯一内部名（`.Lasm_local_<scope>_912_<n>`），
            // 而 `.long 912b - .` 这类引用也只查 `locals` / `numeric_label_map`，
            // 从不查裸数字键。多出来的 `labels["912"]` 是一份无引用的别名，
            // 并且会在函数级并行合并时与另一个函数的同名数字标签撞车（E1101）。
            let is_numeric_local = !label.is_empty() && label.chars().all(|c| c.is_ascii_digit());
            if !label.is_empty() && !Self::is_asm_directive(label) && !is_numeric_local {
                self.label(label);
                // 非执行 pushsection: label 位置不在 self.code 而在自定义节数据内.
                // 显式记录 (sec_idx, sec 内偏移) 供 symtab 构建阶段把 label 编码为
                // STT_SECTION + offset 本地符号. 可执行 pushsection 已经由
                // pushsection_code_ranges 反查, 无需额外登记.
                let is_exec = self.extra_sections[sec_idx].flags & shared_elf::SHF_EXECINSTR != 0;
                if !is_exec {
                    let sec_off = self.extra_sections[sec_idx].data.len() as u64;
                    self.pushsection_label_offsets
                        .insert(label.to_string(), (sec_idx, sec_off));
                }
            }
            return;
        }
        if !trimmed.starts_with('.') {
            // **数据节里出现一条真指令**：GAS 把它的字节发进那个节，而这里以前直接 `return`
            // —— 静默丢弃。代价不是「少几个字节」而是**整段代码不存在**：实测四族都是
            // 「运行时 memcpy 模板」用的代码，标号还在、链接与 objtool 都不报错，但模板是空壳：
            //   * `arch/x86/kernel/callthunks.c:67-73` `skl_call_thunk_template:` + INCREMENT_CALL_DEPTH
            //   * `arch/x86/kernel/kprobes/opt.c:105` `optprobe_template_entry:` + 一整套 pushq/mov
            //   * `arch/x86/kernel/uprobes.c:321,883` `uretprobe_trampoline_entry` / `uprobe_trampoline_entry`
            //   * `arch/x86/kernel/alternative.c:1371,1400,1442` FINEIBT 的 preamble / caller 模板
            // 丢掉字节后 `end - start` 算成 0（实测 `skl_call_thunk_tail` 与 `_template` 在旧产物
            // 里都是偏移 0，`.rodata` 副本节 0 字节），于是 `SKL_TMPL_SIZE`/`TPARG_SIZE` 一类全错。
            self.encode_insn_into_data_pushsection(trimmed, sec_idx, locals, line_idx);
            return;
        }
        let parts: Vec<&str> = trimmed.splitn(2, char::is_whitespace).collect();
        let directive = parts[0];
        let args_str = if parts.len() > 1 { parts[1].trim() } else { "" };
        // 「两个标号之间到底多少字节」这类差值必须按标号的**真身所在节**结算：
        // `.byte 773b-771b` 两个端点都在 `.text`（扣掉可执行 pushsection 留在 `.text` 的
        // 洞），`.byte 775f-774f` 两个端点都在 `.altinstr_replacement`（用搬迁后的节内
        // 偏移）。`asm_label_coords` 一次把两种坐标折成同一张表。
        // 这里**不再**预先构造「全量标号坐标表」：唯一需要它的分支（`a - b` 两个标号
        // 求差）已经改成一律延后结算，见 `parse_asm_data_expr` 里的注释。旧写法
        // `let labels_adj = self.asm_label_coords();` 是**逐行**执行的，4 万节的
        // `.vmlinux.export.o` 因此卡 20 分钟。
        match directive {
            // 数据 pushsection 里的 `.globl` / `.global`：名字必须进 `global_asm_exports`，
            // 否则 ELF 建表侧根本不知道要给下面那条标号发一条**定义**符号。实测
            // `arch/x86/kernel/callthunks.c:65-74`（`asm(".pushsection .rodata\n.global
            // skl_call_thunk_template\nskl_call_thunk_template: …")`）以前只剩一条永远无定义的
            // `UND skl_call_thunk_template`，链接期就是 `undefined reference`（全树 4 处，
            // 同形状 `int3_selftest_asm` 3 处）。以前这一支根本进不到下面（本函数开头只处理
            // 以 `:` 结尾的标号，其余指令交给下面的 `match`，而 `.global` 不在任何臂里 ⇒
            // 被吞）。`asm/directive_emit.rs` 里同名的那条只覆盖**不切节**的那条路，两边都得有。
            ".globl" | ".global" => {
                if let Some(sym) = args_str.split_whitespace().next() {
                    self.global_asm_exports.insert(Self::asm_symbol_name(sym));
                }
            },
            ".byte" => {
                for expr in Self::split_asm_args(args_str) {
                    let (val, sym, deferred) =
                        Self::parse_asm_data_expr(expr.trim(), locals, line_idx, numeric_label_map);
                    if let Some((left_label, right_label)) = deferred {
                        let data_offset = self.extra_sections[sec_idx].data.len();
                        self.deferred_pushsection_fixups
                            .push(DeferredPushsectionFixup {
                                sec_idx,
                                data_offset,
                                left_label,
                                right_label,
                                byte_size: 1,
                            });
                    } else if let Some((sym_name, rel_type, addend)) = sym {
                        let off = self.extra_sections[sec_idx].data.len() as u64;
                        self.pending_custom_sec_rels.push(CustomSecRel {
                            sec_idx,
                            offset: off,
                            symbol: sym_name,
                            rel_type,
                            addend,
                        });
                    }
                    self.extra_sections[sec_idx].data.push(val as u8);
                }
            },
            ".short" | ".word" | ".2byte" => {
                for expr in Self::split_asm_args(args_str) {
                    let (val, sym, deferred) =
                        Self::parse_asm_data_expr(expr.trim(), locals, line_idx, numeric_label_map);
                    if let Some((left_label, right_label)) = deferred {
                        let data_offset = self.extra_sections[sec_idx].data.len();
                        self.deferred_pushsection_fixups
                            .push(DeferredPushsectionFixup {
                                sec_idx,
                                data_offset,
                                left_label,
                                right_label,
                                byte_size: 2,
                            });
                    } else if let Some((sym_name, rel_type, addend)) = sym {
                        let off = self.extra_sections[sec_idx].data.len() as u64;
                        self.pending_custom_sec_rels.push(CustomSecRel {
                            sec_idx,
                            offset: off,
                            symbol: sym_name,
                            rel_type,
                            addend,
                        });
                    }
                    self.extra_sections[sec_idx]
                        .data
                        .extend_from_slice(&(val as u16).to_le_bytes());
                }
            },
            ".int" | ".long" | ".4byte" => {
                for expr in Self::split_asm_args(args_str) {
                    let (val, sym, deferred) =
                        Self::parse_asm_data_expr(expr.trim(), locals, line_idx, numeric_label_map);
                    if let Some((left_label, right_label)) = deferred {
                        let data_offset = self.extra_sections[sec_idx].data.len();
                        self.deferred_pushsection_fixups
                            .push(DeferredPushsectionFixup {
                                sec_idx,
                                data_offset,
                                left_label,
                                right_label,
                                byte_size: 4,
                            });
                    } else if let Some((sym_name, rel_type, addend)) = sym {
                        let off = self.extra_sections[sec_idx].data.len() as u64;
                        self.pending_custom_sec_rels.push(CustomSecRel {
                            sec_idx,
                            offset: off,
                            symbol: sym_name,
                            rel_type,
                            addend,
                        });
                    }
                    self.extra_sections[sec_idx]
                        .data
                        .extend_from_slice(&(val as u32).to_le_bytes());
                }
            },
            ".quad" | ".8byte" => {
                for expr in Self::split_asm_args(args_str) {
                    let (val, sym, deferred) =
                        Self::parse_asm_data_expr(expr.trim(), locals, line_idx, numeric_label_map);
                    if let Some((left_label, right_label)) = deferred {
                        // `.quad a - b`：两个标号都在本 TU 内时求差是**绝对值**，不产生
                        // 重定位。旧写法把 deferred 丢掉，于是这类条目静默写成 0（GAS
                        // 会算出差值），现在还它一个 8 字节延迟结算。
                        let data_offset = self.extra_sections[sec_idx].data.len();
                        self.deferred_pushsection_fixups
                            .push(DeferredPushsectionFixup {
                                sec_idx,
                                data_offset,
                                left_label,
                                right_label,
                                byte_size: 8,
                            });
                    }
                    if let Some((sym_name, _rel_type, addend)) = sym {
                        let off = self.extra_sections[sec_idx].data.len() as u64;
                        // 字段宽 8 字节时不能沿用 `parse_asm_data_expr` 回的形状：它只看
                        // 表达式、不看宽度，`X - .` 和 `X + N` 都回 PC32。GAS 的口径是：
                        // 带当前地址项的 `.quad X - .` 发 **R_X86_64_PC64**，纯 `X + N` 才是
                        // 绝对的 R_X86_64_64。实测内核 `JUMP_TABLE_ENTRY` 的
                        // `.quad key - .` 被发成 R_X86_64_64，`jump_entry.key` 里存的就不再是
                        // 「key 相对本条表项」的偏移，运行期 jump_label 会把 static_key 指针
                        // 算到别处去（切换静态键时砸错地址）。
                        let rel_type = if Self::asm_expr_has_current_addr(expr.trim()) {
                            shared_elf::R_X86_64_PC64
                        } else {
                            shared_elf::R_X86_64_64
                        };
                        self.pending_custom_sec_rels.push(CustomSecRel {
                            sec_idx,
                            offset: off,
                            symbol: sym_name,
                            rel_type,
                            addend,
                        });
                    }
                    self.extra_sections[sec_idx]
                        .data
                        .extend_from_slice(&(val as u64).to_le_bytes());
                }
            },
            ".asciz" | ".string" => {
                let s = Self::parse_asm_quoted_string(args_str);
                self.extra_sections[sec_idx]
                    .data
                    .extend_from_slice(s.as_bytes());
                self.extra_sections[sec_idx].data.push(0);
            },
            ".ascii" => {
                let s = Self::parse_asm_quoted_string(args_str);
                self.extra_sections[sec_idx]
                    .data
                    .extend_from_slice(s.as_bytes());
            },
            // On x86/x86_64, GAS .align uses power-of-2 alignment
            // (.align N means align to 2^N bytes), while .balign uses
            // byte alignment (.balign N means align to N bytes).
            // Only update section alignment for non-merge sections;
            // merge sections (SHF_MERGE) must keep alignment consistent
            // with entsize (e.g. __ex_table entsize=12).
            ".align" => {
                if let Ok(p) = args_str
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .parse::<u32>()
                {
                    let a = 1usize << p;
                    if a > 0 {
                        let len = self.extra_sections[sec_idx].data.len();
                        let aligned = (len + a - 1) & !(a - 1);
                        self.pad_custom_section_to(sec_idx, aligned);
                        if self.extra_sections[sec_idx].flags & shared_elf::SHF_MERGE == 0
                            && (self.extra_sections[sec_idx].align as usize) < a
                        {
                            self.extra_sections[sec_idx].align = a as u64;
                        }
                    }
                }
            },
            ".balign" => {
                if let Ok(a) = args_str
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .parse::<usize>()
                {
                    if a > 0 {
                        let len = self.extra_sections[sec_idx].data.len();
                        let aligned = (len + a - 1) & !(a - 1);
                        self.pad_custom_section_to(sec_idx, aligned);
                        if self.extra_sections[sec_idx].flags & shared_elf::SHF_MERGE == 0 {
                            let align_po2 = a.next_power_of_two();
                            if (self.extra_sections[sec_idx].align as usize) < align_po2 {
                                self.extra_sections[sec_idx].align = align_po2 as u64;
                            }
                        }
                    }
                }
            },
            ".p2align" => {
                if let Ok(p) = args_str
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .parse::<u32>()
                {
                    let a = 1usize << p;
                    let len = self.extra_sections[sec_idx].data.len();
                    let aligned = (len + a - 1) & !(a - 1);
                    self.pad_custom_section_to(sec_idx, aligned);
                    if self.extra_sections[sec_idx].flags & shared_elf::SHF_MERGE == 0
                        && (self.extra_sections[sec_idx].align as usize) < a
                    {
                        self.extra_sections[sec_idx].align = a as u64;
                    }
                }
            },
            ".zero" => {
                if let Ok(n) = args_str.trim().parse::<usize>() {
                    let cur_len = self.extra_sections[sec_idx].data.len();
                    self.extra_sections[sec_idx].data.resize(cur_len + n, 0);
                }
            },
            _ => {}, // 未知指令，静默跳过
        }
    }
    pub(crate) fn ensure_custom_section(
        &mut self,
        name: &str,
        is_exec: bool,
        is_writable: bool,
    ) -> usize {
        // Auto-detect SHF_MERGE/SHF_STRINGS from section name patterns
        let is_merge = name.contains(".rodata.str")
            || name.contains(".merge")
            || name.starts_with(".gnu.debuglto");
        let is_strings = name.contains(".rodata.str") || name.contains(".str");
        let idx = self.ensure_custom_section_with_flags(
            name,
            is_exec,
            is_writable,
            is_merge,
            is_strings,
            if is_strings { 1 } else { 0 },
        );
        // 本入口只给 **C 侧** `__attribute__((section))` 与 `.init_array` 那一族用：它们的
        // 内容是编译器自己写的定长记录（8 字节函数指针数组），gcc 靠内容里的 `.align 8`
        // 抬对齐，dcc 没有那条伪指令，所以在这里保住「至少 8」——内核遍历
        // `__init_array_start..__init_array_end` 按 8 步进，对齐降到 1 会读坏。
        //
        // **但这条「至少 8」只能给那几族表**，不能无条件给所有自定义节：节对齐是对
        // 内容对齐的声明，调用方随后会用变量自己的 `align` 抬（`codegen.rs` 的
        // `align.max(align as u64)`）。无条件抬到 8 会把 `.data..percpu..hot..<小变量>`
        // `sh_addralign` 从 1/2/4 改成 8，而内核链接脚本是
        // `*(SORT_BY_ALIGNMENT(.data..percpu..hot.*))`：排序按对齐降序，对齐一旦全部
        // 拉平，就退回按名字排，`__per_cpu_hot_end - __per_cpu_hot_start` 从 59 变 72，
        // `ASSERT(... <= 64, "percpu cache hot data too large")` 直接失败（实测 7.1 内核
        // `ld .tmp_vmlinux1` 卡在这一条）。gcc 给 `int` 的 percpu 变量就是 align 4。
        let ptr_table =
            matches!(name, ".init_array" | ".fini_array" | ".preinit_array" | ".ctors" | ".dtors");
        if !is_merge && ptr_table && self.extra_sections[idx].align < 8 {
            self.extra_sections[idx].align = 8;
        }
        idx
    }
    pub(crate) fn ensure_custom_section_with_flags(
        &mut self,
        name: &str,
        is_exec: bool,
        is_writable: bool,
        is_merge: bool,
        is_strings: bool,
        // sh_entsize 本身还没写进 `ElfSection`（内核 objtool 只按 `sh_size % 条目长`
        // 校验），故此处不参入对齐计算；保留入参是为了后续把它送到 sh_entsize。
        _entsize: u64,
    ) -> usize {
        if let Some(&idx) = self.custom_sec_indices.get(name) {
            return idx;
        }
        let idx = self.extra_sections.len();
        let mut flags = SHF_ALLOC;
        if is_writable {
            flags |= SHF_WRITE;
        }
        if is_exec {
            flags |= SHF_EXECINSTR;
        }
        if is_merge {
            flags |= shared_elf::SHF_MERGE;
        }
        if is_strings {
            flags |= shared_elf::SHF_STRINGS;
        }
        // 自定义节的默认对齐必须是 1：GAS 对 `.section/.pushsection <name>,"a..."`
        // 不抬对齐，节里真的需要对齐时由内容自己的 `.align`/`.balign`/`.p2align`
        // 声明（上面 `emit_asm_directive` 的三条分支就是干这个的）。旧规则先给
        // 8（merge 节还按 entsize 取 2 的幂，14 → 16），于是 `__ex_table`（条目 12 字
        // 节，条目数为奇数时总长不是 8 的整倍数）在 `ld -r vmlinux.o` 拼接时每个对象
        // 都被垫一次 ⇒ 总长脱离 12 的整倍数，objtool 报「__ex_table size not a
        // multiple of 12」；同一规则在 `.altinstructions` 上报的是「not a multiple of 14」。
        //
        // 可执行节也一律 1（旧规则给 16）：GAS 只对 `.text` 这种它认识的节名给默认对齐，
        // `.altinstr_replacement`/`.fixup`/`.altinstr_aux` 都是 1（拿参考树
        // `kernel/signal.o`、`mm/slub.o`、`arch/x86/kernel/alternative.o` 量过）。
        // `.noinstr.text`/`.init.text`/`.entry.text` 在 gcc 产物里是 16，但那 16 来自
        // 函数自己的 `.p2align`（`CONFIG_FUNCTION_ALIGNMENT`），由 `codegen.rs` 里
        // 「按 `f.alignment` 抬自定义节对齐」那两条分支带上来，不是节名的属性。
        let align = 1;
        self.extra_sections.push(ElfSection {
            name: name.to_string(),
            data: Vec::new(),
            ty: SHT_PROGBITS,
            flags,
            align,
            group_name: None,
        });
        self.custom_sec_indices.insert(name.to_string(), idx);
        idx
    }
    pub fn func_frames(&self, module: &crate::ir::Module) -> Vec<crate::debug::FuncFrame> {
        // 同名重复定义 (weak/comdat 的多个定义、先声明后定义) 在 `labels` 里只
        // 保留一个偏移, 直接逐个函数生成 FDE 会让多条 FDE 指向**同一段 PC 区间**:
        // `ld` 建 `.eh_frame_hdr` 搜索表时报 `.eh_frame_hdr refers to overlapping FDEs`
        // 并拒绝链接。按 PC 去重 (保留首次出现), 每条 FDE 描述一段互不重叠的区间。
        let mut seen_pc: std::collections::HashSet<u64> = std::collections::HashSet::new();
        module
            .functions
            .iter()
            .filter_map(|f| {
                let pc = *self.labels.get(&f.name)?;
                if !seen_pc.insert(pc) {
                    return None;
                }
                let sz = self
                    .func_sizes
                    .get(&f.name)
                    .copied()
                    .unwrap_or_else(|| self.compute_func_size_fallback(&f.name, pc))
                    as u32;
                let cfi_ops = self.cfi_ops_for(&f.name);
                let frame = match self.eh_lsda_offsets.get(&f.name).copied() {
                    Some(lsda) => crate::debug::FuncFrame::with_lsda(pc, sz, cfi_ops, lsda),
                    None => crate::debug::FuncFrame::with_cfi(pc, sz, cfi_ops),
                };
                Some(frame)
            })
            .collect()
    }
    /// 按**本函数的真实序言**生成 FDE 的 CFI 指令。
    ///
    /// 旧实现对每个函数发同一段常量 (`CFA = rsp + 16`), 只要序言里有
    /// `sub $N,%rsp` (N != 0) 就是错的 —— 表驱动展开完全依赖 CFA 规则,
    /// 错规则的后果是 unwinder 走不出本帧 (抛异常直接 terminate)。
    ///
    /// 本后端序言固定为 `push %r13; mov %rsp,%r13`, 之后 r13 在全函数不变,
    /// rsp 可以自由起伏 (call 参数区 / VLA), 所以下面**一条** `CFA = r13 + 16`
    /// 就能覆盖整个函数体 (含落地垫与所有 `goto` 目标)。
    fn cfi_ops_for(&self, name: &str) -> Vec<u8> {
        fn enc_uleb(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let mut b = (v & 0x7f) as u8;
                v >>= 7;
                if v != 0 {
                    b |= 0x80;
                }
                out.push(b);
                if v == 0 {
                    break;
                }
            }
        }
        // DWARF CFA 主操作码 (dwarf2.h)
        const DW_CFA_ADVANCE_LOC: u8 = 0x40; // 高 2 位 = 1, 低 6 位 = delta (code_align = 1)
        const DW_CFA_ADVANCE_LOC2: u8 = 0x03;
        const DW_CFA_DEF_CFA: u8 = 0x0c;
        const DW_CFA_OFFSET: u8 = 0x80; // 高 2 位 = 2, 低 6 位 = reg, 后跟 uleb 因子
        let Some(cfi) = self.func_cfi.get(name).copied() else {
            // 没有归档 (非 compile_func 路径生成的函数): 保持旧行为, 不改变现有产物。
            return self.build_cfi_ops();
        };
        let mut ops = Vec::new();
        if cfi.mir {
            if cfi.cfa_reg != 0 {
                let delta = cfi.prologue_end;
                if delta > 0 {
                    if delta <= 0x3f {
                        ops.push(DW_CFA_ADVANCE_LOC | delta as u8);
                    } else if delta <= 0xffff {
                        ops.push(DW_CFA_ADVANCE_LOC2);
                        ops.extend_from_slice(&(delta as u16).to_le_bytes());
                    } else {
                        ops.push(0x04); // DW_CFA_advance_loc4
                        ops.extend_from_slice(&(delta as u32).to_le_bytes());
                    }
                }
                ops.push(DW_CFA_DEF_CFA);
                enc_uleb(&mut ops, cfi.cfa_reg as u64);
                enc_uleb(&mut ops, cfi.cfa_offset);
                for i in 0..cfi.saved_len as usize {
                    let (reg, off) = cfi.saved[i];
                    ops.push(DW_CFA_OFFSET | (reg & 0x3f));
                    enc_uleb(&mut ops, off / 8);
                }
            }
            return ops;
        }
        // 序言期间 CFA 沿用 CIE 默认的 `rsp + 8`, 到序言结束才切换到 r13。
        let delta = cfi.prologue_end;
        if delta > 0 {
            if delta <= 0x3f {
                ops.push(DW_CFA_ADVANCE_LOC | delta as u8);
            } else {
                ops.push(DW_CFA_ADVANCE_LOC2);
                ops.extend_from_slice(&(delta as u16).to_le_bytes());
            }
        }
        // CFA = r13 + 16 (frame_pointer 时多一层 `push rbp`: r13+8 = 保存的 rbp,
        // r13+16 = 返回地址, 所以 CFA = r13 + 24)
        let cfa_off: u64 = if cfi.frame_pointer { 24 } else { 16 };
        ops.push(DW_CFA_DEF_CFA);
        enc_uleb(&mut ops, 13);
        enc_uleb(&mut ops, cfa_off);
        // r13 自身存在 [r13+0]：默认档 CFA = r13+16，所以下界是 CFA-16 → 因子 2；
        // frame-pointer 档序言多推了一层 rbp，CFA = r13+24，同一个槽就是 CFA-24
        // → 因子 3。写死 2 会让 r13 与 rbp 两条 DW_CFA_offset 指向同一个地址，
        // 展开穿过 FP 帧时 r13 被恢复成 rbp 的值（实测产物里两条都是 at cfa-16）。
        ops.push(DW_CFA_OFFSET | 13);
        enc_uleb(&mut ops, if cfi.frame_pointer { 3 } else { 2 });
        if cfi.frame_pointer {
            // rbp 存在 [r13+8] = CFA-16 -> 因子 2
            ops.push(DW_CFA_OFFSET | 6);
            enc_uleb(&mut ops, 2);
        } else if cfi.rbp_saved {
            // 本函数把跳表基址常驻 `%rbp`，调用者的值存在帧顶那一格
            // `%r13-8`——默认档 CFA = r13+16，所以是 CFA-24 → 因子 3。两个方向不可能同时为真
            // （`decide_disptab_base_reg` 在 frame_pointer 档整体不进），这里仍按优先级写。
            ops.push(DW_CFA_OFFSET | 6);
            enc_uleb(&mut ops, (cfa_off + 8) / 8);
        }
        // 被调用者保存寄存器: 序言把 rbx/r12/r14/r15 存到 [r13-16/-24/-32/-40],
        // 相对 CFA 即 -(cfa_off + 该偏移)。异常展开必须能恢复它们, 否则调用者
        // 寄存器会被本帧的残留值覆盖。
        const SAVE_SLOTS: [(u8, u64); 4] = [(3, 16), (12, 24), (14, 32), (15, 40)];
        for (bit, (reg, off)) in SAVE_SLOTS.iter().enumerate() {
            if cfi.callee_saved_used & (1 << bit) != 0 {
                ops.push(DW_CFA_OFFSET | reg);
                enc_uleb(&mut ops, (cfa_off + off) / 8);
            }
        }
        ops
    }
    fn gas_section_flags(&self, name: &str) -> &'static str {
        self.extra_sections
            .iter()
            .find(|s| s.name == name)
            .map(|s| {
                if s.flags & SHF_EXECINSTR != 0 {
                    "ax"
                } else if s.flags & SHF_WRITE != 0 {
                    "aw"
                } else {
                    "a"
                }
            })
            .unwrap_or("ax")
    }
    pub(crate) fn parse_pushsection_flags(line: &str) -> (bool, bool, bool, bool, u64) {
        let mut is_writable = false;
        let mut is_exec = false;
        let mut is_merge = false;
        let mut is_strings = false;
        let mut entsize: u64 = 0;
        // Find the flags string: skip past the section name (which may be quoted)
        // Strategy: find all quoted strings, the LAST one before @type is flags
        let mut quote_positions: Vec<usize> = Vec::new();
        let mut i = 0;
        let bytes = line.as_bytes();
        while i < bytes.len() {
            if bytes[i] == b'"' {
                quote_positions.push(i);
            }
            i += 1;
        }
        // We need at least 2 quote positions for a flags string
        if quote_positions.len() >= 4 {
            // Two quoted strings: section name + flags
            // Flags are in the second pair of quotes
            let flags_start = quote_positions[2] + 1;
            let flags_end = quote_positions[3];
            if flags_start <= flags_end && flags_end <= line.len() {
                let flags = &line[flags_start..flags_end];
                is_writable = flags.contains('w') || flags.contains('W');
                is_exec = flags.contains('x') || flags.contains('X');
                is_merge = flags.contains('M');
                is_strings = flags.contains('S');
            }
            // Parse entsize after the flags quotes
            let after_flags = &line[flags_end + 1..];
            let parts: Vec<&str> = after_flags.split(',').map(|s| s.trim()).collect();
            if let Some(last) = parts.last() {
                if let Ok(n) = last.parse::<u64>() {
                    entsize = n;
                }
            }
        } else if quote_positions.len() >= 2 {
            // One quoted string: just the flags (section name is unquoted)
            let flags_start = quote_positions[0] + 1;
            let flags_end = quote_positions[1];
            if flags_start <= flags_end && flags_end <= line.len() {
                let flags = &line[flags_start..flags_end];
                is_writable = flags.contains('w') || flags.contains('W');
                is_exec = flags.contains('x') || flags.contains('X');
                is_merge = flags.contains('M');
                is_strings = flags.contains('S');
            }
            // Parse entsize after the flags quotes
            let after_flags = &line[flags_end + 1..];
            let parts: Vec<&str> = after_flags.split(',').map(|s| s.trim()).collect();
            if let Some(last) = parts.last() {
                if let Ok(n) = last.parse::<u64>() {
                    entsize = n;
                }
            }
        }
        (is_writable, is_exec, is_merge, is_strings, entsize)
    }
    pub(crate) fn resolve_deferred_pushsection_fixups(&mut self) {
        let fixups = std::mem::take(&mut self.deferred_pushsection_fixups);
        for fixup in fixups {
            // 同一套按标号真身所在节结算的规则：发射时算不出的前向引用到这里才结算，
            // 坐标必须与 `emit_pushsection_data` 里那份标号表同一口径，否则同一类条目长
            // 会一个扣洞一个不扣。
            let lv = self.asm_label_coord(&fixup.left_label);
            let rv = self.asm_label_coord(&fixup.right_label);
            if let (Some(lv), Some(rv)) = (lv, rv) {
                let diff = (lv as i64) - (rv as i64);
                let data = &mut self.extra_sections[fixup.sec_idx].data;
                match fixup.byte_size {
                    1 => {
                        data[fixup.data_offset] = diff as u8;
                    },
                    2 => {
                        let bytes = (diff as u16).to_le_bytes();
                        data[fixup.data_offset..fixup.data_offset + 2].copy_from_slice(&bytes);
                    },
                    4 => {
                        let bytes = (diff as u32).to_le_bytes();
                        data[fixup.data_offset..fixup.data_offset + 4].copy_from_slice(&bytes);
                    },
                    8 => {
                        let bytes = (diff as u64).to_le_bytes();
                        data[fixup.data_offset..fixup.data_offset + 8].copy_from_slice(&bytes);
                    },
                    _ => {},
                }
            }
            // If labels still not found, leave as 0 (shouldn't happen in normal flow)
        }
    }

    /// 在 resolve 后捕获每个函数的最终机器码与所属节。
    /// (自 monolith compile_rel 尾部恢复: -S 输出依此将自定义节函数
    /// 列入对应 `.section` 段, 缺失时 func_asm_layout 永为空表。)
    pub(crate) fn finalize_func_asm_layout(
        &mut self,
        prog: &Program,
        custom: &[(u64, u64, usize, u64, u64)],
    ) {
        let mut custom_by_start: HashMap<u64, (String, usize, u64)> = HashMap::new();
        for (entry_start, emitted_start, _emitted_size, sec_idx, sec_off) in custom {
            let sec_name = self.extra_sections[*sec_idx as usize].name.clone();
            custom_by_start.insert(
                *entry_start,
                (sec_name, *sec_idx as usize, *sec_off + (*entry_start - *emitted_start)),
            );
        }
        let mut names = Vec::new();
        Self::collect_all_funcs(prog, &mut names);
        // 嵌套函数的真源名字是 prescan 分配的唯一名; 见上面 build_asm_output
        // 里同样的补丁说明. 不并入唯一名, labels.get(name) 用原始名查不到,
        // 嵌套函数就永远进不了 func_asm_layout.
        for nested_name in self.nested_funcs.keys() {
            if !names.iter().any(|n| n == nested_name) {
                names.push(nested_name.clone());
            }
        }
        // 合成体也要进 `func_asm_layout`：它们不在 `prog.decls` 里，但 `-S` 需要它们
        // 字节（命名口径与 `elf/rel_symbols.rs` 完全同一：两边都读 `ifunc_synth`）。
        for sf in &self.ifunc_synth {
            if !names.iter().any(|n| n == &sf.name) {
                names.push(sf.name.clone());
            }
        }
        for name in names {
            let start = match self.labels.get(&name) {
                Some(s) => *s,
                None => continue,
            };
            let size = self
                .func_sizes
                .get(&name)
                .copied()
                .unwrap_or_else(|| self.compute_func_size_fallback(&name, start));
            if size == 0 {
                continue;
            }
            let section;
            let bytes;
            if let Some((sec_name, sec_idx, sec_off)) = custom_by_start.get(&start) {
                section = sec_name.clone();
                let off = *sec_off as usize;
                bytes = self.extra_sections[*sec_idx].data[off..off + size as usize].to_vec();
            } else {
                section = ".text".to_string();
                bytes = self.code[start as usize..(start + size) as usize].to_vec();
            }
            self.func_asm_layout.insert(
                name,
                FuncAsmLayout {
                    section,
                    bytes,
                    text_start: start,
                },
            );
        }
    }
}

/// 把 RIP 相对操作数里的位移换成常量池标号：`movss 0(%rip), %xmm0` →
/// `movss .LC12(%rip), %xmm0`。段前缀形态（`%fs:0(%rip)`）原样返回 —— 那是 TLS，
/// 不属于常量池通道。
fn rewrite_rip_operand(text: &str, off: u64) -> String {
    let Some(pos) = text.find("(%rip)") else {
        return text.to_string();
    };
    let head = &text[..pos];
    let start = head
        .rfind(|c: char| c.is_whitespace() || c == ',' || c == '(')
        .map(|i| i + 1)
        .unwrap_or(0);
    if start > 0 && head.as_bytes()[start - 1] == b':' {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    out.push_str(&head[..start]);
    out.push_str(&format!(".LC{off}"));
    out.push_str(&text[head.len()..]);
    out
}

/// 把 `leaq 0, %rax` 重写成 `leaq .LC12(%rip), %rax`：LEA 的 RIP 形式在文本渲染里
/// 丢了，只剩一个 0 位移。只处理两操作数的 `lea`，其它原样返回。
fn rewrite_rip_lea(text: &str, off: u64) -> String {
    let mut it = text.splitn(2, char::is_whitespace);
    let (Some(mn), Some(rest)) = (it.next(), it.next()) else {
        return text.to_string();
    };
    if !mn.starts_with("lea") {
        return text.to_string();
    }
    let Some((_, dst)) = rest.split_once(',') else {
        return text.to_string();
    };
    format!("{mn} .LC{off}(%rip), {}", dst.trim_start())
}

/// `-S` 的单个数据节展开：在**符号的真实节内偏移**上放标号，字节按原样连续输出。
///
/// `bytes` 为空表示 `.bss`/`.tbss` 这类无内容节：用 `.zero <size>` 与符号间空隙的
/// `.zero` 补出同样的偏移。这样 `-c` 的布局（含布局期插入的填充）与 `-S` 再汇编的
/// 结果逐字节一致，链接期的符号地址也就一致。
fn render_data_section(
    out: &mut String,
    name: &str,
    sec: u16,
    symbols: &[crate::codegen::shared::elf::ElfSym],
    bytes: &[u8],
    align: u64,
    relocs: &[crate::codegen::shared::elf::ElfRela],
    idx_name: &std::collections::HashMap<u32, &str>,
    labels: &std::collections::BTreeMap<u64, Vec<&str>>,
) {
    use crate::codegen::shared::elf::{STB_GLOBAL, STB_WEAK, STT_OBJECT, STT_SECTION, STT_TLS};
    let mut syms: Vec<&crate::codegen::shared::elf::ElfSym> = symbols
        .iter()
        .filter(|s| s.section == sec && (s.ty == STT_OBJECT || s.ty == STT_TLS))
        .collect();
    if bytes.is_empty() && syms.is_empty() {
        return;
    }
    syms.sort_by_key(|s| s.value);
    out.push_str(&format!("\t.section {name}\n"));
    if align > 1 {
        out.push_str(&format!("\t.balign {align}\n"));
    }
    // `.bss` / `.tbss`：没有字节，用 `.zero` 复现偏移。
    if bytes.is_empty() {
        let mut pos = 0usize;
        for s in syms {
            let off = s.value as usize;
            if off > pos {
                out.push_str(&format!("\t.zero {}\n", off - pos));
                pos = off;
            }
            if s.bind == STB_GLOBAL || s.bind == STB_WEAK {
                out.push_str(&format!("\t.globl {}\n", s.name));
            }
            out.push_str(&format!(
                "\t.type {}, @object\n\t.size {}, {}\n{}:\n",
                s.name, s.name, s.size, s.name
            ));
            if s.size > 0 {
                out.push_str(&format!("\t.zero {}\n", s.size));
                pos += s.size as usize;
            }
        }
        return;
    }
    // `.data` / `.tdata`：按偏移线性展开，重定位处写表达式。
    let sec_label = match sec {
        3 => ".Ldcc_data",
        5 => ".Ldcc_tdata",
        _ => ".Ldcc_data",
    };
    let mut rel_at: std::collections::BTreeMap<u64, (usize, String)> =
        std::collections::BTreeMap::new();
    for r in relocs {
        // 名字来自最终 symtab 的反查表；拿不到就退回对象符号表（保守）。
        let nm = idx_name
            .get(&r.sym_index)
            .map(|s| s.to_string())
            .or_else(|| symbols.get(r.sym_index as usize).map(|t| t.name.clone()));
        let Some(nm) = nm else { continue };
        let mut base = match nm.as_str() {
            ".text" => ".Ldcc_text".to_string(),
            ".rodata" => ".Ldcc_rodata".to_string(),
            ".data" => ".Ldcc_data".to_string(),
            ".bss" => ".Ldcc_bss".to_string(),
            ".tdata" => ".Ldcc_tdata".to_string(),
            ".tbss" => ".Ldcc_tbss".to_string(),
            _ => nm.clone(),
        };
        let _ = STT_SECTION;
        let width = if r.rel_type == crate::codegen::shared::elf::R_X86_64_64 {
            8
        } else {
            4
        };
        // 跳转表里存的是 `.text+<原布局偏移>`（`.Ldcc_text+N`）。`-S` 经 GAS
        // 重排后指令长度可能变化（如 `movabs` 写成 `mov`、函数间对齐 nop 不写），
        // 原偏移就指向别的指令中间（实测 sqlite 的 switch 跳进
        // `sqlite3ValueApplyAffinity+45` 段错误）。该偏移若有符号标号，直接引用
        // 标号让汇编器算地址。
        let mut addend = r.addend;
        if nm == ".text" && addend >= 0 {
            if let Some(first) = labels.get(&(addend as u64)).and_then(|v| v.first()) {
                base = (*first).to_string();
                addend = 0;
            }
        }
        let expr = if addend != 0 {
            format!("{base}{:+}", addend)
        } else {
            base
        };
        rel_at.insert(r.offset, (width, expr));
    }
    out.push_str(&format!("{sec_label}:\n"));
    let mut si = 0usize;
    let mut pos = 0usize;
    while pos < bytes.len() {
        while si < syms.len() && (syms[si].value as usize) <= pos {
            let s = syms[si];
            if s.bind == STB_GLOBAL || s.bind == STB_WEAK {
                out.push_str(&format!("\t.globl {}\n", s.name));
            }
            out.push_str(&format!(
                "\t.type {}, @object\n\t.size {}, {}\n{}:\n",
                s.name, s.name, s.size, s.name
            ));
            si += 1;
        }
        if let Some((width, expr)) = rel_at.get(&(pos as u64)) {
            let d = if *width == 8 { ".quad" } else { ".long" };
            out.push_str(&format!("\t{d} {expr}\n"));
            pos += width;
            continue;
        }
        let mut end = (pos + 8).min(bytes.len());
        if let Some(s) = syms.get(si) {
            end = end.min(s.value as usize);
        }
        for (off, _) in rel_at.range((pos as u64 + 1)..) {
            if (*off as usize) < end {
                end = *off as usize;
            }
            break;
        }
        if end <= pos {
            end = pos + 1;
        }
        let b: Vec<String> = bytes[pos..end]
            .iter()
            .map(|x| format!("0x{x:02x}"))
            .collect();
        out.push_str(&format!("\t.byte {}\n", b.join(", ")));
        pos = end;
    }
}
