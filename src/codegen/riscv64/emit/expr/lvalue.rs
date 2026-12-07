// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::ast::find_field;
use crate::codegen::riscv64::codegen::{value_type_size, Riscv64Codegen};
use crate::ir::{ExprKind, TypedExpr, ValueType};

impl Riscv64Codegen {
    /// Compute the address of an lvalue expression into a0 (x10).
    pub(crate) fn gen_lvalue_addr(&mut self, expr: &TypedExpr) {
        match &expr.kind {
            ExprKind::Local(ref name) => {
                if let Some(&off) = self.locals.get(name) {
                    self.mov_a0_sp_off(off);
                } else if self.global_rodata.contains_key(name) {
                    self.load_global_addr_a0(name);
                } else {
                    // 既不是局部也不是已知数据符号: 当作函数/外部符号取址,
                    // 否则 `int (*p)(int,int) = add;` 会得到空指针。
                    self.load_symbol_addr_a0(name);
                }
            },
            ExprKind::Member(ref field_name) => {
                let child = &expr.children[0];
                // `p.x` 要 p 的地址；`q->x`（q 是指向聚合的指针）要 q 的**值**。
                // 之前只认 Dereference 节点，于是 `q->x` 被算成 `&q + off`
                // —— 写入落在 q 自己在栈上的槽位里。
                let ptr_to_agg = match &child.ty {
                    ValueType::Pointer(inner) => {
                        matches!(inner.as_ref(), ValueType::Aggregate { .. })
                    },
                    _ => false,
                };
                if matches!(child.kind, ExprKind::Dereference) {
                    self.gen_expr(&child.children[0]);
                } else if ptr_to_agg {
                    self.gen_expr(child);
                } else {
                    self.gen_lvalue_addr(child);
                }
                let struct_name = match &child.ty {
                    ValueType::Aggregate { name, .. } => Some(name.clone()),
                    ValueType::Pointer(inner) | ValueType::Array(inner, _) => {
                        if let ValueType::Aggregate { name, .. } = inner.as_ref() {
                            Some(name.clone())
                        } else {
                            None
                        }
                    },
                    _ => None,
                };
                let off = struct_name
                    .and_then(|n| {
                        self.aggregate_fields.get(&n).and_then(|(fields, _)| {
                            find_field(fields, field_name).map(|(f, extra)| f.offset + extra)
                        })
                    })
                    .unwrap_or(0);
                if off != 0 {
                    self.emit_addi(10, 10, off as i32);
                }
            },
            ExprKind::Index if expr.children.len() >= 2 => {
                let arr = &expr.children[0];
                match &arr.ty {
                    ValueType::Array(_, _) => {
                        self.gen_lvalue_addr(arr);
                    },
                    _ => {
                        self.gen_expr(arr);
                    },
                }
                self.emit_addi(12, 10, 0); // a2 = base
                self.gen_expr(&expr.children[1]); // a0 = index
                let elem_sz = value_type_size(&expr.ty).max(1);
                if elem_sz != 1 {
                    self.emit_addi(11, 10, 0); // a1 = index
                    self.li_a0(elem_sz as i32);
                    self.emit_mul(10, 11, 10); // a0 = idx * elem_sz
                }
                self.emit_add(10, 12, 10); // a0 = base + offset
            },
            ExprKind::Dereference if !expr.children.is_empty() => {
                self.gen_expr(&expr.children[0]);
            },
            ExprKind::Cast if !expr.children.is_empty() => {
                self.gen_lvalue_addr(&expr.children[0]);
            },
            ExprKind::Address if !expr.children.is_empty() => {
                self.gen_lvalue_addr(&expr.children[0]);
            },
            _ => {
                self.li_a0(0);
            },
        }
    }
}
