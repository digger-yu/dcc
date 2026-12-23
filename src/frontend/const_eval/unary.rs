use crate::ast::TyBox;
use crate::ast::{
    find_field, ArraySize, BinOp, Block, BlockItem, Decl, Expr, FloatConst, Stmt, Type, UnOp,
};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConstEvalError {
    NotConstant,
    DivisionByZero,
    InvalidShift(i128),
    Overflow,
    /// 整型截断 (例如 `(char)0x100`): 编译期已知但可被诊断
    IntegerTruncation,
    /// 隐式指针/整数类型转换
    PointerConversion,
}

pub type ConstEvalResult = Result<i128, ConstEvalError>;

/// `D3`: 内建函数名的前缀只在这里写一次 —— 求值端一律先剥前缀再看尾名,
/// 不再逐处重复完整内建名（那是第二套名字知识）。
const BUILTIN_PREFIX: &str = concat!("__", "builtin_");

/// 完整的编译期常量值: 除整数外还支持浮点、字符串字面量、地址、
/// 字节数组 (`#embed`)。`eval_full` 返回该枚举; 旧 `eval` 仍仅取
/// 整数部分以保持 parser/IR 既有调用点不破坏。
#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    /// 整型常量 (含枚举/字符)
    Int(i128),
    /// 浮点常量。携带源码语义精度（f32 / f64 / long double），
    /// long double 保留真 80-bit 位型，避免常量折叠把 `0.1L` 拓宽成 f64。
    Float(crate::ast::FloatConst),
    /// 字符串字面量: 字节内容 + 唯一标签 (供 codegen 写入 rodata)
    Str { data: Vec<u8>, label: String },
    /// 静态对象的地址: 符号名 + 字节偏移
    Addr { name: String, offset: i128 },
    /// `#embed` 字节数组: 字节内容 + 标签
    Bytes { data: Vec<u8>, label: String },
}

impl ConstValue {
    /// 转为整数 (仅在确实是整数或可截断为整数时返回)
    pub fn as_int(&self) -> Option<i128> {
        match self {
            ConstValue::Int(v) => Some(*v),
            ConstValue::Float(f) => Some(f.as_f64() as i128),
            _ => None,
        }
    }
    /// 转为 f64 (仅在确实是浮点或可转浮点的整数时)。
    /// long double 经真 80-bit → f64 正确舍入，调用方即显式降级点。
    pub fn as_float(&self) -> Option<f64> {
        match self {
            ConstValue::Float(f) => Some(f.as_f64()),
            ConstValue::Int(v) => Some(*v as f64),
            _ => None,
        }
    }
}

pub fn eval(expr: &Expr) -> ConstEvalResult {
    // 旧 API: 永远返回整数; 浮点截断, 其他返回 NotConstant
    // fenv_access false for backwards compatibility with old call sites
    match eval_full(expr, false) {
        Ok(ConstValue::Int(v)) => Ok(v),
        Ok(ConstValue::Float(f)) => Ok(f.as_f64() as i128),
        Ok(_) => Err(ConstEvalError::NotConstant),
        Err(e) => Err(e),
    }
}

/// 带「const 局部变量值表」的整数求值入口。
///
/// C 标准不把 const 局部变量算进 ICE，但 GCC 在 `-O2` 下会折它们（`-O0` 不折）。
/// 内核里 `const size_t n = sizeof(arr) - 1; _Static_assert(n <= 255);` 这种写法
/// （`drivers/nvme/common/auth.c`）因此只在优化档位下过；dcc 以 `-O2` 编内核，
/// 解析期的静态断言就该按同一口径折。调用方把**当前可见的 const 局部**登记成
/// 名字→值，这里走 [`eval_with_env`] 的查表臂；表为空时等价于 [`eval`]。
pub fn eval_with_locals(
    expr: &Expr,
    locals: &HashMap<String, i128>,
    fenv_access: bool,
) -> ConstEvalResult {
    if locals.is_empty() {
        return eval(expr);
    }
    let env: HashMap<String, ConstValue> = locals
        .iter()
        .map(|(k, v)| (k.clone(), ConstValue::Int(*v)))
        .collect();
    match eval_with_env(expr, &env, fenv_access) {
        Ok(ConstValue::Int(v)) => Ok(v),
        Ok(ConstValue::Float(f)) => Ok(f.as_f64() as i128),
        Ok(_) => Err(ConstEvalError::NotConstant),
        Err(e) => Err(e),
    }
}

/// 在完整常量局部环境里求值条件，保留浮点真值语义。
pub(crate) fn eval_truth_with_env(
    expr: &Expr,
    locals: &HashMap<String, ConstValue>,
    fenv_access: bool,
) -> Result<bool, ConstEvalError> {
    truthy_value(&eval_with_env(expr, locals, fenv_access)?)
}

