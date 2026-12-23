use super::*;
use crate::ast::{Ident, QualType, TyBox};
use crate::diagnostics::Span;

fn span() -> Span {
    Span::point("t.c", 1, 1)
}

fn ident(name: &str, ty: Type) -> Expr {
    Expr::Ident {
        name: Ident {
            name: name.into(),
            span: span(),
        },
        span: span(),
        ty,
    }
}

fn desc(base: AddressBase, offset: ByteOffset) -> AddressDescriptor {
    AddressDescriptor {
        base,
        offset,
        element_info: ElementInfo {
            size: 8,
            kind: ElementKind::Scalar,
        },
    }
}

/// 全局指针 `gp` 的基数描述符 (物化即 gp 的值)。
fn loaded_global(symbol: &str) -> AddressDescriptor {
    desc(
        AddressBase::GlobalSymbolLoad {
            symbol_key: symbol.into(),
        },
        ByteOffset::Constant(0),
    )
}

#[test]
fn d80_ident_pointer_is_already_value() {
    // `gp[i]` / `lp[i]`: id-expression 的 `*Load` 臂给出的就是指针值,
    // 再加载一次就是二次解引用。
    let gp = ident("gp", Type::Ptr(TyBox::new(QualType::new(Type::Int))));
    assert!(!needs_load_for_value(&gp, &loaded_global("gp")));
    let lp = desc(AddressBase::StackSlotLoad { offset: -16 }, ByteOffset::Constant(0));
    assert!(!needs_load_for_value(&gp, &lp));
}

#[test]
fn d80_deref_base_needs_load() {
    // D80 正主 `(*pp)[i]`: 基数是 `pp` 所指向的那个指针对象, 描述符是
    // 「它所在的地址」, 必须加载一次才拿到指针值。
    let inner = ident("pp", Type::Ptr(TyBox::new(QualType::new(Type::Int))));
    let expr = Expr::Deref {
        e: Box::new(inner),
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
    };
    let addr = desc(
        AddressBase::ExprAddr {
            sub: Box::new(loaded_global("pp")),
        },
        ByteOffset::Constant(0),
    );
    assert!(needs_load_for_value(&expr, &addr));
}

#[test]
fn d80_member_arrow_field_descriptor_is_already_a_value() {
    // 与 d80_ident_pointer_is_already_value **完全相同**的描述符
    // (`GlobalSymbolLoad + Constant(0)`)。本线原版本在这里断言 `true`：那时 arrow 臂
    // 交回的是「存放字段 `p` 的那块地址」，由本判据补一跳。合并后的契约把那一跳挪进
    // `lvalue_address` 自己的两臂（`needs_ptr_load` + 「字段本身是指针 ⇒ 包一层
    // `PointerValue`」），交回来的描述符**已经**是指针值 —— 本判据若再补一跳就是二次
    // 解引用，`ghp->p[i]` 会去读 `ga` 的头 8 字节而不是 `ga[i]`（实测夹具
    // tests/fixtures/c/subobject_addr.c）。`Member` 由此成为本判据唯一的算子例外。
    // 数组字段不受影响：`expr.ty()` 不是 `Ptr`，第一道守卫就放它过去了。
    let hgp = ident(
        "ghp",
        Type::Ptr(TyBox::new(QualType::new(Type::Struct(
            "H".into(),
            Default::default(),
            8,
            false,
            false,
        )))),
    );
    let expr = Expr::Member {
        expr: Box::new(hgp),
        field: Ident {
            name: "p".into(),
            span: span(),
        },
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
        is_arrow: true,
    };
    assert!(!needs_load_for_value(&expr, &loaded_global("ghp")));
}

#[test]
fn d80_nested_index_base_needs_load() {
    // `gpp[0][i]` 的外层: 内层下标已经补过一次加载 (基址臂就是
    // `PointerValue`), 但那条臂说的是「元素所在的地址」, 外层仍要再加载。
    let gpp = ident(
        "gpp",
        Type::Ptr(TyBox::new(QualType::new(Type::Ptr(TyBox::new(QualType::new(Type::Int)))))),
    );
    let inner = Expr::Index {
        arr: Box::new(gpp),
        idx: Box::new(ident("zero", Type::Int)),
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
    };
    let addr = desc(
        AddressBase::PointerValue {
            sub: Box::new(loaded_global("gpp")),
        },
        ByteOffset::Constant(0),
    );
    assert!(needs_load_for_value(&inner, &addr));
}

#[test]
fn d80_pointer_rvalue_is_already_value() {
    // `(p + 1)[i]` / `f()[i]`: 非 lvalue 的指针 rvalue, 物化表达式即得值。
    let expr = Expr::PostInc {
        e: Box::new(ident("p", Type::Ptr(TyBox::new(QualType::new(Type::Int))))),
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
    };
    let addr = desc(
        AddressBase::ComputedAddr {
            expr: Box::new(ident("p", Type::Ptr(TyBox::new(QualType::new(Type::Int))))),
        },
        ByteOffset::Constant(0),
    );
    assert!(!needs_load_for_value(&expr, &addr));
}

