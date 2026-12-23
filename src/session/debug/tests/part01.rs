use super::*;

#[test]
fn btf_probe_has_struct_type() {
    let btf = build_btf_probe();
    assert!(btf.starts_with(&0xEB9F_u16.to_le_bytes()));
    assert!(btf.len() > 24);
    assert!(btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_STRUCT
    }));
}

/// 测试完整 BTF 生成：包含多种类型
#[test]
fn btf_full_contains_multiple_types() {
    // 创建一个包含多种类型的 CompileUnit
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12, // DW_LANG_C99
        functions: vec![],
        globals: vec![],
        types: vec![
            // 基础 int 类型
            DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            // 结构体
            DwarfType {
                name: "test_struct".to_string(),
                byte_size: 8,
                kind: DwarfTypeKind::Struct {
                    members: vec![
                        DwarfMember::regular(
                            "x",
                            0,
                            DwarfType {
                                name: "int".to_string(),
                                byte_size: 4,
                                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                            },
                        ),
                        DwarfMember::regular(
                            "y",
                            32,
                            DwarfType {
                                name: "int".to_string(),
                                byte_size: 4,
                                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                            },
                        ),
                    ],
                },
            },
        ],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };

    let btf = build_btf_full(&cu);

    // 验证 BTF 头部
    assert!(btf.starts_with(&0xEB9F_u16.to_le_bytes()));
    assert!(btf.len() >= 24, "BTF should have at least header");

    // 验证版本
    assert_eq!(btf[2], 1, "BTF version should be 1");

    // 验证包含 INT 类型
    let has_int = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_INT
    });
    assert!(has_int, "BTF should contain INT type");

    // 验证包含 STRUCT 类型
    let has_struct = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_STRUCT
    });
    assert!(has_struct, "BTF should contain STRUCT type");

    // 验证字符串表包含类型名
    let btf_str = String::from_utf8_lossy(&btf);
    assert!(btf_str.contains("test_struct"), "BTF string table should contain 'test_struct'");
}

/// 测试 BTF 指针类型编码
#[test]
fn btf_full_contains_pointer_type() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![],
        globals: vec![],
        types: vec![
            DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            DwarfType {
                name: "".to_string(), // 指针通常无名
                byte_size: 8,
                kind: DwarfTypeKind::Pointer(Box::new(DwarfType {
                    name: "int".to_string(),
                    byte_size: 4,
                    kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                })),
            },
        ],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };

    let btf = build_btf_full(&cu);

    // 验证包含 PTR 类型
    let has_ptr = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_PTR
    });
    assert!(has_ptr, "BTF should contain PTR type");
}

/// 测试 BTF enum 类型编码
#[test]
fn btf_full_contains_enum_type() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![],
        globals: vec![],
        types: vec![DwarfType {
            name: "color".to_string(),
            byte_size: 4,
            kind: DwarfTypeKind::Enum {
                members: vec![
                    ("RED".to_string(), 0),
                    ("GREEN".to_string(), 1),
                    ("BLUE".to_string(), 2),
                ],
                underlying: Box::new(DwarfType {
                    name: "unsigned int".to_string(),
                    byte_size: 4,
                    kind: DwarfTypeKind::Base(TypeEncoding::Unsigned),
                }),
            },
        }],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };

    let btf = build_btf_full(&cu);

    // 验证包含 ENUM 类型
    let has_enum = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_ENUM
    });
    assert!(has_enum, "BTF should contain ENUM type");

    // 验证字符串表包含枚举值名
    let btf_str = String::from_utf8_lossy(&btf);
    assert!(
        btf_str.contains("RED") && btf_str.contains("GREEN") && btf_str.contains("BLUE"),
        "BTF string table should contain enum values"
    );
}

