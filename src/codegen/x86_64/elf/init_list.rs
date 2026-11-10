// src/codegen/x86_64/elf/init_list.rs
// Global initialization list generation for static variables.

use crate::ast::{find_field, ArraySize, Designator, Expr, InitItem, Type};
use crate::codegen::shared::elf::R_X86_64_PC32;
use crate::codegen::x86_64::emit::expr::aggregate::resolve_designator;
use crate::codegen::x86_64::{Codegen, GlobalVar, SlotSec};
use crate::const_eval;

/// `D822`：`eval_global_init` 把字节铺进**哪一个槽**。一枚 bool（旧 `use_rodata`）只说得清
/// `ET_EXEC` 的两档；relocatable 的 TLS 那一档落点是 `.tdata`、且槽里的地址**必须发重定位**
/// （`ET_EXEC` 的 `entry + offset` 绝对虚地址只在自联那一档成立）⇒ 那一档不再叫这座，
/// 改叫 [`Codegen::d822_tdata_slot_bytes`]（同下）。这里只剩 `ET_EXEC` 的两档。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InitSlot {
    /// 非 TLS 对象进 rodata 池：字符串槽写池内偏移，事后由 `rodata_string_slots` 回填
    ExecRodata,
    /// TLS 对象进单一 TLS 模板（`resolve()` 的 ET_EXEC 半边把 RIP 引用指到模板里）
    ExecTdata,
}

impl Codegen {
    /// `D739` 唯一一座：**一枚字符串字面量摊进定宽元素数组**。窄元素（`char`）逐字节，
    /// 宽元素（`wchar_t`，实测 gcc 的 `L"ab"` ⇒ 3 枚 4 字节）按元素宽度切块、末块补零。
    fn d739_spread_string(sd: &[u8], elem_size: usize) -> Vec<u8> {
        if elem_size <= 1 {
            return sd.to_vec();
        }
        let mut out = Vec::with_capacity(sd.len());
        for chunk in sd.chunks(elem_size) {
            out.extend_from_slice(chunk);
            for _ in chunk.len()..elem_size {
                out.push(0);
            }
        }
        out
    }

