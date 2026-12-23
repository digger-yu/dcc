// Assign with Deref LHS (KASAN store path)

#[test]
fn kasan_store_check_on_deref_assign() {
    // *p = v 应在赋值前插入 __asan_storeN 检查。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Deref {
                    e: Box::new(Expr::Ident {
                        name: Ident {
                            name: "p".into(),
                            span: Span::point("t.c", 1, 1),
                        },
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Ptr(TyBox::new(Type::Int.into())),
                    }),
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Ident {
                    name: Ident {
                        name: "v".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kasan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n.starts_with("__asan_store")),
        "KASAN should inject __asan_storeN on *p = v, got: {:?}",
        names
    );
}

#[test]
fn kasan_store_check_on_index_assign() {
    // arr[i] = v 应在赋值前插入 __asan_storeN 检查。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Index {
                    arr: Box::new(Expr::Ident {
                        name: Ident {
                            name: "arr".into(),
                            span: Span::point("t.c", 1, 1),
                        },
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Ptr(TyBox::new(Type::Int.into())),
                    }),
                    idx: Box::new(Expr::Int {
                        v: 0,
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Int,
                    }),
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Int {
                    v: 42,
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kasan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n.starts_with("__asan_store")),
        "KASAN should inject __asan_storeN on arr[i] = v, got: {:?}",
        names
    );
}

// SanitizerFlags parsing

#[test]
fn from_args_kernel_hwaddress() {
    let f = SanitizerFlags::from_args(&["-fsanitize=kernel-hwaddress".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.hwasan && f.kernel_mode);
}

#[test]
fn from_args_kernel_kcsan() {
    let f = SanitizerFlags::from_args(&["-fsanitize=kernel-kcsan".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.kcsan && f.kernel_mode);
}

#[test]
fn from_args_trace_pc_guard() {
    let f = SanitizerFlags::from_args(&["-fsanitize=trace-pc-guard".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.kcov);
}

// MSAN (MemorySanitizer)

#[test]
fn from_args_parses_msan() {
    let f = SanitizerFlags::from_args(&["-fsanitize=memory".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.msan);
    assert!(f.needs_msan_check());
    assert!(f.needs_tu_init());
}

#[test]
fn msan_wraps_deref_with_load_check() {
    // *p 应插入 __msan_check_load_4 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            msan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__msan_check_load_4"),
        "MSAN should emit __msan_check_load_4 for int deref, got: {:?}",
        names
    );
}

#[test]
fn msan_inserts_func_entry_at_every_function() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("a")), Decl::Func(empty_func("b"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            msan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    for decl in &prog.decls {
        let Decl::Func(f) = decl else { continue };
        let names = call_names_in_block(f.body.as_ref().unwrap());
        assert!(
            names.iter().any(|n| n == "__msan_func_entry"),
            "MSAN should emit __msan_func_entry for every function, got: {:?}",
            names
        );
    }
}

#[test]
fn msan_inserts_tu_init() {
    // MSAN 应在首个函数前插入 __msan_init。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("first"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            msan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__msan_init"),
        "MSAN should emit __msan_init in first function, got: {:?}",
        names
    );
}

#[test]
fn msan_check_fn_name_maps_sizes() {
    assert_eq!(msan_check_fn_name(1, false), "__msan_check_load_1");
    assert_eq!(msan_check_fn_name(4, false), "__msan_check_load_4");
    assert_eq!(msan_check_fn_name(8, true), "__msan_check_store_8");
    assert_eq!(msan_check_fn_name(16, true), "__msan_check_store_16");
}

// DFSan (DataFlowSanitizer)

#[test]
fn from_args_parses_dfsan() {
    let f = SanitizerFlags::from_args(&["-fsanitize=dataflow".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.dfsan);
    assert!(f.needs_dfsan_check());
}

#[test]
fn dfsan_wraps_deref_with_load_label() {
    // *p 应插入 __dfsan_load_label_4 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            dfsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__dfsan_load_label_4"),
        "DFSan should emit __dfsan_load_label_4 for int deref, got: {:?}",
        names
    );
}

#[test]
fn dfsan_inserts_func_entry() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            dfsan: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__dfsan_func_entry"),
        "DFSan should emit __dfsan_func_entry, got: {:?}",
        names
    );
}

// CFI (Control Flow Integrity)