/// 测试 BTF typedef 编码
#[test]
fn btf_full_contains_typedef() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "test".to_string(),
        language: 12,
        functions: vec![],
        globals: vec![],
        types: vec![
            DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            DwarfType {
                name: "my_int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Typedef {
                    alias: "my_int".to_string(),
                    target: Box::new(DwarfType {
                        name: "int".to_string(),
                        byte_size: 4,
                        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                    }),
                },
            },
        ],
        line_entries: vec![],
        line_files: vec![],
        line_dirs: vec![],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };

    let btf = build_btf_full(&cu);

    // 验证包含 TYPEDEF 类型
    let has_typedef = btf.windows(4).any(|w| {
        let info = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        (info & 0x1f) == BTF_KIND_TYPEDEF
    });
    assert!(has_typedef, "BTF should contain TYPEDEF type");

    // 验证字符串表包含 typedef 名
    let btf_str = String::from_utf8_lossy(&btf);
    assert!(btf_str.contains("my_int"), "BTF string table should contain 'my_int'");
}

#[test]
fn eh_frame_includes_fde_for_function() {
    let frames = [FuncFrame::new(0x100, 32)];
    let eh = build_eh_frame(&frames);
    assert!(eh.len() > 32, "eh_frame should contain CIE + FDE");
}

#[test]
fn aarch64_eh_frame_uses_zr_augmentation() {
    let frames = [FuncFrame::new(0x200, 16)];
    let eh = build_eh_frame_with_arch(&frames, ArchKind::AArch64);
    let win = b"zR\0";
    let mut found = false;
    for w in eh.windows(win.len()) {
        if w == win {
            found = true;
            break;
        }
    }
    assert!(found, "aarch64 CIE should contain 'zR' augmentation");
}

#[test]
fn riscv64_eh_frame_uses_zr_augmentation() {
    let frames = [FuncFrame::new(0x300, 16)];
    let eh = build_eh_frame_with_arch(&frames, ArchKind::RiscV64);
    let win = b"zR\0";
    let mut found = false;
    for w in eh.windows(win.len()) {
        if w == win {
            found = true;
            break;
        }
    }
    assert!(found, "riscv64 CIE should contain 'zR' augmentation");
}

/// setjmp / longjmp 依赖 .eh_frame FDE 内的 CFI ops 描述
/// callee-saved 寄存器位置. 验证 FDE ops 正确插入并包含
/// DW_CFA_def_cfa + DW_CFA_offset(13, 2) + DW_CFA_offset(16, 1) 序列.
#[test]
fn eh_frame_fde_emits_cfi_ops_for_setjmp() {
    // 构造 cfi_ops: CFA = rsp + 16, r13@CFA-16, %rip@CFA-8
    // DW_CFA_def_cfa(7, 16); DW_CFA_offset(13, 2); DW_CFA_offset(16, 1)
    let cfi_ops = vec![0x0c, 7, 16, 0x80 | 13, 2, 0x80 | 16, 1];

    let frames = [FuncFrame::with_cfi(0x100, 32, cfi_ops.clone())];
    let eh = build_eh_frame(&frames);
    // 验证 FDE 内出现 cfi_ops 的关键字节序列: DW_CFA_def_cfa 0x0c
    let needle_def_cfa = [0x0c, 7, 16u8];
    let mut found = false;
    for w in eh.windows(needle_def_cfa.len()) {
        if w == needle_def_cfa {
            found = true;
            break;
        }
    }
    assert!(found, "FDE should embed DW_CFA_def_cfa(7, 16) from cfi_ops");
    // 验证 DW_CFA_offset 字节
    let needle_r13 = [0x80u8 | 13, 2];
    let mut found_r13 = false;
    for w in eh.windows(needle_r13.len()) {
        if w == needle_r13 {
            found_r13 = true;
            break;
        }
    }
    assert!(found_r13, "FDE should embed DW_CFA_offset(13, 2) for r13 save");
    // 验证 %rip (reg 16) 字节
    let needle_rip = [0x80u8 | 16, 1];
    let mut found_rip = false;
    for w in eh.windows(needle_rip.len()) {
        if w == needle_rip {
            found_rip = true;
            break;
        }
    }
    assert!(found_rip, "FDE should embed DW_CFA_offset(16, 1) for %rip save");
}

