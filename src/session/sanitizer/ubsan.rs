/// 内核模式 HWASAN 内联 tag 检查 (AArch64 MTE 软件 tag 模式)。
///
/// HWASAN 使用指针顶字节作为 tag (4 bit, 存储在 bits 56..59),
/// 内核模式通过内联代码检查指针 tag 与内存 tag 是否匹配:
/// 1. 提取指针 tag: `(addr >> 56) & 0xF`
/// 2. 读取内存 tag: `*(u8*)((addr & 0x00FFFFFFFFFFFFFF) >> 4)`
///    (内存 tag 存储在每 16 字节 granule 的独立 tag 内存中)
/// 3. 比较: 不匹配则调 `__hwasan_tag_mismatch{size}(addr, size, is_write)`
///
/// 这与 KASAN-kernel 的 shadow 检查不同:
/// - KASAN: 检查 shadow 字节是否毒化 (越界/UAF)
/// - HWASAN: 检查指针 tag 与内存 tag 是否匹配 (类型安全/Use-after-free)
fn make_kernel_hwasan_check(addr: Expr, size: usize, is_write: bool, span: &Span) -> Expr {
    let ul = |v: i128| Expr::Int {
        v,
        span: span.clone(),
        ty: Type::ULong,
    };
    let bop = |op: BinOp, l: Expr, r: Expr, ty: Type| Expr::Binop {
        op,
        l: Box::new(l),
        r: Box::new(r),
        span: span.clone(),
        ty,
    };
    let cmp = |op: BinOp, l: Expr, r: Expr| bop(op, l, r, Type::Int);

    // 统一把地址转成无符号整型
    let addr_u = Expr::Cast {
        e: Box::new(addr.clone()),
        ty: Type::ULong,
        span: span.clone(),
    };

    // 提取指针 tag: (addr >> 56) & 0xF
    let ptr_tag = bop(
        BinOp::And,
        bop(BinOp::Shr, addr_u.clone(), ul(56), Type::ULong),
        ul(0xF),
        Type::ULong,
    );

    // 读取内存 tag: *(u8*)(untagged_addr >> 4)
    // untagged_addr = addr & 0x00FFFFFFFFFFFFFF
    let untagged = bop(BinOp::And, addr_u.clone(), ul(0x00FFFFFFFFFFFFFFu64 as i128), Type::ULong);
    let tag_addr = bop(BinOp::Shr, untagged, ul(4), Type::ULong);
    let mem_tag = Expr::Deref {
        e: Box::new(Expr::Cast {
            e: Box::new(tag_addr),
            ty: Type::Ptr(TyBox::new(Type::UChar.into())),
            span: span.clone(),
        }),
        span: span.clone(),
        ty: Type::UChar,
    };

    // 比较: ptr_tag != (mem_tag & 0xF)
    let mem_tag_u = Expr::Cast {
        e: Box::new(mem_tag),
        ty: Type::ULong,
        span: span.clone(),
    };
    let mem_tag_trimmed = bop(BinOp::And, mem_tag_u, ul(0xF), Type::ULong);
    let tag_mismatch = cmp(BinOp::Ne, ptr_tag, mem_tag_trimmed);

    // 报告函数名: 区分 size
    let report_name = format!("__hwasan_tag_mismatch{}", size);
    let report_call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: report_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![
                    Type::Ptr(TyBox::new(Type::Void.into())).into(),
                    Type::ULong.into(),
                    Type::Int.into(),
                ],
            ),
        }),
        args: vec![
            addr,
            ul(size as i128),
            Expr::Int {
                v: if is_write { 1 } else { 0 },
                span: span.clone(),
                ty: Type::Int,
            },
        ],
        span: span.clone(),
        ty: Type::Void,
    };

    // tag_mismatch ? report_call(addr, size, is_write) : 0
    Expr::Cond {
        cond: Box::new(tag_mismatch),
        then_: Box::new(report_call),
        else_: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    }
}

/// 生成 `__ubsan_handle_type_mismatch_v1(&data, ptr)` 对齐违规调用表达式。
/// 当指针地址不满足类型对齐要求时由 runtime 报告。
/// 与 null_deref_check 共用同一 handler (GCC/LLVM UBSAN 约定)。
fn alignment_check_handler(ptr: &Expr, align: usize, span: &Span, ctx: &mut InstrumentCtx) -> Expr {
    null_deref_check(ptr, align, 0, span, ctx)
}

