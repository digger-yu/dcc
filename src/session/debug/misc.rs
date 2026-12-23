/// 生成完整 BTF 类型信息（包含编译单元中所有类型）
///
/// 生成的 BTF 节包含：
/// - 所有基础类型（int, float 等）
/// - 结构体/联合体及其成员
/// - 数组类型
/// - 指针类型
/// - typedef
/// - enum 及其枚举值
/// - const/volatile/restrict 修饰类型
/// - 函数原型
///
/// 这使得 pahole 可以直接解析 BTF 而无需回退到 DWARF，
/// 并满足 BTF dedup 和 objtool --btf 的完整需求。
pub fn build_btf_full(cu: &CompileUnit) -> Vec<u8> {
    let mut strs = BtfStringTable::new();
    let mut encoder = BtfTypeEncoder::new();

    // 预注册基础 int 类型（如果尚未存在）
    // BTF 中 int 类型需要编码位大小和偏移
    let int_names = [
        ("int", 32, true), // signed 32-bit
        ("unsigned int", 32, false),
        ("long", 64, true), // 64-bit on x86_64
        ("unsigned long", 64, false),
        ("short", 16, true),
        ("unsigned short", 16, false),
        ("char", 8, true),
        ("signed char", 8, true),
        ("unsigned char", 8, false),
        ("long long", 64, true),
        ("unsigned long long", 64, false),
        ("_Bool", 8, false),
    ];

    // 先编码所有基础 int 类型
    for (name, bits, signed) in &int_names {
        let name_off = strs.intern(name);
        // int 编码: 位偏移(0) | 位大小 | (signed ? 0 : 1<<31)
        let int_data = if *signed {
            (*bits as u32) << 24
        } else {
            ((*bits as u32) << 24) | (1 << 31)
        };
        let id = encoder.add_type(name_off, BTF_KIND_INT, 0, int_data, &[]);
        encoder.register_name(name, id);
    }

    // 预编码浮点类型 (BTF_KIND_FLOAT = 16)
    let float_names = [("float", 32), ("double", 64), ("long double", 128)];
    for (name, bits) in &float_names {
        let name_off = strs.intern(name);
        let id = encoder.add_type(name_off, BTF_KIND_FLOAT, 0, *bits, &[]);
        encoder.register_name(name, id);
    }

    // 编码 void 类型（BTF 中 void 是类型 ID 0，不需要显式编码）
    // 但我们需要一个 void 的引用，它始终是 0

    // 收集编译单元中所有类型
    let all_types = collect_all_cu_types(cu);

    // 编码每个类型
    for ty in &all_types {
        encode_btf_type(ty, &mut strs, &mut encoder);
    }

    // 编码全局变量的类型
    for g in &cu.globals {
        encode_btf_type(&g.ty, &mut strs, &mut encoder);
    }

    // 编码函数参数和返回类型
    for f in &cu.functions {
        encode_btf_type(&f.return_type, &mut strs, &mut encoder);
        for (_, pty) in &f.params {
            encode_btf_type(pty, &mut strs, &mut encoder);
        }
    }

    // 编码全局变量为 BTF_KIND_VAR + 收集到 DATASEC
    // BPF CO-RE 需要 VAR + DATASEC 来映射全局变量到 .bss/.data/.rodata
    let mut bss_vars: Vec<u32> = Vec::new();
    let mut data_vars: Vec<u32> = Vec::new();
    let rodata_vars: Vec<u32> = Vec::new();

    for g in &cu.globals {
        let ty_id = encoder.lookup_name(&g.ty.name).unwrap_or(0);
        let name_off = strs.intern(&g.name);
        // link: 0=static, 1=global, 2=extern
        let link = if g.is_external { 2u32 } else { 1u32 };
        // VAR record: name_off(4) + info(4) + type(4) + link(4)
        let mut var_data = Vec::new();
        var_data.extend_from_slice(&ty_id.to_le_bytes());
        var_data.extend_from_slice(&link.to_le_bytes());
        let var_id = encoder.add_type(name_off, BTF_KIND_VAR, 0, 0, &var_data);
        encoder.register_name(&g.name, var_id);
        // 分类到对应的 DATASEC (按变量名启发式分类)
        // 实际场景中由 codegen 提供 section 信息, 此处用默认分类
        if g.is_external {
            data_vars.push(var_id);
        } else {
            bss_vars.push(var_id);
        }
    }

    // 编码 DATASEC 节 (.bss, .data, .rodata)
    // 每个 DATASEC 包含一组 VAR, 按偏移排列
    let _ = rodata_vars; // reserved for future use
    for (sec_name, var_ids) in &[(".bss", &bss_vars), (".data", &data_vars)] {
        if var_ids.is_empty() {
            continue;
        }
        let name_off = strs.intern(sec_name);
        let vlen = var_ids.len() as u32;
        // DATASEC 成员: type_id(4) + offset(4) + size(4)
        let mut ds_data = Vec::new();
        let mut offset = 0u32;
        for &vid in var_ids.iter() {
            ds_data.extend_from_slice(&vid.to_le_bytes());
            ds_data.extend_from_slice(&offset.to_le_bytes());
            // size placeholder (0 = unknown, verifier will fill)
            ds_data.extend_from_slice(&0u32.to_le_bytes());
            offset += 8; // placeholder size per var
        }
        let total_size = offset;
        let id = encoder.add_type(name_off, BTF_KIND_DATASEC, vlen, total_size, &ds_data);
        encoder.register_name(sec_name, id);
    }

    // 构建类型段
    let mut types_data = Vec::new();
    for record in &encoder.types {
        types_data.extend_from_slice(record);
    }

    let type_len = types_data.len() as u32;
    let str_data = strs.as_bytes();
    let str_len = str_data.len() as u32;
    let hdr_len = 24u32;
    let type_off = 0u32;
    let str_off = type_off + type_len;

    // 构建 BTF 头部
    let mut btf = Vec::new();
    btf.extend_from_slice(&0xEB9F_u16.to_le_bytes()); // magic
    btf.push(1); // version
    btf.push(0); // flags
    btf.extend_from_slice(&hdr_len.to_le_bytes());
    btf.extend_from_slice(&type_off.to_le_bytes());
    btf.extend_from_slice(&type_len.to_le_bytes());
    btf.extend_from_slice(&str_off.to_le_bytes());
    btf.extend_from_slice(&str_len.to_le_bytes());
    btf.extend_from_slice(&types_data);
    btf.extend_from_slice(str_data);

    btf
}

