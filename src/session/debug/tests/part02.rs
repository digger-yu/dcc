#[test]
fn matrix_opt_compact_vs_standard_size() {
    // 验证 special opcode 路径比标准序列更紧凑.
    // 两个 entry: pc 差 1, line 差 2 (均在 special opcode 范围).
    let entries = vec![
        LineEntry {
            pc: 0,
            line: 10,
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 1,
            line: 12,
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    // special opcode 路径: 第 1 个 entry 用 special op (1 字节),
    // 第 2 个 entry 也用 special op (1 字节).
    // 标准序列: advance_line(2) + advance_pc(2) + copy(1) = 5 字节.
    // 验证: 总 opcode 区应比纯标准序列短.
    assert!(
        sec.line.len() < 70,
        "matrix opt should keep .debug_line compact, got {} bytes",
        sec.line.len()
    );
}

/// discriminator 变化应发射 DW_LNE_set_discriminator 扩展操作码
#[test]
fn dwarf_line_emits_discriminator() {
    let entries = vec![
        LineEntry {
            pc: 0x100,
            line: 10,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x104,
            line: 10,
            column: 1,
            file_idx: 0,
            discriminator: 1, // 同一行但不同指令 (asm 块内逐指令条目)
            is_stmt: false,
            basic_block: false,
        },
        LineEntry {
            pc: 0x108,
            line: 10,
            column: 1,
            file_idx: 0,
            discriminator: 2, // 第三条指令
            is_stmt: false,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    // 验证 .debug_line 包含 DW_LNE_set_discriminator (0x04)
    // DW_LNE_set_discriminator 编码: 0x00 (extended_op), len, 0x04, ULEB128(value)
    let has_discriminator = sec
        .line
        .windows(3)
        .any(|w| w[0] == 0x00 && w[2] == DW_LNE_set_discriminator);
    assert!(
        has_discriminator,
        ".debug_line should contain DW_LNE_set_discriminator opcode for per-insn asm entries"
    );
}

/// Test: BTF output includes const/volatile/restrict qualifier nodes
/// for struct/union fields with qualifiers.
#[test]
fn btf_qualifier_nodes_present() {
    // Verify that DwarfTypeKind::Const/Volatile/Restrict produce
    // BTF_KIND_CONST/VOLATILE/RESTRICT records in BTF output.
    let mut strs = BtfStringTable::new();
    let mut encoder = BtfTypeEncoder::new();

    // Encode a base int type first
    let int_name = strs.intern("int");
    let int_data = (32u32) << 24; // signed 32-bit
    let int_id = encoder.add_type(int_name, BTF_KIND_INT, 0, int_data, &[]);
    encoder.register_name("int", int_id);

    // Encode const int
    let const_int = DwarfType {
        name: "const int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Const(Box::new(DwarfType {
            name: "int".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Base(TypeEncoding::Signed),
        })),
    };
    let const_id = encode_btf_type(&const_int, &mut strs, &mut encoder);

    // Encode volatile int
    let vol_int = DwarfType {
        name: "volatile int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Volatile(Box::new(DwarfType {
            name: "int".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Base(TypeEncoding::Signed),
        })),
    };
    let vol_id = encode_btf_type(&vol_int, &mut strs, &mut encoder);

    // Encode restrict int
    let rest_int = DwarfType {
        name: "restrict int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Restrict(Box::new(DwarfType {
            name: "int".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Base(TypeEncoding::Signed),
        })),
    };
    let rest_id = encode_btf_type(&rest_int, &mut strs, &mut encoder);

    // Verify the encoded types have the correct BTF kinds
    assert!(const_id > 0, "const int should have a valid BTF type ID");
    assert!(vol_id > 0, "volatile int should have a valid BTF type ID");
    assert!(rest_id > 0, "restrict int should have a valid BTF type ID");

    // Check that the encoded records contain the right kind values
    // BTF info field: kind is in bits 24-31, vlen in bits 0-15
    let has_const = encoder.types.iter().any(|rec| {
        rec.len() >= 8 && {
            let info = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            ((info >> 24) & 0x1f) == BTF_KIND_CONST
        }
    });
    let has_volatile = encoder.types.iter().any(|rec| {
        rec.len() >= 8 && {
            let info = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            ((info >> 24) & 0x1f) == BTF_KIND_VOLATILE
        }
    });
    let has_restrict = encoder.types.iter().any(|rec| {
        rec.len() >= 8 && {
            let info = u32::from_le_bytes([rec[4], rec[5], rec[6], rec[7]]);
            ((info >> 24) & 0x1f) == BTF_KIND_RESTRICT
        }
    });
    assert!(has_const, "BTF should contain a CONST qualifier record");
    assert!(has_volatile, "BTF should contain a VOLATILE qualifier record");
    assert!(has_restrict, "BTF should contain a RESTRICT qualifier record");
}

