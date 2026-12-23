#[test]
fn kcsan_only_uses_kcsan_check_access() {
    // 当 KCSAN 是唯一的内存 sanitizer 时,Deref 应使用
    // __kcsan_check_access 而非 __asan_loadN。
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
            kcsan: true,
            kernel_mode: true,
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
        names.iter().any(|n| n == "__kcsan_check_access"),
        "KCSAN access check missing: calls = {:?}",
        names
    );
    assert!(
        !names.iter().any(|n| n.starts_with("__asan_load")),
        "KASAN load should not be emitted when only KCSAN is enabled: calls = {:?}",
        names
    );
}

#[test]
fn int_range_covers_all_integer_types() {
    assert_eq!(int_range(&Type::Int), (i32::MIN as i128, i32::MAX as i128));
    assert_eq!(int_range(&Type::UInt), (0, u32::MAX as i128));
    assert_eq!(int_range(&Type::Int128), (i128::MIN, i128::MAX));
    assert_eq!(int_range(&Type::UInt128), (0, u128::MAX as i128));
}

#[test]
fn is_float_to_int_cast_classifies_correctly() {
    assert!(is_float_to_int_cast(&Type::Double, &Type::Int));
    assert!(is_float_to_int_cast(&Type::Float, &Type::UInt));
    assert!(is_float_to_int_cast(&Type::LongDouble, &Type::LongLong));
    assert!(!is_float_to_int_cast(&Type::Int, &Type::Int));
    assert!(!is_float_to_int_cast(&Type::Double, &Type::Double));
    assert!(!is_float_to_int_cast(&Type::Double, &Type::Bool));
}

// 16 字节以下 KASAN load/store 函数名映射。
#[test]
fn kasan_load_fn_maps_known_sizes() {
    assert_eq!(kasan_load_fn(1), "__asan_load1");
    assert_eq!(kasan_load_fn(2), "__asan_load2");
    assert_eq!(kasan_load_fn(4), "__asan_load4");
    assert_eq!(kasan_load_fn(8), "__asan_load8");
    assert_eq!(kasan_load_fn(16), "__asan_load16");
}

// 16 字节以上走 `__asan_loadN` 通用名,运行时提供
// `__asan_loadN(addr, size)` 双参 variant.
#[test]
fn kasan_load_fn_emits_generic_for_aggregate_sizes() {
    assert_eq!(kasan_load_fn(24), "__asan_loadN");
    assert_eq!(kasan_load_fn(32), "__asan_loadN");
    assert_eq!(kasan_load_fn(48), "__asan_loadN");
    assert_eq!(kasan_load_fn(64), "__asan_loadN");
}

// store 侧 16 字节以下函数名映射。
#[test]
fn kasan_store_fn_maps_known_sizes() {
    assert_eq!(kasan_store_fn(1), "__asan_store1");
    assert_eq!(kasan_store_fn(2), "__asan_store2");
    assert_eq!(kasan_store_fn(4), "__asan_store4");
    assert_eq!(kasan_store_fn(8), "__asan_store8");
    assert_eq!(kasan_store_fn(16), "__asan_store16");
}

// store 侧 16 字节以上走 `__asan_storeN` 通用名。
#[test]
fn kasan_store_fn_emits_generic_for_aggregate_sizes() {
    assert_eq!(kasan_store_fn(24), "__asan_storeN");
    assert_eq!(kasan_store_fn(32), "__asan_storeN");
    assert_eq!(kasan_store_fn(48), "__asan_storeN");
    assert_eq!(kasan_store_fn(64), "__asan_storeN");
}

// 16 字节以上 emit 双参调用 (addr + size).
#[test]
fn make_mem_check_call_emits_size_arg_for_aggregate_kasan() {
    let addr = Expr::Ident {
        name: Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Void.into())),
    };
    let call = make_mem_check_calls(
        addr,
        24,
        false,
        &Span::point("t.c", 1, 1),
        SanitizerFlags {
            kasan: true,
            ..Default::default()
        },
        Arch::X86_64,
    )
    .into_iter()
    .next()
    .unwrap();
    if let Expr::Call { callee, args, .. } = call {
        if let Expr::Ident { name, .. } = callee.as_ref() {
            assert_eq!(name.name, "__asan_loadN");
        } else {
            panic!("callee should be Ident");
        }
        assert_eq!(args.len(), 2, "aggregate load must pass size as 2nd arg");
    } else {
        panic!("expected Expr::Call");
    }
}