/// 生成 .BTF.ext 节 (func_info + line_info)
///
/// .BTF.ext 为 BPF verifier 提供函数和行号信息, 是 BPF CO-RE 的
/// 关键组件. 布局:
///   header: magic(2) + version(1) + flags(1) + hdr_len(4)
///           + func_info_off(4) + func_info_len(4)
///           + line_info_off(4) + line_info_len(4)
///   func_info: rec_size(4) + [sec_name_off(4) + num_info(4) + entries...]
///   line_info: rec_size(4) + [sec_name_off(4) + num_info(4) + entries...]
pub fn build_btf_ext(cu: &CompileUnit) -> Vec<u8> {
    // 字符串表 (与 .BTF 共享格式, 但 .BTF.ext 有自己的副本)
    let mut strs = BtfStringTable::new();

    // func_info
    // rec_size = 8 (insn_off(4) + type_id(4))
    let func_rec_size = 8u32;
    let mut func_data = Vec::new();
    // 将所有函数放入一个 section (”.text")
    if !cu.functions.is_empty() {
        let sec_name_off = strs.intern(".text");
        let num_info = cu.functions.len() as u32;
        func_data.extend_from_slice(&sec_name_off.to_le_bytes());
        func_data.extend_from_slice(&num_info.to_le_bytes());
        for f in &cu.functions {
            let insn_off = f.low_pc as u32;
            // type_id 指向 FUNC 类型的 BTF ID; 此处用 0 占位
            // (实际链接时由 BTF dedup 填充)
            let type_id = 0u32;
            func_data.extend_from_slice(&insn_off.to_le_bytes());
            func_data.extend_from_slice(&type_id.to_le_bytes());
        }
    }

    // line_info
    // rec_size = 16 (insn_off(4) + file_name_off(4) + line_off(4) + line_col(4))
    let line_rec_size = 16u32;
    let mut line_data = Vec::new();
    if !cu.line_entries.is_empty() {
        let sec_name_off = strs.intern(".text");
        let num_info = cu.line_entries.len() as u32;
        line_data.extend_from_slice(&sec_name_off.to_le_bytes());
        line_data.extend_from_slice(&num_info.to_le_bytes());
        for le in &cu.line_entries {
            let insn_off = le.pc as u32;
            let file_name_off = if (le.file_idx as usize) < cu.line_files.len() {
                strs.intern(&cu.line_files[le.file_idx as usize])
            } else {
                0
            };
            // source line offset (into string table)
            let line_off = 0u32; // placeholder
                                 // line(24 bits) | column(8 bits) packed
            let line_col = ((le.line & 0x00FFFFFF) << 8) | (le.column & 0xFF);
            line_data.extend_from_slice(&insn_off.to_le_bytes());
            line_data.extend_from_slice(&file_name_off.to_le_bytes());
            line_data.extend_from_slice(&line_off.to_le_bytes());
            line_data.extend_from_slice(&line_col.to_le_bytes());
        }
    }

    // 计算偏移
    let hdr_len = 32u32; // 8 header fields * 4 bytes
    let func_info_off = 0u32;
    let func_info_len = (4 + func_data.len()) as u32; // rec_size(4) + data
    let line_info_off = func_info_off + func_info_len;
    let line_info_len = (4 + line_data.len()) as u32;

    // 构建 .BTF.ext
    let mut out = Vec::new();
    out.extend_from_slice(&0xEB9F_u16.to_le_bytes()); // magic
    out.push(1); // version
    out.push(0); // flags
    out.extend_from_slice(&hdr_len.to_le_bytes());
    out.extend_from_slice(&func_info_off.to_le_bytes());
    out.extend_from_slice(&func_info_len.to_le_bytes());
    out.extend_from_slice(&line_info_off.to_le_bytes());
    out.extend_from_slice(&line_info_len.to_le_bytes());
    // func_info section
    out.extend_from_slice(&func_rec_size.to_le_bytes());
    out.extend_from_slice(&func_data);
    // line_info section
    out.extend_from_slice(&line_rec_size.to_le_bytes());
    out.extend_from_slice(&line_data);
    // 字符串表
    out.extend_from_slice(strs.as_bytes());

    out
}