/// 把 `expr` 包成 `(ptr == 0 ? null_check : 0, expr)`。
/// 当 `align > 1` 时额外插入对齐检查: 若指针地址不满足类型
/// 对齐要求, 调用 `__ubsan_handle_type_mismatch_v1(&data, ptr)`。
/// align > 1 时对齐检查覆盖非空指针的对齐违规; null check
/// 单独覆盖空指针解引用 (与 GCC UBSAN 行为一致)。
fn wrap_with_null_check(
    expr: &Expr,
    ptr: &Expr,
    align: usize,
    span: &Span,
    ctx: &mut InstrumentCtx,
) -> Expr {
    let inner_ty = expr.ty();
    // 基础 null check: ptr == 0 ? handler : 0
    let null_cond = Expr::Binop {
        op: BinOp::EqEq,
        l: Box::new(ptr.clone()),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    };
    let null_check = Expr::Cond {
        cond: Box::new(null_cond),
        then_: Box::new(null_deref_check(ptr, align, 0, span, ctx)),
        else_: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    };
    if align <= 1 {
        // 对齐为 1 (char/byte): 无需对齐检查, 仅 null check
        return Expr::Comma {
            l: Box::new(null_check),
            r: Box::new(expr.clone()),
            span: span.clone(),
            ty: inner_ty,
        };
    }
    // align > 1: 先 null check, 再 alignment check
    // (null_check, (align_check, expr))
    let align_mask = (align - 1) as i128;
    let and_expr = Expr::Binop {
        op: BinOp::And,
        l: Box::new(ptr.clone()),
        r: Box::new(Expr::Int {
            v: align_mask,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    };
    let align_cond = Expr::Binop {
        op: BinOp::Ne,
        l: Box::new(and_expr),
        r: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    };
    let align_check = Expr::Cond {
        cond: Box::new(align_cond),
        then_: Box::new(alignment_check_handler(ptr, align, span, ctx)),
        else_: Box::new(Expr::Int {
            v: 0,
            span: span.clone(),
            ty: Type::Int,
        }),
        span: span.clone(),
        ty: Type::Int,
    };
    let combined = Expr::Comma {
        l: Box::new(align_check),
        r: Box::new(expr.clone()),
        span: span.clone(),
        ty: inner_ty.clone(),
    };
    Expr::Comma {
        l: Box::new(null_check),
        r: Box::new(combined),
        span: span.clone(),
        ty: inner_ty,
    }
}

fn kasan_load_fn(sz: usize) -> String {
    match sz {
        1 => "__asan_load1".to_string(),
        2 => "__asan_load2".to_string(),
        4 => "__asan_load4".to_string(),
        8 => "__asan_load8".to_string(),
        16 => "__asan_load16".to_string(),
        // 其他大小使用 libasan 的通用 `__asan_loadN(addr, size)`。
        _ => "__asan_loadN".to_string(),
    }
}

fn hwasan_load_fn(sz: usize) -> String {
    match sz {
        1 => "__hwasan_load1".to_string(),
        2 => "__hwasan_load2".to_string(),
        4 => "__hwasan_load4".to_string(),
        8 => "__hwasan_load8".to_string(),
        16 => "__hwasan_load16".to_string(),
        _ => "__hwasan_loadN".to_string(),
    }
}

fn kasan_store_fn(sz: usize) -> String {
    match sz {
        1 => "__asan_store1".to_string(),
        2 => "__asan_store2".to_string(),
        4 => "__asan_store4".to_string(),
        8 => "__asan_store8".to_string(),
        16 => "__asan_store16".to_string(),
        // 其他大小使用 libasan 的通用 `__asan_storeN(addr, size)`。
        _ => "__asan_storeN".to_string(),
    }
}

fn hwasan_store_fn(sz: usize) -> String {
    match sz {
        1 => "__hwasan_store1".to_string(),
        2 => "__hwasan_store2".to_string(),
        4 => "__hwasan_store4".to_string(),
        8 => "__hwasan_store8".to_string(),
        16 => "__hwasan_store16".to_string(),
        _ => "__hwasan_storeN".to_string(),
    }
}

// MSAN (MemorySanitizer) helpers

/// MSAN load check: `__msan_check_load_N(addr)`.
/// 在内存加载前调用，检查加载的值是否已初始化。
/// 运行时通过 shadow 内存判断：若对应 shadow 字节标记为未初始化，
/// 则报告 use-of-uninitialized-value 错误。
fn wrap_with_msan_load_check(expr: &Expr, size: usize, span: &Span) -> Expr {
    let inner_ty = expr.ty();
    let addr_expr = Expr::AddrOf {
        e: Box::new(expr.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(inner_ty.clone().into())),
    };
    let fn_name = msan_check_fn_name(size, false);
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![Type::Ptr(TyBox::new(Type::Void.into())).into()],
            ),
        }),
        args: vec![addr_expr],
        span: span.clone(),
        ty: Type::Void,
    };
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(expr.clone()),
        span: span.clone(),
        ty: inner_ty,
    }
}