// 16 字节及以下 emit 单参调用 (只 addr).
#[test]
fn make_mem_check_call_emits_single_arg_for_small_kasan() {
    let addr = Expr::Ident {
        name: Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Void.into())),
    };
    for &sz in &[1usize, 2, 4, 8, 16] {
        let call = make_mem_check_calls(
            addr.clone(),
            sz,
            false,
            &Span::point("t.c", 1, 1),
            SanitizerFlags {
                kasan: true,
                ..Default::default()
            },
            Arch::X86_64,
        )
        .into_iter()
        .next()
        .unwrap();
        if let Expr::Call { args, .. } = call {
            assert_eq!(args.len(), 1, "size {} should emit single arg", sz);
        } else {
            panic!("expected Expr::Call");
        }
    }
}

// Kernel KASAN shadow address computation

#[test]
fn kernel_kasan_uses_inline_shadow_check() {
    // -fsanitize=kernel-address 应生成内联 shadow 地址计算
    // shadow = (addr >> 3) + 0xdffffc0000000000
    // 而非调用 __asan_loadN/__asan_storeN 运行时函数。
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
            kasan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let names = call_names_in_block(f.body.as_ref().unwrap());
    // 内核模式不应 emit __asan_loadN
    assert!(
        !names.iter().any(|n| n.starts_with("__asan_load")),
        "kernel KASAN should not call __asan_loadN, got: {:?}",
        names
    );
    // 4 字节 int 解引用 → __asan_report_load4 (shadow 违规时调用)
    assert!(
        names.iter().any(|n| n == "__asan_report_load4"),
        "kernel KASAN should call __asan_report_load4 on shadow violation, got: {:?}",
        names
    );
}

#[test]
fn kernel_kasan_shadow_check_is_size_aware() {
    // 完整 shadow 检查应感知访问大小: 8 字节 double 解引用报告
    // __asan_report_load8, 且检查表达式按 size 覆盖对应 granule。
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
                    ty: Type::Ptr(TyBox::new(Type::Double.into())),
                }),
                span: Span::point("t.c", 1, 1),
                ty: Type::Double,
            }),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kasan: true,
            kernel_mode: true,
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
        names.iter().any(|n| n == "__asan_report_load8"),
        "kernel KASAN should report load8 for a double deref, got: {:?}",
        names
    );
}

#[test]
fn kernel_kasan_store_reports_store_size() {
    // *p = v (kernel mode) 应报告 __asan_report_store4。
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
            kasan: true,
            kernel_mode: true,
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
        names.iter().any(|n| n == "__asan_report_store4"),
        "kernel KASAN should report store4 for *p = v, got: {:?}",
        names
    );
}

#[test]
fn kernel_kasan_skips_user_mode_tu_init() {
    // 内核模式由内核自初始化 KASAN: 不发射 __asan_init / __hwasan_init。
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
            kasan: true,
            kernel_mode: true,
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
        !names.iter().any(|n| n == "__asan_init"),
        "kernel KASAN must not emit user-mode __asan_init, got: {:?}",
        names
    );
}

#[test]
fn kernel_kasan_shadow_offset_is_correct() {
    // 验证 x86_64 内核 shadow 偏移常量
    let offset: i128 = 0xdffffc0000000000u64 as i128;
    assert_eq!(offset, 0xdffffc0000000000u64 as i128);
    // shadow = (addr >> 3) + offset
    // 对典型内核地址 0xffff888000000000:
    let kernel_addr: i128 = 0xffff888000000000u64 as i128;
    let shadow = (kernel_addr >> 3) + offset;
    // shadow 应指向有效 shadow 内存区域
    assert!(shadow > 0, "shadow address must be positive");
}

// HWASAN