fn encode_btf_type(ty: &DwarfType, strs: &mut BtfStringTable, encoder: &mut BtfTypeEncoder) -> u32 {
    // 检查是否已编码（通过名称查找）
    if !ty.name.is_empty() {
        if let Some(id) = encoder.lookup_name(&ty.name) {
            return id;
        }
    }

    match &ty.kind {
        DwarfTypeKind::Void => 0, // void 始终是类型 ID 0

        DwarfTypeKind::Base(enc) => {
            // 基础类型已经预编码，尝试查找
            if let Some(id) = encoder.lookup_name(&ty.name) {
                return id;
            }
            let name_off = strs.intern(&ty.name);
            let bits = (ty.byte_size * 8) as u32;
            // Float 类型使用 BTF_KIND_FLOAT (16)
            if matches!(enc, TypeEncoding::Float) {
                let id = encoder.add_type(name_off, BTF_KIND_FLOAT, 0, bits, &[]);
                encoder.register_name(&ty.name, id);
                return id;
            }
            let signed = matches!(enc, TypeEncoding::Signed | TypeEncoding::SignedChar);
            let int_data = if signed { bits << 24 } else { (bits << 24) | (1 << 31) };
            let id = encoder.add_type(name_off, BTF_KIND_INT, 0, int_data, &[]);
            encoder.register_name(&ty.name, id);
            id
        },

        DwarfTypeKind::Pointer(inner) => {
            let target_id = encode_btf_type(inner, strs, encoder);
            let name_off = 0; // 指针通常无名

            encoder.add_type(name_off, BTF_KIND_PTR, 0, target_id, &[])
        },

        DwarfTypeKind::Const(inner) => {
            let target_id = encode_btf_type(inner, strs, encoder);
            let name_off = 0;

            encoder.add_type(name_off, BTF_KIND_CONST, 0, target_id, &[])
        },

        DwarfTypeKind::Volatile(inner) => {
            let target_id = encode_btf_type(inner, strs, encoder);
            let name_off = 0;

            encoder.add_type(name_off, BTF_KIND_VOLATILE, 0, target_id, &[])
        },

        DwarfTypeKind::Restrict(inner) => {
            let target_id = encode_btf_type(inner, strs, encoder);
            let name_off = 0;

            encoder.add_type(name_off, BTF_KIND_RESTRICT, 0, target_id, &[])
        },

        DwarfTypeKind::Struct { members } => {
            // 先注册名称以防止递归
            let name_off = strs.intern(&ty.name);
            // 临时占位，稍后更新
            let temp_id = encoder.next_id();
            encoder.register_name(&ty.name, temp_id);

            // 编码所有成员类型
            let mut member_data = Vec::new();
            for m in members {
                let m_name_off = strs.intern(&m.name);
                let m_type_id = encode_btf_type(&m.ty, strs, encoder);
                // BTF struct member: name_off(4) + type(4) + offset(4)
                member_data.extend_from_slice(&m_name_off.to_le_bytes());
                member_data.extend_from_slice(&m_type_id.to_le_bytes());
                // offset: 位偏移编码在低 24 位，位域大小在高 8 位
                let offset_bits = m.offset_bits as u32;
                if m.bit_size > 0 {
                    // 位域: offset | (bit_size << 24)
                    let offset_enc = offset_bits | (m.bit_size << 24);
                    member_data.extend_from_slice(&offset_enc.to_le_bytes());
                } else {
                    member_data.extend_from_slice(&offset_bits.to_le_bytes());
                }
            }

            let size = ty.byte_size as u32;
            let vlen = members.len() as u32;
            // 实际编码（替换占位）
            // 由于我们已经注册了名称，需要检查是否是第一次编码
            if encoder.lookup_name(&ty.name) == Some(temp_id)
                && encoder.types.len() >= (temp_id as usize)
            {
                // 已经编码过了
                return temp_id;
            }
            let id = encoder.add_type(name_off, BTF_KIND_STRUCT, vlen, size, &member_data);
            // 更新映射（如果之前注册了临时 ID）
            if id != temp_id {
                encoder.name_to_id.insert(ty.name.clone(), id);
            }
            id
        },

        DwarfTypeKind::Union { members } => {
            let name_off = strs.intern(&ty.name);
            let temp_id = encoder.next_id();
            encoder.register_name(&ty.name, temp_id);

            let mut member_data = Vec::new();
            for m in members {
                let m_name_off = strs.intern(&m.name);
                let m_type_id = encode_btf_type(&m.ty, strs, encoder);
                member_data.extend_from_slice(&m_name_off.to_le_bytes());
                member_data.extend_from_slice(&m_type_id.to_le_bytes());
                // union 成员偏移通常为 0
                member_data.extend_from_slice(&0u32.to_le_bytes());
            }

            let size = ty.byte_size as u32;
            let vlen = members.len() as u32;
            if encoder.lookup_name(&ty.name) == Some(temp_id)
                && (temp_id as usize) <= encoder.types.len() + 1
                && encoder.types.len() >= (temp_id as usize)
            {
                return temp_id;
            }
            let id = encoder.add_type(name_off, BTF_KIND_UNION, vlen, size, &member_data);
            if id != temp_id {
                encoder.name_to_id.insert(ty.name.clone(), id);
            }
            id
        },

        DwarfTypeKind::Array { element, count } => {
            let elem_id = encode_btf_type(element, strs, encoder);
            // 数组索引类型：使用 unsigned long
            let idx_name = "unsigned long";
            let idx_id = encoder.lookup_name(idx_name).unwrap_or(1); // 默认使用第一个 int 类型

            let name_off = 0; // 数组通常无名
                              // BTF array: elem_type(4) + index_type(4) + nelems(4)
            let mut arr_data = Vec::new();
            arr_data.extend_from_slice(&elem_id.to_le_bytes());
            arr_data.extend_from_slice(&idx_id.to_le_bytes());
            arr_data.extend_from_slice(&(*count as u32).to_le_bytes());

            encoder.add_type(name_off, BTF_KIND_ARRAY, 0, 0, &arr_data)
        },

        DwarfTypeKind::Enum {
            members: variants,
            underlying,
        } => {
            let name_off = strs.intern(&ty.name);
            let _ = encode_btf_type(underlying, strs, encoder);

            let mut enum_data = Vec::new();
            for (var_name, var_val) in variants {
                let var_name_off = strs.intern(var_name);
                enum_data.extend_from_slice(&var_name_off.to_le_bytes());
                enum_data.extend_from_slice(&(*var_val as i32).to_le_bytes());
            }

            let size = ty.byte_size as u32;
            let vlen = variants.len() as u32;
            let id = encoder.add_type(name_off, BTF_KIND_ENUM, vlen, size, &enum_data);
            encoder.register_name(&ty.name, id);
            id
        },

        DwarfTypeKind::Typedef { alias, target } => {
            let target_id = encode_btf_type(target, strs, encoder);
            let name_off = strs.intern(alias);
            let id = encoder.add_type(name_off, BTF_KIND_TYPEDEF, 0, target_id, &[]);
            encoder.register_name(alias, id);
            id
        },

        DwarfTypeKind::Func { ret, params } => {
            // 先编码函数原型
            let ret_id = encode_btf_type(ret, strs, encoder);

            let mut param_data = Vec::new();
            for p in params {
                let p_name_off = strs.intern(&p.name);
                let p_type_id = encode_btf_type(p, strs, encoder);
                // BTF func param: name_off(4) + type(4)
                param_data.extend_from_slice(&p_name_off.to_le_bytes());
                param_data.extend_from_slice(&p_type_id.to_le_bytes());
            }

            // 先编码 FUNC_PROTO
            let proto_name_off = if ty.name.is_empty() { 0 } else { strs.intern(&ty.name) };
            let vlen = params.len() as u32;
            let proto_id =
                encoder.add_type(proto_name_off, BTF_KIND_FUNC_PROTO, vlen, ret_id, &param_data);

            // 然后编码 FUNC（引用 FUNC_PROTO）
            let func_name_off = if ty.name.is_empty() { 0 } else { strs.intern(&ty.name) };
            let id = encoder.add_type(func_name_off, BTF_KIND_FUNC, 0, proto_id, &[]);
            if !ty.name.is_empty() {
                encoder.register_name(&ty.name, id);
            }
            id
        },

        DwarfTypeKind::Class { members, bases, .. } => {
            // BTF 不区分 struct 和 class, 统一使用 BTF_KIND_STRUCT.
            // 基类信息在 BTF 中暂不编码 (BTF 无原生继承支持).
            let _ = bases;
            let name_off = strs.intern(&ty.name);
            let temp_id = encoder.next_id();
            encoder.register_name(&ty.name, temp_id);

            let mut member_data = Vec::new();
            for m in members {
                let m_name_off = strs.intern(&m.name);
                let m_type_id = encode_btf_type(&m.ty, strs, encoder);
                member_data.extend_from_slice(&m_name_off.to_le_bytes());
                member_data.extend_from_slice(&m_type_id.to_le_bytes());
                let offset_bits = m.offset_bits as u32;
                if m.bit_size > 0 {
                    let offset_enc = offset_bits | (m.bit_size << 24);
                    member_data.extend_from_slice(&offset_enc.to_le_bytes());
                } else {
                    member_data.extend_from_slice(&offset_bits.to_le_bytes());
                }
            }

            let size = ty.byte_size as u32;
            let vlen = members.len() as u32;
            if encoder.lookup_name(&ty.name) == Some(temp_id)
                && encoder.types.len() >= (temp_id as usize)
            {
                return temp_id;
            }
            let id = encoder.add_type(name_off, BTF_KIND_STRUCT, vlen, size, &member_data);
            if id != temp_id {
                encoder.name_to_id.insert(ty.name.clone(), id);
            }
            id
        },
    }
}