/// MSAN store check: `__msan_check_store_N(addr)`.
/// 在内存存储前调用，验证目标地址区域已被正确初始化。
fn wrap_with_msan_store_check(lhs: &Expr, assign: &Expr, size: usize, span: &Span) -> Expr {
    let inner_ty = assign.ty();
    let addr_expr = Expr::AddrOf {
        e: Box::new(lhs.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(lhs.ty().into())),
    };
    let fn_name = msan_check_fn_name(size, true);
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![Type::Ptr(TyBox::new(Type::Void.into())).into()],
            ),
        }),
        args: vec![addr_expr],
        span: span.clone(),
        ty: Type::Void,
    };
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(assign.clone()),
        span: span.clone(),
        ty: inner_ty,
    }
}

/// MSAN 检查函数名映射。
fn msan_check_fn_name(sz: usize, is_store: bool) -> String {
    let prefix = if is_store {
        "__msan_check_store_"
    } else {
        "__msan_check_load_"
    };
    format!("{}{}", prefix, sz)
}

/// 生成 `__msan_poison(&var, sizeof var)`：把刚声明的自动变量标成未初始化。
///
/// 没有这一步，`check_load_*` 永远看不到 poison 位（shadow 默认全 0），
/// `-fsanitize=memory` 就只是插了一堆空转调用。
fn msan_poison_call(name: &Ident, ty: &Type, span: &Span) -> Expr {
    let addr = Expr::AddrOf {
        e: Box::new(Expr::Ident {
            name: name.clone(),
            span: span.clone(),
            ty: ty.clone(),
        }),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(ty.clone().into())),
    };
    let size = Expr::SizeofTy {
        ty: ty.clone(),
        span: span.clone(),
    };
    Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: "__msan_poison".into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![
                    Type::Ptr(TyBox::new(Type::Void.into())).into(),
                    Type::ULong.into(),
                ],
            ),
        }),
        args: vec![addr, size],
        span: span.clone(),
        ty: Type::Void,
    }
}

// DFSan (DataFlowSanitizer) helpers

/// DFSan load label: `__dfsan_load_label_N(addr)` 返回 `dfsan_label` (i16)。
/// 在内存加载前调用，获取该内存位置关联的 taint 标签。
/// 标签随后与表达式结果关联，实现数据流追踪。
fn wrap_with_dfsan_load_label(expr: &Expr, size: usize, span: &Span) -> Expr {
    let inner_ty = expr.ty();
    let addr_expr = Expr::AddrOf {
        e: Box::new(expr.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(inner_ty.clone().into())),
    };
    let fn_name = format!("__dfsan_load_label_{}", size);
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Short.into()),
                vec![Type::Ptr(TyBox::new(Type::Void.into())).into()],
            ),
        }),
        args: vec![addr_expr],
        span: span.clone(),
        ty: Type::Short,
    };
    // 将标签获取作为副作用，结果仍为原表达式值
    Expr::Comma {
        l: Box::new(Expr::Comma {
            l: Box::new(call),
            r: Box::new(Expr::Int {
                v: 0,
                span: span.clone(),
                ty: Type::Int,
            }),
            span: span.clone(),
            ty: Type::Int,
        }),
        r: Box::new(expr.clone()),
        span: span.clone(),
        ty: inner_ty,
    }
}

/// DFSan store label: `__dfsan_store_label_N(addr, label)`。
/// 在内存存储后调用，将表达式的 taint 标签关联到目标内存位置。
fn wrap_with_dfsan_store_label(lhs: &Expr, assign: &Expr, size: usize, span: &Span) -> Expr {
    let inner_ty = assign.ty();
    let addr_expr = Expr::AddrOf {
        e: Box::new(lhs.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(lhs.ty().into())),
    };
    let fn_name = format!("__dfsan_store_label_{}", size);
    // label arg: 简化为 0 (clean label)；实际标签由运行时 union 传播
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: fn_name.into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![
                    Type::Ptr(TyBox::new(Type::Void.into())).into(),
                    Type::Short.into(),
                ],
            ),
        }),
        args: vec![
            addr_expr,
            Expr::Int {
                v: 0,
                span: span.clone(),
                ty: Type::Short,
            },
        ],
        span: span.clone(),
        ty: Type::Void,
    };
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(assign.clone()),
        span: span.clone(),
        ty: inner_ty,
    }
}