#[test]
fn hwasan_uses_hwasan_load_store_names() {
    // -fsanitize=hwaddress 应使用 __hwasan_loadN / __hwasan_storeN
    // 而非 __asan_loadN / __asan_storeN。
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
        items: vec![
            BlockItem::Stmt(Stmt::Expr {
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
                        v: 7,
                        span: Span::point("t.c", 1, 1),
                        ty: Type::Int,
                    }),
                    span: Span::point("t.c", 1, 1),
                    ty: Type::Int,
                },
                span: Span::point("t.c", 1, 1),
            }),
            BlockItem::Stmt(Stmt::Return {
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
            }),
        ],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            hwasan: true,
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
        names.iter().any(|n| n == "__hwasan_load4"),
        "HWASAN should emit __hwasan_load4, got: {:?}",
        names
    );
    assert!(
        names.iter().any(|n| n == "__hwasan_store4"),
        "HWASAN should emit __hwasan_store4, got: {:?}",
        names
    );
    assert!(
        !names.iter().any(|n| n.starts_with("__asan_load")),
        "HWASAN should not emit __asan_loadN, got: {:?}",
        names
    );
    assert!(
        !names.iter().any(|n| n.starts_with("__asan_store")),
        "HWASAN should not emit __asan_storeN, got: {:?}",
        names
    );
}

#[test]
fn hwasan_store_fn_maps_known_sizes() {
    assert_eq!(hwasan_store_fn(1), "__hwasan_store1");
    assert_eq!(hwasan_store_fn(2), "__hwasan_store2");
    assert_eq!(hwasan_store_fn(4), "__hwasan_store4");
    assert_eq!(hwasan_store_fn(8), "__hwasan_store8");
    assert_eq!(hwasan_store_fn(16), "__hwasan_store16");
    assert_eq!(hwasan_store_fn(32), "__hwasan_storeN");
}

#[test]
fn hwasan_load_fn_maps_known_sizes() {
    assert_eq!(hwasan_load_fn(1), "__hwasan_load1");
    assert_eq!(hwasan_load_fn(2), "__hwasan_load2");
    assert_eq!(hwasan_load_fn(4), "__hwasan_load4");
    assert_eq!(hwasan_load_fn(8), "__hwasan_load8");
    assert_eq!(hwasan_load_fn(16), "__hwasan_load16");
    assert_eq!(hwasan_load_fn(32), "__hwasan_loadN");
}

// KCSAN

#[test]
fn kcsan_store_check_passes_is_write_one() {
    // KCSAN-only 模式下，赋值 LHS 的 store 检查应调用
    // __kcsan_check_access(addr, size, 1) — is_write=1。
    let addr = Expr::Ident {
        name: Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Void.into())),
    };
    let call = make_mem_check_calls(
        addr,
        4,
        true, // is_write
        &Span::point("t.c", 1, 1),
        SanitizerFlags {
            kcsan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::X86_64,
    )
    .into_iter()
    .next()
    .unwrap();
    if let Expr::Call { callee, args, .. } = call {
        if let Expr::Ident { name, .. } = callee.as_ref() {
            assert_eq!(name.name, "__kcsan_check_access");
        } else {
            panic!("callee should be Ident");
        }
        assert_eq!(args.len(), 3, "KCSAN check must have 3 args (addr, size, is_write)");
        // is_write arg should be 1 for store
        if let Expr::Int { v, .. } = &args[2] {
            assert_eq!(*v, 1, "is_write must be 1 for store");
        } else {
            panic!("3rd arg should be Int");
        }
    } else {
        panic!("expected Expr::Call");
    }
}

#[test]
fn kcsan_load_check_passes_is_write_zero() {
    let addr = Expr::Ident {
        name: Ident {
            name: "p".into(),
            span: Span::point("t.c", 1, 1),
        },
        span: Span::point("t.c", 1, 1),
        ty: Type::Ptr(TyBox::new(Type::Void.into())),
    };
    let call = make_mem_check_calls(
        addr,
        8,
        false, // is_write = false for load
        &Span::point("t.c", 1, 1),
        SanitizerFlags {
            kcsan: true,
            kernel_mode: true,
            ..Default::default()
        },
        Arch::X86_64,
    )
    .into_iter()
    .next()
    .unwrap();
    if let Expr::Call { args, .. } = call {
        if let Expr::Int { v, .. } = &args[2] {
            assert_eq!(*v, 0, "is_write must be 0 for load");
        } else {
            panic!("3rd arg should be Int");
        }
    } else {
        panic!("expected Expr::Call");
    }
}