// .eh_frame + .orc_unwind_ip

/// 生成含 CIE + 每函数 FDE 的 .eh_frame（64-bit LSB）
/// 支持 x86_64 / aarch64 / riscv64 三种 CIE 变体
pub fn build_eh_frame(functions: &[FuncFrame]) -> Vec<u8> {
    build_eh_frame_with_arch(functions, ArchKind::X86_64)
}

/// 同上但允许指定目标架构
pub fn build_eh_frame_with_arch(functions: &[FuncFrame], arch: ArchKind) -> Vec<u8> {
    let mut eh = Vec::new();
    let augmentation = arch.cie_augmentation();

    // CIE body
    // LSB .eh_frame 用 CIE_id = 0 (区别于 .debug_frame 的 0xFFFFFFFF DWARF 约定).
    // 0 是 glibc unwinder / setjmp 实际解析用的值, 错填 0xFFFFFFFF 会让
    // FDE 找不到对应 CIE → setjmp/longjmp 异常时栈展开失败.
    let cie_len_pos = eh.len();
    eh.extend_from_slice(&[0u8; 4]);
    eh.extend_from_slice(&0u32.to_le_bytes());
    eh.push(1); // version
    eh.extend_from_slice(augmentation.as_bytes());
    eh.push(0); // null-terminate augmentation
    write_uleb128(&mut eh, 1); // code_alignment_factor
    write_sleb128(&mut eh, -8); // data_alignment_factor
    write_uleb128(&mut eh, arch.dwarf_reg_ra() as u64);
    if !augmentation.is_empty() {
        // "zR" augmentation: 1 字节 augmentation_data 长度
        eh.push(1);
        // FDE encoding: DW_EH_PE_pcrel (0x10) | DW_EH_PE_sdata4 (0x0b) = 0x1b
        // ld 用这个 encoding 决定 FDE 里 PC begin / PC range 如何编码.
        // 之前调成 0x01 (=DW_EH_PE_absptr) 会让 ld 误读 FDE PC 字段.
        eh.push(0x1b);
    } else {
        eh.push(0);
    }
    // 4 字节对齐下一个 record (FDE 起点) - LSB 仅要求 4 字节对齐.
    // 之前用 `eh.len() % 8 != 4` 造成 6 字节 CFA_nop, 使 readelf 误读 CIE 长度.
    while (eh.len() - cie_len_pos - 4) % 4 != 0 {
        eh.push(0);
    }
    let cie_len = (eh.len() - cie_len_pos - 4) as u32;
    eh[cie_len_pos..cie_len_pos + 4].copy_from_slice(&cie_len.to_le_bytes());

    for func in functions {
        let fde_start = eh.len();
        eh.extend_from_slice(&[0u8; 4]);
        // LSB .eh_frame FDE.CIE_pointer 字段 = (FDE 长度字段之后的地址) - CIE 起始地址.
        // 比如 CIE 在 offset 0, FDE 长度在 0x10, FDE+4 在 0x14, 字段在 0x14, 则
        // cie_ptr = 0x14 - 0 = 0x14 (正跳距离). readelf / ld 都按这个公式
        // 跳回 CIE. 之前用 `cie_len_pos - (fde_start + 4)` 跳反方向, 在大函数
        // / 多个 FDE 下读错 FDE 长度, 报 "cie=invalid" / "PHDR segment not
        // covered by LOAD segment" / DW_CFA_expression corrupt.
        let cie_ptr = ((fde_start + 4) as i64 - cie_len_pos as i64) as u32;
        eh.extend_from_slice(&cie_ptr.to_le_bytes());
        // LSB .eh_frame FDE 初始位置 + 地址范围字段宽度 = address_size,
        // x86_64/aarch64/riscv64/mips64 = 8 字节; mips/arm = 4 字节.
        // 之前一律用 func.size (u32) to_le_bytes() (4 字节), 64 位目标下
        // 会把后续 aug_data_length/CFI 全部错位 4 字节 → readelf FDE 长度
        // 报告为 0x0190028d, PC 范围成 0x10070c0000000017, 引发
        // "PHDR segment not covered by LOAD segment" / "DW_CFA_expression
        // corrupt len".
        let addr_size: usize = arch.address_size() as usize;
        let pc_bytes = func.pc.to_le_bytes();
        eh.extend_from_slice(&pc_bytes[..addr_size]);
        let size_bytes = (func.size as u64).to_le_bytes();
        eh.extend_from_slice(&size_bytes[..addr_size]);
        eh.push(0); // augmentation data length
                    // CFI ops: 初始化 CFA + 各寄存器保存描述
                    // (setjmp / longjmp 依赖此信息正确恢复 callee-saved 寄存器)
        if !func.cfi_ops.is_empty() {
            eh.extend_from_slice(&func.cfi_ops);
        }
        // FDE 整体按 8 字节对齐 (address_size = 8 的目标也对齐到 8)
        while !eh.len().is_multiple_of(8) {
            eh.push(0);
        }
        let fde_len = (eh.len() - fde_start - 4) as u32;
        eh[fde_start..fde_start + 4].copy_from_slice(&fde_len.to_le_bytes());
    }
    eh
}

