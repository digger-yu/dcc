fn write_qualifier_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    type_offsets: &mut std::collections::HashMap<String, u32>,
    _ty: &DwarfType,
    inner: &DwarfType,
    tag: u16,
) {
    let _ = strs;
    let attrs: Vec<(u16, u16)> = vec![(DW_AT_type, DW_FORM_ref4)];
    let code = abb.get_or_create(tag, DW_CHILDREN_no, &attrs);
    let inner_off = ensure_type_die(info, abb, strs, type_offsets, inner);
    write_uleb128(info, code as u64);
    info.extend_from_slice(&inner_off.to_le_bytes());
}

fn ensure_type_die_self(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    offsets: &mut std::collections::HashMap<String, u32>,
    ty: &DwarfType,
    key: &str,
) -> u32 {
    if let Some(&off) = offsets.get(key) {
        return off;
    }
    let off = info.len() as u32;
    offsets.insert(key.to_string(), off);
    write_type_die(info, abb, strs, offsets, ty);
    off
}

fn write_aggregate_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    type_offsets: &mut std::collections::HashMap<String, u32>,
    ty: &DwarfType,
    members: &[DwarfMember],
    is_union: bool,
) {
    let tag = if is_union {
        DW_TAG_union_type
    } else {
        DW_TAG_structure_type
    };
    let has_members = !members.is_empty();
    let attrs: Vec<(u16, u16)> = vec![(DW_AT_name, DW_FORM_strp), (DW_AT_byte_size, DW_FORM_data1)];
    let code =
        abb.get_or_create(tag, if has_members { DW_CHILDREN_yes } else { DW_CHILDREN_no }, &attrs);
    // 全部成员的类型 DIE 先发完（同一个「属性字节必须连续」的理由）。自指类型（`struct S { struct S *next; }`）
    // 仍然能解析：本类型的偏移已由 `ensure_type_die` 在调用本函数**之前**登记，所以拿到的就
    // 是这个尚未写完的 DIE 自己的偏移，与改动前同一形状。
    let member_types: Vec<u32> = members
        .iter()
        .map(|m| ensure_type_die(info, abb, strs, type_offsets, &m.ty))
        .collect();
    write_uleb128(info, code as u64);
    write_attr_strp(info, strs.intern(&ty.name));
    info.push(ty.byte_size as u8);
    for (m, t_off) in members.iter().zip(member_types) {
        // 位域成员: 多 DW_AT_bit_size + DW_AT_bit_offset 两条属性.
        // 非位域成员: 单 DW_AT_data_member_location 属性.
        let mem_attrs: Vec<(u16, u16)> = if m.bit_size > 0 {
            vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_data_member_location, DW_FORM_data1),
                (DW_AT_bit_size, DW_FORM_data1),
                (DW_AT_bit_offset, DW_FORM_data1),
                (DW_AT_type, DW_FORM_ref4),
            ]
        } else {
            vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_data_member_location, DW_FORM_data1),
                (DW_AT_type, DW_FORM_ref4),
            ]
        };
        let mem_code = abb.get_or_create(DW_TAG_member, DW_CHILDREN_no, &mem_attrs);
        write_uleb128(info, mem_code as u64);
        write_attr_strp(info, strs.intern(&m.name));
        info.push((m.offset_bits / 8) as u8);
        if m.bit_size > 0 {
            // bit_size: 字段宽度 (bit)
            info.push(m.bit_size as u8);
            // bit_offset: big-endian 位序下, 从 byte 顶部到字段的 bit 距离
            // (小端序下, 字段在 byte 内的位偏移需要转换).
            // dcc 当前仅小端 x86_64/aarch64/riscv64, 直接用 offset_bits % 8 作为位偏移。
            let bit_in_byte = (m.offset_bits % 8) as u8;
            info.push(bit_in_byte);
        }
        info.extend_from_slice(&t_off.to_le_bytes());
    }
    if has_members {
        info.push(0);
    }
}

/// 发射 C++ class 的 DWARF DIE.
///
/// 使用 DW_TAG_class_type 而非 DW_TAG_structure_type,
/// 并支持继承 (DW_TAG_inheritance) 和多态 (DW_AT_vtable_elem_count).
// 一个 class DIE 需要同时携带 abbreviation/字符串表/行表/节偏移等上下文,
// 打包成结构体收益有限。
#[allow(clippy::too_many_arguments)]
fn write_class_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    type_offsets: &mut std::collections::HashMap<String, u32>,
    ty: &DwarfType,
    members: &[DwarfMember],
    bases: &[DwarfInheritance],
    vtable_count: u32,
) {
    let has_children = !members.is_empty() || !bases.is_empty();
    // 构建属性列表: 始终有 name + byte_size
    let mut attrs: Vec<(u16, u16)> =
        vec![(DW_AT_name, DW_FORM_strp), (DW_AT_byte_size, DW_FORM_data1)];
    // 多态类添加 DW_AT_vtable_elem_count
    if vtable_count > 0 {
        attrs.push((DW_AT_vtable_elem_count, DW_FORM_data2));
    }
    let code = abb.get_or_create(
        DW_TAG_class_type,
        if has_children { DW_CHILDREN_yes } else { DW_CHILDREN_no },
        &attrs,
    );
    // 同一个「属性字节必须连续」的理由：基类与成员的类型 DIE 全部先发完，再写本 class DIE。
    let base_types: Vec<u32> = bases
        .iter()
        .map(|b| ensure_type_die(info, abb, strs, type_offsets, &b.base_type))
        .collect();
    let member_types: Vec<u32> = members
        .iter()
        .map(|m| ensure_type_die(info, abb, strs, type_offsets, &m.ty))
        .collect();
    write_uleb128(info, code as u64);
    write_attr_strp(info, strs.intern(&ty.name));
    info.push(ty.byte_size as u8);
    if vtable_count > 0 {
        info.extend_from_slice(&(vtable_count as u16).to_le_bytes());
    }
    // 发射继承 DIE (DW_TAG_inheritance)
    for (base, base_off) in bases.iter().zip(&base_types) {
        let mut inh_attrs: Vec<(u16, u16)> = vec![
            (DW_AT_type, DW_FORM_ref4),
            (DW_AT_data_member_location, DW_FORM_data1),
        ];
        if base.is_virtual {
            inh_attrs.push((DW_AT_virtuality, DW_FORM_flag));
        }
        inh_attrs.push((DW_AT_visibility, DW_FORM_data1));
        let inh_code = abb.get_or_create(DW_TAG_inheritance, DW_CHILDREN_no, &inh_attrs);
        write_uleb128(info, inh_code as u64);
        info.extend_from_slice(&base_off.to_le_bytes());
        info.push(base.offset as u8);
        if base.is_virtual {
            info.push(1); // DW_VIRTUALITY_virtual
        }
        info.push(base.access); // 1=public, 2=protected, 3=private
    }
    // 发射成员 DIE (与 write_aggregate_die 相同)
    for (m, t_off) in members.iter().zip(&member_types) {
        let mem_attrs: Vec<(u16, u16)> = if m.bit_size > 0 {
            vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_data_member_location, DW_FORM_data1),
                (DW_AT_bit_size, DW_FORM_data1),
                (DW_AT_bit_offset, DW_FORM_data1),
                (DW_AT_type, DW_FORM_ref4),
            ]
        } else {
            vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_data_member_location, DW_FORM_data1),
                (DW_AT_type, DW_FORM_ref4),
            ]
        };
        let mem_code = abb.get_or_create(DW_TAG_member, DW_CHILDREN_no, &mem_attrs);
        write_uleb128(info, mem_code as u64);
        write_attr_strp(info, strs.intern(&m.name));
        info.push((m.offset_bits / 8) as u8);
        if m.bit_size > 0 {
            info.push(m.bit_size as u8);
            let bit_in_byte = (m.offset_bits % 8) as u8;
            info.push(bit_in_byte);
        }
        info.extend_from_slice(&t_off.to_le_bytes());
    }
    if has_children {
        info.push(0); // children 终止符
    }
}