/// Test: BTF output includes BTF_KIND_FLOAT for float types
#[test]
fn btf_full_contains_float_types() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let btf = build_btf_full(&cu);
    // Verify BTF_KIND_FLOAT records exist
    let has_float = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        ((info >> 24) & 0x1f) == BTF_KIND_FLOAT
    });
    assert!(has_float, "BTF should contain FLOAT type records");
    // Verify string table contains float/double
    let btf_str = String::from_utf8_lossy(&btf);
    assert!(btf_str.contains("float"), "BTF string table should contain 'float'");
    assert!(btf_str.contains("double"), "BTF string table should contain 'double'");
}

/// Test: BTF output includes VAR and DATASEC for global variables
#[test]
fn btf_full_contains_var_and_datasec() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![],
        globals: vec![DwarfGlobalInfo {
            name: "my_global".to_string(),
            linkage_name: None,
            ty: DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            decl_line: 1,
            decl_file_idx: 0,
            is_external: false,
        }],
        types: vec![],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let btf = build_btf_full(&cu);
    // Verify BTF_KIND_VAR exists
    let has_var = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        ((info >> 24) & 0x1f) == BTF_KIND_VAR
    });
    assert!(has_var, "BTF should contain VAR type for globals");
    // Verify BTF_KIND_DATASEC exists
    let has_datasec = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        ((info >> 24) & 0x1f) == BTF_KIND_DATASEC
    });
    assert!(has_datasec, "BTF should contain DATASEC for .bss/.data");
}

/// Test: .BTF.ext generation produces valid header
#[test]
fn btf_ext_has_valid_header() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![DwarfFuncInfo {
            name: "foo".to_string(),
            linkage_name: None,
            low_pc: 0x100,
            high_pc: 0x140,
            decl_line: 5,
            decl_file_idx: 0,
            return_type: DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            params: vec![],
            param_locations: vec![],
            local_vars: vec![],
            lexical_blocks: vec![],
            is_external: true,
            is_inline: false,
            is_declaration: false,
        }],
        globals: vec![],
        types: vec![],
        line_entries: vec![LineEntry {
            pc: 0x100,
            line: 6,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        }],
        line_files: vec!["test.c".to_string()],
        line_dirs: vec![],
        low_pc: 0x100,
        high_pc: 0x140,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let btf_ext = build_btf_ext(&cu);
    // Verify magic
    assert!(btf_ext.starts_with(&0xEB9F_u16.to_le_bytes()));
    // Verify version = 1
    assert_eq!(btf_ext[2], 1);
    // Verify header length = 32
    let hdr_len = u32::from_le_bytes([btf_ext[4], btf_ext[5], btf_ext[6], btf_ext[7]]);
    assert_eq!(hdr_len, 32, "BTF.ext header should be 32 bytes");
}

/// 位置表达式编码的逐形状用例。
///
/// 钉的是「长度与内容一致」：`exprloc` = ULEB 长度 + 表达式字节。旧写法直接发
/// `op + sleb(offset)` 而无长度，解析器把 `0x91` 当长度读 → 整个 unit 错位。而
/// `DW_OP_reg*` 是**单字节无操作数**的，所以下面同时钉住「寄存器家不多发一字节」：
/// 把 fbreg 的形状塞给 reg 家（多发一条 sleb）与把 reg 塞给 fbreg（少一字节）都得红。
#[test]
fn location_expr_carries_its_own_length() {
    let enc = |loc: &DwarfParamLocation| {
        let mut v = Vec::new();
        write_location_expr(&mut v, loc);
        v
    };
    // fbreg(-24)：长度 2（op + sleb），后面紧跟两个字节的表达式。
    // sleb128(-24) = 0x68（低 7 位 0x68 的符号位已置，单字节结束）
    let fb = enc(&DwarfParamLocation::fbreg(-24));
    assert_eq!(fb, vec![0x02, DW_OP_fbreg, 0x68], "fbreg 的 exprloc 字节不对：{fb:x?}");
    // call_frame_cfa + sleb：同样带长度
    let cfa = enc(&DwarfParamLocation::cfa(8));
    assert_eq!(cfa, vec![0x02, DW_OP_call_frame_cfa, 0x08]);
    // 寄存器家：单字节，无操作数。号就是 DWARF 号（不是硬件号）
    let r3 = enc(&DwarfParamLocation::reg(3));
    assert_eq!(r3, vec![0x01, DW_OP_reg0 + 3], "DW_OP_reg 必须只占 1 字节：{r3:x?}");
    // 往返：位置能问回「是不是寄存器家 / 哪一号」（消费方不得自己看 op 区间）
    let reg = DwarfParamLocation::reg(0);
    assert!(
        reg.is_register()
            && !DwarfParamLocation::fbreg(-24).is_register()
            && !DwarfParamLocation::cfa(8).is_register(),
        "只有 reg 家能被认成寄存器家"
    );
    assert_eq!(reg.register(), Some(0));
    assert_eq!(DwarfParamLocation::fbreg(-8).register(), None);
    // 溢出保护：reg0+31 仍在单字节区间内，而号 >31 不得构造（上面 `reg()` 会溢出到
    // 下一个操作码，所以本 target 的换算表只到 31）
    assert_eq!(DwarfParamLocation::reg(31).op, DW_OP_reg31);
}