    pub fn gen_global_init_list(
        &mut self,
        ty: &Type,
        inits: &[InitItem],
        rel: Option<(u64, SlotSec)>,
        rodata_slots: bool,
    ) -> Option<Vec<u8>> {
        let mut data = Vec::new();
        match ty {
            Type::Array(elem_ty, array_len) => {
                let elem_size = elem_ty.size();
                for (i, item) in inits.iter().enumerate() {
                    // GNU 范围设计符 [first ... last]: 范围内每个元素写同一值
                    if let InitItem::Designated {
                        designator: Designator::Range(first, last),
                        value,
                    } = item
                    {
                        let (Ok(f), Ok(l)) = (const_eval::eval(first), const_eval::eval(last))
                        else {
                            continue;
                        };
                        let (f, l) = (f as usize, l as usize);
                        if l < f {
                            continue;
                        }
                        let is_float_elem =
                            matches!(&elem_ty.base, Type::Float | Type::Double | Type::LongDouble);
                        let mut k = f;
                        while k <= l {
                            while data.len() < k * elem_size {
                                data.push(0);
                            }
                            let elem_rel = rel.map(|(base, sec)| (base + data.len() as u64, sec));
                            // 复数元素收到复数常量表达式: 按目标分量编码
                            // (eval_const_expr 通用路径对复数只取虚部)
                            let complex_data = match &elem_ty.base {
                                Type::Complex(ci) => Self::complex_init_bytes(value, &ci.base),
                                _ => None,
                            };
                            // 字符串指针元素 (char *arr[] = {"a", "b"}): 不能走
                            // eval_const_expr (字符串会按内容或 0 填充), 单独生成指针槽
                            let elem_data = if let Some(b) = complex_data {
                                b
                            } else if matches!(&elem_ty.base, Type::Ptr(_)) {
                                if let Expr::String { data, .. } =
                                    const_eval::unwrap_string_cast(value)
                                {
                                    self.emit_string_ptr_slot(elem_rel, data, rodata_slots)
                                } else {
                                    self.eval_const_expr(
                                        value,
                                        elem_rel,
                                        elem_size,
                                        is_float_elem,
                                        rodata_slots,
                                    )
                                }
                            } else {
                                self.eval_const_expr(
                                    value,
                                    elem_rel,
                                    elem_size,
                                    is_float_elem,
                                    rodata_slots,
                                )
                            };
                            data.extend_from_slice(&elem_data);
                            k += 1;
                        }
                        continue;
                    }
                    let value = match item {
                        InitItem::Expr(e) => e,
                        InitItem::Designated { designator, value } => {
                            // 链式 designator: resolve_designator 累积偏移
                            match resolve_designator(ty, designator) {
                                Some((off, _, _)) if off == i * elem_size => value,
                                Some((off, _, _)) => {
                                    while data.len() < off {
                                        data.push(0);
                                    }
                                    value
                                },
                                None => continue,
                            }
                        },
                    };
                    if let Expr::InitList {
                        inits: nested,
                        ty: nested_ty,
                        ..
                    }
                    | Expr::CompoundLit {
                        ty: nested_ty,
                        inits: nested,
                        ..
                    } = value
                    {
                        let nested_ty = if matches!(nested_ty, Type::Int) {
                            &elem_ty.base
                        } else {
                            nested_ty
                        };
                        let elem_rel = rel.map(|(base, sec)| (base + data.len() as u64, sec));
                        if let Some(elem_data) =
                            self.gen_global_init_list(nested_ty, nested, elem_rel, rodata_slots)
                        {
                            data.extend_from_slice(&elem_data);
                        }
                    } else {
                        let is_float_elem =
                            matches!(&elem_ty.base, Type::Float | Type::Double | Type::LongDouble);
                        let elem_rel = rel.map(|(base, sec)| (base + data.len() as u64, sec));
                        // 复数元素收到复数常量表达式: 按目标分量编码
                        // (eval_const_expr 通用路径对复数只取虚部)
                        let complex_data = match &elem_ty.base {
                            Type::Complex(ci) => Self::complex_init_bytes(value, &ci.base),
                            _ => None,
                        };
                        // 字符串指针元素 (char *arr[] = {"a", "b"}): 不能走
                        // eval_const_expr (字符串会按内容或 0 填充), 单独生成指针槽
                        let elem_data = if let Some(b) = complex_data {
                            b
                        } else if matches!(&elem_ty.base, Type::Ptr(_)) {
                            if let Expr::String { data, .. } = const_eval::unwrap_string_cast(value)
                            {
                                self.emit_string_ptr_slot(elem_rel, data, rodata_slots)
                            } else {
                                self.eval_const_expr(
                                    value,
                                    elem_rel,
                                    elem_size,
                                    is_float_elem,
                                    rodata_slots,
                                )
                            }
                        } else if inits.len() == 1 && i == 0 {
                            // `D739` 第二格：整枚数组由**一枚**字符串字面量初始化 ⇒ 它摊开成元素本身
                            // （含收尾那一枚 0），不是「一枚元素」。明写边界那一形同样要摊
                            // （`(char[3]){"xy"}` 大小已对、内容仍只一枚 ⇒ 两格独立），余下的位补零由
                            // 下面的 `while data.len() < …` 与调用方做。
                            if let Expr::String { data: sd, .. } = const_eval::unwrap_string_cast(value)
                            {
                                Self::d739_spread_string(sd, elem_size)
                            } else {
                                self.eval_const_expr(
                                    value,
                                    elem_rel,
                                    elem_size,
                                    is_float_elem,
                                    rodata_slots,
                                )
                            }
                        } else {
                            self.eval_const_expr(
                                value,
                                elem_rel,
                                elem_size,
                                is_float_elem,
                                rodata_slots,
                            )
                        };
                        data.extend_from_slice(&elem_data);
                    }
                    while data.len() < (i + 1) * elem_size {
                        data.push(0);
                    }
                }
                // `D739`：初值列没铺满的那几位是**零**，不是节里紧跟着的下一枚对象
                //（实测 gcc `char *a3 = (char[4]){"xy"}; a3[2]='Z'` ⇒ 打出 `xyZ`；
                // 本站旧形打出 `xyZ` 后带残字节 ⇒ 匿名对象的字节数短于它自己声明的大小）。
                if let crate::ast::ArraySize::Const(n) = *array_len {
                    if n > 0 {
                        data.resize(n * elem_size, 0);
                    }
                }
            },
            Type::Struct(_name, fields, _, _) | Type::Union(_name, fields, _, false) => {
                let total_size = ty.size();
                data.resize(total_size, 0);
                let mut field_idx = 0;
                let mut init_idx = 0;
                while init_idx < inits.len() {
                    let item = &inits[init_idx];
                    let (off, sz, value, field_ty, field_info) = match item {
                        InitItem::Expr(e) => {
                            // 跳过匿名位域 ( unnamed bitfield padding )
                            while field_idx < fields.len()
                                && fields[field_idx].name.is_empty()
                                && fields[field_idx].bit_width.is_some()
                            {
                                field_idx += 1;
                            }
                            if field_idx < fields.len() {
                                let f = &fields[field_idx];
                                let info = f.bit_width.map(|bw| (f.bit_offset, bw));
                                field_idx += 1;
                                (f.offset, f.ty.size(), e, Some(f.ty.clone()), info)
                            } else {
                                break; // 多余初始值, 忽略
                            }
                        },
                        InitItem::Designated { designator, value } => {
                            match resolve_designator(ty, designator) {
                                Some((o, s, ft)) => {
                                    // Look up bitfield info for designated field
                                    let bf_info = if let Designator::Field(ref name) = designator {
                                        if let Type::Struct(_, fs, _, _)
                                        | Type::Union(_, fs, _, false) = ty
                                        {
                                            find_field(fs.as_ref(), &name.name).and_then(
                                                |(f, extra)| {
                                                    f.bit_width.map(|bw| {
                                                        (f.bit_offset + (extra as u32) * 8, bw)
                                                    })
                                                },
                                            )
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    (o, s, value, Some(ft), bf_info)
                                },
                                None => {
                                    init_idx += 1;
                                    continue;
                                },
                            }
                        },
                    };
                    let field_rel = rel.map(|(base, sec)| (base + off as u64, sec));
                    let is_float_field =
                        matches!(&field_ty, Some(Type::Float | Type::Double | Type::LongDouble));
                    // 本字段消费的 init item 数 (默认 1)
                    let consumed;
                    // 嵌套初始化列表 ({ { [0 ... N] = v } }): 递归生成字段数据,
                    // 否则 eval_const_expr 会把整个 InitList 当成不支持表达式置零
                    let field_data = match value {
                        Expr::InitList {
                            inits: nested,
                            ty: nested_ty,
                            ..
                        }
                        | Expr::CompoundLit {
                            ty: nested_ty,
                            inits: nested,
                            ..
                        } => {
                            consumed = 1;
                            let nty = if matches!(nested_ty, Type::Int) {
                                field_ty.clone().unwrap_or_else(|| ty.clone())
                            } else {
                                nested_ty.clone()
                            };
                            self.gen_global_init_list(&nty, nested, field_rel, rodata_slots)
                                .unwrap_or_else(|| vec![0; sz])
                        },
                        _ => {
                            // 聚合字段 (数组/struct) 收到标量值: 收集后续标量 init items
                            // 填充聚合元素 (C 允许无括号扁平初始化, 如
                            // struct { char c; int a[2]; } = {'X', 8, 9})
                            // 例外: 字符串初始化聚合字段 (char c[8] = "val") 只消费
                            // 一个 item, 字符串填满数组 (剩余补零), 后续标量属于下一
                            // 字段 (C 标准 6.7.9p14: "abc" 等价于 {'a','b','c','\0'})
                            let is_aggregate = matches!(
                                &field_ty,
                                Some(
                                    Type::Array(..)
                                        | Type::Struct(..)
                                        | Type::Union(..)
                                        | Type::Vector(..)
                                )
                            );
                            if is_aggregate
                                && matches!(item, InitItem::Expr(_))
                                && !matches!(value, Expr::String { .. })
                            {
                                let mut sub_inits: Vec<InitItem> =
                                    vec![InitItem::Expr(value.clone())];
                                let mut k = init_idx + 1;
                                // 计算该聚合字段剩余字节数 (第一个标量已占一个元素大小)
                                let remaining = match &field_ty {
                                    Some(Type::Array(elem_ty, ArraySize::Const(n))) => {
                                        elem_ty.size() * n - elem_ty.size()
                                    },
                                    _ => field_ty.as_ref().map_or(0, |t| t.size() - sz),
                                };
                                // 对于数组: 每个标量占 elem_size 字节
                                if let Some(Type::Array(elem_ty, _)) = &field_ty {
                                    let es = elem_ty.size();
                                    let max_extra = remaining.checked_div(es).unwrap_or(0);
                                    let mut extra = 0usize;
                                    while extra < max_extra && k < inits.len() {
                                        if let InitItem::Expr(e) = &inits[k] {
                                            sub_inits.push(InitItem::Expr(e.clone()));
                                            extra += 1;
                                            k += 1;
                                        } else {
                                            break;
                                        }
                                    }
                                } else {
                                    // struct/union 嵌套: 只消费 1 个
                                }
                                consumed = k - init_idx;
                                let sub_ty = field_ty.clone().unwrap();
                                self.gen_global_init_list(
                                    &sub_ty,
                                    &sub_inits,
                                    field_rel,
                                    rodata_slots,
                                )
                                .unwrap_or_else(|| vec![0; sz])
                            } else {
                                consumed = 1;
                                // 复数字段收到复数常量表达式: 按目标分量编码
                                // (eval_const_expr 通用路径对复数只取虚部)
                                let complex_data = match &field_ty {
                                    Some(Type::Complex(ci)) => {
                                        Self::complex_init_bytes(value, &ci.base)
                                    },
                                    _ => None,
                                };
                                if let Some(b) = complex_data {
                                    b
                                } else if matches!(&field_ty, Some(Type::Ptr(_))) {
                                    if let Expr::String { data, .. } =
                                        const_eval::unwrap_string_cast(value)
                                    {
                                        self.emit_string_ptr_slot(field_rel, data, rodata_slots)
                                    } else {
                                        self.eval_const_expr(
                                            value,
                                            field_rel,
                                            sz,
                                            is_float_field,
                                            rodata_slots,
                                        )
                                    }
                                } else {
                                    self.eval_const_expr(
                                        value,
                                        field_rel,
                                        sz,
                                        is_float_field,
                                        rodata_slots,
                                    )
                                }
                            }
                        },
                    };
                    init_idx += consumed;
                    // 位域字段: 将值打包到正确的位位置
                    if let Some((bit_off, bit_w)) = field_info {
                        if bit_w <= 64 {
                            // 将 field_data 解释为整数
                            let mut val: u64 = 0;
                            for (j, &b) in field_data.iter().enumerate() {
                                if j < 8 {
                                    val |= (b as u64) << (j * 8);
                                }
                            }
                            // 掩码到 bit_w 位
                            let mask = if bit_w >= 64 { u64::MAX } else { (1u64 << bit_w) - 1 };
                            val &= mask;
                            // 写入 data: off 是存储单元字节偏移, bit_off 是单元内位偏移
                            let byte_off = off + (bit_off / 8) as usize;
                            let bit_shift = bit_off % 8;
                            let shifted = val << bit_shift;
                            let bytes = shifted.to_le_bytes();
                            let write_len = (bit_shift + bit_w).div_ceil(8) as usize;
                            for (j, &b) in bytes[..write_len.min(8)].iter().enumerate() {
                                if byte_off + j < data.len() {
                                    data[byte_off + j] |= b;
                                }
                            }
                            continue;
                        }
                    }
                    for (j, &b) in field_data.iter().enumerate() {
                        // 柔性数组字段: 扩展 data 缓冲区以容纳数据
                        if off + j >= data.len() {
                            data.resize(off + j + 1, 0);
                        }
                        data[off + j] = b;
                    }
                }
            },
            Type::Vector(elem_ty, n) => {
                let elem_size = elem_ty.size();
                data.resize(elem_size * n, 0);
                for (i, item) in inits.iter().enumerate() {
                    if i >= *n {
                        break;
                    }
                    let value = match item {
                        InitItem::Expr(e) => e,
                        _ => continue,
                    };
                    let is_float_elem =
                        matches!(&elem_ty.base, Type::Float | Type::Double | Type::LongDouble);
                    let elem_rel = rel.map(|(base, sec)| (base + (i * elem_size) as u64, sec));
                    // 复数元素收到复数常量表达式: 按目标分量编码
                    // (eval_const_expr 通用路径对复数只取虚部)
                    let complex_data = match &elem_ty.base {
                        Type::Complex(ci) => Self::complex_init_bytes(value, &ci.base),
                        _ => None,
                    };
                    // 字符串指针元素 (向量元素为指针时): 生成指针槽
                    let elem_data = if let Some(b) = complex_data {
                        b
                    } else if matches!(&elem_ty.base, Type::Ptr(_)) {
                        if let Expr::String { data, .. } = const_eval::unwrap_string_cast(value) {
                            self.emit_string_ptr_slot(elem_rel, data, rodata_slots)
                        } else {
                            self.eval_const_expr(
                                value,
                                elem_rel,
                                elem_size,
                                is_float_elem,
                                rodata_slots,
                            )
                        }
                    } else {
                        self.eval_const_expr(
                            value,
                            elem_rel,
                            elem_size,
                            is_float_elem,
                            rodata_slots,
                        )
                    };
                    let off = i * elem_size;
                    for (j, &b) in elem_data.iter().enumerate() {
                        if off + j < data.len() {
                            data[off + j] = b;
                        }
                    }
                }
            },
            Type::Complex(ref inner) => {
                // 复数类型初始化: 分别处理实部和虚部
                let inner_size = inner.size();
                let total_size = inner_size * 2;
                data.resize(total_size, 0);
                let is_float_inner =
                    matches!(inner.base, Type::Float | Type::Double | Type::LongDouble);

                // 收集实部和虚部的初始化表达式
                let mut real_expr = None;
                let mut imag_expr = None;

                for (i, item) in inits.iter().enumerate() {
                    if let InitItem::Expr(e) = item {
                        if i == 0 {
                            real_expr = Some(e);
                        } else if i == 1 {
                            imag_expr = Some(e);
                            break;
                        }
                    }
                }

                // 单个复数常量表达式 ({1+2i} / {2i}): 拆解实虚部按目标
                // 分量编码。不能当实部标量求值 (eval_full 对复数只返回
                // 虚部, 会把整个复数当实部写入)
                if imag_expr.is_none() {
                    if let Some(e0) = real_expr {
                        if matches!(e0.ty(), Type::Complex(_) | Type::Imaginary(_)) {
                            if let Some(bytes) = Self::complex_init_bytes(e0, &inner.base) {
                                if bytes.len() <= total_size {
                                    data[..bytes.len()].copy_from_slice(&bytes);
                                    return Some(data);
                                }
                            }
                        }
                    }
                }

                // 处理实部
                if let Some(real_e) = real_expr {
                    let real_data =
                        self.eval_const_expr(real_e, rel, inner_size, is_float_inner, rodata_slots);
                    for (j, &b) in real_data.iter().enumerate() {
                        if j < inner_size {
                            data[j] = b;
                        }
                    }
                }

                // 处理虚部
                if let Some(imag_e) = imag_expr {
                    let imag_rel = rel.map(|(base, sec)| (base + inner_size as u64, sec));
                    let imag_data = self.eval_const_expr(
                        imag_e,
                        imag_rel,
                        inner_size,
                        is_float_inner,
                        rodata_slots,
                    );
                    for (j, &b) in imag_data.iter().enumerate() {
                        if inner_size + j < total_size {
                            data[inner_size + j] = b;
                        }
                    }
                }
            },
            _ => {
                if let Some(InitItem::Expr(e)) = inits.first() {
                    let is_float_ty = matches!(ty, Type::Float | Type::Double | Type::LongDouble);
                    if matches!(ty, Type::Ptr(_)) {
                        if let Expr::String { data, .. } = const_eval::unwrap_string_cast(e) {
                            return Some(self.emit_string_ptr_slot(rel, data, rodata_slots));
                        }
                    }
                    data = self.eval_const_expr(e, rel, ty.size(), is_float_ty, rodata_slots);
                }
            },
        }
        if data.is_empty() {
            None
        } else {
            Some(data)
        }
    }

    /// `ET_EXEC`（自联）那一档的全局对象初值字节：地址一律按 `entry + offset` 算成**绝对虚地址**
    /// 写死 —— 那一档成立，交真 `ld` 那一档不成立（🔴 `D822` 的读数：同一套算子铺进 `.tdata`
    /// 就是坏产物）。relocatable 的 TLS 槽因此不叫这座，叫下面那座。
    pub fn eval_global_init(
        &mut self,
        v: &crate::ast::VarDecl,
        sz: usize,
        slot: InitSlot,
    ) -> Option<Vec<u8>> {
        let init = v.init.as_ref()?;
        // 静态地址常量统一拦截 (含 cast 包裹与指针算术基址):
        // globals 中的符号按 data 偏移直算虚地址。
        if let Some((name, addend)) = Self::static_addr_parts(init) {
            if let Some(g) = self.globals_raw.get(&name) {
                let vaddr = self.entry + g.offset + addend as u64;
                return Some(vaddr.to_le_bytes().to_vec());
            }
        }
        let is_float = matches!(v.ty, Type::Float | Type::Double | Type::LongDouble);
        match init {
            Expr::String { data, .. } => {
                // 指针类型 (char *s = "hello"): 字符串字面量应存字符串地址,
                // 而非字符串内容 (13 字节 > 8 字节指针槽, 会污染布局)。
                // ET_EXEC 路径在 compile_exec 中单独处理 (rodata 池 + resolve
                // 修补绝对地址); 此处返回 None 让调用方零初始化兜底。
                if matches!(&v.ty, Type::Ptr(_)) {
                    None
                } else {
                    Some(data.clone())
                }
            },
            Expr::InitList { inits, .. } => {
                let rodata_slots = matches!(slot, InitSlot::ExecRodata);
                let base = if rodata_slots {
                    self.rodata.len()
                } else {
                    self.tdata_section.len()
                } as u64;
                self.gen_global_init_list(
                    &v.ty,
                    inits,
                    Some((base, SlotSec::Data)),
                    rodata_slots,
                )
            },
            Expr::AddrOf { e, .. } => {
                // 1. 首先尝试命名全局变量 + 偏移 (如 &a[3], &s.field)
                if let Some((base_name, byte_off)) =
                    Self::eval_global_lvalue_offset(e, &self.globals_raw)
                {
                    if let Some(g) = self.globals_raw.get(&base_name) {
                        let vaddr = self.entry + g.offset + byte_off as u64;
                        return Some(vaddr.to_le_bytes().to_vec());
                    } else {
                        return Some(vec![0u8; 8]);
                    }
                }
                // 2. Compound literal 取地址: 发射为匿名静态对象
                // (&(struct B){...} 是合法的 C99 文件地址常量)
                // `D738`：登记由物化那一座自己完成（节、偏移、可写标记同处算出）；
                // 这里再 insert 一份等于第二个读者自记同一枚事实 —— 腿 L4 量过：删掉它
                // 值尺与两本尺都无变化 ⇒ 不留。
                if let Some((_, vaddr)) = self.materialize_compound_literal(e) {
                    return Some(vaddr.to_le_bytes().to_vec());
                }
                None
            },
            // 整数/浮点常量: 统一走 eval_full, 浮点目标转位模式
            _ => Self::global_init_bytes(init, sz, is_float, &v.ty),
        }
    }

    /// `D822` 唯一一座：relocatable 那一档的 `.tdata` 槽 —— 字节与「这枚槽要哪一条重定位」一起交。
    /// 编码本身一座都不新写：字符串指针槽叫 `emit_string_ptr_slot`、初始化列叫
    /// `gen_global_init_list`、标量叫 `global_init_bytes`、地址那一圈叫 `eval_const_expr` ——
    /// 全是 `.data` 那一圈已经在叫的同一批座。本站只把 `rel` 的第二格换成 `SlotSec::Tdata`，
    /// 于是那批座登记下来的条目落进 `.rela.tdata` 而不是 `.rela.data`：
    /// 实测修前 `.rela.data@0:R_X86_64_64:.rodata` 这一条要么被 `ld.bfd` 拒
    /// （`bad reloc offset (0 > 0x4) for section '.data'` ⇒ 驱动期 `E0202`），
    /// 要么落在**活的 `.data` 对象**上（`int d[4] = {1,2,3,4};` 被改写成 `4202504 0 3 4`）
    /// —— 而 `.tdata` 里那一枚指针始终是零，跑时 `139`。
    pub fn d822_tdata_slot_bytes(
        &mut self,
        ty: &crate::ast::Type,
        init: &crate::ast::Expr,
        sz: usize,
    ) -> Option<Vec<u8>> {
        // `D824`：这一座从前按 `&VarDecl` 说话 ⇒ 块作用域的 `static`（读物在
        // `crate::static_locals::StaticLocalInfo`，那里没有 `VarDecl`）叫不到它。
        // 改成只按这座**真正读的两样**（类型与初值）说话；文件作用域那一位读者递 `v.ty`/`v.init`。
        // 调用前 `.tdata` 已按本枚的宽度补过对齐 ⇒ 此刻的节长就是本枚槽的起点
        // （与 🟢 `D821` 的 `offset` 同一格，两处都读 `tdata_section.len()`）。
        let rel = Some((self.tdata_section.len() as u64, SlotSec::Tdata));
        let is_float = matches!(ty, Type::Float | Type::Double | Type::LongDouble);
        if let Expr::String { data, .. } = const_eval::unwrap_string_cast(init) {
            // 指针槽要的是字符串的地址；数组槽要的是**内容字节**（腿 L7 量过：少了这一臂，
            // `_Thread_local char buf[] = "xy";` 的三字节铺成 `00 00 00` —— 标量那座对字符串
            // 交回 fold 出的 0，不交内容）。判据与上面 `eval_global_init` 的字符串臂同一格。
            if matches!(ty, Type::Ptr(_)) {
                return Some(self.emit_string_ptr_slot(rel, data, false));
            }
            return Some(data.clone());
        }
        if let Expr::InitList { inits, .. } = init {
            return self.gen_global_init_list(ty, inits, rel, false);
        }
        if let Some(bytes) = Self::global_init_bytes(init, sz, is_float, ty) {
            return Some(bytes);
        }
        // 剩下那一圈是「链接期才知道的地址」（`&g` / `&arr[i]` / 函数名 / cast 包裹 / `&&label`）：
        // 只有指针与函数槽装得下它，编码器就是 `.data` 那一圈用的那一份。
        // 非指针槽里的名字位（`int x = g;`）不是地址常量 —— 那一问属 🔴 `D742` 的户头，
        // 本站不替它答：交回 `None` 由调用方补零，与修前同面。
        if matches!(ty, Type::Ptr(_) | Type::Func(..)) {
            return Some(self.eval_const_expr(init, rel, sz, is_float, false));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Decl;
    use crate::cli::{Abi, Arch, Os, TargetTriple};
    use crate::codegen::x86_64::{SlotSec, TDATA_SEC_IDX};
    use crate::diagnostics::Severity;
    use crate::parser::{ParseOptions, parse_with_opts};
    use crate::target::Target;

    fn x86() -> Codegen {
        Codegen::new(Target::resolve(&TargetTriple {
            arch: Arch::X86_64,
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
        }))
    }

    /// 逐形解析：交回名字为 `want` 的那一枚**对象声明**（本站的判据都在 declarator 这一格）
    fn var_of(src: &str, want: &str) -> crate::ast::VarDecl {
        let (prog, diags) = parse_with_opts(src.as_bytes(), "t.c", ParseOptions::default());
        let errs: Vec<_> = diags
            .iter()
            .filter(|d| d.sev == Severity::Error)
            .map(|d| (d.code, d.msg.clone()))
            .collect();
        assert!(errs.is_empty(), "{want}: 解析交错 {errs:?}");
        for d in prog.decls {
            if let Decl::Var(v) = d {
                if v.name.name == want {
                    return v;
                }
            }
        }
        panic!("{want}: 源里没找到这一枚对象");
    }

    /// 槽起点不必是 0：先按 `pad` 撑节，再叫座 ⇒ 读回的偏移应带 `pad`（实测腿 L3 的偏移格）
    fn encode(src: &str, name: &str, sz: usize, pad: usize) -> (Codegen, Option<Vec<u8>>) {
        let v = var_of(src, name);
        let mut cg = x86();
        cg.relocatable = true;
        cg.tdata_section.resize(pad, 0);
        let bytes = v.init.as_ref().and_then(|init| cg.d822_tdata_slot_bytes(&v.ty, init, sz));
        (cg, bytes)
    }

    /// 本站登记的条目：**只**问落点与形状，符号名交回给读数（gcc 用节符号、本站用对象符号，
    /// 两种都合法 ⇒ 判据不能写成「名字必须相同」，实测 A13 那一形照出这一点）
    fn tdata_entries(cg: &Codegen) -> Vec<(u64, u32, i64)> {
        let mut out: Vec<(u64, u32, i64)> = cg
            .pending_data64_rels
            .iter()
            .filter(|(_, _, sec, _, _)| *sec == SlotSec::Tdata)
            .map(|(off, _, _, ty, add)| (*off, *ty, *add))
            .collect();
        out.extend(
            cg.pending_data_rodata_rels
                .iter()
                .filter(|(_, _, sec)| *sec == SlotSec::Tdata)
                .map(|(off, str_off, _)| (*off, crate::codegen::shared::elf::R_X86_64_64, *str_off as i64)),
        );
        out.sort();
        out
    }

    #[test]
    fn d822_string_pointer_slot_records_a_reloc_instead_of_zeroes() {
        let (cg, bytes) = encode("_Thread_local char *s = \"hi\";", "s", 8, 0);
        assert_eq!(bytes.as_deref(), Some([0u8; 8].as_slice()), "指针槽的字节是占位，值由链接期填");
        assert_eq!(
            tdata_entries(&cg),
            vec![(0, crate::codegen::shared::elf::R_X86_64_64, 0)],
            "字符串指针槽该登记一条 `.tdata` 里的条目"
        );
        assert!(
            cg.pending_data64_rels.iter().all(|(_, _, s, _, _)| *s != SlotSec::Data)
                && cg.pending_data_rodata_rels.iter().all(|(_, _, s)| *s != SlotSec::Data),
            "本站不许同时把条目记到 `.rela.data`（那是别人的节 —— 腿 L1 量过这一格）"
        );
        // 字符串本体进 `.rodata`（池），`.tdata` 里只留偏移这一枚 addend
        let pool: Vec<u8> = cg.rodata.iter().take(3).copied().collect();
        assert_eq!(pool, b"hi\0".to_vec(), "字符串该进 rodata 池");
    }

    #[test]
    fn d822_array_slot_keeps_the_content_bytes_not_an_address() {
        // 腿 L4 量的正是这一臂：少了它，`char buf[] = "ab"` 铺成 `00 00 00`（值尺当场照出）
        let (cg, bytes) = encode("_Thread_local char buf[] = \"ab\";", "buf", 3, 0);
        assert_eq!(bytes.as_deref(), Some(&b"ab\0"[..]), "数组槽要的是内容字节");
        assert!(tdata_entries(&cg).is_empty(), "内容字节不需要重定位");
    }

    #[test]
    fn d822_address_slots_record_symbol_and_addend_at_their_own_offset() {
        let (cg, bytes) = encode("int g = 1; _Thread_local int *p = &g;", "p", 8, 16);
        assert_eq!(bytes.as_deref(), Some([0u8; 8].as_slice()));
        assert_eq!(
            tdata_entries(&cg),
            vec![(16, crate::codegen::shared::elf::R_X86_64_64, 0)],
            "槽起点该读 `.tdata` 的节长（本站与 gcc 的 TLS 铺法不同档 ⇒ 偏移按自己的节算）"
        );
        let (cg2, _) = encode("int ga[4]; _Thread_local int *p = &ga[2];", "p", 8, 0);
        assert_eq!(
            tdata_entries(&cg2),
            vec![(0, crate::codegen::shared::elf::R_X86_64_64, 8)],
            "`&ga[2]` 的 addend 该是 8（元素宽度乘下标）"
        );
    }

    #[test]
    fn d822_function_pointer_slot_records_a_reloc() {
        let (cg, _) = encode("void f(void); _Thread_local void (*fp)(void) = f;", "fp", 8, 0);
        assert_eq!(
            tdata_entries(&cg),
            vec![(0, crate::codegen::shared::elf::R_X86_64_64, 0)],
            "函数名那一格也要一条条目 —— 修前本站连这句都不发"
        );
    }

    #[test]
    fn d822_aggregate_members_each_record_their_own_entry() {
        let src = "struct S { char *s; int n; };\n_Thread_local struct S v = { \"hi\", 7 };";
        let (cg, bytes) = encode(src, "v", 16, 0);
        let b = bytes.expect("聚合体初值该交出字节（🟢 D821 的那一半）");
        assert_eq!(b.len(), 16, "整枚槽都要铺满，缺的部分补零");
        assert_eq!(b[8..12], [7, 0, 0, 0], "成员 `n` 的字节");
        assert_eq!(
            tdata_entries(&cg),
            vec![(0, crate::codegen::shared::elf::R_X86_64_64, 0)],
            "成员里的指针槽登记在**元素**的偏移上，不是整枚对象的起点"
        );
    }

    #[test]
    fn d822_scalar_slots_stay_pure_bytes() {
        let (cg, bytes) = encode("_Thread_local int k = 5;", "k", 4, 0);
        assert_eq!(bytes.as_deref(), Some([5u8, 0, 0, 0].as_slice()));
        assert!(tdata_entries(&cg).is_empty());
        let (_, bytes) = encode("_Thread_local double d = 1.5;", "d", 8, 0);
        assert_eq!(
            bytes.as_deref(),
            Some(1.5f64.to_le_bytes().as_slice()),
            "浮点目标取位模式（🟢 D821 并账时量的同一格）"
        );
    }

    #[test]
    fn d822_leaves_d742s_question_to_d742() {
        // 非初值常量那一问属 🔴 D742：本站不许顺手替它答 ⇒ 交回 None、一条条目都不登记
        let (cg, bytes) = encode("int g; _Thread_local int x = g;", "x", 4, 0);
        assert_eq!(bytes, None, "名字位落在非指针槽里不是地址常量");
        assert!(tdata_entries(&cg).is_empty(), "不许为它发一条指向 `g` 的条目");
    }

    #[test]
    fn d822_one_seat_and_the_slot_target_is_a_type_not_a_magic_number() {
        // 本座只问**代码**：测试模块自己写的针（`src.matches("…")` 里的那些字面）不算一份抄本
        let src = include_str!("init_list.rs")
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap();
        assert_eq!(
            src.matches("pub fn d822_tdata_slot_bytes(").count(),
            1,
            "本站一座（编码全落回已有的三座：标量/初始化列/地址）"
        );
        assert_eq!(
            src.matches("Self::global_init_bytes").count(),
            2,
            "标量那座仍只被 ET_EXEC 与本座各叫一次 —— 不许多出一份抄本"
        );
        let body = &src[src.find("fn d822_tdata_slot_bytes").unwrap()..];
        let body = &body[..body.find("\n    }\n}").unwrap_or(body.len())];
        for fact in ["emit_string_ptr_slot", "gen_global_init_list", "eval_const_expr"] {
            assert_eq!(body.matches(fact).count(), 1, "{fact}: 本站只叫一次");
        }
        assert_eq!(body.matches("SlotSec::Tdata").count(), 1, "落点只在这一格写死一次");
        assert_eq!(
            src.matches("use_rodata: bool").count(),
            0,
            "`use_rodata` 那枚 bool 参数该被 `InitSlot` 取代（两档 ET_EXEC；relocatable 另有一座）"
        );
        // `SlotSec` 的四臂各有归属：`.data` / `.tdata` / 独立节 / `.rodata`（最后一臂无构造者，⚪）
        let res = include_str!("resolve.rs");
        for arm in ["SlotSec::Data =>", "SlotSec::Tdata =>", "SlotSec::Extra(", "SlotSec::Rodata =>"] {
            assert!(res.contains(arm), "resolve 缺 {arm} 那一臂");
        }
        assert_eq!(res.matches("SlotSec::Tdata => tdata_relas.push(relocation),").count(), 2, "两座队列各有一条 .tdata 臂");
        assert!(res.contains("target_sec_index: crate::codegen::x86_64::TDATA_SEC_IDX"));
        assert_eq!(TDATA_SEC_IDX, 5, "`.tdata` 在 relocatable 布局里是第 5 节（shared/elf.rs 的索引表）");
        assert!(
            !include_str!("../emit/expr/utils.rs").contains("usize::MAX"),
            "旧写法那枚 `Some(usize::MAX)` 魔数该换成 `SlotSec::Rodata`"
        );
        // ET_EXEC 的两座读者不许跟着改：relocatable 的 TLS 分支只叫本站这一座
        let cg = include_str!("../codegen.rs");
        assert_eq!(cg.matches("Self::eval_global_init(self, v, sz, InitSlot::").count(), 2, "ET_EXEC 仍两处叫那座");
        assert_eq!(
            cg.matches("Self::d822_tdata_slot_bytes(self, &v.ty, init, sz)").count(),
            1,
            "relocatable 的 TLS 分支在文件作用域那一圈只一处"
        );
        // `D824` 之后这座的第二位读者在块作用域那一圈（`elf/static_locals.rs`），整座仍只一份
        let sl = include_str!("static_locals.rs");
        assert_eq!(
            sl.matches(".and_then(|init| self.d822_tdata_slot_bytes(&info.ty, init, sz))").count(),
            1,
            "D824: 块作用域那一圈也只叫这一座，不许另写一份 `.tdata` 的字节编码"
        );
    }
}