// .debug_line (DWARF v4/v5)

/// 函数入口的那一行（`DW_AT_low_pc` ↔ `DW_AT_decl_line`）。
///
/// 跳过两类不能当入口用的条目：只有原型没有体的声明 DIE（`is_declaration`，地址
/// 不成立），以及区间倒挂/零长的函数（与 `build_aranges` 里那条 `hi <= lo` 同一个
/// 口径）。入口行落在不存在的地址上，gdb 会把它当成 CU 区间里的空洞，症状就是
/// `Internal error: pc ... in read in CU, but not in symtab.`。
fn function_entry_line(f: &DwarfFuncInfo) -> Option<LineEntry> {
    if f.is_declaration || f.high_pc <= f.low_pc {
        return None;
    }
    Some(LineEntry {
        pc: f.low_pc,
        line: if f.decl_line > 0 { f.decl_line } else { 1 },
        column: 1,
        file_idx: 0,
        discriminator: 0,
        is_stmt: true,
        basic_block: false,
    })
}

fn build_line_program(cu: &CompileUnit, opts: &DebugOptions) -> (Vec<u8>, Vec<(u64, String)>) {
    let mut out = Vec::new();
    let mut relocs: Vec<(u64, String)> = Vec::new();
    let hdr_start = out.len();
    let dwarf_ver = opts.dwarf_version;
    out.extend_from_slice(&[0u8; 4]); // unit_length
    out.extend_from_slice(&(dwarf_ver as u16).to_le_bytes()); // version
    if dwarf_ver >= 5 {
        // DWARF v5: add address_size and segment_selector_size
        out.push(opts.arch.address_size());
        out.push(0); // segment_selector_size
    }
    let header_length_pos = out.len();
    out.extend_from_slice(&[0u8; 4]); // header_length (回填)
    out.push(opts.min_insn_len);
    if dwarf_ver >= 5 {
        // DWARF v5: maximum_operations_per_instruction removed
        // (always 1 for non-VLIW architectures)
    } else {
        out.push(opts.max_ops_per_insn); // DWARF 4 必须为 1
    }
    out.push(opts.default_is_stmt);
    out.push(opts.line_base as u8);
    out.push(opts.line_range);
    out.push(opts.opcode_base);

    // standard_opcode_lengths: opcode_base - 1 = 12 entries
    let opcode_base = opts.opcode_base;
    let std_opcode_lengths: [u8; 12] = [
        0, // DW_LNS_copy
        1, // DW_LNS_advance_pc
        1, // DW_LNS_advance_line
        1, // DW_LNS_set_file
        1, // DW_LNS_set_column
        0, // DW_LNS_negate_stmt
        0, // DW_LNS_set_basic_block
        0, // DW_LNS_const_add_pc
        1, // DW_LNS_fixed_advance_pc
        0, // DW_LNS_set_prologue_end
        0, // DW_LNS_set_epilogue_begin
        1, // DW_LNS_set_isa
    ];
    for &n in &std_opcode_lengths {
        out.push(n);
    }
    let _ = opcode_base; // 仅用于语义核对

    if dwarf_ver >= 5 {
        // DWARF v5: directory table with entry format
        // 1 entry format: (DW_LNCT_path, DW_FORM_string)
        out.push(1); // directory_entry_format_count
        write_uleb128(&mut out, DW_LNCT_path as u64);
        write_uleb128(&mut out, DW_FORM_string as u64);
        // directories count
        write_uleb128(&mut out, cu.line_dirs.len() as u64);
        for d in &cu.line_dirs {
            out.extend_from_slice(d.as_bytes());
            out.push(0); // null-terminated string
        }

        // DWARF v5: file name table with entry format
        // 2 entry formats: (DW_LNCT_path, DW_FORM_string),
        //                  (DW_LNCT_directory_index, DW_FORM_udata)
        out.push(2); // file_name_entry_format_count
        write_uleb128(&mut out, DW_LNCT_path as u64);
        write_uleb128(&mut out, DW_FORM_string as u64);
        write_uleb128(&mut out, DW_LNCT_directory_index as u64);
        write_uleb128(&mut out, DW_FORM_data1 as u64);
        // file_names count
        write_uleb128(&mut out, cu.line_files.len() as u64);
        for f in &cu.line_files {
            out.extend_from_slice(f.as_bytes());
            out.push(0); // null-terminated name
            out.push(0); // directory_index = 0 (first dir)
        }
    } else {
        // DWARF v4: directory table is simple null-terminated strings
        // followed by a single null byte terminator
        for d in &cu.line_dirs {
            out.extend_from_slice(d.as_bytes());
            out.push(0);
        }
        out.push(0); // directory table terminator

        // DWARF v4: file name table entries: (name, dir_idx, time, size)
        // followed by a single null byte terminator
        for f in &cu.line_files {
            out.extend_from_slice(f.as_bytes());
            out.push(0); // null-terminated name
            write_uleb128(&mut out, 0); // directory_index (0 = first dir)
            write_uleb128(&mut out, 0); // timestamp
            write_uleb128(&mut out, 0); // size
        }
        out.push(0); // file name table terminator
    }

    // 回填 header_length
    let header_length = (out.len() - header_length_pos - 4) as u32;
    out[header_length_pos..header_length_pos + 4].copy_from_slice(&header_length.to_le_bytes());

    // Line program
    let mut state = LineState {
        line: 1,
        file: 1,
        column: 1,
        is_stmt: true,
        ..LineState::default()
    };

    // 函数入口行与语句行**都要**铺。入口行保证「PC 落在函数序言（push %rbp /
    // mov %rsp,%rbp / sub $N,%rsp 那几条）上」时 gdb 仍能报出正确行；以前这里是
    // 「有详细条目就完全丢弃入口行」的二选一，而 x86_64 后端从来不会为普通 C 语句
    // 发条目（只覆盖内联 asm），于是行表退到「每函数一行」的兜底形态，
    // `break file.c:N` 全部绑不上。现在入口行给函数首地址（与 `DW_AT_low_pc` 一致），
    // 语句行给断点与单步。
    //
    // 已经被详细条目占用的 PC 不再补入口行：同一 PC 上留两行不同行号时，gdb 取哪一条
    // 取决于表的写入序，而入口行和该 PC 的语句行本来就只能留一个。
    let mut entries: Vec<LineEntry> = Vec::new();
    if cu.line_entries.is_empty() {
        for f in &cu.functions {
            if let Some(e) = function_entry_line(f) {
                entries.push(e);
            }
        }
    } else {
        let taken: std::collections::HashSet<u64> = cu.line_entries.iter().map(|e| e.pc).collect();
        for f in &cu.functions {
            if taken.contains(&f.low_pc) {
                continue;
            }
            if let Some(e) = function_entry_line(f) {
                entries.push(e);
            }
        }
        entries.extend(cu.line_entries.iter().cloned());
    }

    // 行表的地址必须单调递增（理由见 `normalize_cu` 第 2 条）。这一步不能只靠上游排序：
    // `cu.line_entries` 的出处不止一个（asm 块级条目与逐指令条目两张表拼起来），而
    // fallback 那一份来自函数表。任何一次改动让顺序倒退，行号状态机就编不出「往回走」
    // advance，产出一张 gdb 二分查找命不中的表（症状与 CU 范围错同一种：
    // `Internal error: pc ... in read in CU, but not in symtab.`）。
    // 排序键与后端拼表时一致：PC 升序 → 同 PC 时语句边界优先 → discriminator 升序。
    let mut entries: Vec<LineEntry> = entries;
    entries.sort_by(|a, b| {
        a.pc.cmp(&b.pc)
            .then_with(|| b.is_stmt.cmp(&a.is_stmt))
            .then_with(|| a.discriminator.cmp(&b.discriminator))
    });
    // 完全同址同行的重复行丢掉（同址不同行是合法的：内联、同一 PC 上多条语句），
    // 重复行不是「多此一举」：同一 PC 上出现两行不同文件/行会让 gdb 取后者而丢掉函数入口
    entries.dedup_by(|a, b| {
        a.pc == b.pc
            && a.line == b.line
            && a.file_idx == b.file_idx
            && a.column == b.column
            && a.discriminator == b.discriminator
            && a.is_stmt == b.is_stmt
    });

    // dedup adjacent same-source same-line entries
    let entries: Vec<LineEntry> = if opts.level <= 1 {
        let mut deduped: Vec<LineEntry> = Vec::with_capacity(entries.len());
        for e in entries {
            if let Some(last) = deduped.last() {
                if last.file_idx == e.file_idx
                    && last.line == e.line
                    && last.column == e.column
                    && last.is_stmt == e.is_stmt
                    && last.discriminator == e.discriminator
                {
                    continue;
                }
            }
            deduped.push(e);
        }
        deduped
    } else {
        entries
    };

    // Emit line program with DW_LNE_set_address at every function boundary.
    //
    // 「函数边界」要逐点重发 `DW_LNE_set_address` 并挂 reloc：行表里的地址字段写的是
    // 函数在 `.text` 内的偏移，链接器只在这 8 字节上挂了指向该函数的 reloc 才会把它搬到
    // 最终虚拟地址。以前只有 fallback（每函数一行）那条路挂 reloc，详细条目那条路整张表
    // 只发一次 set_address 且不挂 reloc —— 产物里的行表于是落在一个「与任何代码地址都不
    // 重合」的低地址段上，症状不是警告而是 `No line 5 in file`：gdb 读得到 CU，却按地址
    // 找不到那一行的序列。
    //
    // 上面的入口行保证每个函数的 low_pc 处必有一条条目，所以这里可以用「pc == 某函数
    // low_pc」当边界判据，而不必给表中间那些没有符号可挂的偏移造 reloc。
    let mut last_pc: u64 = 0;
    let mut first_entry = true;
    for (i, e) in entries.iter().enumerate() {
        let boundary_fn: Option<&DwarfFuncInfo> = cu.functions.iter().find(|f| f.low_pc == e.pc);
        let need_set_addr =
            first_entry || (cu.line_entries.is_empty() && i > 0) || boundary_fn.is_some();
        if need_set_addr {
            // DW_LNE_set_address: extended opcode 0x02 with 8-byte address
            out.push(DW_LNS_extended_op);
            out.push(9); // length: 1 (opcode) + 8 (address)
            out.push(DW_LNE_set_address);
            let addr_offset = out.len() as u64;
            out.extend_from_slice(&e.pc.to_le_bytes());
            // Track relocation for this address
            if let Some(f) = boundary_fn {
                relocs.push((addr_offset, f.name.clone()));
            }
            state.address = e.pc;
            last_pc = e.pc;
            first_entry = false;
        }
        write_line_entry(&mut out, &mut state, e, last_pc, opts);
        last_pc = e.pc;
        if i == entries.len() - 1 {
            out.push(DW_LNS_extended_op);
            out.push(1);
            out.push(DW_LNE_end_sequence);
        }
    }

    // 回填 unit_length
    let unit_len = (out.len() - hdr_start - 4) as u32;
    out[hdr_start..hdr_start + 4].copy_from_slice(&unit_len.to_le_bytes());

    (out, relocs)
}