/// 一元运算符的常量求值；借用操作数，避免调用方为求值构造 `Expr::Unary` 副本。
pub fn eval_unary(op: UnOp, e: &Expr, fenv_access: bool) -> Result<ConstValue, ConstEvalError> {
    let v = eval_full(e, fenv_access)?;
    match op {
        UnOp::Neg => match v {
            ConstValue::Int(i) => {
                // 无符号类型: wrapping neg (如 -1U → 0xFFFFFFFF)
                let is_unsigned = matches!(
                    &e.ty(),
                    Type::Bool
                        | Type::UChar
                        | Type::UShort
                        | Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                        | Type::UInt128
                );
                if is_unsigned {
                    if let Some(bits) = int_type_bits(&e.ty()) {
                        if bits < 128 {
                            let mask = if bits == 64 {
                                u64::MAX as i128
                            } else {
                                (1i128 << bits) - 1
                            };
                            Ok(ConstValue::Int((!i + 1) & mask))
                        } else {
                            Ok(ConstValue::Int(i.wrapping_neg()))
                        }
                    } else {
                        Ok(ConstValue::Int(i.wrapping_neg()))
                    }
                } else {
                    i.checked_neg()
                        .map(ConstValue::Int)
                        .ok_or(ConstEvalError::Overflow)
                }
            },
            ConstValue::Float(f) => {
                if fenv_access {
                    return Err(ConstEvalError::NotConstant);
                }
                Ok(ConstValue::Float(f.negate()))
            },
            _ => Err(ConstEvalError::NotConstant),
        },
        UnOp::Not => match v {
            ConstValue::Int(i) => Ok(ConstValue::Int((i == 0) as i128)),
            // 字符串字面量与链接期地址常量的地址恒非空，`!"x"` / `!&sym`
            // 都是 0（C11 6.6p4）。内核 `drivers/clk/x86/clk-cgu.h` 的
            // `.num_parents = !_pname ? 0 : 1` 传入字符串时就卡在这里。
            ConstValue::Str { .. } | ConstValue::Addr { .. } => Ok(ConstValue::Int(0)),
            _ => Err(ConstEvalError::NotConstant),
        },
        UnOp::BitNot => match v {
            ConstValue::Int(i) => {
                // 无符号类型: 掩码到类型宽度 (如 ~0U → 0xFFFFFFFF)
                // 有符号类型: 直接 !i (保留符号扩展, 如 ~0 → -1)
                let is_unsigned = matches!(
                    &e.ty(),
                    Type::Bool
                        | Type::UChar
                        | Type::UShort
                        | Type::UInt
                        | Type::ULong
                        | Type::ULongLong
                        | Type::UInt128
                );
                let result = if is_unsigned {
                    if let Some(bits) = int_type_bits(&e.ty()) {
                        if bits < 128 {
                            let mask = if bits == 64 {
                                u64::MAX as i128
                            } else {
                                (1i128 << bits) - 1
                            };
                            !i & mask
                        } else {
                            !i
                        }
                    } else {
                        !i
                    }
                } else {
                    !i
                };
                Ok(ConstValue::Int(result))
            },
            _ => Err(ConstEvalError::NotConstant),
        },
        UnOp::Plus => {
            if matches!(v, ConstValue::Float(_)) && fenv_access {
                return Err(ConstEvalError::NotConstant);
            }
            Ok(v)
        },
    }
}