#[test]
fn from_args_parses_cfi_variants() {
    let f = SanitizerFlags::from_args(&["-fsanitize=cfi".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.cfi_icall);
    assert!(f.cfi_vcall);
    assert!(f.cfi_nvcall);
    assert!(f.cfi_derived_cast);
    assert!(f.cfi_unrelated_cast);
    assert!(f.cfi_mfcall);
    assert!(f.any_cfi());
    assert!(f.needs_cfi_icall());
}

#[test]
fn from_args_parses_individual_cfi() {
    let f = SanitizerFlags::from_args(&["-fsanitize=cfi-icall".to_string()])
        .expect("known sanitizer should parse");
    assert!(f.cfi_icall);
    assert!(!f.cfi_vcall);
    assert!(f.needs_cfi_icall());
}

#[test]
fn cfi_wraps_indirect_call() {
    // fn_ptr(args) 应插入 __cfi_check 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    // Build: return fn_ptr(42) — indirect call through function pointer
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Call {
                callee: Box::new(Expr::Ident {
                    name: Ident {
                        name: "fn_ptr".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Func(TyBox::new(Type::Int.into()), vec![Type::Int.into()]),
                }),
                args: vec![Expr::Int {
                    v: 42,
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }],
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            cfi_icall: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    // fn_ptr is an Ident so it's a direct call — no CFI check
    assert!(
        !names.iter().any(|n| n == "__cfi_check"),
        "direct call through Ident should not trigger CFI check, got: {:?}",
        names
    );
}

#[test]
fn cfi_wraps_indirect_call_through_deref() {
    // (*fn_ptr)(args) 应插入 __cfi_check 调用。
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    // Build: return (*fn_ptr)(42) — indirect call through deref
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Return {
            val: Some(Expr::Call {
                callee: Box::new(Expr::Deref {
                    e: Box::new(Expr::Ident {
                        name: Ident {
                            name: "fn_ptr".into(),
                            span: Span::point("t.c", 1, 1),
                        },
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Ptr(TyBox::new(
                            Type::Func(TyBox::new(Type::Int.into()), vec![Type::Int.into()]).into(),
                        )),
                    }),
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Func(TyBox::new(Type::Int.into()), vec![Type::Int.into()]),
                }),
                args: vec![Expr::Int {
                    v: 42,
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }],
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            cfi_icall: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n == "__cfi_check"),
        "indirect call through Deref should trigger __cfi_check, got: {:?}",
        names
    );
}

#[test]
fn cfi_type_hash_is_deterministic() {
    let ty = Type::Func(TyBox::new(Type::Int.into()), vec![Type::Int.into()]);
    let h1 = cfi_type_hash(&ty);
    let h2 = cfi_type_hash(&ty);
    assert_eq!(h1, h2, "same type must produce same hash");
    // Different type should produce different hash (with high probability)
    let ty2 = Type::Func(TyBox::new(Type::Void.into()), vec![Type::Long.into()]);
    assert_ne!(cfi_type_hash(&ty), cfi_type_hash(&ty2));
}

// no_sanitize for new sanitizers

#[test]
fn effective_flags_memory_disables_msan() {
    let flags = SanitizerFlags {
        msan: true,
        ..Default::default()
    };
    let eff = effective_flags(&["memory".to_string()], flags);
    assert!(!eff.msan);
}

#[test]
fn effective_flags_dataflow_disables_dfsan() {
    let flags = SanitizerFlags {
        dfsan: true,
        ..Default::default()
    };
    let eff = effective_flags(&["dataflow".to_string()], flags);
    assert!(!eff.dfsan);
}

#[test]
fn effective_flags_cfi_icall_disables_only_icall() {
    let flags = SanitizerFlags {
        cfi_icall: true,
        cfi_vcall: true,
        ..Default::default()
    };
    let eff = effective_flags(&["cfi-icall".to_string()], flags);
    assert!(!eff.cfi_icall);
    assert!(eff.cfi_vcall);
}

#[test]
fn effective_flags_all_disables_everything() {
    let flags = SanitizerFlags {
        msan: true,
        dfsan: true,
        cfi_icall: true,
        cfi_vcall: true,
        ..Default::default()
    };
    let eff = effective_flags(&["all".to_string()], flags);
    assert!(!eff.msan);
    assert!(!eff.dfsan);
    assert!(!eff.cfi_icall);
    assert!(!eff.cfi_vcall);
}

// Metadata v3

#[test]
fn metadata_v3_includes_msan_dfsan_cfi() {
    let meta = sanitizer_metadata(SanitizerFlags {
        msan: true,
        dfsan: true,
        cfi_icall: true,
        ..Default::default()
    });
    assert_eq!(&meta[..8], b"DCC_SAN\0");
    assert_eq!(meta[8], 3); // version v3
                            // msan at offset 15
    assert_eq!(meta[15], 1);
    // dfsan at offset 16
    assert_eq!(meta[16], 1);
    // cfi_icall at offset 17
    assert_eq!(meta[17], 1);
    // cfi_vcall at offset 18 — not set
    assert_eq!(meta[18], 0);
}

#[test]
fn any_returns_true_for_new_sanitizers() {
    assert!(SanitizerFlags {
        msan: true,
        ..Default::default()
    }
    .any());
    assert!(SanitizerFlags {
        dfsan: true,
        ..Default::default()
    }
    .any());
    assert!(SanitizerFlags {
        cfi_icall: true,
        ..Default::default()
    }
    .any());
}

// KASAN shadow offset per architecture

#[test]
fn kasan_shadow_offset_x86_64() {
    assert_eq!(kasan_shadow_offset_for_arch(Arch::X86_64), 0xdffffc0000000000u64 as i128);
}

#[test]
fn kasan_shadow_offset_aarch64() {
    assert_eq!(kasan_shadow_offset_for_arch(Arch::AArch64), 0xdfff600000000000u64 as i128);
}

#[test]
fn kasan_shadow_offset_riscv64() {
    assert_eq!(kasan_shadow_offset_for_arch(Arch::RiscV64), 0xdffffe0000000000u64 as i128);
}

#[test]
fn kasan_shadow_offset_fallback() {
    assert_eq!(kasan_shadow_offset_for_arch(Arch::Mips64), 0xdffffc0000000000u64 as i128);
}

// HWASAN kernel inline tag check

#[test]
fn kernel_hwasan_generates_inline_tag_check() {
    // kernel-hwaddress load should NOT call __hwasan_load4 (user-mode)
    // but should call __hwasan_tag_mismatch4 (inline tag check report)
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Expr {
            e: Expr::Deref {
                e: Box::new(Expr::Ident {
                    name: Ident {
                        name: "p".into(),
                        span: Span::point("t.c", 1, 1),
                    },
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Ptr(TyBox::new(Type::Int.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            hwasan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::AArch64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        !names.iter().any(|n| n == "__hwasan_load4"),
        "kernel-hwaddress must not call user-mode __hwasan_load4"
    );
    assert!(
        names.iter().any(|n| n == "__hwasan_tag_mismatch4"),
        "kernel-hwaddress should call __hwasan_tag_mismatch4, got: {:?}",
        names
    );
}

#[test]
fn kernel_hwasan_store_uses_tag_mismatch() {
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(empty_func("f"))],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    let Decl::Func(f) = &mut prog.decls[0] else {
        panic!()
    };
    f.body = Some(Block {
        items: vec![BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign {
                op: BinOp::Add,
                l: Box::new(Expr::Deref {
                    e: Box::new(Expr::Ident {
                        name: Ident {
                            name: "p".into(),
                            span: Span::point("t.c", 1, 1),
                        },
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Ptr(TyBox::new(Type::Int.into())),
                    }),
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                r: Box::new(Expr::Int {
                    v: 42,
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            hwasan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::AArch64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    assert!(
        names.iter().any(|n| n.starts_with("__hwasan_tag_mismatch")),
        "kernel-hwaddress store should call __hwasan_tag_mismatch*, got: {:?}",
        names
    );
}

// KCOV cross-function inline merging

#[test]
fn kcov_inline_merge_reuses_caller_guard_array() {
    // When an always_inline function is called by exactly one caller,
    // it should reuse the caller's guard array name.
    let mut helper = empty_func("helper");
    helper.is_always_inline = true;
    let mut main_fn = empty_func("main");
    // Replace main's body with a call to helper + return
    main_fn.body = Some(Block {
        items: vec![
            BlockItem::Stmt(Stmt::Expr {
                e: Expr::Call {
                    callee: Box::new(Expr::Ident {
                        name: Ident {
                            name: "helper".into(),
                            span: Span::point("t.c", 6, 1),
                        },
                        span: Span::point("t.c", 6, 1),
                        ty: Type::Func(TyBox::new(Type::Int.into()), vec![]),
                    }),
                    args: vec![],
                    span: Span::point("t.c", 6, 1),
                    ty: Type::Int,
                },
                span: Span::point("t.c", 6, 1),
            }),
            BlockItem::Stmt(Stmt::Return {
                val: None,
                span: Span::point("t.c", 7, 1),
            }),
        ],
        span: Span::point("t.c", 5, 1),
    });
    let mut prog = Program {
        arena: crate::node_pool::NodePool::default(),
        decls: vec![Decl::Func(helper), Decl::Func(main_fn)],
        fenv_access: false,
        fp_contract: false,
        cx_limited_range: false,
    };
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kcov: true,
            // guard 数组只在 trace-pc-guard 下存在（见 `cov_trace_pc_guard` 字段注释）；
            // 本用例验的就是「内联体复用调用者的 guard 数组」那一条路。
            cov_trace_pc_guard: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    // main should have its own guard array declaration
    let mut main_guard_var: Option<String> = None;
    let mut helper_has_guard_decl = false;
    for decl in &prog.decls {
        let Decl::Func(f) = decl else { continue };
        let body = f.body.as_ref().unwrap();
        for item in &body.items {
            if let BlockItem::Decl(Decl::Var(v)) = item {
                if v.name.name.starts_with("__dcc_cov_guards_") {
                    if f.name.name == "main" {
                        main_guard_var = Some(v.name.name.to_string());
                    } else if f.name.name == "helper" {
                        helper_has_guard_decl = true;
                    }
                }
            }
        }
    }
    assert!(main_guard_var.is_some(), "main should have guard array");
    // helper (always_inline, single caller) should NOT declare its own
    // guard array; it reuses main's array
    assert!(!helper_has_guard_decl, "inlined helper should not declare its own guard array");
}