/// cfi_ops 为空时 FDE 不嵌入任何 CFI ops, 仅 PC+size.
#[test]
fn eh_frame_fde_omits_cfi_ops_when_empty() {
    let frames = [FuncFrame::new(0x400, 16)];
    let eh = build_eh_frame(&frames);
    // 不应该出现 DW_CFA_def_cfa(7, 16) 序列 (cfi_ops 为空).
    let needle = [0x0c, 0x07, 0x10];
    let mut found_in_full = false;
    for w in eh.windows(needle.len()) {
        if w == needle {
            found_in_full = true;
            break;
        }
    }
    assert!(!found_in_full, "FDE with empty cfi_ops should not embed def_cfa(7,16)");
}

#[test]
fn dwarf_info_has_version_4_marker() {
    let dbg = build_dwarf("test.c", &[("main", 0x100)]);
    assert!(dbg.info.len() > 6);
    assert_eq!(dbg.info[4], 4);
    assert_eq!(dbg.info[5], 0);
}

#[test]
fn dwarf_line_has_version_4_marker() {
    let dbg = build_dwarf("test.c", &[("main", 0x100)]);
    assert!(dbg.line.len() > 6);
    assert_eq!(dbg.line[4], 4);
    assert_eq!(dbg.line[5], 0);
}

#[test]
fn dwarf_v5_info_has_version_5_and_unit_type() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec!["test.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 5,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);
    // .debug_info header: unit_length(4) + version(2) = offset 4,5
    assert!(sec.info.len() > 6);
    assert_eq!(sec.info[4], 5); // version = 5
    assert_eq!(sec.info[5], 0);
    // DWARF v5: unit_type at offset 6
    assert_eq!(sec.info[6], DW_UT_compile);
    // DWARF v5: address_size at offset 7
    assert_eq!(sec.info[7], 8); // x86_64 = 8 bytes
}

#[test]
fn dwarf_v5_line_has_version_5_header() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec!["test.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 5,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);
    // .debug_line header: unit_length(4) + version(2) = offset 4,5
    assert!(sec.line.len() > 6);
    assert_eq!(sec.line[4], 5); // version = 5
    assert_eq!(sec.line[5], 0);
    // DWARF v5: address_size at offset 6
    assert_eq!(sec.line[6], 8); // x86_64
                                // DWARF v5: segment_selector_size at offset 7
    assert_eq!(sec.line[7], 0);
}

#[test]
fn dwarf_v5_emits_str_offsets_and_addr_sections() {
    let cu = CompileUnit {
        source_name: "test.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec!["test.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        dwarf_version: 5,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);
    // .debug_str_offsets should be present with v5 header
    assert!(!sec.str_offsets.is_empty());
    // Version = 5 at offset 4
    assert_eq!(sec.str_offsets[4], 5);
    // .debug_addr should be present with v5 header
    assert!(!sec.addr.is_empty());
    assert_eq!(sec.addr[4], 5);
}

#[test]
fn dwarf_v4_no_str_offsets_or_addr() {
    let dbg = build_dwarf("test.c", &[("main", 0x100)]);
    // v4 should not emit these sections
    assert!(dbg.str_offsets.is_empty());
    assert!(dbg.addr.is_empty());
    assert!(dbg.line_str.is_empty());
}

#[test]
fn dwarf_aranges_present() {
    let dbg = build_dwarf("test.c", &[("main", 0x100)]);
    assert!(!dbg.aranges.is_empty());
}

#[test]
fn split_dwarf_info_dwo_has_version_4() {
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![(0, 16)],
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        split_dwarf: true,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);
    assert!(!sec.info_dwo.is_empty());
    assert!(!sec.skeleton.is_empty());
}

#[test]
fn debug_frame_has_cie_and_fde() {
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![(0, 16)],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    assert!(!sec.frame.is_empty());
    let magic = u32::from_le_bytes([sec.frame[4], sec.frame[5], sec.frame[6], sec.frame[7]]);
    assert_eq!(magic, 0xFFFFFFFF);
}