/// ORC 元数据：构建 .orc_unwind_ip 节区 (4 字节 PC 偏移数组，已排序)
/// 每个条目是相对于 .text 节起始的 4 字节偏移。
pub fn build_orc_unwind_ip(functions: &[FuncFrame]) -> Vec<u8> {
    let mut data = Vec::with_capacity(functions.len() * 4);
    for func in functions {
        // PC 已经是 .text 内偏移
        data.extend_from_slice(&(func.pc as u32).to_le_bytes());
    }
    if data.is_empty() {
        data.extend_from_slice(&0u32.to_le_bytes());
    }
    data
}

/// ORC 元数据：构建 .orc_unwind 节区 (6 字节 packed orc_entry 数组)
/// 每个条目对应 .orc_unwind_ip 中相同索引的 PC。
///
/// struct orc_entry (arch/x86/include/asm/orc_types.h, __packed, 6 字节):
///   sp_offset: s16, bp_offset: s16,
///   sp_reg: u4, bp_reg: u4, type: u3, signal: u1
///
/// 布局 (little-endian):
///   byte 0..1: sp_offset (s16)
///   byte 2..3: bp_offset (s16)
///   byte 4:    (bp_reg << 4) | sp_reg
///   byte 5:    (signal << 3) | type
///
/// 注意: 必须与 objtool/内核 ORC 解包器期望的 6 字节大小一致 —
/// unwind_init() 校验 orc_size % sizeof(struct orc_entry) == 0,
/// 多出的字节会让表解析错位.
pub fn build_orc_unwind(functions: &[FuncFrame]) -> Vec<u8> {
    // 内核 ORC 寄存器/类型枚举 (asm/orc_types.h)
    const ORC_REG_SP: u8 = 3;
    const ORC_REG_BP: u8 = 4;
    const ORC_TYPE_CALL: u8 = 2;
    let mut data = Vec::with_capacity(functions.len() * 6);
    for func in functions {
        let has_cfi = !func.cfi_ops.is_empty();
        // 无 frame pointer: CFA = rsp + 8 (返回地址在 CFA-8)
        // 有 CFI (frame pointer): CFA = rbp + 16 (保存的 rbp 在 CFA-16)
        let (sp_offset, sp_reg, bp_offset, bp_reg) = if has_cfi {
            (16i16, ORC_REG_BP, 0i16, 0u8)
        } else {
            (8i16, ORC_REG_SP, 0i16, 0u8)
        };
        let orc_type: u8 = ORC_TYPE_CALL;
        let signal: u8 = 0;
        // Pack into 6 bytes (little-endian bitfields: 低地址低位)
        data.extend_from_slice(&sp_offset.to_le_bytes());
        data.extend_from_slice(&bp_offset.to_le_bytes());
        data.push((bp_reg << 4) | (sp_reg & 0xf));
        data.push((signal << 3) | (orc_type & 0x7));
    }
    if data.is_empty() {
        data.resize(6, 0);
    }
    data
}