/// 硬件号 → DWARF 号：SysV psABI 的编号顺序与机器码编码**不同序**。
/// 拿硬件号直接发 `DW_OP_reg` 会让调试器去读另一个寄存器（rdx/rcx 对换、rsi/rdi 对换、
/// rsp/rbp 对换），而那从产物上看不出来 —— 所以这张表只能逐号钉。
#[test]
fn dwarf_reg_number_table_matches_psabi_order() {
    // (硬件号, DWARF 号, 名字) —— DWARF 号按 x86-64 psABI 的 DWARF 寄存器编号表
    const WANT: &[(u8, u8, &str)] = &[
        (0, 0, "rax"),
        (1, 2, "rcx"),
        (2, 1, "rdx"),
        (3, 3, "rbx"),
        (4, 7, "rsp"),
        (5, 6, "rbp"),
        (6, 4, "rsi"),
        (7, 5, "rdi"),
        (8, 8, "r8"),
        (15, 15, "r15"),
        (16, 16, "r16(APX)"),
    ];
    for (hw, dw, name) in WANT {
        assert_eq!(ArchKind::X86_64.dwarf_reg_of_gp_hw(*hw), Some(*dw), "{name} 的 DWARF 号不对");
    }
    assert_eq!(ArchKind::X86_64.dwarf_reg_of_gp_hw(32), None, "越界的号不得发位置");
    // 其他 target：后端今天不消费 Location::Reg，因此这里必须是 None，不能猜表
    assert_eq!(ArchKind::AArch64.dwarf_reg_of_gp_hw(0), None);
    assert_eq!(ArchKind::RiscV64.dwarf_reg_of_gp_hw(0), None);
}