#[derive(Debug, Clone, Copy, Default)]
struct LineState {
    address: u64,
    file: u32,
    line: i64,
    column: u32,
    is_stmt: bool,
    basic_block: bool,
    discriminator: u32,
    op_index: u32,
}

fn write_line_entry(
    out: &mut Vec<u8>,
    state: &mut LineState,
    e: &LineEntry,
    last_pc: u64,
    opts: &DebugOptions,
) {
    let pc_advance = e.pc.saturating_sub(last_pc);
    let line_advance = (e.line as i64) - state.line;
    let file_advance = (e.file_idx as i32 + 1) - state.file as i32;
    let column_advance = (e.column as i32) - state.column as i32;

    let opcode_base: u8 = opts.opcode_base;
    let line_base: i8 = opts.line_base;
    let line_range: u8 = opts.line_range;
    let min_insn: u8 = opts.min_insn_len;
    let max_line_incr = line_base as i64 + line_range as i64 - 1;

    // special opcode (DWARF matrix optimization)
    //
    // DWARF 行号状态机用 (address, line) 二维矩阵编码 special opcode:
    //   adjusted_opcode = opcode - opcode_base
    //   operation_advance = adjusted_opcode / line_range
    //   address += operation_advance * minimum_instruction_length
    //   line += line_base + (adjusted_opcode % line_range)
    //
    // 当 pc_advance ∈ [0, min_insn] 且 line_advance ∈ [line_base, line_base+line_range-1]
    // 时, 可用 1 字节 special opcode 同时推进 PC 和行号, 比标准序列
    // (DW_LNS_advance_pc + DW_LNS_advance_line + DW_LNS_copy = 4-6 字节)
    // 节省 3-5 字节.
    //
    // 公式:
    //   op_advance = pc_advance / min_insn    (0 或 1)
    //   line_incr  = line_advance - line_base  (∈ [0, line_range-1])
    //   adjusted   = op_advance * line_range + line_incr
    //   opcode     = opcode_base + adjusted
    //
    // 注意: 当 pc_advance < min_insn (非零) 时, special opcode 的
    // address 推进为 0 (因为 op_advance=0), 与目标 pc_advance 不匹配.
    // 此情况仅在非 min_insn 对齐地址时出现, 实际 debug info 中罕见.
    // 当前实现仍走 special opcode + 直接设置 state.address, 后续
    // 相对推进基于正确地址计算, 对调试器消费无影响.
    let op_advance = if min_insn > 0 {
        (pc_advance / min_insn as u64) as i64
    } else {
        0
    };
    let line_incr = line_advance - line_base as i64;
    let adjusted = op_advance * line_range as i64 + line_incr;
    // discriminator 变化需在任一输出路径前发射
    // DW_LNE_set_discriminator 是扩展操作码, 不推进 PC 也不产生行,
    // 仅设置状态机的 discriminator 字段, 后续 copy/special 将其带入行矩阵.
    let disc_changed = e.discriminator as u32 != state.discriminator;
    let is_stmt_changed = e.is_stmt != state.is_stmt;
    let basic_block_changed = e.basic_block && !state.basic_block;
    // Special opcode 仅编码 (address, line) 推进; 若 file/column/is_stmt/
    // basic_block 也发生变化, 必须走标准路径发射对应 DW_LNS 操作码,
    // 否则 DWARF 消费者无法感知这些状态变化.
    if line_advance >= line_base as i64
        && line_advance <= max_line_incr
        && pc_advance <= min_insn as u64
        && file_advance == 0
        && column_advance == 0
        && !is_stmt_changed
        && !basic_block_changed
        && adjusted >= 0
        && adjusted < line_range as i64 * 2
    // sanity: fits in reasonable range
    {
        let opcode = opcode_base as i64 + adjusted;
        if opcode >= opcode_base as i64 && opcode <= 255 {
            if disc_changed {
                // 先发射 DW_LNE_set_discriminator, 再发 special opcode
                out.push(DW_LNS_extended_op);
                let disc_len_pos = out.len();
                out.push(0); // placeholder for length
                out.push(DW_LNE_set_discriminator);
                write_uleb128(out, e.discriminator as u64);
                let disc_bytes = (out.len() - disc_len_pos - 1) as u8;
                out[disc_len_pos] = disc_bytes;
            }
            out.push(opcode as u8);
            state.address = e.pc;
            state.line = e.line as i64;
            state.column = e.column;
            state.file = e.file_idx as u32 + 1;
            state.discriminator = e.discriminator as u32;
            return;
        }
    }

    // DW_LNS_const_add_pc 增强路径 (分析后暂不启用)
    //
    // DW_LNS_const_add_pc (0x08, 0 操作数) 隐式推进 PC:
    //   adjusted_opcode = (255 - opcode_base) % line_range  (通常 = 0)
    //   address += (255 - opcode_base) / line_range * min_insn
    //   即 address += 255 * min_insn (opcode_base=13, line_range=14 时)
    //
    // 理论用法: 先 emit const_add_pc (1 字节), 再 emit special opcode,
    // 总共 2 字节可表达 pc_advance ∈ [255*min_insn, 510*min_insn].
    // 对比标准序列 (DW_LNS_advance_pc uleb128 + DW_LNS_copy = 3-5 字节),
    // 节省 1-3 字节.
    //
    // 固有 trade-off (line_advance 冲突):
    //   const_add_pc 仅扩展 PC 表示范围, 不扩展 line 表示范围.
    //   后续 special opcode 的 line 增量仍受 [line_base, line_base+line_range-1]
    //   约束 (当前 = [-5, 8]). 当 line_advance 超出此区间时:
    //     - 需额外 DW_LNS_advance_line (sleb128) = +2-3 字节
    //     - 总计: const_add_pc(1) + advance_line(2-3) + special(1) = 4-5 字节
    //     - 对比标准序列: advance_line(2-3) + advance_pc(2) + copy(1) = 5-6 字节
    //     - 仅节省 1 字节, 不值得增加代码复杂度
    //   当 line_advance 在区间内时:
    //     - const_add_pc 路径: 2 字节, 但要求 pc_advance > 255*min_insn
    //     - 此场景在实际代码中罕见 (函数内 255+ 字节无行号变化)
    //
    // 结论: 收益场景窄 (pc_advance > 255 且 line_advance 小), 收益量小
    // (1 字节), 且与 line_advance 处理逻辑耦合. 暂不启用.
    // 未来若扩大 line_range (> 255) 或引入 multi-byte special opcode,
    // 可重新评估此路径.

    if file_advance != 0 {
        out.push(DW_LNS_set_file);
        write_uleb128(out, e.file_idx as u64 + 1);
        state.file = e.file_idx as u32 + 1;
    }
    if column_advance != 0 {
        out.push(DW_LNS_set_column);
        write_uleb128(out, e.column as u64);
        state.column = e.column;
    }
    if e.is_stmt != state.is_stmt {
        out.push(DW_LNS_negate_stmt);
        state.is_stmt = e.is_stmt;
    }
    if e.basic_block && !state.basic_block {
        out.push(DW_LNS_set_basic_block);
        state.basic_block = true;
    }
    if disc_changed {
        out.push(DW_LNS_extended_op);
        let disc_len_pos = out.len();
        out.push(0); // placeholder for length
        out.push(DW_LNE_set_discriminator);
        write_uleb128(out, e.discriminator as u64);
        let disc_bytes = (out.len() - disc_len_pos - 1) as u8;
        out[disc_len_pos] = disc_bytes;
    }
    if line_advance != 0 {
        out.push(DW_LNS_advance_line);
        write_sleb128(out, line_advance);
    }
    if pc_advance != 0 {
        out.push(DW_LNS_advance_pc);
        write_uleb128(out, pc_advance);
    }
    out.push(DW_LNS_copy);
    state.address = e.pc;
    state.line = e.line as i64;
    state.discriminator = e.discriminator as u32;
}