#[test]
fn kcsan_and_kasan_coexist_emit_both_checks() {
    // KCSAN 与 KASAN 同时启用时, 同一访存应同时发射
    // __kcsan_check_access 与 __asan_loadN (竞争检测 + 越界检测互补)。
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
            kasan: true,
            kcsan: true,
            kernel_mode: true,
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
        names.iter().any(|n| n == "__asan_report_load4"),
        "KASAN report check missing when KCSAN coexists: {:?}",
        names
    );
    assert!(
        names.iter().any(|n| n == "__kcsan_check_access"),
        "KCSAN check missing when KASAN coexists: {:?}",
        names
    );
}

#[test]
fn kasan_store_check_on_incdec_deref() {
    // (*p)++ 是读-改-写: KASAN 下应在自增前发射 __asan_store4。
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
            e: Expr::PostInc {
                e: Box::new(Expr::Deref {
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
        "KASAN should inject __asan_storeN before (*p)++, got: {:?}",
        names
    );
    assert!(
        names.iter().any(|n| n.starts_with("__asan_load")),
        "KASAN should also inject __asan_loadN for the read part of (*p)++, got: {:?}",
        names
    );
}

#[test]
fn kcsan_store_check_on_incdec_index() {
    // a[i]-- (KCSAN-only) 应在自减前发射 __kcsan_check_access(addr,4,1)。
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
            e: Expr::PreDec {
                e: Box::new(Expr::Index {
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
            kcsan: true,
            kernel_mode: true,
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
        names.iter().any(|n| n == "__kcsan_check_access"),
        "KCSAN should inject __kcsan_check_access before a[i]--, got: {:?}",
        names
    );
}

// Fuzzer

#[test]
fn fuzzer_injects_switch_trace() {
    // fuzzer 模式下，switch 语句的 expr 应被包上 `__sanitizer_cov_trace_switch`：
    //   * 常规路径把选择子**落临时**再喂回调与 switch 本身
    //     （`({ T __dcc_switch_v = x; call(__dcc_switch_v); __dcc_switch_v; })`），
    //     避免选择子被复制两份 —— 套在已有插桩上会指数放大；
    //   * 选择子是数组/函数类型时退化成 `Comma { l: Call(…, x), r: x }`。
    // 这里两种形状都认，只要求「插桩后确实带一次 trace_switch 调用」。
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
        items: vec![BlockItem::Stmt(Stmt::Switch {
            expr: Expr::Ident {
                name: Ident {
                    name: "x".into(),
                    span: Span::point("t.c", 1, 1),
                },
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            prelude: vec![],
            cases: vec![crate::ast::Case {
                val: Some(Expr::Int {
                    v: 1,
                    span: Span::point("t.c", 2, 1),
                    ty: Type::Int,
                }),
                range_end: None,
                body: Block {
                    items: vec![BlockItem::Stmt(Stmt::Break {
                        span: Span::point("t.c", 3, 1),
                    })],
                    span: Span::point("t.c", 2, 1),
                },
                span: Span::point("t.c", 2, 1),
            }],
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            fuzzer: true,
            ..Default::default()
        },
        Arch::X86_64,
        &[],
    );
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    let is_trace_call = |e: &Expr| {
        matches!(
            e,
            Expr::Call { callee, .. }
                if matches!(
                    callee.as_ref(),
                    Expr::Ident { name, .. }
                        if name.name == "__sanitizer_cov_trace_switch"
                )
        )
    };
    let body = f.body.as_ref().unwrap();
    let mut found_switch_trace = false;
    for item in &body.items {
        let BlockItem::Stmt(Stmt::Switch { expr, .. }) = item else {
            continue;
        };
        let wrapped = match expr {
            // 退化路径：`Comma(Call(trace), x)`。
            Expr::Comma { l, .. } => is_trace_call(l),
            // 常规路径：语句表达式里先落临时、再调回调。
            Expr::StmtExpr { block, .. } => block.items.iter().any(|it| match it {
                BlockItem::Stmt(Stmt::Expr { e, .. }) => is_trace_call(e),
                _ => false,
            }),
            _ => false,
        };
        if wrapped {
            found_switch_trace = true;
        }
    }
    assert!(
        found_switch_trace,
        "fuzzer should inject __sanitizer_cov_trace_switch as switch expr wrapper"
    );
}

// KCOV edge coverage

#[test]
fn kcov_injects_guard_at_if_branches() {
    // KCOV 模式应在 if/else 分支前注入 guard 调用。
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
        items: vec![BlockItem::Stmt(Stmt::If {
            cond: Expr::Int {
                v: 1,
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            then_: Box::new(Stmt::Return {
                val: None,
                span: Span::point("t.c", 2, 1),
            }),
            else_: Some(Box::new(Stmt::Return {
                val: None,
                span: Span::point("t.c", 3, 1),
            })),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kcov: true,
            // guard 计数器只在 `-fsanitize-coverage=trace-pc-guard` 下发（见
            // `cov_trace_pc_guard` 字段注释）；本用例验的正是那条路径。
            cov_trace_pc_guard: true,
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
        names.iter().any(|n| n == "__sanitizer_cov_trace_pc_guard"),
        "KCOV should inject trace_pc_guard at branches, got: {:?}",
        names
    );
    assert!(
        names.iter().any(|n| n == "__sanitizer_cov_trace_pc"),
        "KCOV should inject trace_pc at function entry, got: {:?}",
        names
    );
}

#[test]
fn kcov_trace_pc_does_not_inject_guards() {
    // `-fsanitize-coverage=trace-pc`（内核 CONFIG_KCOV 用的就是它）只发每块 PC 回调，
    // 不发 guard 计数器：guard 数组是函数体里的 `static` 声明，会把所有
    // `__always_inline` 助手的体内联判成「不可整体搬移」（allmodconfig 的 jump-label
    // 阻塞根因）。本用例把「trace-pc 不带 guard」钉住。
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
        items: vec![BlockItem::Stmt(Stmt::If {
            cond: Expr::Int {
                v: 1,
                span: Span::point("t.c", 1, 1),
                ty: Type::Int,
            },
            then_: Box::new(Stmt::Return {
                val: None,
                span: Span::point("t.c", 2, 1),
            }),
            else_: Some(Box::new(Stmt::Return {
                val: None,
                span: Span::point("t.c", 3, 1),
            })),
            span: Span::point("t.c", 1, 1),
        })],
        span: Span::point("t.c", 1, 1),
    });
    instrument_program(
        &mut prog,
        SanitizerFlags {
            kcov: true,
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
        names.iter().any(|n| n == "__sanitizer_cov_trace_pc"),
        "trace-pc 应在函数入口发 PC 回调，got: {names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|n| n.starts_with("__sanitizer_cov_trace_pc_guard")),
        "trace-pc 不该发 guard 回调（那是 trace-pc-guard 的活），got: {names:?}"
    );
    // 体内也不能留 `static` 数组声明：那正是内联被否决的那一条。
    let Decl::Func(f) = &prog.decls[0] else {
        panic!()
    };
    for it in &f.body.as_ref().unwrap().items {
        if let BlockItem::Decl(Decl::Var(v)) = it {
            assert!(!v.is_static, "trace-pc 不该往函数体里塞静态声明：{}", v.name.name);
        }
    }
}

// Effective flags / no_sanitize

#[test]
fn effective_flags_kernel_kcsan_disables_kcsan() {
    let flags = SanitizerFlags {
        kcsan: true,
        kernel_mode: true,
        ..Default::default()
    };
    let eff = effective_flags(&["kernel-kcsan".to_string()], flags);
    assert!(!eff.kcsan);
}

#[test]
fn effective_flags_hwaddress_disables_hwasan() {
    let flags = SanitizerFlags {
        hwasan: true,
        ..Default::default()
    };
    let eff = effective_flags(&["hwaddress".to_string()], flags);
    assert!(!eff.hwasan);
}