/// 二元运算符的常量求值；借用左右操作数，避免调用方构造 `Expr::Binop` 副本。
pub fn eval_binop(
    op: BinOp,
    l: &Expr,
    r: &Expr,
    binop_ty: &Type,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    // && / || 用整数语义, 不要求两边都是常量
    if matches!(op, BinOp::AndAnd) {
        let lv = eval(l)?;
        return if lv == 0 {
            Ok(ConstValue::Int(0))
        } else {
            Ok(ConstValue::Int((eval(r)? != 0) as i128))
        };
    }
    if matches!(op, BinOp::OrOr) {
        let lv = eval(l)?;
        return if lv != 0 {
            Ok(ConstValue::Int(1))
        } else {
            Ok(ConstValue::Int((eval(r)? != 0) as i128))
        };
    }
    // 指针算术: ptr ± int / int + ptr (数组名已退化为地址常量)。
    // Addr.offset 以字节计, 整数侧须按 pointee 大小缩放
    // (C11 6.5.6p8), 如 (items + 1)->field 的地址常量折叠。
    if matches!(op, BinOp::Add | BinOp::Sub) {
        let l_ptr = matches!(l.ty(), Type::Ptr(_) | Type::Array(_, _));
        let r_ptr = matches!(r.ty(), Type::Ptr(_) | Type::Array(_, _));
        if l_ptr && !r_ptr {
            if let Ok(ConstValue::Addr { name, offset }) = eval_full(l, fenv_access) {
                let n = eval_full(r, fenv_access)?
                    .as_int()
                    .ok_or(ConstEvalError::NotConstant)?;
                let scale = pointee_byte_scale(&l.ty()).ok_or(ConstEvalError::NotConstant)?;
                let delta = n * scale;
                return Ok(ConstValue::Addr {
                    name,
                    offset: if matches!(op, BinOp::Add) {
                        offset + delta
                    } else {
                        offset - delta
                    },
                });
            }
        } else if r_ptr && !l_ptr {
            if let Ok(ConstValue::Addr { name, offset }) = eval_full(r, fenv_access) {
                let n = eval_full(l, fenv_access)?
                    .as_int()
                    .ok_or(ConstEvalError::NotConstant)?;
                let scale = pointee_byte_scale(&r.ty()).ok_or(ConstEvalError::NotConstant)?;
                return Ok(ConstValue::Addr {
                    name,
                    offset: offset + n * scale,
                });
            }
        }
    }
    // 整数自反比较：`a <op> a`（两侧结构相同、纯、非 volatile、整型）恒为
    // 常量 —— 整数值无 NaN，比较永远自反（C11 6.5.9/6.5.10）。
    // torture/builtin-ldexp-1.c 的 TESTIT2 在 `ldexp(x, 0)` 化简成 x 后
    // 就是 `(long)x != (long)x` 的形状；GCC 靠 gimple CSE 消去，dcc 没有
    // 通用 CSE，在这里按结构等价直接定值。
    if matches!(op, BinOp::EqEq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
        && l.ty().is_int()
        && r.ty().is_int()
        && same_pure_expr(l, r)
    {
        let v = match op {
            BinOp::EqEq | BinOp::Le | BinOp::Ge => 1,
            _ => 0,
        };
        return Ok(ConstValue::Int(v));
    }
    let lv = eval_full(l, fenv_access)?;
    let rv = eval_full(r, fenv_access)?;
    // 整数算术/比较统一走类型感知路径 (arith_binop_values):
    // 按 binop_ty 做无符号重解释/规范化; 比较另按操作数类型推出的
    // 公共类型 (C99 6.3.1.8) 定符号性 —— 比较结果类型恒为 int, 不是 binop_ty。
    match op {
        BinOp::AndAnd | BinOp::OrOr => unreachable!(),
        _ => arith_binop_values(op, binop_ty, l, r, lv, rv, fenv_access),
    }
}

pub fn eval_full(expr: &Expr, fenv_access: bool) -> Result<ConstValue, ConstEvalError> {
    match expr {
        Expr::Int { v, .. } => Ok(ConstValue::Int(*v)),
        Expr::Char { v, .. } => Ok(ConstValue::Int(*v)),
        Expr::Float { c, .. } => Ok(ConstValue::Float(*c)),
        // 数组名在常量表达式中退化为首元素地址 (C11 6.3.2.1p3):
        // (arr)->field / arr + 1 等地址常量链的基址
        Expr::Ident {
            name,
            ty: Type::Array(_, _),
            ..
        } => Ok(ConstValue::Addr {
            name: name.name.to_string(),
            offset: 0,
        }),
        // 函数设计符退化为其符号地址（C11 6.3.2.1p4），与上面「数组名退化为首元素
        // 地址」同一口径。内核 `arch/x86/include/asm/irq_stack.h` 的
        // `[__func] "i" (func)`（`call_on_stack` 递进来的函数名）依赖这一步：拿不到
        // 常量时，只立即数约束只能落回寄存器，`call %c[__func]` 就发不出调用目标。
        Expr::Ident {
            name,
            ty: Type::Func(..),
            ..
        } => Ok(ConstValue::Addr {
            name: name.name.to_string(),
            offset: 0,
        }),
        // 数组成员表达式的值就是该成员的地址（C11 6.3.2.1p3 数组退化），与上面的
        // 「数组名退化」同一口径。缺这一臂时，`static_calls_table.capable`（extern
        // 全局的结构体成员，类型 `struct lsm_static_call[2]`）作为指针字段的静态
        // 初始化式会落到后端兜底：既不发符号重定位，又按**数组长度**填零 —— 内核
        // `LSM_HOOK_INIT` 的 `.scalls = static_calls_table.NAME` 因此全为 NULL，
        // 且把整个 `security_hook_list` 元素撑到数组长度。
        Expr::Member {
            ty: Type::Array(_, _),
            ..
        } => eval_full(
            &Expr::AddrOf {
                e: Box::new(expr.clone()),
                ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(expr.ty()))),
                span: crate::diagnostics::Span::point("", 0, 0),
            },
            fenv_access,
        ),
        // 二维数组的行 `arr[i]` 同样退化为首元素地址 (C11 6.3.2.1p3)：
        // `const u8 *p = regs2[3];` 等价 `&regs2[3][0]`，是链接期可重定位常量。
        // 缺这一臂时内核 `drivers/clk/qcom/dispcc-*.c` 的
        // `.regs = clk_alpha_pll_regs[CLK_ALPHA_PLL_TYPE_*]`（二维 `const u8`
        // 表的一行）被 E1006 拒掉；与上面 Member 臂同一个退化口径。
        Expr::Index {
            ty: Type::Array(_, _),
            ..
        } => eval_full(
            &Expr::AddrOf {
                e: Box::new(expr.clone()),
                ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(expr.ty()))),
                span: crate::diagnostics::Span::point("", 0, 0),
            },
            fenv_access,
        ),
        Expr::String { data, .. } => {
            // 字符串字面量: 编译器生成的 label 与 codegen 中的 rodata 标签对齐
            // 调用方需要确保同源字符串复用同一 label
            let label = format!(".L.str.const.{}", const_str_id(data));
            Ok(ConstValue::Str {
                data: data.clone(),
                label,
            })
        },
        // `D743`: a value-position subscript still typed as an array decays
        // to its address; reuse the `&arr[i]` path below.
        e @ Expr::Index { .. } if matches!(e.ty(), Type::Array(..)) => eval_full(
            &Expr::AddrOf {
                e: Box::new(e.clone()),
                ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(e.ty()))),
                span: crate::diagnostics::Span::point("", 0, 0),
            },
            fenv_access,
        ),
        // String-literal subscript `"abc"[i]` is a C23 integer constant
        // expression. Keep the kernel executor case (kunit) compiling.
        Expr::Index { arr, idx, .. } if matches!(arr.as_ref(), Expr::String { .. }) => {
            let i = eval(idx)?;
            let (data, elem_ty) = match arr.as_ref() {
                Expr::String { data, ty, .. } => (
                    data,
                    match ty {
                        Type::Ptr(inner) => inner.base.clone(),
                        // SSA→AST 重建把字面量建成 `char[N]`（元素数在数组尺寸里），
                        // 元素类型仍是最内层 —— 取整棵数组的 `size()` 会把 stride
                        // 当成 N，`"\u00e9"[1]` 落到越界分支折成 0（g++ 是 0xA9）。
                        Type::Array(inner, _) => inner.base.clone(),
                        other => other.clone(),
                    },
                ),
                _ => unreachable!(),
            };
            if i < 0 {
                return Ok(ConstValue::Int(0));
            }
            let size = elem_ty.size().clamp(1, 8);
            let off = (i as usize).saturating_mul(size);
            if off >= data.len() {
                return Ok(ConstValue::Int(0));
            }
            let mut buf = [0u8; 8];
            let avail = (data.len() - off).min(size);
            buf[..avail].copy_from_slice(&data[off..off + avail]);
            let v: i128 = if size == 1 || is_unsigned_int_ty(&elem_ty) {
                match size {
                    2 => u16::from_le_bytes([buf[0], buf[1]]) as i128,
                    4 => u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as i128,
                    8 => u64::from_le_bytes(buf) as i128,
                    _ => buf[0] as i128,
                }
            } else {
                match size {
                    2 => i16::from_le_bytes([buf[0], buf[1]]) as i128,
                    4 => i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as i128,
                    8 => i64::from_le_bytes(buf) as i128,
                    _ => buf[0] as i8 as i128,
                }
            };
            Ok(ConstValue::Int(v))
        },
        Expr::AddrOf { e, .. } => match e.as_ref() {
            Expr::Ident { name, .. } => Ok(ConstValue::Addr {
                name: name.name.to_string(),
                offset: 0,
            }),
            Expr::Index { arr, idx, .. } => {
                // `D743`：基址**递归**求（旧形只认裸 `Ident` ⇒ `&s.a[1]`、`&m[i][j]` 这一族折不出来）。
                // 对旧形等价：裸 `Ident` 的基址偏移本来就是 0。
                // 多维下标 `&d[0][3][0]` 的 arr 仍是 `Index` 而非 `Ident`：旧写法只认
                // `Ident` 基址，二维以上取址直接 NotConstant，全局初始化落到后端兜底后
                // 把 `&d[0][3]` 的偏移当结果、丢最内维（pr94125：全局
                // `short *g = &d[0][3][0]` 偏移 48 而非 6，静默写错位置）。
                // 与下方 `Member` 臂同一递归口径。
                let base = eval_full(
                    &Expr::AddrOf {
                        e: arr.clone(),
                        ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(arr.ty()))),
                        span: crate::diagnostics::Span::point("", 0, 0),
                    },
                    fenv_access,
                )?;
                let (arr_name, base_off) = match base {
                    ConstValue::Addr { name, offset } => (name, offset),
                    _ => return Err(ConstEvalError::NotConstant),
                };
                let off = eval(idx)?; // 索引必须是编译期整数
                                      // addend 按元素大小缩放 (与 codegen 的 R_X86_64_64
                                      // addend 计算一致, 否则 &arr[2] 指向 arr[0] 偏移 2 字节)
                let scale = pointee_byte_scale(&arr.ty()).ok_or(ConstEvalError::NotConstant)?;
                Ok(ConstValue::Addr {
                    name: arr_name,
                    offset: base_off + off * scale,
                })
            },
            // `&((T *)expr)[i]` 与 `(T *)&x.m`：`Expr::Cast` 不改变对象地址，
            // 剥掉那一层转型后按内层递归求同一条地址常量链。
            // 内核 `_static_cpu_has` 的 `[cap_byte] "i" (&((const char *)
            // boot_cpu_data.x86_capability)[bit >> 3])` 就是这个形状：不认它，
            // 只能接立即数的约束就落在寄存器上，`.altinstr_aux`/`__jump_table` 条目里
            // 留下一条指向寄存器名的野重定位（objtool 到链接后才报）。
            // 递归时 `e` 必须是 `inner` 而不是原来的 `e`，否则同一个 `Cast` 臂会自旋。
            Expr::Cast { e: inner, .. } => eval_full(
                &Expr::AddrOf {
                    e: inner.clone(),
                    // 只需子层的类型参一下地址链（结果只取符号名+偏移），
                    // 与下面 `Member` 臂递归时同一个构造口径。
                    ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(inner.ty()))),
                    span: crate::diagnostics::Span::point("", 0, 0),
                },
                fenv_access,
            ),
            // C11 6.5.3.2p3: `&*E` 完全等价于 `E`（`*` 与 `&` 相消，既不取对象
            // 也不求值），所以地址常量的判定与 `E` 自身同一口径。
            // 内核 `drivers/tty/sysrq.c` 的 `sysrq_key_table[]` 就卡在这里：配置关闭时
            // `sysrq_showlocks_op` 定义为 `(*(const struct sysrq_key_op *)((void *)0))`，
            // 数组元素于是成为 `&(*(const struct sysrq_key_op *)((void *)0))`；
            // 不认这条消去律就 E1006 拒掉整张表（值就是空指针常量 0）。
            Expr::Deref { e, .. } => eval_full(e, fenv_access),
            // `&global_struct.member`: 地址常量表达式 (C 标准 6.6.9)
            // 用于全局/静态初始化器，如 `const T *p = &global.field;`
            Expr::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                if *is_arrow {
                    // Arrow form: ptr->field is (*ptr).field
                    // Look up field in the pointee struct/union
                    let pointee_ty = expr.ty();
                    let struct_ty = match &pointee_ty {
                        Type::Ptr(inner) => inner.base.clone(),
                        // 数组名 -> 成员: 先按 C11 6.3.2.1 退化为指针
                        // (如 (Upgrade_items)->uaattrid)
                        Type::Array(elem, _) => elem.base.clone(),
                        _ => return Err(ConstEvalError::NotConstant),
                    };
                    let field_offset = match &struct_ty {
                        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                            crate::ast::find_field(fields, &field.name)
                                .map(|(f, extra_off)| f.offset + extra_off)
                                .ok_or(ConstEvalError::NotConstant)?
                        },
                        _ => return Err(ConstEvalError::NotConstant),
                    };
                    // Evaluate the pointer as an address constant
                    let base_addr = match eval_full(expr, fenv_access)? {
                        ConstValue::Addr { name, offset } => (name, offset),
                        // `((T *)0)->m` / `((T *)const)->m`: 基址是整数常量（空指针
                        // 转换只是地址 0），成员地址就是 该整数 + 字段偏移 —— 整型
                        // 常量表达式。`(unsigned long)&((T*)0)->m / sizeof(void*)`
                        // 是 `"i"` 约束里常见的 offsetof 写法 (analyzer 的
                        // asm-x86-linux-cpuid-paravirt-2.c)，旧实现把基址交给
                        // 后端兜底成 0，地址整体丢失。
                        ConstValue::Int(v) => {
                            return Ok(ConstValue::Int(v + field_offset as i128));
                        },
                        _ => return Err(ConstEvalError::NotConstant),
                    };
                    return Ok(ConstValue::Addr {
                        name: base_addr.0,
                        offset: base_addr.1 + field_offset as i128,
                    });
                }
                // 计算字段在结构体内的偏移
                let field_offset = match &expr.ty() {
                    Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                        crate::ast::find_field(fields, &field.name)
                            .map(|(f, extra_off)| f.offset + extra_off)
                            .ok_or(ConstEvalError::NotConstant)?
                    },
                    _ => return Err(ConstEvalError::NotConstant),
                };
                // 递归求基地址: 必须是 &ident.field1.field2... 形式
                let base_addr = match eval_full(
                    &Expr::AddrOf {
                        e: expr.clone(),
                        ty: Type::Ptr(TyBox::new(crate::ast::QualType::new(expr.ty()))),
                        span: crate::diagnostics::Span::point("", 0, 0),
                    },
                    fenv_access,
                )? {
                    ConstValue::Addr { name, offset } => (name, offset),
                    // `(*(T *)0).m` 与 arrow 臂同源: 基址是整数常量时结果是
                    // 该整数 + 字段偏移 (见上方 arrow 臂的根因说明)。
                    ConstValue::Int(v) => {
                        return Ok(ConstValue::Int(v + field_offset as i128));
                    },
                    _ => return Err(ConstEvalError::NotConstant),
                };
                Ok(ConstValue::Addr {
                    name: base_addr.0,
                    offset: base_addr.1 + field_offset as i128,
                })
            },
            _ => Err(ConstEvalError::NotConstant),
        },
        Expr::LabelAddr { label, .. } => Ok(ConstValue::Addr {
            name: label.name.to_string(),
            offset: 0,
        }),
        // 含 VLA 维度的 sizeof 不可常量折叠 (C11 6.5.3.4p2 运行时求值):
        // 静态 ty.size() 对 Var 维度用 8 字节 fallback, 折叠结果错误
        // (如 int a[2][N] 折成 16, 真值 N*4*2)。返回 NotConstant 让
        // 调用方 (if 分支折叠/静态断言/case 标签等) 走运行时路径,
        // codegen 的 SizeofExpr 分支读声明时绑定槽。
        Expr::SizeofTy { ty, .. } if ty.has_vla() => Err(ConstEvalError::NotConstant),
        Expr::SizeofTy { ty, .. } => Ok(ConstValue::Int(ty.size() as i128)),
        Expr::SizeofExpr { e, .. } if e.ty().has_vla() => Err(ConstEvalError::NotConstant),
        Expr::SizeofExpr { e, .. } => match e.as_ref() {
            // 字符串字面量: C 中为 char[N] 数组 (含 NUL), 返回实际字节数
            Expr::String { data, .. } => Ok(ConstValue::Int(data.len() as i128)),
            _ => Ok(ConstValue::Int(e.ty().size() as i128)),
        },
        Expr::AlignofTy { ty, .. } => Ok(ConstValue::Int(ty.align() as i128)),
        Expr::AlignofExpr { e, .. } => Ok(ConstValue::Int(e.ty().align() as i128)),
        Expr::Unary { op, e, .. } => eval_unary(*op, e, fenv_access),
        Expr::Binop {
            op,
            l,
            r,
            ty: ref binop_ty,
            ..
        } => eval_binop(*op, l, r, binop_ty, fenv_access),
        Expr::Cast { ty, e, .. } => {
            // 强制类型转换: 数值保留, 指针转换产生 NotConstant
            let v = eval_full(e, fenv_access)?;
            cast_const_value(ty, v)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            // 条件不一定是整数常量：数组名/函数名/字符串字面量在 C 里退化为
            // 非空指针，地址常量作条件恒为真（链接期也跑不掉）。内核
            // `include/linux/netfilter/nf_conntrack_sip.h` 的
            //   `.clen = (__cname) ? sizeof(__cname) - 1 : 0`
            // 就用字符串字面量当条件（`(const char *)"v"` 非空），gcc 折真；
            // 只认整数会让整张 `ct_sip_hdrs[]` 被 E1006 拒掉
            // （`net/netfilter/nf_conntrack_sip.o 错误 1`）。
            let truthy = match eval(cond) {
                Ok(v) => v != 0,
                // 整数口径判不出来时，再看「地址/字符串字面量退化为非空指针」。
                //
                // 两者都不成立必须把错误传出去：把 `Err` 当成「假」会把
                // `d > 0 ? d != 0 : 0` 折成 0，进而让 `while (…)` 整段消失
                // （`opt_float_truth_condition.c` 的 while_d 返回 0）。
                Err(_) => match eval_full(cond, fenv_access) {
                    Ok(
                        ConstValue::Addr { .. } | ConstValue::Str { .. } | ConstValue::Bytes { .. },
                    ) => true,
                    Ok(_) => return Err(ConstEvalError::NotConstant),
                    Err(e) => return Err(e),
                },
            };
            if truthy {
                eval_full(then_, fenv_access)
            } else {
                eval_full(else_, fenv_access)
            }
        },
        Expr::Comma { l, r, .. } => {
            eval(l)?;
            eval_full(r, fenv_access)
        },
        Expr::ComplexLit { real, imag, .. } => {
            // 复数字面量: 返回虚部值 (实部在 __real__ 提取时使用)
            // 常量上下文中复数通常通过 __real__/__imag__ 访问;
            // 这里将虚部编码为 Float, 供后续 Real/Imag 提取.
            // 使用特殊标记: 实部存入 Float 的整数部分, 虚部存入小数部分
            // 不, 更好的方式: 返回 ConstValue::Int 编码虚部 (用于 __imag__),
            // 而 __real__ 直接提取 real 字段.
            // 最简方案: 返回虚部作为 Float (内核中复数常量主要用于 __imag__)
            if !imag.is_zero() {
                Ok(ConstValue::Float(*imag))
            } else {
                Ok(ConstValue::Float(*real))
            }
        },
        Expr::ComplexIntLit { real, imag, .. } => {
            // 整型复数字面量：返回虚部整数（实部由 __real__ 直接取字段）。
            if *imag != 0 {
                Ok(ConstValue::Int(*imag))
            } else {
                Ok(ConstValue::Int(*real))
            }
        },
        Expr::Real { e, .. } => {
            // __real__ expr: 提取实部
            if let Expr::ComplexIntLit { real, .. } = e.as_ref() {
                return Ok(ConstValue::Int(*real));
            }
            match eval_full(e, false)? {
                ConstValue::Float(f) => {
                    // 如果内部是 ComplexLit, 实部已在 eval_full 中编码
                    // 对于纯复数字面量, 直接返回 real 字段
                    if let Expr::ComplexLit { real, .. } = e.as_ref() {
                        Ok(ConstValue::Float(*real))
                    } else {
                        // 标量的 __real__ 返回自身
                        Ok(ConstValue::Float(f))
                    }
                },
                v @ ConstValue::Int(_) => Ok(v), // 标量的 __real__ 返回自身
                _ => Err(ConstEvalError::NotConstant),
            }
        },
        Expr::Imag { e, .. } => {
            // __imag__ expr: 提取虚部
            if let Expr::ComplexIntLit { imag, .. } = e.as_ref() {
                return Ok(ConstValue::Int(*imag));
            }
            match eval_full(e, false)? {
                ConstValue::Float(f) => {
                    if let Expr::ComplexLit { real: _, imag, .. } = e.as_ref() {
                        Ok(ConstValue::Float(*imag))
                    } else {
                        // 标量的 __imag__ 返回 0
                        let _ = f;
                        Ok(ConstValue::Int(0))
                    }
                },
                ConstValue::Int(_) => Ok(ConstValue::Int(0)), // 标量虚部为 0
                _ => Err(ConstEvalError::NotConstant),
            }
        },
        Expr::Offsetof { ty, data, .. } => match eval_offsetof_opt(ty, &data.member) {
            Some(v) => Ok(ConstValue::Int(v as i128)),
            None => Err(ConstEvalError::NotConstant),
        },
        Expr::StmtExpr { block, .. } => eval_stmt_expr_block(block),
        // 编译期可求值的 GCC/LLVM 内建函数: 参数是常量时返回常量结果。
        // 这些函数通常用 __builtin_constant_p 包裹, dcc 直接展开即可。
        Expr::Call { callee, args, .. } => {
            if let Expr::Ident { name, .. } = callee.as_ref() {
                // `__builtin_constant_p(x)` 本身就是个编译期谓词：它问的就是
                // 「x 在常量表达式里能不能求值」，而本函数正是回答这个同题的地方。
                // 以前这里不认它，于是 parser 按「不急切折 0」政策保留下来的那个调用
                // （见 `parser.rs` 与 `__builtin_expect` 同一口径）在常量折叠里变成
                // 「不可求值」，连锁使两条依赖常量条件折叠的路径失效：
                //   - `if (__builtin_constant_p(p)) link_error();` 在 -O0/-O1 仍发出
                //     永不可达的分支，链接期报 undefined reference to `link_error`
                //     （gcc-torture 的链接型用例 20030330-1.c；gcc -O0 反汇编里
                //     `link_error` 出现 0 次）；
                //   - `__builtin_choose_expr (!__builtin_constant_p (y), 3, 4)` 被拒成
                //     E0013「condition is not constant」（pr19449.c，全局初值与函数体
                //     两处）。
                // 只把**标量**常量算作 1：地址常量在 GCC 里也给 1，但把判据放大到地址
                // 会改变 `__builtin_choose_expr` 的选边，而这条路径上没有任何 IPA 上下文
                // （全局/形参在常量表达式里永远不会是常量），所以 `is 常量` 就是它的答案。
                let builtin_tail = name.name.strip_prefix(BUILTIN_PREFIX);
                if builtin_tail == Some("constant_p") {
                    let known = match args.first() {
                        Some(a) => matches!(
                            eval_full(a, fenv_access),
                            Ok(ConstValue::Int(_)) | Ok(ConstValue::Float(_))
                        ),
                        None => false,
                    };
                    return Ok(ConstValue::Int(known as i128));
                }
                // `__builtin_expect(x, c)` 的值**就是** `x`，`c` 只是给分支预测的提示。
                //
                // 为什么必须在这里答对：`static inline` 体被整体搬进调用方之后，条件常常
                // 整条只差这一层壳就不定型。现场是 `include/linux/ucopysize.h` 的
                // `check_copy_size()`：
                //     if (unlikely(sz >= 0 && sz < bytes)) { … __bad_copy_from(); … }
                // 内联 + 常量代回之后两个实参都已经折成 `Int 0`，只剩 `__builtin_expect`
                // 这层调用包着，于是 `if` 判不成常量、死块里的调用照发。`__bad_copy_from`
                // /`__bad_copy_to` 在头里只有 `extern void __compiletime_error(...)` 的**声明**
                // （定义根本不存在，gcc 靠「永远不发出引用」来保证），所以每发出一次就是一条
                // 链接期 undefined reference —— 实测 `fs/eventfd.o` 等 116 个 TU 共 232 条。
                if matches!(builtin_tail, Some("expect") | Some("expect_with_probability")) {
                    if let Some(a) = args.first() {
                        return eval(a).map(ConstValue::Int);
                    }
                }
                // 浮点常量内建 (__builtin_nan/inf/huge_val 及其 f/l 变体):
                // 结果是编译期浮点常量, 任何参数 (含字符串 tag) 都折叠为同一常量。
                if let Some(v) = eval_float_builtin(name.name.as_str(), args)? {
                    return Ok(v);
                }
                if let Some(v) = eval_math_builtin(name.name.as_str(), args)? {
                    return Ok(v);
                }
                if let Some(v) = eval_intrinsic(name.name.as_str(), args)? {
                    return Ok(ConstValue::Int(v));
                }
            }
            // constexpr 函数调用在 parser 层不展开, 走 NotConstant
            Err(ConstEvalError::NotConstant)
        },
        Expr::Assign {
            l,
            r,
            op: _,
            ty,
            span: _,
        } => {
            // Assignment expression as sub-expression: return the value of RHS
            // after evaluation, so that parent expression can continue constant folding.
            // Side effects (storing to LValue) cannot be done in compile-time constant evaluation,
            // so they will be handled at runtime. We just need to return the value of RHS.
            //
            // 但「赋值表达式的值」是**转换到左值类型之后**的 RHS（C11 6.5.16p3），
            // 不是 RHS 原值。`ty` 是 parser 记下的左值类型（`lhs.ty()`），复合赋值
            // 也已在 parser 展开成 `target = (target op rhs)`，所以这里只要按
            // 左值类型收口即可。左值是 `_Bool` 时归一化为 0/1（6.3.1.2p1）：
            // `v = (lb = 0x200)` 必须得 1，按原值传播就会得到 512。
            //
            // 【位域左值拒绝求值】位域不是独立类型：赋值表达式的值是**写回该位域后**
            // 再读出的值 —— 先截断到 bit_width、再按字段符号性扩展（C11 6.5.16p3），
            // 而 `ty` 只是字段的声明类型（`int`），上面那条「按左值类型收口」收不住它。
            // 这里不做 store，算不出那个值；旧实现直接返回 RHS，于是
            // `(l.m = 1081) == 1081`（`signed int m:11`）被折成常量真，-O1 把 abort
            // 那一臂以外的代码连同那次 store 一起删掉（实测
            // gcc.c-torture/execute/921016-1.c；`while ((x = 0));` 式的条件求值删除
            // 同族）。宁可判 NotConstant，让运行期代码发出来。
            if lvalue_is_bitfield_member(l) {
                return Err(ConstEvalError::NotConstant);
            }
            let v = eval_full(r, fenv_access)?;
            if matches!(ty, Type::Bool) {
                return Ok(ConstValue::Int(if truthy_value(&v)? { 1 } else { 0 }));
            }
            Ok(v)
        },
        _ => Err(ConstEvalError::NotConstant),
    }
}