#[test]
fn d80_unknown_base_never_adds_load() {
    // 语义层给不出基址时必须原样交给后端退回旧路径 —— 本判据不得把
    // 「能编」的形状变成「编不过」, 也不得用占位地址补一次加载。
    let inner = ident("q", Type::Ptr(TyBox::new(QualType::new(Type::Int))));
    let expr = Expr::Deref {
        e: Box::new(inner),
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
    };
    let addr = desc(AddressBase::Unknown, ByteOffset::Constant(0));
    assert!(!needs_load_for_value(&expr, &addr));
}

#[test]
fn d80_non_pointer_base_never_loads() {
    // 数组 / 聚合基数: 首元素地址即衰减后的指针值, 加载会把地址当数据读。
    let arr = ident("ga", Type::Array(TyBox::new(QualType::new(Type::Int)), ArraySize::Const(4)));
    let addr = desc(
        AddressBase::GlobalSymbolAddr {
            symbol_key: "ga".into(),
        },
        ByteOffset::Constant(0),
    );
    assert!(!needs_load_for_value(&arr, &addr));

    // `(*row)[j]` (row: `int (*)[3]`): 基数是 `int[3]`, 同样不加载。
    let row_ty = Type::Ptr(TyBox::new(QualType::new(Type::Array(
        TyBox::new(QualType::new(Type::Int)),
        ArraySize::Const(3),
    ))));
    let deref = Expr::Deref {
        e: Box::new(ident("row", row_ty)),
        span: span(),
        ty: Type::Array(TyBox::new(QualType::new(Type::Int)), ArraySize::Const(3)),
    };
    let addr = desc(
        AddressBase::ExprAddr {
            sub: Box::new(desc(AddressBase::StackSlotLoad { offset: -8 }, ByteOffset::Constant(0))),
        },
        ByteOffset::Constant(0),
    );
    assert!(!needs_load_for_value(&deref, &addr));
}

#[test]
fn d80_cast_passes_through_identity() {
    // `(int *)gp[i]` 这类括号强转不改变「基数就是那个对象」: Cast 在地址
    // 计算里是透传的, 恒等性判断也要跟着穿透。
    let gp = ident("gp", Type::Ptr(TyBox::new(QualType::new(Type::Int))));
    let cast_of_ident = Expr::Cast {
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
        e: Box::new(Expr::Cast {
            ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
            e: Box::new(gp),
            span: span(),
        }),
        span: span(),
    };
    assert!(!needs_load_for_value(&cast_of_ident, &loaded_global("gp")));
    assert!(is_identity_lvalue(&cast_of_ident));

    let deref = Expr::Deref {
        e: Box::new(ident("pp", Type::Ptr(TyBox::new(QualType::new(Type::Int))))),
        span: span(),
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
    };
    let cast_of_deref = Expr::Cast {
        ty: Type::Ptr(TyBox::new(QualType::new(Type::Int))),
        e: Box::new(deref),
        span: span(),
    };
    assert!(!is_identity_lvalue(&cast_of_deref));
}

/// 只回答「这个名字是全局对象」的最小 resolver, 足以驱动 Layer 2 的递归。
struct GlobalResolver;

impl ObjectResolver for GlobalResolver {
    fn resolve_identity(&self, name: &str) -> ObjectIdentity {
        ObjectIdentity::Global {
            resolved_key: name.into(),
        }
    }
    fn resolve_storage(&self, _id: &ObjectIdentity, name: &str) -> StorageInfo {
        StorageInfo {
            class: StorageClass::GlobalData,
            obj_type: StorageType::Pointer { pointee_size: 4 },
            symbol_key: Some(name.into()),
            stack_offset: None,
            is_tls: false,
            home: None,
        }
    }
    fn is_local_name(&self, _name: &str) -> bool {
        false
    }
}

#[test]
fn d80_value_address_wraps_only_non_identity() {
    let ptr_ty = || Type::Ptr(TyBox::new(QualType::new(Type::Int)));

    // 恒等式: 原样返回 `GlobalSymbolLoad`, 一次加载都不补。
    let gp = ident("gp", ptr_ty());
    let d = value_address(&GlobalResolver, &gp);
    assert!(matches!(d.base, AddressBase::GlobalSymbolLoad { .. }));

    // C++ native 的 lvalue→rvalue 降级形态 `Deref(AddrOf(ip))` (写法上就是
    // 具名全局指针 `ip[i]`): 必须补一次加载。
    let ip_addr = Expr::AddrOf {
        e: Box::new(ident("ip", ptr_ty())),
        span: span(),
        ty: ptr_ty(),
    };
    let wrapped = Expr::Deref {
        e: Box::new(ip_addr),
        span: span(),
        ty: ptr_ty(),
    };
    let d = value_address(&GlobalResolver, &wrapped);
    assert!(matches!(d.base, AddressBase::PointerValue { .. }));
}
