/// 返回 `(整体对象大小, 最近包围子对象大小)`，`None` = 未知。
///
/// `addressed` = 这个表达式就是 `&…` 里被取地址的**对象**（而不是一个指针值），
/// 因此标量/结构体对象也能给出自身大小；裸指针值则没有「对象大小」可言。
fn object_size_pair(expr: &Expr, addressed: bool) -> (Option<i128>, Option<i128>) {
    match expr {
        Expr::Ident { ty, .. } => match ty {
            // 完整数组：整体与子对象都是整个数组（`p` 退化到 `&p[0]` 后，最近包围
            // 子对象仍是数组本身 —— gcc 实测 mode 0/1 都给数组总大小）。
            Type::Array(elem, ArraySize::Const(n)) if *n > 0 => {
                let total = (elem.size() * n) as i128;
                (Some(total), Some(total))
            },
            // 不完整数组（`extern char x[]`、柔性数组成员的对象形态）与 VLA：未知。
            // 绝不能把 `Const(0)` 当成真实大小 0 —— `clear_bss()` 的
            // `memset(__bss_start, …)` 正是撞在这里。
            Type::Array(_, ArraySize::Const(_)) | Type::Array(_, ArraySize::Var(_)) => (None, None),
            // 【未知必须答未知】指针形参身上没有对象大小可言：gcc 对「未定指针」
            // `p` 的 `__builtin_object_size(p, 0)` 答案是 `(size_t)-1`。
            //
            // 这里以前对**任何**非数组 Ident 都答 `ty.size()`，于是 `const void *p`
            // 得到 8 —— 与 gcc 正好相反。连锁后果很实在：
            // `include/linux/ucopysize.h` 的 `check_copy_size()` 里
            //     if (unlikely(sz >= 0 && sz < bytes)) { … __bad_copy_from(); … }
            // `sz` 恒 >= 0，条件便永远为真，死块里的 `__bad_copy_from()` /
            // `__bad_copy_to()`（头里只有 `extern void __compiletime_error(...)` 的声明，
            // 定义根本不存在，gcc 靠「永远不发出引用」保证）被每个 uaccess 调用点发出，
            // 实测 `kernel/sys.o`、`io_uring/io_uring.o` 等 116 个 TU 共 232 条链接期
            // undefined reference。
            _ if addressed => {
                let sz = ty.size() as i128;
                (Some(sz), Some(sz))
            },
            _ => (None, None),
        },
        // 字符串字面量: 含末尾 '\0' 的大小 (sizeof "abcd" == 5)，子对象也是整串。
        Expr::String { data, .. } => {
            let total = data.len() as i128;
            (Some(total), Some(total))
        },
        // 下标：整体/子对象都按 `i * sizeof(elem)` 扣减（`p[i]` 等价于 `p + i`）。
        Expr::Index {
            arr,
            idx,
            ty: elem_ty,
            ..
        } => {
            // 【指针元素的值不是对象】`T *a[N]` 里的 `a[i]` 求值得到一个**指针值**，
            // 它指向多大对象编译器无从得知；gcc 13 对
            // `__builtin_object_size(a[0], 0)` 答 `(size_t)-1`。
            // 旧实现直接按数组扣减，答成 `sizeof(a)`（8 个指针 = 64），于是内核
            // FORTIFY 把 `memcpy(xbuf[0], m, 128)`（crypto testmgr 的
            // test_akcipher_one）判成「128 byte write of buffer size 64」并
            // `__fortify_panic` —— 启动期 cryptomgr 自检直接 panic。
            // 只有 `&a[i]`（addressed）时，那个指针对象本身才在数组里，按通用规则扣减。
            if matches!(elem_ty, Type::Ptr(_)) && !addressed {
                return (None, None);
            }
            let (whole, sub) = object_size_pair(arr, false);
            match eval(idx) {
                Ok(i) if i >= 0 => {
                    let off = i.saturating_mul(elem_ty.size() as i128);
                    (shift_size(whole, off), shift_size(sub, off))
                },
                _ => (None, None),
            }
        },
        // 成员访问：
        // * 整体对象 = 成员所属对象剩余大小（父整体按成员偏移扣减）；
        // * 子对象 = 成员自身大小，**数组成员取整个数组**（`char a[8]` → 8，不是 1）。
        // `p->a` 里 `p` 是指针值（整体未知），但 `a` 的子对象大小仍由结构体类型确定。
        Expr::Member {
            expr,
            field,
            is_arrow,
            ..
        } => {
            // 直接访问 `obj.m`：base 是对象本身；箭头访问 `ptr->m`：base 是指针值。
            let (parent_whole, _) = object_size_pair(expr, !*is_arrow);
            let struct_ty = if *is_arrow {
                match expr.ty() {
                    Type::Ptr(inner) => inner.base.clone(),
                    _ => return (None, None),
                }
            } else {
                expr.ty()
            };
            let fields = match &struct_ty {
                Type::Struct(_, f, _, _, _) | Type::Union(_, f, _, _, _) => f,
                _ => return (None, None),
            };
            let Some((f, extra)) = find_field(fields, &field.name) else {
                return (None, None);
            };
            // 【指针成员的值不是对象】`p->ptr` / `obj.ptr` 作为
            // `__builtin_object_size` 的实参时，gcc 对 mode 0/1 都答未知
            // （(size_t)-1）：表达式是一个**指针值**，不是某个对象的地址，背后
            // 能放多少东西无从得知。以前这里统一答「成员自身大小」，于是
            // `memcpy(r->info, info, sizeof(*(r->info)))`（112 字节）的
            // `__member_size(r->info)` 被答成 8 ⇒ FORTIFY 的 field-spanning
            // 判据 `p_size_field < size`（8 < 112）成立 ⇒ 早期启动就 WARN
            // （printk_ringbuffer 的 `prb_read`，IDT 还解不了 `__WARN_trap`）。
            // 只有真正取地址（`&p->ptr`，即 addressed）时，指针对象本身才有
            // 8 字节大小可言；这时的 whole/sub 仍按下面的通用规则算。
            if matches!(f.ty, Type::Ptr(_)) && !addressed {
                return (None, None);
            }
            let off = (f.offset + extra) as i128;
            let whole = shift_size(parent_whole, off);
            let sub = match &f.ty {
                // 柔性数组 / VLA 成员：元素个数无法确定。
                Type::Array(_, ArraySize::Var(_)) => None,
                // 【柔性数组（`[]`）/ 零长数组（`[0]`）成员】自身没有固定大小：
                // 能确定的只是**父对象剩余量**。父对象已知时 gcc 答剩余（`struct
                // flex g; g.buf` → 0）；父对象未知（`p->buf`）时答 `(size_t)-1`。
                // 旧实现走 `ty.size()` 答 0，于是内核 FORTIFY 的 field-spanning
                // 判据 `p_size_field < size` 在每次 `memcpy(fp->insns, …)`
                // （net/core/filter.c:1383）都成立，启动期到处 WARN。
                Type::Array(_, ArraySize::Const(0)) => shift_size(parent_whole, off),
                _ => Some(f.ty.size() as i128),
            };
            (whole, sub)
        },
        // `*p` 是「指针值」，背后有多大不知道（gcc 同样答未知）；只有 `*&x`
        // 这种退回对象的形态才有大小可言。
        Expr::Deref { e, .. } => {
            if matches!(**e, Expr::AddrOf { .. }) {
                object_size_pair(e, false)
            } else {
                (None, None)
            }
        },
        // 强制转换只是值的壳（`(char*)&obj` / `(void*)arr`），不改变对象身份；
        // 但它本身是**值**不是对象，所以清掉 `addressed`。
        Expr::Cast { e, .. } => object_size_pair(e, false),
        // `&obj`：`obj` 就是被取地址的对象。
        Expr::AddrOf { e, .. } => object_size_pair(e, true),
        // Compound literal: size is the type size
        Expr::CompoundLit { ty, .. } => {
            let sz = ty.size() as i128;
            (Some(sz), Some(sz))
        },
        // 指针算术：按偏移扣减（`p+1` / `1+p` / `p-1`），越界按未知处理。
        Expr::Binop { op, l, r, .. } => match op {
            BinOp::Add => {
                if let Some(es) = pointee_size(&l.ty()) {
                    let (w, s) = object_size_pair(l, false);
                    match eval(r) {
                        Ok(k) if k >= 0 => {
                            let off = k.saturating_mul(es);
                            (shift_size(w, off), shift_size(s, off))
                        },
                        _ => (None, None),
                    }
                } else if let Some(es) = pointee_size(&r.ty()) {
                    let (w, s) = object_size_pair(r, false);
                    match eval(l) {
                        Ok(k) if k >= 0 => {
                            let off = k.saturating_mul(es);
                            (shift_size(w, off), shift_size(s, off))
                        },
                        _ => (None, None),
                    }
                } else {
                    (None, None)
                }
            },
            BinOp::Sub => {
                let Some(es) = pointee_size(&l.ty()) else {
                    return (None, None);
                };
                let (w, s) = object_size_pair(l, false);
                match eval(r) {
                    Ok(k) if k >= 0 => {
                        let off = k.saturating_mul(es);
                        (shift_size(w, off), shift_size(s, off))
                    },
                    _ => (None, None),
                }
            },
            _ => (None, None),
        },
        _ => (None, None),
    }
}
