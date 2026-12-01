// src/codegen/x86_64/elf/init_list.rs
// Global initialization list generation for static variables.

use crate::ast::{ArraySize, Designator, Expr, InitItem, Type};
use crate::codegen::shared::elf::R_X86_64_PC32;
use crate::codegen::x86_64::emit::expr::aggregate::{designator_bitfield, resolve_designator};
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
    /// `D739`：**一枚字符串字面量摊进定宽元素数组**的字节归一化。窄元素（`char`）
    /// 逐字节；宽元素（`wchar_t`，实测 gcc 的 `L"ab"` ⇒ 3 枚 4 字节）按元素宽度
    /// 切块、末块补零。唯一调用点是数组分支的字符串摊开臂 —— 与 `encode_array_elem`
    /// 里「元素自身是字符数组」那一臂互补，不该把两种写法并成一条。
    fn d739_spread_string(sd: &[u8], elem_size: usize) -> Vec<u8> {
        if elem_size <= 1 {
            return sd.to_vec();
        }
        let mut out = Vec::with_capacity(sd.len());
        for chunk in sd.chunks(elem_size) {
            out.extend_from_slice(chunk);
            out.resize(out.len() + elem_size - chunk.len(), 0);
        }
        out
    }

    /// 数组**单个元素**的初始化器 → 该元素的字节编码（单一真源）。
    ///
    /// 两个调用者必须走同一条路：普通元素项，和 GNU 范围设计符
    /// `[f ... l] = v` 展开出的每个 k。范围分支曾经自己内联了一份「只认标量」
    /// 编码，于是 `[0 ... 1023] = { .first = NULLS_MARKER(0) }`（内核
    /// `kernel/ucount.c` 的 `ucounts_hashtable`）被 `eval_const_expr` 当成
    /// 不支持的表达式写成了全 0：空链表的 NULLS 哨兵（`1`）退化成 NULL，
    /// `hlist_nulls_for_each_entry_rcu` 把 NULL 当节点，`iter->uid` 读 +0x18
    /// 当场 #PF。
    fn encode_array_elem(
        &mut self,
        elem_ty: &Type,
        value: &Expr,
        elem_rel: Option<(u64, SlotSec)>,
        elem_size: usize,
        rodata_slots: bool,
    ) -> Option<Vec<u8>> {
        // 带花括号的聚合元素（`{ .first = 1 }` / `(T){…}`）必须递归生成；
        // 判据与数组分支顶部的 is_braced_init 同源，否则复合字面量元素会被
        // 当成标量平铺（同一条口径）。
        //
        // 例外：**指针元素**收到聚合型字面量是 C11 6.3.2.1p3 的退化取地址
        // （`ptr_decay_literal`），必须落到 `eval_const_expr` 的物化+重定位路径；
        // 当成嵌套列表会把内容铺进指针槽（kbuild23 的 `CMDS()` 表）。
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
            if !Self::ptr_decay_literal(elem_ty, value) {
                let nty = if matches!(nested_ty, Type::Int) {
                    elem_ty.clone()
                } else {
                    nested_ty.clone()
                };
                let mut bytes = self.gen_global_init_list(&nty, nested, elem_rel, rodata_slots)?;
                bytes.resize(elem_size, 0);
                return Some(bytes);
            }
        }
        // C11 6.7.9p14: 字符串字面量初始化 char 数组元素（二维数组的一行，
        // 如 char w[][6] = {"hello","world"}）——整个字符串填入该元素，
        // 尾部补零到 elem_size。不能走 eval_const_expr，否则字符串会被
        // 当标量只取首字节（实测将两行错写为 "hw"）。
        if Self::is_char_array(elem_ty) {
            if let Expr::String { data, .. } = value {
                let mut row = vec![0u8; elem_size];
                let n = data.len().min(elem_size);
                row[..n].copy_from_slice(&data[..n]);
                return Some(row);
            }
        }
        // 复数元素收到复数常量表达式: 按目标分量编码
        // (eval_const_expr 通用路径对复数只取虚部)
        if let Type::Complex(ci) = elem_ty {
            if let Some(b) = Self::complex_init_bytes(value, &ci.base) {
                return Some(b);
            }
        }
        // 字符串指针元素 (char *arr[] = {"a", "b"}): 不能走
        // eval_const_expr (字符串会按内容或 0 填充), 单独生成指针槽
        if matches!(elem_ty, Type::Ptr(_)) {
            if let Expr::String { data, .. } = const_eval::unwrap_string_cast(value) {
                return Some(self.emit_string_ptr_slot(elem_rel, data, rodata_slots));
            }
        }
        Some(self.eval_const_expr(value, elem_rel, elem_size, elem_ty, rodata_slots))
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
                // C11 6.7.9p14 brace elision: 元素类型本身是聚合体 (嵌套数组/结构/
                // 联合) 但初始值未用花括号包裹时, 把扁平标量分组到子聚合中, 例如
                // int a[8][6] = {14 个标量} → 每行 6 个分一组。否则每个标量会被
                // 当成一整行 (elem_size 字节) 错铺 (pr58626.c 全局数组全零)。
                // 与局部初始化路径 gen_init_list_at 的 group_for_brace_elision 保持一致。

                let effective_inits = if matches!(
                    &elem_ty.base,
                    Type::Array(_, _) | Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _)
                ) {
                    // 判断是否需要 brace elision: 存在「扁平标量」时才分组。但一个
                    // `Expr::String` 直接初始化 char 数组元素时是**整行**初始化
                    // (C11 6.7.9p14: "abc" 等价 {'a','b','c','\0'}), 不是标量——若把它
                    // 计入触发条件, `char w[][6] = {"hello","world"}` 会被按 sub_count=6
                    // 把两个字符串挤进第 0 行, 再各按标量只写首字节 (得 "hw")。
                    // 同理 `(T){…}` 复合字面量也自带花括号 (判据单一真源 is_braced_init);
                    // 旧判据只认 `Expr::InitList`, 内核 `static_calls_table` 的
                    // `(struct lsm_static_call){…}` 元素因此被平铺写坏 ()。
                    let needs_elision = inits.iter().any(|item| {
                        matches!(item, InitItem::Expr(e)
                            if !Self::is_braced_init(e)
                                && !(Self::is_char_array(&elem_ty.base)
                                    && matches!(e, Expr::String { .. })))
                    });
                    if needs_elision {
                        Self::group_for_brace_elision(&elem_ty.base, inits)
                    } else {
                        inits.to_vec()
                    }
                } else {
                    inits.to_vec()
                };
                let inits = &effective_inits;
                // GNU 范围设计符的**链式**形式 `[f ... l].field = v` 等价于对
                // k∈[f,l] 依次写 `[k].field = v`。顶层 `[f ... l] = v` 由下面的
                // Range 早退分支处理；链式形式此前交给 resolve_designator，而
                // Range 在那里固定返回 None ⇒ 整项被静默跳过，目标槽位停在 0。
                // 展开成显式 Index 项后，它们走通用的指定符路径（含位域、链式
                // 子成员、乱序回写），不再需要第二套编码。
                let expanded;
                let inits = if inits.iter().any(|it| {
                    matches!(
                        it,
                        InitItem::Designated { designator, .. }
                            if matches!(designator.as_ref(), Designator::Chain(ch) if matches!(ch.first(), Some(Designator::Range(_, _))))
                    )
                }) {
                    let mut out: Vec<InitItem> = Vec::with_capacity(inits.len());
                    for it in inits {
                        let InitItem::Designated { designator, value } = it
                        else {
                            out.push(it.clone());
                            continue;
                        };
                        let Designator::Chain(ch) = &**designator
                        else {
                            out.push(it.clone());
                            continue;
                        };
                        let Some(Designator::Range(first, last)) = ch.first() else {
                            out.push(it.clone());
                            continue;
                        };
                        let (Ok(f), Ok(l)) = (const_eval::eval(first), const_eval::eval(last))
                        else {
                            out.push(it.clone());
                            continue;
                        };
                        let (f, l) = (f.max(0) as usize, l.max(0) as usize);
                        if l < f {
                            continue;
                        }
                        for k in f..=l {
                            let mut sub = ch.clone();
                            sub[0] = Designator::Index(Expr::Int {
                                v: k as i128,
                                span: crate::diagnostics::Span::point("<init>", 0, 0),
                                ty: Type::Int,
                            });
                            out.push(InitItem::Designated {
                                designator: Box::new(Designator::Chain(sub)),
                                value: value.clone(),
                            });
                        }
                    }
                    expanded = out;
                    &expanded[..]
                } else {
                    inits
                };
                for (i, item) in inits.iter().enumerate() {
                    // GNU 范围设计符 [first ... last]: 范围内每个元素写同一值
                    if let InitItem::Designated { designator, value } = item {
                        if let Designator::Range(first, last) = &**designator {
                            let (Ok(f), Ok(l)) = (const_eval::eval(first), const_eval::eval(last))
                            else {
                                continue;
                            };
                            let (f, l) = (f as usize, l as usize);
                            if l < f {
                                continue;
                            }
                            let mut k = f;
                            while k <= l {
                                while data.len() < k * elem_size {
                                    data.push(0);
                                }
                                let elem_rel =
                                    rel.map(|(base, sec)| (base + data.len() as u64, sec));
                                // 元素值编码走与普通元素同一个入口：范围设计符只是
                                // 「同一个值写到多个下标」，不该有自己的一套编码
                                // （内联标量编码把聚合值写成全 0）。
                                let Some(elem_data) = self.encode_array_elem(
                                    &elem_ty.base,
                                    value,
                                    elem_rel,
                                    elem_size,
                                    rodata_slots,
                                ) else {
                                    break;
                                };
                                data.extend_from_slice(&elem_data);
                                // 编码短于元素宽度时补齐，否则下一个 k 的起点错位
                                if data.len() < (k + 1) * elem_size {
                                    data.resize((k + 1) * elem_size, 0);
                                }
                                k += 1;
                            }
                            continue;
                        }
                    }
                    // 目标字节偏移: 仅 designated 项有; 元素字节按它写 (而非无脑
                    // append), 以支持乱序/前跳后又回退的设计符 (pr69714:
                    // ...[2],[12],[3],[4],[5] —— 旧代码遇 off<data.len() 时会把
                    // 值追加到末尾, 指定槽位停留在 0)。
                    let mut target_off: Option<usize> = None;
                    let value = match item {
                        InitItem::Expr(e) => e,
                        InitItem::Designated { designator, value } => {
                            // 链式 designator: resolve_designator 累积偏移
                            match resolve_designator(ty, designator) {
                                Some((off, _, _)) => {
                                    target_off = Some(off);
                                    value
                                },
                                None => continue,
                            }
                        },
                    };
                    let write_base = target_off.unwrap_or(data.len());
                    let elem_rel = rel.map(|(base, sec)| (base + write_base as u64, sec));
                    // C11 6.7.9p14：一维字符数组的花括号字符串初始化
                    // （`char a[] = { "hello" };`）等价于逐个字符铺开 —— 字符串
                    // 从当前位置起**横跨连续元素**。`encode_array_elem` 只在元素本身
                    // 是字符数组（二维数组的一行）时按整行处理；标量元素走到那里会
                    // 退化成「只取首字节」（内核 fs/coredump.c 的 `core_modes[]`
                    // 因此只剩首字符，sysctl 报 `No maxlen`）。
                    if target_off.is_none() {
                        if let (Expr::String { data: bytes, .. }, true) = (
                            value,
                            matches!(
                                &elem_ty.base,
                                Type::Char
                                    | Type::SChar
                                    | Type::UChar
                                    | Type::Char8
                                    | Type::Char16
                                    | Type::Char32
                                    | Type::Short
                                    | Type::UShort
                                    | Type::Int
                                    | Type::UInt
                            ),
                        ) {
                            while data.len() < write_base {
                                data.push(0);
                            }
                            // `D739`：字符串按 C11 6.7.9p14 从当前位置起**横跨连续元素**
                            // 摊开（含收尾那一枚 0）。上游这条臂比旧判据更宽（不再限于
                            // `inits.len() == 1 && i == 0`），且只认字符/整型元素，不会把
                            // `char *a[] = {"xy"}` 的指针槽误摊成内容。宽元素数组的字符串
                            // 字节本就按元素宽度编码，这里再走一遍归一化保证末块补齐到
                            // 元素边界；元素自身是字符数组那一形由 `encode_array_elem` 接。
                            let row = Self::d739_spread_string(bytes, elem_size);
                            let n = row.len();
                            if data.len() < write_base + n {
                                data.resize(write_base + n, 0);
                            }
                            data[write_base..write_base + n].copy_from_slice(&row);
                            continue;
                        }
                    }
                    let elem_data_opt = self.encode_array_elem(
                        &elem_ty.base,
                        value,
                        elem_rel,
                        elem_size,
                        rodata_slots,
                    );
                    if let Some(elem_data) = elem_data_opt {
                        match target_off.take() {
                            Some(off) => {
                                // 乱序/回退设计符: 按偏移覆写 (越界则先补零).
                                if data.len() < off + elem_data.len() {
                                    data.resize(off + elem_data.len(), 0);
                                }
                                data[off..off + elem_data.len()].copy_from_slice(&elem_data);
                            },
                            None => data.extend_from_slice(&elem_data),
                        }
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
            Type::Struct(_name, fields, _, _, _) | Type::Union(_name, fields, _, false, _) => {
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
                            // C11 6.7.9p17: 设计符之后的**位置**初始化项从「刚描述的子对象
                            // 下一个」继续，而不是从结构体首字段重新开始。旧实现只更新了
                            // 目标偏移、没推进 field_idx，于是
                            //   `{ .a=1, .b=2, .c=3, .d=4, 5, 6, (unsigned long)&bd }`
                            // 后面的位置项全部写回 a/b/c（且按字段宽度截断：&bd 被当成
                            // 4 字节发 R_X86_64_32）。8250_exar.c 的 CTI_EXAR_DEVICE 正是
                            // 这个形状，最终链接报 R_X86_64_32 截断。
                            // 链式设计符（`.a.b = …`）的 next subobject 在同一父对象内，
                            // 顶层 field_idx 不能简单 +1，这里保持旧行为不动。
                            if let Designator::Field(name) = &**designator {
                                if let Type::Struct(_, fs, _, _, _)
                                | Type::Union(_, fs, _, false, _) = ty
                                {
                                    if let Some(idx) =
                                        fs.iter().position(|f| *f.name.as_str() == *name.name)
                                    {
                                        field_idx = idx + 1;
                                    }
                                }
                            }
                            match resolve_designator(ty, designator) {
                                Some((o, s, ft)) => {
                                    // 位域信息：链式设计符（`.bits.p = 1`）必须沿链
                                    // 下潜到最终字段，否则退化成普通标量写 —— 值落在
                                    // 字段起始字节、丢掉单元内移位（内核
                                    // `def_idts[]` 的 IDT 门因此 p=0，首个 ud2 即 triple fault）。
                                    let bf_info = designator_bitfield(ty, designator);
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
                    // 本字段消费的 init item 数 (默认 1)
                    let consumed;
                    // 指针字段收到聚合型字面量（`{ .commands = (const u8 []){…} }`）
                    // 是 C11 6.3.2.1p3 的退化取地址，不是「把内容填进指针槽」：
                    // 必须落到 `eval_const_expr` 的物化+重定位路径。
                    let decays_to_ptr = field_ty
                        .as_ref()
                        .is_some_and(|ft| Self::ptr_decay_literal(ft, value));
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
                        } if !decays_to_ptr => {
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
                                //
                                // 两处必须是 `saturating_sub`：`remaining` 的语义是「本字段还剩多少
                                // 字节」，负值在 C 里不存在；无符号直减在 debug profile 下当场
                                // panic（实测 `gcc.c-torture/execute/20030305-1.c` 在 -O0 就碰上了
                                // `n == 0` 的数组字段），在 release 下则回绕成一个天文数字，把
                                // 后面的初始化元素全部吃进本字段（静默误编译）。
                                let remaining = match &field_ty {
                                    Some(Type::Array(elem_ty, ArraySize::Const(n))) => {
                                        (elem_ty.size().saturating_mul(*n))
                                            .saturating_sub(elem_ty.size())
                                    },
                                    _ => {
                                        field_ty.as_ref().map_or(0, |t| t.size().saturating_sub(sz))
                                    },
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
                                            field_ty.as_ref().unwrap_or(&Type::Int),
                                            rodata_slots,
                                        )
                                    }
                                } else {
                                    self.eval_const_expr(
                                        value,
                                        field_rel,
                                        sz,
                                        field_ty.as_ref().unwrap_or(&Type::Int),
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
                                &elem_ty.base,
                                rodata_slots,
                            )
                        }
                    } else {
                        self.eval_const_expr(
                            value,
                            elem_rel,
                            elem_size,
                            &elem_ty.base,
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
                // 分量目标类型 = 复数的内型（eval_const_expr 按它选字节编码）
                let complex_inner_ty: &Type = &inner.base;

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
                    let real_data = self.eval_const_expr(
                        real_e,
                        rel,
                        inner_size,
                        complex_inner_ty,
                        rodata_slots,
                    );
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
                        complex_inner_ty,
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
                    if matches!(ty, Type::Ptr(_)) {
                        if let Expr::String { data, .. } = const_eval::unwrap_string_cast(e) {
                            return Some(self.emit_string_ptr_slot(rel, data, rodata_slots));
                        }
                    }
                    data = self.eval_const_expr(e, rel, ty.size(), ty, rodata_slots);
                }
            },
        }
        if data.is_empty() {
            None
        } else {
            Some(data)
        }
    }

    /// 静态初始化式的「花括号列表」视图 —— 单一判据点。
    ///
    /// `= { … }` 与 `= (T){ … }` 是同一个初始化语义 (C11 6.5.2.5: 复合字面量的
    /// 初始值列表就是花括号列表, 其对象表示与直接声明同形), 包裹列表的**聚合类型**
    /// 转换也不改变对象表示。仓库里所有 AST 遍历 (`src/ir.rs`、`src/ast.rs`、
    /// `src/ast_cmp_fold.rs` …) 早就把两种写法并成一条臂; x86_64 的**静态初始化**
    /// 站点却只认 `Expr::InitList`, 于是
    ///
    /// ```c
    /// struct s g = (struct s){ .a = 7 };   // 落到标量常量兜底 → 求不出字节 → 静默零初始化
    /// ```
    ///
    /// 内核全树都在用这条写法: `#define __SPIN_LOCK_UNLOCKED(x) (spinlock_t)
    /// __SPIN_LOCK_INITIALIZER(x)`, 而 `early_pfn_lock` 的 boot 缺陷正是它的
    /// 函数局部 static 版本 ()。
    /// 标量目标的转换 (`(int){1}`) 语义上仍是标量, **不**算列表。
    pub fn static_brace_list(init: &Expr) -> Option<&[InitItem]> {
        match init {
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => Some(inits),
            Expr::Cast { ty, e, .. }
                if matches!(
                    *ty,
                    Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) | Type::Array(_, _)
                ) =>
            {
                Self::static_brace_list(e)
            },
            _ => None,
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
        // `slot` 是本地 `D822` 的两档落点判据：上游那枚 bool 参数说不清
        // ET_EXEC 的 TLS 模板与 rodata 池的区别。这里由 `InitSlot` 派生布尔量，供上游
        // 新增的指针退化 / 花括号列表两处沿用；槽本身仍写 `SlotSec::Data`。
        let rodata_slots = matches!(slot, InitSlot::ExecRodata);
        // 指针目标的聚合型字面量是**地址**（C11 6.3.2.1p3 退化，判据见
        // `ptr_decay_literal`）。必须放在 `static_brace_list` 之前：那个判据
        // 只看「有没有花括号」，不看目标类型。
        if Self::ptr_decay_literal(&v.ty, init) {
            let base = if rodata_slots {
                self.rodata.len()
            } else {
                self.tdata_section.len()
            } as u64;
            if let Some(bytes) =
                self.ptr_decay_init(&v.ty, init, Some((base, SlotSec::Data)), sz, rodata_slots)
            {
                return Some(bytes);
            }
        }
        // 花括号列表 (含复合字面量与包裹它的聚合类型转换) 共用同一份字节生成,
        // 写法判据单点在 [`Self::static_brace_list`]; 对象类型取**声明类型**。
        if let Some(inits) = Self::static_brace_list(init) {
            let base = if rodata_slots {
                self.rodata.len()
            } else {
                self.tdata_section.len()
            } as u64;
            return self.gen_global_init_list(
                &v.ty,
                inits,
                Some((base, SlotSec::Data)),
                rodata_slots,
            );
        }
        // 静态地址常量统一拦截 (含 cast 包裹与指针算术基址):
        // globals 中的符号按 data 偏移直算虚地址。
        if let Some((name, addend)) = Self::static_addr_parts(init) {
            if let Some(g) = self.globals_raw.get(&name) {
                let vaddr = self.entry + g.offset + addend as u64;
                return Some(vaddr.to_le_bytes().to_vec());
            }
        }
        let is_float = v.ty.is_real_float();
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
            return Some(self.eval_const_expr(init, rel, sz, ty, false));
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
    use crate::parser::{parse_with_opts, ParseOptions};
    use crate::target::Target;

    fn x86() -> Codegen {
        Codegen::new(Target::resolve(&TargetTriple {
            arch: Arch::X86_64,
            vendor: "unknown".into(),
            os: Os::Linux,
            abi: Abi::Gnu,
            x86_bits: TargetTriple::NATIVE_BITS,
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
                    return *v;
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
        let bytes = v
            .init
            .as_ref()
            .and_then(|init| cg.d822_tdata_slot_bytes(&v.ty, init, sz));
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
                .map(|(off, str_off, _)| {
                    (*off, crate::codegen::shared::elf::R_X86_64_64, *str_off as i64)
                }),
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
            cg.pending_data64_rels
                .iter()
                .all(|(_, _, s, _, _)| *s != SlotSec::Data)
                && cg
                    .pending_data_rodata_rels
                    .iter()
                    .all(|(_, _, s)| *s != SlotSec::Data),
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
        for fact in [
            "emit_string_ptr_slot",
            "gen_global_init_list",
            "eval_const_expr",
        ] {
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
        for arm in [
            "SlotSec::Data =>",
            "SlotSec::Tdata =>",
            "SlotSec::Extra(",
            "SlotSec::Rodata =>",
        ] {
            assert!(res.contains(arm), "resolve 缺 {arm} 那一臂");
        }
        assert_eq!(
            res.matches("SlotSec::Tdata => tdata_relas.push(relocation),")
                .count(),
            2,
            "两座队列各有一条 .tdata 臂"
        );
        assert!(res.contains("target_sec_index: crate::codegen::x86_64::TDATA_SEC_IDX"));
        assert_eq!(
            TDATA_SEC_IDX, 5,
            "`.tdata` 在 relocatable 布局里是第 5 节（shared/elf.rs 的索引表）"
        );
        assert!(
            !include_str!("../emit/expr/utils.rs").contains("usize::MAX"),
            "旧写法那枚 `Some(usize::MAX)` 魔数该换成 `SlotSec::Rodata`"
        );
        // ET_EXEC 的两座读者不许跟着改：relocatable 的 TLS 分支只叫本站这一座
        let cg = include_str!("../codegen.rs");
        assert_eq!(
            cg.matches("Self::eval_global_init(self, v, sz, InitSlot::")
                .count(),
            2,
            "ET_EXEC 仍两处叫那座"
        );
        assert_eq!(
            cg.matches("Self::d822_tdata_slot_bytes(self, &v.ty, init, sz)")
                .count(),
            1,
            "relocatable 的 TLS 分支在文件作用域那一圈只一处"
        );
        // `D824` 之后这座的第二位读者在块作用域那一圈（`elf/static_locals.rs`），整座仍只一份
        let sl = include_str!("static_locals.rs");
        assert_eq!(
            sl.matches(".and_then(|init| self.d822_tdata_slot_bytes(&info.ty, init, sz))")
                .count(),
            1,
            "D824: 块作用域那一圈也只叫这一座，不许另写一份 `.tdata` 的字节编码"
        );
    }
}