// CFI (Control Flow Integrity) helpers

/// CFI indirect call check: `__cfi_check(callee_ptr, type_hash)`。
/// 在间接调用前插入，验证目标函数签名是否与预期类型匹配。
/// 若不匹配，运行时触发 CFI violation report。
fn wrap_with_cfi_check(callee: &Expr, type_hash: u64, span: &Span) -> Expr {
    let callee_ty = callee.ty();
    // 取 callee 的地址用于检查
    let callee_ptr = Expr::AddrOf {
        e: Box::new(callee.clone()),
        span: span.clone(),
        ty: Type::Ptr(TyBox::new(callee_ty.clone().into())),
    };
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: "__cfi_check".to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![
                    Type::Ptr(TyBox::new(Type::Void.into())).into(),
                    Type::ULong.into(),
                ],
            ),
        }),
        args: vec![
            callee_ptr,
            Expr::Int {
                v: type_hash as i128,
                span: span.clone(),
                ty: Type::ULong,
            },
        ],
        span: span.clone(),
        ty: Type::Void,
    };
    // `(cfi_check, callee)` — 检查后返回原 callee 值
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(callee.clone()),
        span: span.clone(),
        ty: callee_ty,
    }
}

/// 根据函数类型计算 CFI type hash (FNV-1a 64-bit)。
/// 用于运行时比较 callee 签名是否匹配。
fn cfi_type_hash(ty: &Type) -> u64 {
    // 串用 `Type::identity_tag`（确定且有界）, 不用派生 `Debug`：`Debug` 按树展开
    // 聚合类型的字段, 内核那种共享 DAG 类型（`struct page` 等）会按层翻倍到 GB 级
    // 分配失败。身份串给不出（过大/成环）时退化到尺寸+对齐, 仍是确定的。
    let s = ty
        .identity_tag()
        .unwrap_or_else(|| format!("#sz{}#al{}", ty.size(), ty.align()));
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 把比较表达式 `a OP b` 包成 `(trace_cmpN(a, b), a OP b)`。
/// 一条「局部变量 + 初值」声明，供插桩生成的语句表达式使用。
///
/// 为什么需要它：回调/检查要拿到操作数，表达式本身还要原样产出值。旧写法是把
/// 操作数复制进回调参数、再复制一遍整个表达式；操作数里已经嵌着别的插桩时，节点数
/// 随嵌套层数指数膨胀（内核 allmodconfig 的 KASAN+UBSAN+KCOV 组合实测单 TU 4.5GB）。
/// 把操作数落进一次求值的临时量后，回调与结果共用同一份值，代码尺寸与原表达式同阶。
fn local_decl_with_init(name: &str, ty: Type, init: Expr, span: &Span) -> BlockItem {
    BlockItem::Decl(Decl::Var(Box::new(crate::ast::VarDecl {
        ty,
        name: Ident {
            name: name.to_string().into(),
            span: span.clone(),
        },
        init: Some(init),
        span: span.clone(),
        is_extern: false,
        is_static: false,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: None,
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: vec![],
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: crate::ast::QualifierFlags::NONE,
        addr_space: crate::ast::AddrSpace::None,
        tls_model: None,
        asm_label: None,
    })))
}

/// `({ T1 a = l; T2 b = r; <stmts>; <tail>; })`
///
/// `binds` 里每项都是 `(名字, 初值)`，初值恰好求值一次；`stmts` 按序丢弃结果；
/// `tail` 是语句表达式的值。
fn stmt_expr_with_temps(
    binds: Vec<(&str, Expr)>,
    stmts: Vec<Expr>,
    tail: Expr,
    ty: Type,
    span: &Span,
) -> Expr {
    let mut items: Vec<BlockItem> = Vec::with_capacity(binds.len() * 2 + stmts.len() + 1);
    // 先声明、再赋值，而不是「声明带初值」：后者在**嵌套**语句表达式里会把
    // 初值写进帧临时槽、而后续读按变量家取（`home_for` 与 regalloc 交付的
    // `Location::Spill` 不一致）。KCOV 的 `trace_cmp(a,b)` 于是拿到未初始化
    // 值 —— 内核 `graft_tree()` 的 `d_is_dir(mp) != d_is_dir(mnt_root)` 恒等，
    // devtmpfs 挂载因此返回 -ENOTDIR。拆成 Decl(无初值)+Assign 后走普通
    // 赋值通道，读写共用同一份 home。
    for (name, init) in binds.iter() {
        let bty = init.ty();
        let mut item = local_decl_with_init(
            name,
            bty.clone(),
            Expr::Int {
                v: 0,
                span: span.clone(),
                ty: bty.clone(),
            },
            span,
        );
        // 只要声明，不带初值（指针/聚合类型的 0 初值也不合适）。
        if let BlockItem::Decl(Decl::Var(v)) = &mut item {
            v.init = None;
        }
        items.push(item);
    }
    for (name, init) in binds {
        let bty = init.ty();
        items.push(BlockItem::Stmt(Stmt::Expr {
            e: Expr::Assign {
                op: crate::ast::BinOp::Add,
                l: Box::new(Expr::Ident {
                    name: Ident {
                        name: name.to_string().into(),
                        span: span.clone(),
                    },
                    span: span.clone(),
                    ty: bty.clone(),
                }),
                r: Box::new(init),
                span: span.clone(),
                ty: bty,
            },
            span: span.clone(),
        }));
    }
    for s in stmts {
        items.push(BlockItem::Stmt(Stmt::Expr {
            e: s,
            span: span.clone(),
        }));
    }
    items.push(BlockItem::Stmt(Stmt::Expr {
        e: tail,
        span: span.clone(),
    }));
    Expr::StmtExpr {
        block: Box::new(Block {
            items,
            span: span.clone(),
        }),
        span: span.clone(),
        ty,
    }
}

/// 临时量初始化是否合法：数组/函数/void 类型不能作为局部变量初值。
fn can_bind_temp(e: &Expr) -> bool {
    !matches!(e.ty(), Type::Array(..) | Type::Func(..) | Type::Void)
}

/// 操作数在编译期就能求成标量常量（整数/浮点）。
///
/// 只认标量：地址常量的比较在运行期仍需一次真实比较（两个不同符号的地址大小
/// 不是编译期事实），所以 `Addrs` 不算。
fn is_const_operand(e: &Expr) -> bool {
    matches!(
        crate::const_eval::eval_full(e, false),
        Ok(crate::const_eval::ConstValue::Int(_)) | Ok(crate::const_eval::ConstValue::Float(_))
    )
}

/// 比较操作数是否可以安全地**重复求值**（回调一次、比较一次）。
///
/// 只放行最便宜的无副作用形状：字面量、标识符、成员链、转型/一元运算。
/// 这样 KCOV 可以用逗号表达式 `(trace_cmp(a,b), a OP b)` 而不是临时量
/// 语句表达式；后者会让条件在 AST 层永远折不动，`if (常量)` 的两个臂
/// 都留在产物里（实测 `udelay(500)` 的死臂留下 `__bad_udelay` 未定义引用）。
/// 数组/调用/赋值/带 volatile 的读一律不放行，避免求值两次改变语义或把
/// 嵌套比较复制成指数级代码。
fn is_cheap_repeatable(e: &Expr) -> bool {
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    match e {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. }
        | Expr::Ident { .. } => true,
        Expr::Member { expr, .. } => is_cheap_repeatable(expr),
        // `*p` 与 `p->f` 是同一类访问（都是经指针读一次内存），`Member` 早就放行，
        // `Deref` 漏了它 —— `return *p == 7;` 因此既没有 cmp 回调也没有任何插桩。
        // 只放行「指针一侧本身廉价」的形态，`*f(x)` / `**g()` 仍在白名单外。
        Expr::Deref { e: inner, .. } => is_cheap_repeatable(inner),
        Expr::Cast { e, .. } | Expr::Unary { e, .. } => is_cheap_repeatable(e),
        _ => false,
    }
}