// .debug_aranges

fn build_aranges(cu: &CompileUnit, opts: &DebugOptions) -> (Vec<u8>, Vec<(u64, String)>) {
    let mut out = Vec::new();
    let mut relocs: Vec<(u64, String)> = Vec::new();
    let hdr_start = out.len();
    out.extend_from_slice(&[0u8; 4]); // unit_length
    out.extend_from_slice(&2u16.to_le_bytes()); // version = 2
    out.extend_from_slice(&0u32.to_le_bytes()); // debug_info_offset
    out.push(opts.arch.address_size());
    out.push(0); // segment_selector_size
                 // pad to 2 * address_size
    while out.len() % (2 * opts.arch.address_size() as usize) != 0 {
        out.push(0);
    }
    if cu.func_ranges.is_empty() {
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    } else {
        for (idx, &(lo, hi)) in cu.func_ranges.iter().enumerate() {
            // 零长/倒序的区间不发：`.debug_aranges` 是 gdb 用来「按地址找 CU」的索引，
            // 一条长度为 0 的表项不是「无意义」而是「说谎」（它声称本 CU 覆盖一段不存在的
            // 代码）。区间的递增与去重已由 `normalize_cu` 保证（`func_ranges` 与
            // `functions` 同序同长，下面按 `idx` 取名字因此不会错位）。
            if hi <= lo {
                continue;
            }
            let addr_offset = out.len() as u64;
            out.extend_from_slice(&lo.to_le_bytes());
            // Track relocation for this address
            if idx < cu.functions.len() {
                relocs.push((addr_offset, cu.functions[idx].name.clone()));
            }
            out.extend_from_slice(&(hi - lo).to_le_bytes());
        }
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
    }
    let unit_len = (out.len() - hdr_start - 4) as u32;
    out[hdr_start..hdr_start + 4].copy_from_slice(&unit_len.to_le_bytes());
    (out, relocs)
}