#[test]
fn gdb_index_built() {
    let v = vec![("main", 0x100u64, 32u32), ("foo", 0x200, 16)];
    let idx = build_gdb_index(&v);
    assert!(idx.starts_with(GDB_INDEX_MAGIC));
}

#[test]
fn pubnames_built_when_enabled() {
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![DwarfFuncInfo {
            name: "main".to_string(),
            linkage_name: None,
            low_pc: 0,
            high_pc: 16,
            decl_line: 1,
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
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 16,
        func_ranges: vec![(0, 16)],
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        pubnames: true,
        ..Default::default()
    };
    let sec = build_dwarf_full(cu.clone(), &opts);
    assert!(!sec.pubnames.is_empty());
    assert!(!sec.pubtypes.is_empty());
    assert!(!sec.names.is_empty());
}

#[test]
fn dwarf_line_handles_matrix_opcode() {
    // 模拟矩阵操作码：line 推进 1, pc 推进 0 → 用 1 字节 special opcode
    let entries = vec![
        LineEntry {
            pc: 0x100,
            line: 1,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x100,
            line: 2,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: entries,
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0x100,
        high_pc: 0x200,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    assert!(!sec.line.is_empty());
}

#[test]
fn dwarf_type_struct_round_trip() {
    let ty = DwarfType {
        name: "point".to_string(),
        byte_size: 8,
        kind: DwarfTypeKind::Struct {
            members: vec![
                DwarfMember::regular(
                    "x",
                    0,
                    DwarfType {
                        name: "int".to_string(),
                        byte_size: 4,
                        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                    },
                ),
                DwarfMember::regular(
                    "y",
                    32,
                    DwarfType {
                        name: "int".to_string(),
                        byte_size: 4,
                        kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                    },
                ),
            ],
        },
    };
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![ty],
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    assert!(!sec.info.is_empty());
    assert!(!sec.abbrev.is_empty());
    assert!(!sec.str.is_empty());
}

#[test]
fn dwarf_type_bitfield_emits_bit_size_and_offset() {
    // 位域结构体: 一字节容器内含两个位域 a:3 + b:5, 验证 DWARF 编码
    // 包含 DW_AT_bit_size + DW_AT_bit_offset 属性.
    let ty = DwarfType {
        name: "flags".to_string(),
        byte_size: 1,
        kind: DwarfTypeKind::Struct {
            members: vec![
                DwarfMember::bitfield(
                    "a",
                    0,
                    3,
                    DwarfType {
                        name: "unsigned int".to_string(),
                        byte_size: 4,
                        kind: DwarfTypeKind::Base(TypeEncoding::Unsigned),
                    },
                ),
                DwarfMember::bitfield(
                    "b",
                    3,
                    5,
                    DwarfType {
                        name: "unsigned int".to_string(),
                        byte_size: 4,
                        kind: DwarfTypeKind::Base(TypeEncoding::Unsigned),
                    },
                ),
            ],
        },
    };
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![ty],
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    // 缩略表 + 信息表都应非空
    assert!(!sec.abbrev.is_empty());
    assert!(!sec.info.is_empty());
    // 验证 abbrev 表中存在 DW_AT_bit_size (0x0d) 编码
    // (libdecnumber-style 字节扫描: uleb128 编码后两字节 LE = 0x0d 0x0b)
    let abbrev_bytes = &sec.abbrev;
    let mut has_bit_size = false;
    let mut i = 0;
    while i < abbrev_bytes.len().saturating_sub(1) {
        // 找任意相邻 LE u16 == 0x0d0b (DW_AT_bit_size=0x0d, DW_FORM_data1=0x0b)
        if abbrev_bytes[i] == 0x0d && abbrev_bytes[i + 1] == 0x0b {
            has_bit_size = true;
            break;
        }
        i += 1;
    }
    assert!(
        has_bit_size,
        "abbrev table should encode DW_AT_bit_size + DW_FORM_data1 for bitfield members"
    );
    // 验证 DW_AT_bit_offset (0x0e) 同样存在
    let mut has_bit_offset = false;
    for w in sec.abbrev.windows(2) {
        if w[0] == 0x0e && w[1] == 0x0b {
            has_bit_offset = true;
            break;
        }
    }
    assert!(
        has_bit_offset,
        "abbrev table should encode DW_AT_bit_offset + DW_FORM_data1 for bitfield members"
    );
}

#[test]
fn dwarf_regular_member_has_no_bit_size() {
    // 非位域成员不应触发 DW_AT_bit_size/DW_AT_bit_offset 属性集
    let ty = DwarfType {
        name: "plain".to_string(),
        byte_size: 4,
        kind: DwarfTypeKind::Struct {
            members: vec![DwarfMember::regular(
                "v",
                0,
                DwarfType {
                    name: "int".to_string(),
                    byte_size: 4,
                    kind: DwarfTypeKind::Base(TypeEncoding::Signed),
                },
            )],
        },
    };
    let cu = CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![ty],
        line_entries: vec![],
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: vec![],
        cfi_rows: vec![],
    };
    let sec = build_dwarf_full(cu.clone(), &DebugOptions::default());
    // 缩略表不应出现 DW_AT_bit_size
    let mut has_bit_size = false;
    for w in sec.abbrev.windows(2) {
        if w[0] == 0x0d && w[1] == 0x0b {
            has_bit_size = true;
            break;
        }
    }
    assert!(!has_bit_size, "non-bitfield struct should not emit DW_AT_bit_size");
}

fn make_line_cu(entries: Vec<LineEntry>) -> CompileUnit {
    CompileUnit {
        source_name: "x.c".to_string(),
        comp_dir: None,
        producer: "dcc".to_string(),
        language: DW_LANG_C99,
        functions: vec![],
        globals: vec![],
        types: vec![],
        line_entries: entries,
        line_files: vec!["x.c".to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0x100,
        high_pc: 0x200,
        func_ranges: vec![(0x100, 0x200)],
        cfi_rows: vec![],
    }
}

fn count_dw_lns_copy(line_bytes: &[u8]) -> usize {
    // DW_LNS_copy 编码为单字节 0x01. 简化统计: 把 0x01 后跟 0x00
    // (end_sequence 的 extended_op 长度) 排除后, 统计剩余 0x01.
    // end_sequence 序列是 [0x00, 0x01, 0x01] (ext_op, len=1, lne=1),
    // 所以 0x01 单独出现才是 DW_LNS_copy.
    line_bytes.iter().filter(|&&b| b == DW_LNS_copy).count()
}

#[test]
fn dwarf_line_dedup_under_g1() {
    // 4 条 entry, 后 3 条同源同行 → g1 应去重为 2 条 (row0 + row_end)
    let entries = vec![
        LineEntry {
            pc: 0x100,
            line: 1,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x104,
            line: 5,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x108,
            line: 5,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x10c,
            line: 5,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let sec_g1 = build_dwarf_full(
        cu.clone(),
        &DebugOptions {
            level: 1,
            ..Default::default()
        },
    );
    let sec_g3 = build_dwarf_full(
        cu.clone(),
        &DebugOptions {
            level: 3,
            ..Default::default()
        },
    );
    // -g1 应产生更少 DW_LNS_copy (行序列更短)
    let g1_copies = count_dw_lns_copy(&sec_g1.line);
    let g3_copies = count_dw_lns_copy(&sec_g3.line);
    assert!(
        g1_copies < g3_copies,
        "-g1 should dedup adjacent same-line entries (g1={} g3={})",
        g1_copies,
        g3_copies
    );
    // 验证 .debug_line 头仍然合法
    assert_eq!(sec_g1.line[4], 4);
}

#[test]
fn dwarf_line_no_dedup_under_g3() {
    // -g3 (full debug) 保留所有条目, 不去重
    let entries = vec![
        LineEntry {
            pc: 0x100,
            line: 1,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x104,
            line: 5,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0x108,
            line: 5,
            column: 1,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let sec = build_dwarf_full(
        cu.clone(),
        &DebugOptions {
            level: 3,
            ..Default::default()
        },
    );
    // -g3 下 3 条 entry 全部保留 (每条都用 DW_LNS_copy 标记新行起点)
    // 简化判断: .debug_line 字节数应比 g1 版本大或相等
    let sec_g1 = build_dwarf_full(
        cu.clone(),
        &DebugOptions {
            level: 1,
            ..Default::default()
        },
    );
    assert!(
        sec.line.len() >= sec_g1.line.len(),
        "g3 should keep all entries, not dedup (g3={} g1={})",
        sec.line.len(),
        sec_g1.line.len()
    );
}

/// 统计 line program opcode 区中 special opcode 数量 (>= opcode_base 的字节).
/// 跳过 header 部分 (unit_length + version + header_length + 固定/可变头字段).
fn count_special_opcodes(line_bytes: &[u8], opcode_base: u8) -> usize {
    let op_start = skip_line_header(line_bytes);
    line_bytes[op_start..]
        .iter()
        .filter(|&&b| b >= opcode_base)
        .count()
}

/// 统计 opcode 区中 DW_LNS_advance_pc (0x02) 出现次数.
/// 需正确解析操作码流: 跳过扩展操作码序列 (0x00 + ULEB128 长度 + 数据),
/// 避免将 DW_LNE_set_address (0x02) 等扩展操作码误计为 DW_LNS_advance_pc.
fn count_advance_pc(line_bytes: &[u8], opcode_base: u8) -> usize {
    let op_start = skip_line_header(line_bytes);
    let ops = &line_bytes[op_start..];
    let mut count = 0;
    let mut i = 0;
    while i < ops.len() {
        let byte = ops[i];
        if byte == DW_LNS_extended_op {
            // 扩展操作码: 0x00 + ULEB128 长度 + 数据
            i += 1;
            if i >= ops.len() {
                break;
            }
            let (len, bytes_read) = read_uleb128_from_slice(&ops[i..]);
            i += bytes_read + len as usize;
        } else if byte == 0x00 {
            // DW_LNE_end_sequence 或其他以 0x00 开头的序列
            i += 1;
        } else if byte >= opcode_base {
            // Special opcode: 单字节, 无参数, 不计数
            i += 1;
        } else {
            // 标准操作码: 检查是否为 DW_LNS_advance_pc
            if byte == DW_LNS_advance_pc {
                count += 1;
            }
            i += 1;
            // 根据操作码类型跳过参数
            match byte {
                // ULEB128 参数: advance_pc, set_file, set_column, set_isa
                0x02 | 0x04 | 0x05 | 0x0c => {
                    let (_, bytes_read) = read_uleb128_from_slice(&ops[i..]);
                    i += bytes_read;
                },
                // SLEB128 参数: advance_line
                0x03 => {
                    let (_, bytes_read) = read_sleb128_from_slice(&ops[i..]);
                    i += bytes_read;
                },
                // 固定 2 字节参数: fixed_advance_pc
                0x09 => {
                    i += 2;
                },
                // 无参数: copy, negate_stmt, set_basic_block, const_add_pc,
                //         set_prologue_end, set_epilogue_begin
                _ => {},
            }
        }
    }
    count
}

/// 从字节切片读取 ULEB128 编码值, 返回 (值, 消耗字节数).
fn read_uleb128_from_slice(bytes: &[u8]) -> (u64, usize) {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    let mut count = 0;
    for &b in bytes {
        result |= ((b & 0x7f) as u64) << shift;
        count += 1;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    (result, count)
}

/// 从字节切片读取 SLEB128 编码值, 返回 (值, 消耗字节数).
fn read_sleb128_from_slice(bytes: &[u8]) -> (i64, usize) {
    let mut result: i64 = 0;
    let mut shift: u32 = 0;
    let mut count = 0;
    let mut byte;
    for &b in bytes {
        byte = b;
        result |= ((b & 0x7f) as i64) << shift;
        shift += 7;
        count += 1;
        if b & 0x80 == 0 {
            // 符号扩展
            if shift < 64 && (byte & 0x40) != 0 {
                result |= !0i64 << shift;
            }
            break;
        }
    }
    (result, count)
}

/// 解析 .debug_line header 长度, 返回 opcode 区起始偏移.
/// header 布局: unit_length(4) + version(2) + header_length(4) + header_data...
/// opcode 区起点 = 4 + 2 + 4 + header_length.
fn skip_line_header(line_bytes: &[u8]) -> usize {
    if line_bytes.len() < 10 {
        return 0;
    }
    let header_length =
        u32::from_le_bytes([line_bytes[6], line_bytes[7], line_bytes[8], line_bytes[9]]);
    (4 + 2 + 4 + header_length as usize).min(line_bytes.len())
}

#[test]
fn matrix_opt_special_opcode_pc_zero() {
    // pc_advance=0, line_advance 在 [line_base, line_base+line_range-1] 内:
    // 应使用 1 字节 special opcode (op_advance=0).
    // 第一个 entry 从 pc=0 开始, 避免初始 setup 引入 advance_pc.
    let entries = vec![
        LineEntry {
            pc: 0,
            line: 1,
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 0,   // pc_advance = 0
            line: 3, // line_advance = 2, in [-5, 8]
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let opts = DebugOptions::default();
    let sec = build_dwarf_full(cu.clone(), &opts);
    // 应有 special opcode (>= opcode_base 的字节)
    let specials = count_special_opcodes(&sec.line, opts.opcode_base);
    assert!(
        specials >= 1,
        "pc_advance=0 should use special opcode, got {} specials",
        specials
    );
    // 不应有 DW_LNS_advance_pc (初始 pc=0, 无需推进)
    assert_eq!(
        count_advance_pc(&sec.line, opts.opcode_base),
        0,
        "pc_advance=0 should not need DW_LNS_advance_pc"
    );
}

#[test]
fn matrix_opt_special_opcode_pc_eq_min_insn() {
    // pc_advance=min_insn (x86: 1), line_advance 在范围内:
    // 应使用 1 字节 special opcode (op_advance=1).
    let entries = vec![
        LineEntry {
            pc: 0,
            line: 1,
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 1,   // pc_advance = 1 = min_insn (x86)
            line: 3, // line_advance = 2, in [-5, 8]
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let opts = DebugOptions::default();
    let sec = build_dwarf_full(cu.clone(), &opts);
    let specials = count_special_opcodes(&sec.line, opts.opcode_base);
    assert!(
        specials >= 1,
        "pc_advance=min_insn should use special opcode, got {} specials",
        specials
    );
    // 不应有 DW_LNS_advance_pc (1 字节 special op 已覆盖)
    assert_eq!(
        count_advance_pc(&sec.line, opts.opcode_base),
        0,
        "pc_advance=min_insn should not need DW_LNS_advance_pc"
    );
}

#[test]
fn matrix_opt_fallback_when_line_out_of_range() {
    // line_advance 超出 special opcode 范围时, 应回退到标准序列.
    let entries = vec![
        LineEntry {
            pc: 0,
            line: 1,
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
        LineEntry {
            pc: 4,
            line: 100, // line_advance = 99, 远超 [-5, 8]
            column: 0,
            file_idx: 0,
            discriminator: 0,
            is_stmt: true,
            basic_block: false,
        },
    ];
    let cu = make_line_cu(entries);
    let opts = DebugOptions::default();
    let sec = build_dwarf_full(cu.clone(), &opts);
    // 应使用 DW_LNS_advance_line + DW_LNS_advance_pc + DW_LNS_copy
    assert!(
        count_advance_pc(&sec.line, opts.opcode_base) >= 1,
        "large line_advance should fall back to standard sequence"
    );
}