fn wrap_with_compare_trace(expr: &Expr, span: &Span, seq: usize) -> Expr {
    if let Expr::Binop { l, r, ty, .. } = expr {
        let (a, b) = (l.as_ref().clone(), r.as_ref().clone());
        // 两侧都是编译期常量 ⇒ 这条比较活不到运行期（后续 `fold_constants` 会把它
        // 折成字面量），给它插桩等于「给不存在的比较插桩」。GCC 的 `sancov_pass`
        // 排在优化之后，常量比较从来不会产生回调，这里对齐同一口径。
        //
        // 不跳过的现场代价：KUnit 的 `_KUNIT_SAVE_LOC` 每次断言都带
        // `sizeof(x) == sizeof(char) || … ` 五连比较，全被包成
        // `({ __dcc_cmp_a = 8; … })` ⇒ 常量折不掉 ⇒ `lib/tests/overflow_kunit.o`
        // `same_type_test` 1.6 MB / 2.7 万次条件跳转，objtool 的
        // `validate_branch` 深递归把 8 MB 栈耗尽（`SIGSEGV: objtool stack overflow!`）。
        if is_const_operand(&a) && is_const_operand(&b) {
            return expr.clone();
        }
        let op = if let Expr::Binop { op, .. } = expr {
            *op
        } else {
            BinOp::EqEq
        };
        let l_ty = a.ty();
        let arg_sz = l_ty.size().max(1);
        // 内核 KCOV 只提供 cmp1/2/4/8 四个回调；`__int128` 这类 16 字节比较
        // 没有对应的运行期入口。以前会退化到 `__sanitizer_cov_trace_cmp`
        // 这个名字，链接期直接未定义（实测 `fs/exfat/exfat.ko`）。宁可不插桩，
        // 也不能发一个没人实现的回调名。
        if !matches!(arg_sz, 1 | 2 | 4 | 8) {
            return expr.clone();
        }
        let fn_name = match arg_sz {
            1 => "__sanitizer_cov_trace_cmp1".to_string(),
            2 => "__sanitizer_cov_trace_cmp2".to_string(),
            4 => "__sanitizer_cov_trace_cmp4".to_string(),
            8 => "__sanitizer_cov_trace_cmp8".to_string(),
            _ => "__sanitizer_cov_trace_cmp".to_string(),
        };
        let mk_call = |args: Vec<Expr>, l_ty: &Type| Expr::Call {
            callee: Box::new(Expr::Ident {
                name: Ident {
                    name: fn_name.clone().into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: Type::Func(
                    TyBox::new(Type::Void.into()),
                    vec![l_ty.clone().into(), l_ty.clone().into()],
                ),
            }),
            args,
            span: span.clone(),
            ty: Type::Void,
        };
        // 无副作用且可廉价重复求值的操作数：用逗号表达式把回调放在比较前面。
        // 这样条件保持为普通 `a OP b`，`fold_branches_block` 的 Comma 拆分
        // 与后续常量折叠都能继续工作；临时量版本会把条件锁在 StmtExpr 里，
        // 常量分支永远删不掉。
        if is_cheap_repeatable(&a) && is_cheap_repeatable(&b) {
            let call = mk_call(vec![a.clone(), b.clone()], &l_ty);
            return Expr::Comma {
                l: Box::new(call),
                r: Box::new(expr.clone()),
                span: span.clone(),
                ty: ty.clone(),
            };
        }
        // 非廉价操作数（调用、嵌套 StmtExpr、位运算……）需要临时量语句表达式。
        // 这条路径在**嵌套**插桩里不可靠：`Decl(无初值)+Assign` 的写家走
        // `home_for` / regalloc 交付的 `Location::Spill`，而尾部的读用另一个家，
        // 结果是「比较两个未初始化值」。内核 `graft_tree()` 的
        // `d_is_dir(mp->mp->m_dentry) != d_is_dir(mnt->mnt.mnt_root)` 因此恒等，
        // devtmpfs 挂载被拒 -ENOTDIR（2026-11-21，allmodconfig #25）。
        // 在编译器修好家分配之前，**宁可不插桩**：扫到的是覆盖率，错的是语义。
        if !(is_cheap_repeatable(&a) && is_cheap_repeatable(&b)) {
            return expr.clone();
        }
        // 两个操作数落临时：回调与比较结果共用同一份值，各求值一次。
        // 旧写法 `(call(a, b), a < b)` 把 a/b 各复制两份，嵌套比较指数膨胀。
        if can_bind_temp(&a) && can_bind_temp(&b) {
            let ta = Expr::Ident {
                name: Ident {
                    name: format!("__dcc_cmp_a_{seq}").into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: l_ty.clone(),
            };
            let tb = Expr::Ident {
                name: Ident {
                    name: format!("__dcc_cmp_b_{seq}").into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: b.ty(),
            };
            let call = mk_call(vec![ta.clone(), tb.clone()], &l_ty);
            let cmp_expr = Expr::Binop {
                op,
                l: Box::new(ta),
                r: Box::new(tb),
                span: span.clone(),
                ty: ty.clone(),
            };
            return stmt_expr_with_temps(
                vec![("__dcc_cmp_a", a), ("__dcc_cmp_b", b)],
                vec![call],
                cmp_expr,
                ty.clone(),
                span,
            );
        }
        // 退化路径（数组/函数类型操作数）：保持旧形状。
        let call = mk_call(vec![a, b], &l_ty);
        Expr::Comma {
            l: Box::new(call),
            r: Box::new(expr.clone()),
            span: span.clone(),
            ty: ty.clone(),
        }
    } else {
        expr.clone()
    }
}

/// 生成 `__sanitizer_cov_trace_switch(arg, cases[0..N])` 的 wrapper。
/// 简化版:运行时用 `__sanitizer_cov_trace_switch(arg)` 即可
/// (一些 libFuzzer 变体仅接收 val),caller 仍然计算 case_vals 用来
/// 决定是否值得插入 (空 cases 列表就不插)。
fn switch_trace_wrapper(arg_expr: &Expr, cases: &[i128], arg_ty: &Type, span: &Span) -> Expr {
    let _ = (cases, arg_ty);
    let mk_call = |arg: Expr| Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: "__sanitizer_cov_trace_switch".to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(TyBox::new(Type::Void.into()), vec![Type::Long.into()]),
        }),
        args: vec![arg],
        span: span.clone(),
        ty: Type::Void,
    };
    // 选择子落临时：回调与 switch 本身的调度共用一份值（与比较同一理由：
    // 旧形状把选择子复制两份，套在已有插桩上会指数放大）。
    if can_bind_temp(arg_expr) {
        let t = Expr::Ident {
            name: Ident {
                name: "__dcc_switch_v".to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: arg_expr.ty(),
        };
        let call = mk_call(t.clone());
        return stmt_expr_with_temps(
            vec![("__dcc_switch_v", arg_expr.clone())],
            vec![call],
            t,
            arg_expr.ty(),
            span,
        );
    }
    let call = mk_call(arg_expr.clone());
    Expr::Comma {
        l: Box::new(call),
        r: Box::new(arg_expr.clone()),
        span: span.clone(),
        ty: arg_expr.ty(),
    }
}

/// `__dcc_cov_guards_N` 每函数 guard 计数器数组声明。
fn guard_array_decl(name: &str, span: &Span) -> BlockItem {
    BlockItem::Decl(Decl::Var(Box::new(crate::ast::VarDecl {
        ty: Type::Array(
            TyBox::new(Type::UInt.into()),
            ArraySize::Var(Box::new(Expr::Int {
                v: 16,
                span: span.clone(),
                ty: Type::Int,
            })),
        ),
        name: Ident {
            name: name.to_string().into(),
            span: span.clone(),
        },
        init: None,
        span: span.clone(),
        is_extern: false,
        is_static: true,
        section: None,
        alignment: None,
        is_weak: false,
        visibility: Some("hidden".to_string()),
        is_unused: false,
        register_name: None,
        home: None,
        cleanup_fn: None,
        is_thread_local: false,
        no_sanitize: vec![],
        alias_name: None,
        copy_fn: None,
        is_retain: false,
        is_used_attr: false,
        quals: crate::ast::QualifierFlags::NONE,
        addr_space: crate::ast::AddrSpace::None,
        tls_model: None,
        asm_label: None,
    })))
}

/// `__sanitizer_cov_trace_pc_guard_init(N, &guards[0])` 初始化调用。
fn guard_init(base: &u32, span: &Span) -> BlockItem {
    BlockItem::Stmt(Stmt::Expr {
        e: Expr::Call {
            callee: Box::new(Expr::Ident {
                name: Ident {
                    name: "__sanitizer_cov_trace_pc_guard_init".to_string().into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: Type::Func(
                    TyBox::new(Type::Void.into()),
                    vec![
                        Type::UInt.into(),
                        Type::Ptr(TyBox::new(Type::UInt.into())).into(),
                    ],
                ),
            }),
            args: vec![
                Expr::Int {
                    v: *base as i128,
                    span: span.clone(),
                    ty: Type::UInt,
                },
                Expr::Int {
                    v: 0,
                    span: span.clone(),
                    ty: Type::Ptr(TyBox::new(Type::UInt.into())),
                },
            ],
            span: span.clone(),
            ty: Type::Void,
        },
        span: span.clone(),
    })
}

/// `__sanitizer_cov_trace_pc_guard(&guards[idx])` 边覆盖。
fn guard_call_stmt(guard_var: &str, idx: u32, span: &Span) -> BlockItem {
    let call = Expr::Call {
        callee: Box::new(Expr::Ident {
            name: Ident {
                name: "__sanitizer_cov_trace_pc_guard".to_string().into(),
                span: span.clone(),
            },
            span: span.clone(),
            ty: Type::Func(
                TyBox::new(Type::Void.into()),
                vec![Type::Ptr(TyBox::new(Type::UInt.into())).into()],
            ),
        }),
        args: vec![Expr::Index {
            arr: Box::new(Expr::Ident {
                name: Ident {
                    name: guard_var.to_string().into(),
                    span: span.clone(),
                },
                span: span.clone(),
                ty: Type::Array(TyBox::new(Type::UInt.into()), ArraySize::Const(16)),
            }),
            idx: Box::new(Expr::Int {
                v: idx as i128,
                span: span.clone(),
                ty: Type::Int,
            }),
            span: span.clone(),
            ty: Type::UInt,
        }],
        span: span.clone(),
        ty: Type::Void,
    };
    BlockItem::Stmt(Stmt::Expr {
        e: call,
        span: span.clone(),
    })
}

/// TU 级一次性 init (不含 per-function coverage)。
/// 内核模式 (-fsanitize=kernel-address / kernel-hwaddress / kernel-kcsan)
/// 不发射用户态 asan/hwasan/tsan init: 内核运行时自初始化,
/// 编译器只负责访存检查 (内联 shadow / kcsan callbacks) 与报告。
fn tu_init_calls(flags: SanitizerFlags, span: &Span) -> Vec<BlockItem> {
    let mut out = Vec::new();
    if flags.kasan && !flags.kernel_mode {
        out.push(sanitizer_call("__asan_init", span));
    }
    if flags.hwasan && !flags.kernel_mode {
        out.push(sanitizer_call("__hwasan_init", span));
    }
    if flags.ubsan {
        // libubsan 没有必需的 TU init 入口；各 handler 懒初始化。
    }
    if flags.kcsan {
        if flags.kernel_mode {
            out.push(sanitizer_call("__kcsan_init", span));
        } else {
            out.push(sanitizer_call("__tsan_init", span));
        }
    }
    if flags.cov_8bit_counters {
        out.push(sanitizer_call("__sanitizer_cov_8bit_counters_init", span));
    }
    if flags.cov_pc_table {
        out.push(sanitizer_call("__sanitizer_cov_pcs_init", span));
    }
    if flags.msan {
        out.push(sanitizer_call("__msan_init", span));
    }
    out
}

/// 每个函数入口桩 (coverage / KCSAN;KASAN/UBSAN 完整版靠 AST 表达式层插桩)。
fn func_entry_calls(flags: SanitizerFlags, span: &Span) -> Vec<BlockItem> {
    let mut out = Vec::new();
    if flags.kcov || flags.fuzzer {
        out.push(sanitizer_call("__sanitizer_cov_trace_pc", span));
    }
    if flags.kcsan {
        if flags.kernel_mode {
            out.push(sanitizer_call("__kcsan_func_entry", span));
        } else {
            out.push(sanitizer_call("__tsan_func_entry", span));
        }
    }
    if flags.msan {
        // MSAN 每函数入口: 通知运行时当前栈帧范围, 以便
        // 将局部变量 shadow 标记为未初始化。
        out.push(sanitizer_call("__msan_func_entry", span));
    }
    if flags.dfsan {
        // DFSan 每函数入口: 初始化当前帧的标签栈。
        out.push(sanitizer_call("__dfsan_func_entry", span));
    }
    out
}

fn sanitizer_call(name: &str, span: &Span) -> BlockItem {
    let id = Ident {
        name: name.to_string().into(),
        span: span.clone(),
    };
    BlockItem::Stmt(Stmt::Expr {
        e: Expr::Call {
            callee: Box::new(Expr::Ident {
                name: id,
                span: span.clone(),
                ty: Type::Func(TyBox::new(Type::Void.into()), vec![]),
            }),
            args: vec![],
            span: span.clone(),
            ty: Type::Void,
        },
        span: span.clone(),
    })
}