/// 一个 DIE 的属性字节必须连续（本轮修的坑本身）：带「指向 int 的指针」参数 +
/// 「int[4]」局部变量的单元编出来后，内层类型 DIE 不得落在外层 DIE 的属性字节中间。
///
/// 判据不靠人眼看字节：`DW_AT_count` 的值就紧邻在 array DIE 的 ref4 之后，中间只能再
/// 容一个 data4；修之前的字节流会把元素类型的 DIE 插在它们之间。这里把两者之间的
/// 字节距离直接量出来（比「找得到 count」那种弱判据强），并自带一次判据自校验：
/// 拿一段「内层 DIE 尾部字节」去跑同一条判定，必须被拒。
#[test]
fn nested_type_die_does_not_split_a_dies_attributes() {
    let int_ty = DwarfType {
        name: "int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
    };
    let cu = CompileUnit {
        source_name: "t.c".to_string(),
        comp_dir: None,
        producer: "dcc-test".to_string(),
        language: 12,
        functions: vec![DwarfFuncInfo {
            name: "f".to_string(),
            linkage_name: None,
            low_pc: 0,
            high_pc: 64,
            decl_line: 1,
            decl_file_idx: 0,
            return_type: int_ty.clone(),
            params: vec![(
                "p".to_string(),
                DwarfType {
                    name: "int *".to_string(),
                    byte_size: 8,
                    kind: DwarfTypeKind::Pointer(Box::new(int_ty.clone())),
                },
            )],
            param_locations: vec![DwarfParamLocation::fbreg(-16)],
            local_vars: vec![DwarfLocalVar {
                name: "a".to_string(),
                ty: std::sync::Arc::new(DwarfType {
                    name: "int[4]".to_string(),
                    byte_size: 16,
                    kind: DwarfTypeKind::Array {
                        element: Box::new(int_ty.clone()),
                        count: 4,
                    },
                }),
                location: DwarfParamLocation::fbreg(-32),
                ranges: Vec::new(),
                decl_line: 2,
            }],
            lexical_blocks: vec![],
            is_external: false,
            is_inline: false,
            is_declaration: false,
        }],
        globals: vec![],
        types: vec![int_ty],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 64,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    let info = &sec.info;
    // 在字节流里找 array DIE：它的属性是 [ref4(元素)][data4(count=4)]，两者紧邻。
    let count_at = info.windows(4).position(|w| w == 4u32.to_le_bytes());
    let count_at = count_at.expect("array 的 DW_AT_count 字节必须出现在流里");
    // 它前 4 字节就是元素类型的 ref4（修之前中间会被塞进整个 int DIE 的字节）：
    // 一个合法的 ref4 在当前 TU 里偏移不可能达到 2^16，所以高两字节必为 0；而内层
    // DIE 的尾部字节（strp 偏移 / 属性值）拿不出这个形状。上面那条就是它的判据。
    let before = &info[count_at.saturating_sub(4)..count_at];
    assert!(
        before[3] == 0 && before[2] == 0,
        "DW_AT_count 前 4 字节应当是一个 ref4（高 2 字节为 0），实得 {before:x?} —— \
             这就是内层类型 DIE 插在属性字节中间的形状"
    );
    // 判据自校验：内层 DIE 尾部被插进来时，上面那条必须报假（否则本用例只是空跑）。
    let broken = [0x00u8, 0x91, 0xe8, 0xff]; // 一个典型的「fbreg 属性 + 高位非零」尾巴
    assert!(
        !(broken[3] == 0 && broken[2] == 0),
        "判据自身分辨不出插进来的字节 ⇒ 上面那条断言是假绿"
    );
}

/// `.debug_str` 必须包含 `.debug_info` 里每一个被 `DW_FORM_strp` 指的名字，而且
/// 多一个 DIE 不得移动已有串的偏移。
///
/// 两边各测一件事：前者是本轮踩到的坑（`strl_section` 是「哪些串会出现」的第二份
/// 知道，它漏了变量名，readelf 就报「偏移量过大」，而编译与链接完全无感）；后者是
/// 修复能用的前提（表只能往后长），不然同一个源加一个局部就会让整节字节重排。
#[test]
fn debug_str_covers_every_die_name_without_moving_existing_offsets() {
    let base_cu = |with_local: bool| {
        let int_ty = DwarfType {
            name: "int".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Base(TypeEncoding::Signed),
        };
        CompileUnit {
            source_name: "t.c".to_string(),
            comp_dir: None,
            producer: "dcc-test".to_string(),
            language: 12,
            functions: vec![DwarfFuncInfo {
                name: "g".to_string(),
                linkage_name: None,
                low_pc: 0,
                high_pc: 16,
                decl_line: 1,
                decl_file_idx: 0,
                return_type: int_ty.clone(),
                params: vec![],
                param_locations: vec![],
                local_vars: if with_local {
                    vec![DwarfLocalVar {
                        name: "zz_local_name".to_string(),
                        ty: std::sync::Arc::new(int_ty.clone()),
                        location: DwarfParamLocation::fbreg(-80),
                        ranges: Vec::new(),
                        decl_line: 2,
                    }]
                } else {
                    vec![]
                },
                lexical_blocks: vec![],
                is_external: false,
                is_inline: false,
                is_declaration: false,
            }],
            globals: vec![],
            types: vec![int_ty],
            line_entries: vec![],
            line_files: vec![],
            line_dirs: vec![],
            low_pc: 0,
            high_pc: 16,
            func_ranges: vec![],
            cfi_rows: vec![],
        }
    };
    let opts = DebugOptions::default();
    let without = build_dwarf_full(base_cu(false), &opts);
    let with = build_dwarf_full(base_cu(true), &opts);
    // 1) 变量名必须在表里（不在此时，`.debug_info` 里那个 strp 就是节外指针）
    let needle = b"zz_local_name\0";
    assert!(
        with.str.windows(needle.len()).any(|w| w == needle),
        "DW_TAG_variable 的名字没进 .debug_str ⇒ strp 指向节外"
    );
    // 2) 已有串的偏移不得变动：新表必须以旧表为前缀
    assert!(
        with.str.starts_with(&without.str),
        "多一个局部就让 .debug_str 重排了（旧表的长度 {}，新表 {}）",
        without.str.len(),
        with.str.len()
    );
    assert!(with.str.len() > without.str.len(), "新串根本没被追加上");
}

// `.debug_info`/`.debug_line`/`.debug_aranges` 的地址口径
// （gdb 那句 `Internal error: pc ... in read in CU, but not in symtab.` 的根）

/// 只给名字与区间的 `DwarfFuncInfo`，重复 DIE / 区间口径两条判据用。
fn fn_info(name: &str, lo: u64, hi: u64, decl_line: u32) -> DwarfFuncInfo {
    DwarfFuncInfo {
        name: name.to_string(),
        linkage_name: None,
        low_pc: lo,
        high_pc: hi,
        decl_line,
        decl_file_idx: 0,
        return_type: DwarfType {
            name: "int".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Base(TypeEncoding::Signed),
        },
        params: vec![],
        param_locations: vec![],
        local_vars: vec![],
        lexical_blocks: vec![],
        is_external: true,
        is_inline: false,
        is_declaration: false,
    }
}

fn cu_with(functions: Vec<DwarfFuncInfo>, entries: Vec<LineEntry>) -> CompileUnit {
    CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        func_ranges: functions.iter().map(|f| (f.low_pc, f.high_pc)).collect(),
        functions,
        globals: vec![],
        types: vec![],
        line_entries: entries,
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        cfi_rows: vec![],
    }
}