/// 编译期浮点常量内建求值: __builtin_nan/nanf/nanl、__builtin_inf/inff/infl、
/// __builtin_huge_val/huge_valf/huge_vall。这些在 GCC 里是编译期浮点常量
/// (结果不依赖参数, 字符串 tag 仅用于诊断), 折叠为对应的 NaN / +Infinity
/// 位模式。返回 `ConstValue::Float`; 不匹配时返回 Ok(None) 让外层继续尝试
/// 整数内建或走 NotConstant。
fn eval_float_builtin(name: &str, _args: &[Expr]) -> Result<Option<ConstValue>, ConstEvalError> {
    use crate::float80;
    // 传统 f/l 后缀: 与 GCC 一致.
    // `nans` 系返回**信令** NaN (最低有效尾数位为 1、quiet 位为 0):
    //   f32 sNaN = 0x7F80_0001, f64 sNaN = 0x7FF0_0000_0000_0001。
    // gcc-dg torture/floatn-nan.h 断言 `nans_cst + nans_cst` 置 FE_INVALID,
    // 而 quiet NaN 相加不会 —— 所以这里绝不能与 `nan` 同值。
    // long double 走 float80::from_f64: 它保留 NaN 负载并置整数位,
    // 80-bit quiet 位 (bit 62) 仍为 0, 信令语义不丢。
    let Some(tail) = name.strip_prefix(BUILTIN_PREFIX) else {
        return Ok(None);
    };
    let v = match tail {
        "nan" => Some(FloatConst::F64(f64::NAN)),
        "nanf" => Some(FloatConst::F32(f32::NAN)),
        "nanl" => Some(FloatConst::LongDouble(float80::from_f64(f64::NAN))),
        "nans" => Some(FloatConst::F64(f64::from_bits(0x7FF0_0000_0000_0001))),
        "nansf" => Some(FloatConst::F32(f32::from_bits(0x7F80_0001))),
        "nansl" => {
            Some(FloatConst::LongDouble(float80::from_f64(f64::from_bits(0x7FF0_0000_0000_0001))))
        },
        "inf" | "huge_val" => Some(FloatConst::F64(f64::INFINITY)),
        "inff" | "huge_valf" => Some(FloatConst::F32(f32::INFINITY)),
        "infl" | "huge_vall" => Some(FloatConst::LongDouble(float80::from_f64(f64::INFINITY))),
        _ => None,
    };
    if let Some(v) = v {
        return Ok(Some(ConstValue::Float(v)));
    }
    // 'q' 后缀 = binary128（GCC 的 __builtin_nanq / __builtin_nansq /
    // __builtin_infq / __builtin_huge_valq），与 f128 变体同义。
    if let Some(stem) = tail.strip_suffix('q') {
        let bits = match stem {
            "inf" | "huge_val" => crate::float128::INF_BITS,
            "nans" => crate::float128::SNAN_BITS,
            "nan" => crate::float128::QNAN_BITS,
            _ => return Ok(None),
        };
        return Ok(Some(ConstValue::Float(FloatConst::Float128(bits))));
    }
    // 扩展浮点 (_FloatN/_FloatNx) 宽度后缀: inf/huge_val → +Infinity,
    // nan → quiet NaN, nans → signaling NaN; 后缀决定精度
    // (f16/f32 → f32, f32x/f64 → f64, f64x/f128/f128x → long double).
    // 顺序敏感: 长后缀须先于短前缀匹配。
    let n = tail;
    let (stem, suff) = if let Some(r) = n.strip_suffix("f16") {
        (r, "f16")
    } else if let Some(r) = n.strip_suffix("f32x") {
        (r, "f32x")
    } else if let Some(r) = n.strip_suffix("f128x") {
        (r, "f128x")
    } else if let Some(r) = n.strip_suffix("f32") {
        (r, "f32")
    } else if let Some(r) = n.strip_suffix("f64x") {
        (r, "f64x")
    } else if let Some(r) = n.strip_suffix("f128") {
        (r, "f128")
    } else if let Some(r) = n.strip_suffix("f64") {
        (r, "f64")
    } else {
        return Ok(None);
    };
    if stem != "inf" && stem != "huge_val" && stem != "nan" && stem != "nans" {
        return Ok(None);
    }
    let is_inf = stem == "inf" || stem == "huge_val";
    let is_snan = stem == "nans";
    let v = match suff {
        "f16" | "f32" => {
            let x = if is_inf {
                f32::INFINITY
            } else if is_snan {
                f32::from_bits(0x7F80_0001)
            } else {
                f32::NAN
            };
            FloatConst::F32(x)
        },
        "f32x" | "f64" => {
            let x = if is_inf {
                f64::INFINITY
            } else if is_snan {
                f64::from_bits(0x7FF0_0000_0000_0001)
            } else {
                f64::NAN
            };
            FloatConst::F64(x)
        },
        "f128" | "f128x" => {
            // binary128：位模式必须**直接给出**。
            // 旧实现落到下面的 long double 分支（f64 → 80-bit 中转），再由
            // codegen 拓宽回 binary128 —— 中转把信令 NaN 静默成了 quiet NaN
            // （IEEE 的格式转换会 quieting），于是
            // `volatile _Float128 s = __builtin_nansf128("")` 读回的是
            // 0x7fff8000...（qNaN），`s + s` 不再置 FE_INVALID。
            // GCC 的 `__builtin_nansf128("")` = 0x7fff4000...（sNaN）。
            let bits = if is_inf {
                crate::float128::INF_BITS
            } else if is_snan {
                crate::float128::SNAN_BITS
            } else {
                crate::float128::QNAN_BITS
            };
            FloatConst::Float128(bits)
        },
        _ => {
            // f64x：x86-64 上 _Float64x 是 80-bit long double。
            let x = if is_inf {
                f64::INFINITY
            } else if is_snan {
                f64::from_bits(0x7FF0_0000_0000_0001)
            } else {
                f64::NAN
            };
            FloatConst::LongDouble(float80::from_f64(x))
        },
    };
    Ok(Some(ConstValue::Float(v)))
}