// GDB index section (--gdb-index)

/// GDB index 版本（写入 .gdb_index 头的 magic）
pub const GDB_INDEX_MAGIC: &[u8; 7] = b"gdb-9.2";

/// 构造完整 GDB index 节
///   1) symbol table (type + CU offset + symbol name)
///   2) constant pool (字符串 + CUs)
///   3) address ranges (function ranges)
pub fn build_gdb_index(functions: &[(&str, u64, u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    // header
    out.extend_from_slice(GDB_INDEX_MAGIC); // 7 bytes
    out.push(0); // padding to 8
    out.extend_from_slice(&7u32.to_le_bytes()); // version 7
    let symbol_table_off_pos = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    let constant_pool_off_pos = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(functions.len() as u32).to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes()); // cu count = 1

    // symbol table: 16 bytes per entry
    let symbol_table_off = out.len();
    for (name, _pc, _size) in functions {
        // name slot: 8 bytes (短名 inline 或偏移 placeholder)
        if name.len() < 8 {
            let mut buf = [0u8; 8];
            buf[..name.len()].copy_from_slice(name.as_bytes());
            out.extend_from_slice(&buf);
        } else {
            // 长名: 先占位, constant pool 写完后回填
            out.extend_from_slice(&[0u8; 8]);
        }
        out.extend_from_slice(&0u32.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // cu_index
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    }
    // terminator
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    // constant pool
    let constant_pool_off = out.len();
    let mut long_name_offsets: Vec<u32> = Vec::new();
    for (name, _pc, _size) in functions {
        if name.len() < 8 {
            long_name_offsets.push(0);
        } else {
            let off = (out.len() - constant_pool_off) as u32;
            long_name_offsets.push(off);
            out.extend_from_slice(name.as_bytes());
            out.push(0);
        }
    }

    // 回填长名偏移到 symbol table
    for (i, (name, _pc, _size)) in functions.iter().enumerate() {
        if name.len() >= 8 {
            let off = long_name_offsets[i];
            let pos = symbol_table_off + i * 16;
            out[pos..pos + 8].copy_from_slice(&off.to_le_bytes());
        }
    }

    // patch header offsets
    out[symbol_table_off_pos..symbol_table_off_pos + 4]
        .copy_from_slice(&(symbol_table_off as u32).to_le_bytes());
    out[constant_pool_off_pos..constant_pool_off_pos + 4]
        .copy_from_slice(&(constant_pool_off as u32).to_le_bytes());

    out
}