fn row(pc: u64, line: u32, is_stmt: bool) -> LineEntry {
    LineEntry {
        pc,
        line,
        column: 1,
        file_idx: 0,
        discriminator: 0,
        is_stmt,
        basic_block: false,
    }
}

/// `.debug_info` 里**函数 DIE** 的 low_pc 重定位。必须先丢掉第 0 条：那是 CU 自己的
/// `DW_AT_low_pc`，而它的符号名就取自「排第一的那个函数」（`build_abbrev_and_info`），
/// 直接按名字数会多数出一条、把「几条函数 DIE」这个问题问错对象。
fn func_low_pc_relocs(relocs: &[(u64, String)]) -> Vec<(u64, String)> {
    relocs.iter().skip(1).cloned().collect()
}

/// `.debug_aranges` 里实际有多少条区间表项：按头里的 address_size 走到对齐后的数据区，
/// 数到那对 0 终止符为止。不硬编码「头 = N 字节」，以免以后头长了就数错。
fn arange_count(ar: &[u8]) -> usize {
    let addr = ar[10] as usize;
    assert_eq!(addr, 8, "本用例只喂 x86_64（address_size = 8）");
    assert!(ar.len() > 12, ".debug_aranges 只有头也没有终止项？");
    let mut i = 12usize; // 4 长度 + 2 版本 + 4 CU 偏移 + 1 指针大小 + 1 段选择子
    while !i.is_multiple_of(2 * addr) {
        i += 1; // 对齐填充
    }
    let mut n = 0usize;
    while i + 2 * addr <= ar.len() {
        let lo = u64::from_le_bytes(ar[i..i + 8].try_into().unwrap());
        let len = u64::from_le_bytes(ar[i + 8..i + 16].try_into().unwrap());
        if lo == 0 && len == 0 {
            return n;
        }
        n += 1;
        i += 2 * addr;
    }
    n
}

/// 把 `.debug_line` 的 opcode 区解成 `(address, line)` 行序列。
///
/// 为什么必须解码再验：判据要的是「发出去的表本身地址单调」（gdb 拿它做二分查找），
/// 而不是「输入向量排过序」。只看输入的话，发射器把行丢了、把 advance 算错了都看不出来。
fn decode_line_rows(line_bytes: &[u8]) -> Vec<(u64, u32)> {
    assert!(line_bytes.len() > 20, "行表比一个只带头的长度还短");
    assert_eq!(
        u16::from_le_bytes([line_bytes[4], line_bytes[5]]),
        4,
        "这个解码器只按 DWARF 4 的头布局认（v5 多了 address_size/segment_selector_size 两字节）"
    );
    // DWARF 4 固定头：min_insn(10) max_ops(11) is_stmt(12) line_base(13) line_range(14) opcode_base(15)
    let min_insn = line_bytes[10] as u64;
    let line_base = line_bytes[13] as i8 as i64;
    let line_range = line_bytes[14] as u64;
    let opcode_base = line_bytes[15];
    let ops = &line_bytes[skip_line_header(line_bytes)..];
    let mut rows: Vec<(u64, u32)> = Vec::new();
    let (mut addr, mut line) = (0u64, 1i64);
    let mut i = 0usize;
    while i < ops.len() {
        let b = ops[i];
        if b >= opcode_base {
            let adj = (b - opcode_base) as u64;
            addr += (adj / line_range) * min_insn;
            line += line_base + (adj % line_range) as i64;
            rows.push((addr, line as u32));
            i += 1;
            continue;
        }
        i += 1;
        match b {
            DW_LNS_extended_op => {
                let (len, used) = read_uleb128_from_slice(&ops[i..]);
                i += used;
                let sub = ops[i];
                i += 1;
                let payload = len as usize - 1;
                if sub == DW_LNE_set_address {
                    addr = u64::from_le_bytes(ops[i..i + 8].try_into().unwrap());
                }
                i += payload;
            },
            DW_LNS_copy => rows.push((addr, line as u32)),
            DW_LNS_advance_pc => {
                let (v, used) = read_uleb128_from_slice(&ops[i..]);
                addr += v * min_insn;
                i += used;
            },
            DW_LNS_advance_line => {
                let (v, used) = read_sleb128_from_slice(&ops[i..]);
                line += v;
                i += used;
            },
            DW_LNS_set_file | DW_LNS_set_column | DW_LNS_set_isa => {
                let (_, used) = read_uleb128_from_slice(&ops[i..]);
                i += used;
            },
            DW_LNS_fixed_advance_pc => {
                addr += u16::from_le_bytes([ops[i], ops[i + 1]]) as u64;
                i += 2;
            },
            _ => {},
        }
    }
    rows
}