// .debug_frame (CFI v1.0)

fn build_debug_frame(cu: &CompileUnit, opts: &DebugOptions) -> Vec<u8> {
    let mut out = Vec::new();
    // CIE
    let cie_start = out.len();
    out.extend_from_slice(&[0u8; 4]); // length
    out.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes()); // CIE_id
    out.push(1); // version
    out.push(0); // augmentation
    write_uleb128(&mut out, 1); // code_alignment_factor
    write_sleb128(&mut out, -8); // data_alignment_factor
    write_uleb128(&mut out, opts.arch.dwarf_reg_ra() as u64); // return_address_register
    out.push(0); // augmentation_data length
                 // initial instructions: CFA = rsp + 8
    out.push(DW_CFA_def_cfa);
    write_uleb128(&mut out, opts.arch.cfa_register() as u64);
    write_uleb128(&mut out, 8);
    out.push(DW_CFA_offset | (opts.arch.dwarf_reg_ra() & 0x3f));
    write_uleb128(&mut out, 1); // offset = 8 / data_align = 8 = 1
    out.push(DW_CFA_nop);
    let cie_len = (out.len() - cie_start - 4) as u32;
    out[cie_start..cie_start + 4].copy_from_slice(&cie_len.to_le_bytes());
    let cie_id_off = cie_start + 4;

    // FDEs
    for &(lo, hi) in &cu.func_ranges {
        if hi <= lo {
            continue;
        }
        let fde_start = out.len();
        out.extend_from_slice(&[0u8; 4]); // length
        let cie_ptr = (cie_id_off as i64 - (fde_start as i64 + 4)) as u32;
        out.extend_from_slice(&cie_ptr.to_le_bytes());
        out.extend_from_slice(&lo.to_le_bytes());
        out.extend_from_slice(&(hi - lo).to_le_bytes());
        out.push(0); // augmentation length
                     // 写 CFI rows
        let mut pc_off: u64 = 0;
        let fde_size = hi - lo;
        let rows: Vec<CfiRow> = cu
            .cfi_rows
            .iter()
            .copied()
            .filter(|r| r.pc >= lo && r.pc < hi)
            .collect();
        for row in &rows {
            let advance = row.pc - lo;
            if advance > pc_off {
                let diff = advance - pc_off;
                if diff < 0x40 {
                    out.push(DW_CFA_advance_loc | (diff as u8 & 0x3f));
                } else {
                    out.push(DW_CFA_advance_loc);
                    write_uleb128(&mut out, diff);
                }
                pc_off = advance;
            }
            out.push(DW_CFA_def_cfa);
            write_uleb128(&mut out, row.cfa_reg as u64);
            write_uleb128(&mut out, row.cfa_off as u64);
            for &(reg, off) in row.saved {
                out.push(DW_CFA_offset | (reg & 0x3f));
                write_uleb128(&mut out, off as u64);
            }
        }
        // 末尾: advance 到函数结束, 恢复
        if pc_off < fde_size {
            let diff = fde_size - pc_off;
            out.push(DW_CFA_advance_loc);
            write_uleb128(&mut out, diff);
        }
        out.push(DW_CFA_def_cfa);
        write_uleb128(&mut out, opts.arch.cfa_register() as u64);
        write_uleb128(&mut out, 8);
        out.push(DW_CFA_nop);
        let fde_len = (out.len() - fde_start - 4) as u32;
        out[fde_start..fde_start + 4].copy_from_slice(&fde_len.to_le_bytes());
    }
    let _ = DW_CFA_extended;
    out
}

// .debug_pubnames / .debug_pubtypes / .debug_names

fn build_pubnames(cu: &CompileUnit, _opts: &DebugOptions) -> (Vec<u8>, Vec<u8>) {
    let mut pubnames = Vec::new();
    let mut pubtypes = Vec::new();

    // pubnames
    let pn_start = pubnames.len();
    pubnames.extend_from_slice(&[0u8; 4]);
    pubnames.extend_from_slice(&2u16.to_le_bytes());
    pubnames.extend_from_slice(&0u32.to_le_bytes());
    pubnames.extend_from_slice(&cu.low_pc.to_le_bytes());
    pubnames.extend_from_slice(&cu.high_pc.to_le_bytes());
    for f in &cu.functions {
        if !f.is_external {
            continue;
        }
        pubnames.extend_from_slice(f.name.as_bytes());
        pubnames.push(0);
        pubnames.extend_from_slice(&f.low_pc.to_le_bytes());
    }
    pubnames.extend_from_slice(&0u32.to_le_bytes());
    let pn_len = (pubnames.len() - pn_start - 4) as u32;
    pubnames[pn_start..pn_start + 4].copy_from_slice(&pn_len.to_le_bytes());

    // pubtypes
    let pt_start = pubtypes.len();
    pubtypes.extend_from_slice(&[0u8; 4]);
    pubtypes.extend_from_slice(&2u16.to_le_bytes());
    pubtypes.extend_from_slice(&0u32.to_le_bytes());
    pubtypes.extend_from_slice(&cu.low_pc.to_le_bytes());
    pubtypes.extend_from_slice(&cu.high_pc.to_le_bytes());
    for t in &cu.types {
        pubtypes.extend_from_slice(t.name.as_bytes());
        pubtypes.push(0);
        pubtypes.extend_from_slice(&cu.low_pc.to_le_bytes());
    }
    pubtypes.extend_from_slice(&0u32.to_le_bytes());
    let pt_len = (pubtypes.len() - pt_start - 4) as u32;
    pubtypes[pt_start..pt_start + 4].copy_from_slice(&pt_len.to_le_bytes());

    (pubnames, pubtypes)
}

/// 简化版 .debug_names（DWARF 5 头）
fn build_debug_names(cu: &CompileUnit, _opts: &DebugOptions) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0u8; 4]); // unit_length 占位
    out.extend_from_slice(&5u16.to_le_bytes()); // version = 5
    out.push(0);
    out.push(0);
    out.extend_from_slice(&1u32.to_le_bytes()); // comp_unit_count
    out.extend_from_slice(&0u32.to_le_bytes()); // local_type_unit_count
    out.extend_from_slice(&0u32.to_le_bytes()); // foreign_type_unit_count
    out.extend_from_slice(&1u32.to_le_bytes()); // bucket_count
    let name_count = cu.functions.len() as u32;
    out.extend_from_slice(&name_count.to_le_bytes());
    // abbrev table: 1 entry (DW_IDX_compile_unit, DW_FORM_data1)
    out.extend_from_slice(&1u32.to_le_bytes());
    out.push(1); // DW_IDX_compile_unit
    out.push(DW_FORM_data1 as u8);
    out.push(0); // 终止
                 // bucket table
    out.extend_from_slice(&0u32.to_le_bytes());
    // name table
    for f in &cu.functions {
        out.extend_from_slice(f.name.as_bytes());
        out.push(0);
        out.push(0); // 1 个 idx_entry, value 0
    }
    let total = (out.len() - 4) as u32;
    out[0..4].copy_from_slice(&total.to_le_bytes());
    out
}

// .debug_macro