#[test]
fn cu_die_range_spans_every_function_not_the_source_order_ends() {
    // 源码序（= 输入顺序）与地址序故意不同序：sink 在源码里写第一，但它在 .text 里排最后。
    // 旧口径取 `functions.first()/last()` 会得到 low_pc=0x400（sink），而真正的最小地址是 0x10。
    let sink = fn_info("sink", 0x400, 0x450, 1);
    let f = fn_info("f", 0x10, 0x8b, 2);
    let main = fn_info("main", 0x200, 0x25d, 8);
    let cu = cu_with(vec![sink.clone(), f.clone(), main.clone()], vec![]);

    let opts = DebugOptions {
        level: 2,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);

    // CU 的 low_pc 就在第一条 reloc 的位置上（`build_abbrev_and_info` 先推 CU 再推函数）
    let (cu_lo_off, cu_lo_sym) = &sec.debug_info_relocs[0];
    let lo = u64::from_le_bytes(
        sec.info[*cu_lo_off as usize..*cu_lo_off as usize + 8]
            .try_into()
            .unwrap(),
    );
    let hi_const = u64::from_le_bytes(
        sec.info[*cu_lo_off as usize + 8..*cu_lo_off as usize + 16]
            .try_into()
            .unwrap(),
    );
    assert_eq!(lo, 0x10, "DW_AT_low_pc 必须是所有函数的最小地址");
    assert_eq!(hi_const, 0x450 - 0x10, "DW_FORM_data8 的 high_pc 是「距 low_pc 的常量偏移」");
    assert_eq!(cu_lo_sym, "f", "CU low_pc 的重定位必须跟着最小地址那个函数");
    // 反向对照：本用例必须能区分「min/max」与旧的「first/last」两种口径，
    // 否则输入顺序恰好等于地址序时它永远绿（旧口径给出的会是 0x400）。
    assert_ne!(lo, sink.low_pc, "判据空转：拿到的还是源码序首个函数的地址");
    // 函数 DIE 自己的区间也得一条一个、按地址升序（第 2 条 reloc 起）
    let func_los: Vec<u64> = sec.debug_info_relocs[1..]
        .iter()
        .map(|(off, _)| {
            u64::from_le_bytes(
                sec.info[*off as usize..*off as usize + 8]
                    .try_into()
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(func_los, vec![0x10, 0x200, 0x400], "DW_TAG_subprogram 必须按地址升序");
}

#[test]
fn duplicate_function_entries_collapse_to_one_die_and_one_range() {
    // IR 里同一函数可以同时有「原型声明」与「定义」两个条目，上游按名字取 label
    // 让两者拿到同一个 PC（各自的 span 不同，所以行号不同——这正是行表里出现
    // 「同址两行」的来源）。重复条目的另一个特征：一侧带局部变量、另一侧不带。
    let declared = fn_info("sink", 0x400, 0x450, 1);
    let mut defined = fn_info("sink", 0x400, 0x450, 5);
    defined.local_vars.push(DwarfLocalVar {
        name: "only_on_one_side".to_string(),
        ty: std::sync::Arc::new(declared.return_type.clone()),
        location: DwarfParamLocation::fbreg(-16),
        ranges: Vec::new(),
        decl_line: 2,
    });
    let cu = cu_with(vec![declared, defined], vec![]);
    assert_eq!(
        cu.functions.iter().filter(|f| f.name == "sink").count(),
        2,
        "对照输入本身就得是两条同名条目，否则下面全是空转"
    );

    let norm = normalize_cu(cu.clone());
    assert_eq!(norm.functions.len(), 1, "同名条目必须合成一条");
    assert_eq!(norm.functions[0].local_vars.len(), 1, "合并不得丢掉另一侧的非空表");

    let opts = DebugOptions {
        level: 2,
        ..Default::default()
    };

    // 反向对照：把**未归一化**的输入直接喂给三个发射器，各自都会发出两份。
    // 这既是修复前产物的真实形状（两条同名同址 DIE、两行同址行、两条重叠 aranges 表项），
    // 也同时证明下面那几个「1」不是仪器数不出「2」。
    let mut strs = StringTable::new();
    let mut abb = AbbrevBuilder::default();
    let (_, _, raw_relocs, _, _) = build_abbrev_and_info(&cu, &opts, &mut strs, &mut abb);
    let (raw_line, _) = build_line_program(&cu, &opts);
    let (raw_aranges, _) = build_aranges(&cu, &opts);
    assert_eq!(
        func_low_pc_relocs(&raw_relocs)
            .iter()
            .filter(|(_, n)| *n == "sink")
            .count(),
        2,
        "对照失效：未归一化的输入在 .debug_info 里只留下两条函数 low_pc 重定位"
    );
    assert_eq!(
        decode_line_rows(&raw_line).len(),
        2,
        "对照失效：未归一化的输入在行表里只留下一行"
    );
    assert_eq!(
        arange_count(&raw_aranges),
        2,
        "对照失效：未归一化的输入在 .debug_aranges 里只留下一条表项"
    );

    // 走主入口（= 四个消费者共用同一份归一化口径）：三处都必须只剩一份。
    let sec = build_dwarf_full(cu.clone(), &opts);
    assert_eq!(
        func_low_pc_relocs(&sec.debug_info_relocs)
            .iter()
            .filter(|(_, n)| *n == "sink")
            .count(),
        1,
        "同名同址的 DW_TAG_subprogram 发了两条"
    );
    assert_eq!(arange_count(&sec.aranges), 1, ".debug_aranges 出现重叠重复表项");
    let rows = decode_line_rows(&sec.line);
    assert_eq!(rows.len(), 1, "重复函数在行表里留下了重复行：{:?}", rows);
}

#[test]
fn line_program_addresses_are_monotonic_even_when_the_input_is_not() {
    // 输入故意降序 + 夹一条完全重复的行；发射后的表必须地址严格不降，而且一行都不能丢
    let entries = vec![
        row(0x300, 12, true),
        row(0x100, 3, true),
        row(0x200, 7, true),
        row(0x200, 7, true),
        row(0x180, 5, false),
    ];
    let cu = cu_with(vec![fn_info("f", 0x100, 0x400, 3)], entries.clone());
    let sec = build_dwarf_full(
        cu.clone(),
        &DebugOptions {
            level: 3,
            ..Default::default()
        },
    );
    let rows = decode_line_rows(&sec.line);
    let mut asc = rows.clone();
    asc.sort();
    assert_eq!(rows, asc, "行表地址倒退：gdb 的二分查找会命不中（{:?}）", rows);
    // 反向对照：集合必须与输入（去掉那条完全重复的）相同 —— 防「把行全丢了也算单调」的假绿
    let expect: std::collections::BTreeSet<(u64, u32)> =
        entries.iter().map(|e| (e.pc, e.line)).collect();
    let got: std::collections::BTreeSet<(u64, u32)> = rows.iter().cloned().collect();
    assert_eq!(
        got,
        expect,
        "行表少行或多行（输入 {} 行，解码 {} 行）",
        expect.len(),
        rows.len()
    );
}

/// 另一半：loclist 发射器本身。三条判各自能红：
///
///   1. **只有多段位置才开表** ⇒ 一个区间也没有时 `.debug_loc` 必须是空的（否则
///      今天所有 -g 产物都会多出一个节，而那意味着新机制动了旧字节）；
///   2. **begin/end 是函数内偏移 + 同名同值的加数** ⇒ 写错任一边的后果是链接后所有
///      区间塌到函数起点（本轮实测就是这个形状）；
///   3. **表尾是 16 个零字节，不带那 2 字节长度** ⇒ 多发会让 readelf 报
///      "There are 2 unused bytes at the end of section .debug_loc"。
#[test]
fn loclist_only_for_multi_range_vars_with_relocatable_offsets() {
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 4,
        source_name: "x.c".to_string(),
        ..Default::default()
    };
    let int_ty = DwarfType {
        name: "int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
    };
    let mut f = fn_info("goo", 0x400, 0x500, 3);
    // 一个只有单一位置的变量（今天的全部形状）与一个分段的变量。
    f.local_vars.push(DwarfLocalVar {
        name: "plain".to_string(),
        ty: std::sync::Arc::new(int_ty.clone()),
        location: DwarfParamLocation::fbreg(-16),
        ranges: Vec::new(),
        decl_line: 4,
    });
    f.local_vars.push(DwarfLocalVar {
        name: "movd".to_string(),
        ty: std::sync::Arc::new(int_ty.clone()),
        location: DwarfParamLocation::reg(8),
        ranges: vec![
            DwarfLocRange {
                begin_pc: 0x400,
                end_pc: 0x440,
                loc: DwarfParamLocation::reg(8),
            },
            DwarfLocRange {
                begin_pc: 0x440,
                end_pc: 0x480,
                loc: DwarfParamLocation::fbreg(-896),
            },
        ],
        decl_line: 5,
    });
    let sec = build_dwarf_full(cu_with(vec![f], vec![]), &opts);

    // 两条区间各 8+8 地址 + 2 长度 + 表达式（reg8 是 1 字节，fbreg(-896) 是 1+2 字节），
    // 再加 16 字节表尾。
    assert_eq!(sec.loc.len(), (18 + 1) + (18 + 3) + 16, "`.debug_loc` 长度不对：{:?}", sec.loc);
    assert!(
        sec.loc.iter().rev().take(16).all(|b| *b == 0),
        "表尾必须是 16 个零字节（多一个长度字段 readelf 就报 unused bytes）"
    );
    // 重定位：begin/end 各一条，都挂本函数符号，加数是函数内偏移。
    let got: Vec<(u64, String, i64)> = sec.loc_relocs.clone();
    assert_eq!(
        got,
        vec![
            (0, "goo".to_string(), 0x00),
            (8, "goo".to_string(), 0x40),
            (19, "goo".to_string(), 0x40),
            (27, "goo".to_string(), 0x80),
        ],
        "loclist 的地址必须带加数（否则链接后所有区间塔到函数起点）"
    );
    // 没分段位置的变量仍走 exprloc：`DW_OP_fbreg` 后跟 sleb128(-16) = 单字节 0x70。
    // （负偏移不会退化成两字节：-16 在 7 位带符号范围内。）
    assert!(
        sec.info.windows(2).any(|w| w == [DW_OP_fbreg, 0x70]),
        "单位置变量必须仍发 exprloc（fbreg -16）"
    );
}

/// 反向对照：单区间（只有一段位置）不得开表——那等于用新机制改旧字节。
#[test]
fn single_range_variable_stays_byte_identical() {
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 4,
        source_name: "x.c".to_string(),
        ..Default::default()
    };
    let int_ty = DwarfType {
        name: "int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
    };
    let build = |ranges: Vec<DwarfLocRange>| {
        let mut f = fn_info("one", 0x400, 0x500, 3);
        f.local_vars.push(DwarfLocalVar {
            name: "v".to_string(),
            ty: std::sync::Arc::new(int_ty.clone()),
            location: DwarfParamLocation::fbreg(-24),
            ranges,
            decl_line: 4,
        });
        build_dwarf_full(cu_with(vec![f], vec![]), &opts)
    };
    let none = build(Vec::new());
    let one = build(vec![DwarfLocRange {
        begin_pc: 0x400,
        end_pc: 0x500,
        loc: DwarfParamLocation::fbreg(-24),
    }]);
    assert!(none.loc.is_empty() && one.loc.is_empty(), "单区间不得开 loclist");
    assert_eq!(none.info, one.info, "单区间与无区间的 `.debug_info` 必须逐字节相同");
}

/// DWARF5 不开 loclist（`.debug_loclists` 还需要节头，那是另一件事）：必须退回
/// 单 `exprloc` 而不是发一个读不了的节。
#[test]
fn dwarf5_falls_back_to_exprloc_instead_of_unreadable_loclists() {
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 5,
        source_name: "x.c".to_string(),
        ..Default::default()
    };
    let int_ty = DwarfType {
        name: "int".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
    };
    let mut f = fn_info("v5", 0x400, 0x500, 3);
    f.local_vars.push(DwarfLocalVar {
        name: "v".to_string(),
        ty: std::sync::Arc::new(int_ty),
        location: DwarfParamLocation::reg(3),
        ranges: vec![
            DwarfLocRange {
                begin_pc: 0x400,
                end_pc: 0x440,
                loc: DwarfParamLocation::reg(3),
            },
            DwarfLocRange {
                begin_pc: 0x440,
                end_pc: 0x480,
                loc: DwarfParamLocation::fbreg(-896),
            },
        ],
        decl_line: 4,
    });
    let sec = build_dwarf_full(cu_with(vec![f], vec![]), &opts);
    assert!(sec.loc.is_empty() && sec.loc_relocs.is_empty(), "DWARF5 不发 .debug_loc");
    assert!(sec.info.contains(&(DW_OP_reg0 + 3)), "退回单 exprloc：号必须仍发出去");
}