fn build_debug_macro(cu: &CompileUnit, _opts: &DebugOptions) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&4u16.to_le_bytes()); // version = 4
    out.push(0); // flags
    out.push(0); // debug_line_offset (4 bytes placeholder)
    out.push(0);
    out.push(0);
    out.push(0);
    for f in &cu.line_files {
        out.push(0x1d); // DW_MACRO_define_strx (DWARF 5) - 我们用 4 的扩展: define_str
                        // 严格意义上 DWARF 4 调试宏用 DW_MACRO_define (0x01) + DW_FORM_string
        out.push(0x01); // DW_MACRO_define
        out.extend_from_slice(f.as_bytes());
        out.push(0);
    }
    out.push(0); // 终止
    out
}

// DWARF v5 新增节: .debug_str_offsets / .debug_addr / .debug_line_str

/// Build .debug_str_offsets section (DWARF v5 section 6.1.1.2)
/// Contains a header followed by an array of offsets into .debug_str.
/// Each offset references a string used via DW_FORM_strx* forms.
/// Currently emits a minimal valid section (header + empty offset table)
/// since we still use DW_FORM_strp for string references.
fn build_str_offsets(_cu: &CompileUnit, opts: &DebugOptions) -> Vec<u8> {
    if opts.dwarf_version < 5 {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Section header: unit_length(4) + version(2) + padding(2) = 8 bytes
    out.extend_from_slice(&[0u8; 4]); // unit_length placeholder
    out.extend_from_slice(&5u16.to_le_bytes()); // version = 5
    out.extend_from_slice(&0u16.to_le_bytes()); // padding
                                                // No offset entries (we use DW_FORM_strp, not DW_FORM_strx*)
    let unit_len = (out.len() - 4) as u32;
    out[0..4].copy_from_slice(&unit_len.to_le_bytes());
    out
}

/// Build .debug_addr section (DWARF v5 section 6.1.1.3)
/// Contains a header followed by address table entries.
/// Currently emits a minimal valid section since we still use
/// DW_FORM_addr for address references.
fn build_addr(_cu: &CompileUnit, opts: &DebugOptions) -> Vec<u8> {
    if opts.dwarf_version < 5 {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Section header: unit_length(4) + version(2) + address_size(1) + padding(1) = 8 bytes
    out.extend_from_slice(&[0u8; 4]); // unit_length placeholder
    out.extend_from_slice(&5u16.to_le_bytes()); // version = 5
    out.push(opts.arch.address_size()); // address_size
    out.push(0); // padding
                 // No address entries (we use DW_FORM_addr, not DW_FORM_addrx*)
    let unit_len = (out.len() - 4) as u32;
    out[0..4].copy_from_slice(&unit_len.to_le_bytes());
    out
}

/// Build .debug_line_str section (DWARF v5 section 6.2.4)
/// Contains strings referenced by the line program via DW_FORM_line_strp.
/// Currently the line program uses DW_FORM_string (inline), so this
/// section is empty. Reserved for future indexed line string support.
fn build_line_str(_cu: &CompileUnit, opts: &DebugOptions) -> Vec<u8> {
    if opts.dwarf_version < 5 {
        return Vec::new();
    }
    // Empty section - line program uses DW_FORM_string inline
    Vec::new()
}

// Split-dwarf

struct SplitDwarfOutput {
    info_dwo: Vec<u8>,
    abbrev_dwo: Vec<u8>,
    str_dwo: Vec<u8>,
    line_dwo: Vec<u8>,
    macro_dwo: Vec<u8>,
    rnglists_dwo: Vec<u8>,
    loclists_dwo: Vec<u8>,
    skeleton: Vec<u8>,
    skeleton_type: Vec<u8>,
}

fn build_split_dwarf(cu: &CompileUnit, opts: &DebugOptions) -> SplitDwarfOutput {
    let dwarf_ver = opts.dwarf_version;
    // DWO info: 写一个 skeleton CU 头
    let mut info = Vec::new();
    info.extend_from_slice(&[0u8; 4]); // unit_length
    info.extend_from_slice(&(dwarf_ver as u16).to_le_bytes()); // version
    if dwarf_ver >= 5 {
        // DWARF v5: unit_type(1) + address_size(1) + abbrev_offset(4)
        info.push(DW_UT_compile);
        info.push(opts.arch.address_size());
        info.extend_from_slice(&0u32.to_le_bytes()); // abbrev offset
    } else {
        // DWARF v4: abbrev_offset(4) + address_size(1)
        info.extend_from_slice(&0u32.to_le_bytes()); // abbrev offset
        info.push(opts.arch.address_size());
    }
    // dwo_id (placeholder)
    info.extend_from_slice(&0u64.to_le_bytes());
    // empty children
    info.push(0);
    let ilen = (info.len() - 4) as u32;
    info[0..4].copy_from_slice(&ilen.to_le_bytes());

    // 简化 abbrev: 1 个空 CU 缩写
    let abbrev = vec![1, DW_TAG_compile_unit as u8, DW_CHILDREN_no, 0, 0, 0];
    let str_dwo = cu.source_name.as_bytes().to_vec();
    let (line_dwo, _line_dwo_relocs) = build_line_program(cu, opts);
    let macro_dwo = build_debug_macro(cu, opts);

    // Skeleton CU
    let mut skeleton = Vec::new();
    skeleton.extend_from_slice(&[0u8; 4]);
    skeleton.extend_from_slice(&(dwarf_ver as u16).to_le_bytes()); // version
    if dwarf_ver >= 5 {
        // DWARF v5: unit_type(1) + address_size(1) + abbrev_offset(4)
        skeleton.push(DW_UT_compile);
        skeleton.push(opts.arch.address_size());
        skeleton.extend_from_slice(&0u32.to_le_bytes()); // abbrev offset
    } else {
        // DWARF v4: abbrev_offset(4) + address_size(1)
        skeleton.extend_from_slice(&0u32.to_le_bytes()); // abbrev offset
        skeleton.push(opts.arch.address_size());
    }
    let sk_attrs: Vec<(u16, u16)> = vec![
        (DW_AT_name, DW_FORM_strp),
        (DW_AT_comp_dir, DW_FORM_strp),
        (DW_AT_GNU_dwo_id, DW_FORM_data8),
        (DW_AT_GNU_dwo_name, DW_FORM_strp),
    ];
    let mut abb2 = AbbrevBuilder::default();
    let code = abb2.get_or_create(DW_TAG_compile_unit, DW_CHILDREN_no, &sk_attrs);
    write_uleb128(&mut skeleton, code as u64);
    let mut strs = StringTable::new();
    write_attr_strp(&mut skeleton, strs.intern(&cu.source_name));
    if let Some(cd) = &cu.comp_dir {
        write_attr_strp(&mut skeleton, strs.intern(cd));
    }
    skeleton.extend_from_slice(&0u64.to_le_bytes()); // dwo_id
    write_attr_strp(&mut skeleton, strs.intern(&format!("{}.dwo", cu.source_name)));
    skeleton.push(0);
    let sklen = (skeleton.len() - 4) as u32;
    skeleton[0..4].copy_from_slice(&sklen.to_le_bytes());

    SplitDwarfOutput {
        info_dwo: info,
        abbrev_dwo: abbrev,
        str_dwo,
        line_dwo,
        macro_dwo,
        rnglists_dwo: Vec::new(),
        loclists_dwo: Vec::new(),
        skeleton,
        skeleton_type: Vec::new(),
    }
}

// ELF 节列表（兼容旧 API）

pub fn dwarf_elf_sections(dbg: &DebugSections) -> Vec<ElfSection> {
    dbg.to_elf_sections(false)
}

// BTF (Binary Type Format, BPF Type Format)

/// 生成含 int + dcc_probe 结构体的 BTF（供 pahole/llvm-btf 探测）
pub fn build_btf_probe() -> Vec<u8> {
    let strings = b"\0int\0dcc_probe\0val\0";
    let type_off = 24u32;

    let mut types = Vec::new();
    // type 1: int (32-bit signed)
    types.extend_from_slice(&1u32.to_le_bytes()); // name_off "int"
    types.extend_from_slice(&BTF_KIND_INT.to_le_bytes());
    let int_enc = 32u32 << 24; // 32 bits, offset 0
    types.extend_from_slice(&int_enc.to_le_bytes());
    // type 2: struct dcc_probe { int val; } size 4
    types.extend_from_slice(&5u32.to_le_bytes()); // name_off "dcc_probe"
    let struct_info = (1u32 << 16) | BTF_KIND_STRUCT; // vlen=1
    types.extend_from_slice(&struct_info.to_le_bytes());
    types.extend_from_slice(&4u32.to_le_bytes()); // size
    types.extend_from_slice(&16u32.to_le_bytes()); // member name "val"
    types.extend_from_slice(&1u32.to_le_bytes()); // member type id 1
    types.extend_from_slice(&0u32.to_le_bytes()); // member offset bits

    let type_len = types.len() as u32;
    let str_section_off = type_off + type_len;

    let mut btf = Vec::new();
    btf.extend_from_slice(&0xEB9F_u16.to_le_bytes());
    btf.extend_from_slice(&1u8.to_le_bytes());
    btf.extend_from_slice(&0u32.to_le_bytes());
    btf.extend_from_slice(&24u32.to_le_bytes()); // hdr_len
    btf.extend_from_slice(&type_off.to_le_bytes());
    btf.extend_from_slice(&type_len.to_le_bytes());
    btf.extend_from_slice(&str_section_off.to_le_bytes());
    btf.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    btf.extend_from_slice(&types);
    btf.extend_from_slice(strings);
    btf
}

/// 兼容旧名
pub fn build_btf_header() -> Vec<u8> {
    build_btf_probe()
}

/// BTF 字符串表：以 \0 开头，每个字符串以 \0 结尾
struct BtfStringTable {
    data: Vec<u8>,
    map: std::collections::HashMap<String, u32>,
}

impl BtfStringTable {
    fn new() -> Self {
        Self {
            data: vec![0], // BTF 字符串表以空字符串（\0）开头
            map: std::collections::HashMap::new(),
        }
    }

    /// 插入字符串，返回其在字符串表中的偏移
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(&off) = self.map.get(s) {
            return off;
        }
        let off = self.data.len() as u32;
        self.data.extend_from_slice(s.as_bytes());
        self.data.push(0);
        self.map.insert(s.to_string(), off);
        off
    }

    fn as_bytes(&self) -> &[u8] {
        &self.data
    }
}

/// BTF 类型编码器：收集类型并分配 ID
struct BtfTypeEncoder {
    types: Vec<Vec<u8>>, // 每个元素的编码后的 type record
    name_to_id: std::collections::HashMap<String, u32>,
}

impl BtfTypeEncoder {
    fn new() -> Self {
        Self {
            types: Vec::new(),
            name_to_id: std::collections::HashMap::new(),
        }
    }

    /// 当前已编码的类型数量（ID 从 1 开始）
    fn next_id(&self) -> u32 {
        (self.types.len() + 1) as u32
    }

    /// 编码一个 BTF 类型记录
    /// name_off: 字符串表偏移
    /// kind: BTF_KIND_*
    /// vlen: 成员/参数数量
    /// size_or_type: 大小（struct/union/enum）或类型 ID（ptr/const 等）
    /// extra: 附加数据（成员、参数等）
    fn add_type(
        &mut self,
        name_off: u32,
        kind: u32,
        vlen: u32,
        size_or_type: u32,
        extra: &[u8],
    ) -> u32 {
        let id = self.next_id();
        let mut record = Vec::new();
        record.extend_from_slice(&name_off.to_le_bytes());
        // info: kind_flag=0, vlen, kind
        let info = (kind << 24) | (vlen & 0xFFFF);
        record.extend_from_slice(&info.to_le_bytes());
        record.extend_from_slice(&size_or_type.to_le_bytes());
        record.extend_from_slice(extra);
        self.types.push(record);
        id
    }

    /// 注册类型名到 ID 的映射
    fn register_name(&mut self, name: &str, id: u32) {
        if !name.is_empty() {
            self.name_to_id.insert(name.to_string(), id);
        }
    }

    /// 查找已注册的类型 ID
    fn lookup_name(&self, name: &str) -> Option<u32> {
        self.name_to_id.get(name).copied()
    }
}
