/// `QualType` 的 C 风格字符串化: 限定符在前, 类型名在后.
/// 例: `const int *` 在最外层 QualType 上输出为 `const int *`;
/// `int * const` 则在 Ptr(...) 节点上输出 `int * const`.
impl std::fmt::Display for QualType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 限定符放在 base 显示之前. 但对于 Ptr 变体, C 风格习惯
        // 是 `int * const` (const 紧贴 *), 所以限定符的精确位置
        // 仍依赖变体; 简单形式: 全部前缀输出.
        if !self.quals.is_empty() {
            write!(f, "{}", self.quals)?;
        }
        if self.addr_space.is_segment() {
            let seg = match self.addr_space {
                AddrSpace::GS => "__seg_gs ",
                AddrSpace::FS => "__seg_fs ",
                AddrSpace::Generic => "__seg ",
                AddrSpace::None => "",
            };
            write!(f, "{}", seg)?;
        }
        write!(f, "{}", self.base)
    }
}

/// `QualType` 的共享装箱句柄。
///
/// 为什么不是 `Box<QualType>`：`Expr::ty()` 返回自有 `Type`，读一次就要深拷；
/// 指针/数组/函数类型在内核 TU 里被读得极频繁，而 `Box` 的克隆必然再分配
/// 一个 40 B 块。实测 33–64 B 档里约 45% 来自 `Type`/`QualType` 克隆。
///
/// 换成 `Arc` 后克隆只是引用计数自增；`DerefMut` 走 `Arc::make_mut`，
/// 因此 `**ptr_ty = new_qt` 这类原地写站点**无需改动**，且独占时不复制
/// （只有被共享过的类型在写入前复制一次，与原先 `Box` 的写入开销相同）。
///
/// 构造统一走 [`TyBox::new`]。**刻意不提供 `From<Box<_>>`**：一旦同时存在
/// `From<Box<QualType>>` 与 `From<Box<Type>>`，`Box::new(x.into())` 里的
/// `x.into()` 目标类型就无从推断，会把机械替换变成逐点类型判断。
#[derive(Clone)]
pub struct TyBox(Arc<QualType>);

impl TyBox {
    /// 用裸 `QualType` 装箱。
    #[inline]
    pub fn new(q: QualType) -> Self {
        TyBox(Arc::new(q))
    }

    /// 取出内层 `QualType`。独占时零拷贝，共享时才复制一次。
    #[inline]
    pub fn into_qt(self) -> QualType {
        Arc::try_unwrap(self.0).unwrap_or_else(|arc| (*arc).clone())
    }
}

impl std::ops::Deref for TyBox {
    type Target = QualType;
    #[inline]
    fn deref(&self) -> &QualType {
        &self.0
    }
}

impl std::ops::DerefMut for TyBox {
    #[inline]
    fn deref_mut(&mut self) -> &mut QualType {
        Arc::make_mut(&mut self.0)
    }
}

impl AsRef<QualType> for TyBox {
    #[inline]
    fn as_ref(&self) -> &QualType {
        &self.0
    }
}

impl std::fmt::Debug for TyBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}

impl std::fmt::Display for TyBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&*self.0, f)
    }
}

impl PartialEq for TyBox {
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

impl Eq for TyBox {}

#[derive(Clone)]
pub enum Type {
    Void,
    Bool,
    Char,
    SChar,
    UChar,
    Char8,  // char8_t (C23, 8-bit UTF-8)
    Char16, // char16_t (C11/C++11, 16-bit)
    Char32, // char32_t (C11/C++11, 32-bit)
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    LongLong,
    ULongLong,
    Int128,
    UInt128, // __int128 / __uint128_t
    /// C23 位精确整型 `_BitInt(N)` / `unsigned _BitInt(N)`。
    ///
    /// `bits` 是**语义精度** N（决定 `_Generic` 类型同一性、通常算术转换与
    /// `__builtin_clzg`/`ctzg` 的位宽），`unsigned` 是符号性。
    /// 当前后端按最小可容纳的标准整型承载（≤8→1 字节 … ≤64→8 字节；>64 仍按
    /// 64 位承载），因此 `size()` 是**存储尺寸**而非语义精度；需要语义精度的
    /// 地方请走 [`Type::integer_bits`]。
    BitInt {
        bits: u32,
        unsigned: bool,
    },
    Float,
    Double,
    LongDouble,
    /// IEEE binary128 (quadruple precision): 128 位 (113 位尾数 + 15 位指数)。
    /// `__float128` / `_Float128`。x86-64 无硬件支持, 算术/比较/转换全部
    /// 委托 libgcc 的 TFmode soft-fp (`__addtf3` / `__netf2` / `__floattitf` ...)。
    /// 值通道是 **xmm0 的 16 字节**（不是 x87 st(0)），见 `float_in_st0`。
    Float128,
    Fract,
    Accum,            // 定点数: _Fract (1.31格式), _Accum (16.16格式)
    Complex(TyBox),   // _Complex float/double: (real, imag) 两部分
    Imaginary(TyBox), // _Imaginary float/double: 仅虚部, 大小同内型
    Ptr(TyBox),
    Array(TyBox, ArraySize),
    Vector(TyBox, usize), // SIMD 向量: (元素类型, 元素个数)
    Struct(Sym, Arc<Vec<Field>>, usize, bool, bool), // (name, fields, align, reverse_sso, may_alias)
    Union(Sym, Arc<Vec<Field>>, usize, bool, bool), // (name, fields, align, reverse_sso, may_alias)
    Enum(Sym, Arc<Vec<(String, i64)>>, Option<TyBox>), // (name, values, C23 底层类型: None=默认 int, Some(t)=底层类型, packed 编码为 Some(SChar))
    Func(TyBox, Vec<QualType>),
    Named(Sym),
    Atomic(TyBox), // _Atomic(T): 原子类型, 大小/对齐同 T
}

/// 匿名聚合（无 tag 名）只能按结构比；展开层数上限。
/// 具名聚合的环由 `assuming` 栈切断（共归纳相等），此上限只挡住无名字的嵌套。
const ANON_RECORD_CMP_DEPTH: u32 = 16;

/// 一次 `Type` 相等比较中「已经假定相等」的具名聚合对。
///
/// 具名 struct/union 的字段可以回到自身（内核里很常见：`struct irq_desc` 的
/// `handle` 字段是 `irq_flow_handler_t`，而它又是一个接 `struct irq_desc *` 的函数指针），
/// 于是类型图是一张带环的图。按结构无限递归会爆栈，按名字提前返回又会把
/// 「同名的不同作域声明 / 同一个类模板的不同实例」误判为同一类型。所以：
/// 名字相同且该对已在栈上 ⇒ 当场假定相等（共归纳），否则压栈后继续比字段。
type AssumingRecords = Vec<(u8, Sym, Sym)>;

/// 类型相等：C 的类型同一律 + 带环类型图的共归纳比较。
///
/// 为什么不能继续用派生 `PartialEq`：派生版对 `Struct(String, Arc<Vec<Field>>, ..)`
/// 按字段**深度结构**比较，而内核的常见写法是「先前向声明、后补全」。同一个 tag
/// 在补全前被复制走的那份字段表是空的，补全后那份是满的 ⇒ 两份额为不相等，于是
/// `extern typeof(sym) sym;`（`EXPORT_SYMBOL_GPL` 的展开形态）误报 E0007
/// “conflicting types for redeclaration”，整个 `kernel/irq/chip.c` 编译失败。
/// 同时，补全后的字段又能指回自身，深度比较还会无限递归。
///
/// 规则：
/// 1. 名字不同的具名聚合一定不同；
/// 2. 名字相同且任一侧字段为空 ⇒ 同一类型（前向声明的占位副本在补全后就是它）；
/// 3. 名字相同且两侧都完整 ⇒ 比字段，但同一对已在本轮比较的栈上时直接假定相等（断环）；
/// 4. 匿名聚合按字段结构比，受 `ANON_RECORD_CMP_DEPTH` 约束（超出则视为不等，保守方向）。
pub fn type_equal(a: &Type, b: &Type) -> bool {
    let mut assuming = AssumingRecords::new();
    type_eq(a, b, &mut assuming, 0)
}

fn record_kind(t: &Type) -> Option<(u8, Sym, &Arc<Vec<Field>>)> {
    match t {
        Type::Struct(n, f, _, _, _) => Some((0, *n, f)),
        Type::Union(n, f, _, _, _) => Some((1, *n, f)),
        _ => None,
    }
}

fn type_eq(a: &Type, b: &Type, assuming: &mut AssumingRecords, depth: u32) -> bool {
    if let (Some((ka, na, fa)), Some((kb, nb, fb))) = (record_kind(a), record_kind(b)) {
        if ka != kb || na != nb {
            return false;
        }
        if !na.is_empty() && (fa.is_empty() || fb.is_empty()) {
            return true;
        }
        if Arc::ptr_eq(fa, fb) {
            return true;
        }
        if na.is_empty() && depth >= ANON_RECORD_CMP_DEPTH {
            return false;
        }
        // P3：`Sym` 是 4 B 句柄，键直接整数比较，不再为每次比较分配两个 `String`。
        let key = (ka, na, nb);
        if assuming.contains(&key) {
            return true;
        }
        assuming.push(key);
        let eq = fields_eq(fa, fb, assuming, depth + 1);
        assuming.pop();
        return eq;
    }
    if let (Type::Enum(n1, v1, u1), Type::Enum(n2, v2, u2)) = (a, b) {
        if n1 != n2 {
            return false;
        }
        if !n1.is_empty() && (v1.is_empty() || v2.is_empty()) {
            return true;
        }
        return v1 == v2
            && match (u1, u2) {
                (Some(x), Some(y)) => qual_eq(x, y, assuming, depth),
                (None, None) => true,
                _ => false,
            };
    }
    match (a, b) {
        (Type::Ptr(x), Type::Ptr(y))
        | (Type::Complex(x), Type::Complex(y))
        | (Type::Imaginary(x), Type::Imaginary(y))
        | (Type::Atomic(x), Type::Atomic(y)) => qual_eq(x, y, assuming, depth),
        (Type::Array(x, s1), Type::Array(y, s2)) => s1 == s2 && qual_eq(x, y, assuming, depth),
        (Type::Vector(x, n1), Type::Vector(y, n2)) => n1 == n2 && qual_eq(x, y, assuming, depth),
        (Type::Func(r1, p1), Type::Func(r2, p2)) => {
            p1.len() == p2.len()
                && qual_eq(r1, r2, assuming, depth)
                && p1
                    .iter()
                    .zip(p2.iter())
                    .all(|(x, y)| qual_eq(x, y, assuming, depth))
        },
        (Type::Named(n1), Type::Named(n2)) => n1 == n2,
        // `_BitInt(N)` 的类型同一性由精度 N + 符号性决定：
        // `signed _BitInt(N)`、`_BitInt(N)` 是同一类型，`unsigned _BitInt(N)` 不是。
        (
            Type::BitInt {
                bits: b1,
                unsigned: u1,
            },
            Type::BitInt {
                bits: b2,
                unsigned: u2,
            },
        ) => b1 == b2 && u1 == u2,
        // 其余都是无载荷的叶子标量：变体不同即不同类型。
        _ => core::mem::discriminant(a) == core::mem::discriminant(b),
    }
}

fn qual_eq(a: &QualType, b: &QualType, assuming: &mut AssumingRecords, depth: u32) -> bool {
    a.quals == b.quals && a.addr_space == b.addr_space && type_eq(&a.base, &b.base, assuming, depth)
}

fn fields_eq(a: &[Field], b: &[Field], assuming: &mut AssumingRecords, depth: u32) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.name == y.name
                && x.offset == y.offset
                && x.bit_width == y.bit_width
                && x.bit_offset == y.bit_offset
                && x.quals == y.quals
                && x.ptr_quals == y.ptr_quals
                && x.field_align == y.field_align
                && x.field_packed == y.field_packed
                && type_eq(&x.ty, &y.ty, assuming, depth)
        })
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        type_equal(self, other)
    }
}

impl Eq for Type {}

/// `Type` 的 `Debug` **必须有界**：聚合只打摘要，绝不展开字段表。
///
/// 内核里的具名聚合是一张**共享 DAG**：`struct ivtv` / `struct page` 一类类型的字段
/// 表里又含有指向别的聚合的指针，而那些聚合的字段表被许多上层类型共享。派生 `Debug`
/// 把它当树逐层展开，宽度按层数相乘 —— 实测 `ivtv-mailbox.c` 里
/// `itv->api_cache[i].last_jiffies = 0` 的 `IndexAddr` 一次
/// `format!("{:?}", kind)` 就申请 10 GiB（单进程被 OOM killer 杀掉）。
/// `apply_into`（区域同形比较）以及 `DCC_PIPE_DUMP` / `DCC_SSA_IR_DUMP` 的转储都
/// 踩在这上面（`type_equal` 与 `identity_tag` 早已各自绕开，理由见它们的注释）。
///
/// 所以聚合只输出「tag 名 + 字段数 + 对齐 + reverse-SSO 位」，不展开字段；其余变体
/// 保持派生格式（它们是有限的构造子，嵌套深度由源码决定）。需要完整结构做身份判定
/// 时用 `identity_tag()`（自带 4096 字节上限），不要改回派生 `Debug`。
impl std::fmt::Debug for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use Type::*;
        match self {
            Void => f.write_str("Void"),
            Bool => f.write_str("Bool"),
            Char => f.write_str("Char"),
            SChar => f.write_str("SChar"),
            UChar => f.write_str("UChar"),
            Char8 => f.write_str("Char8"),
            Char16 => f.write_str("Char16"),
            Char32 => f.write_str("Char32"),
            Short => f.write_str("Short"),
            UShort => f.write_str("UShort"),
            Int => f.write_str("Int"),
            UInt => f.write_str("UInt"),
            Long => f.write_str("Long"),
            ULong => f.write_str("ULong"),
            LongLong => f.write_str("LongLong"),
            ULongLong => f.write_str("ULongLong"),
            Int128 => f.write_str("Int128"),
            UInt128 => f.write_str("UInt128"),
            Float => f.write_str("Float"),
            Double => f.write_str("Double"),
            LongDouble => f.write_str("LongDouble"),
            Float128 => f.write_str("Float128"),
            Fract => f.write_str("Fract"),
            Accum => f.write_str("Accum"),
            Complex(inner) => f.debug_tuple("Complex").field(inner).finish(),
            Imaginary(inner) => f.debug_tuple("Imaginary").field(inner).finish(),
            Ptr(inner) => f.debug_tuple("Ptr").field(inner).finish(),
            Array(inner, size) => f.debug_tuple("Array").field(inner).field(size).finish(),
            Vector(inner, n) => f.debug_tuple("Vector").field(inner).field(n).finish(),
            Struct(name, fields, align, rev_sso, may_alias) => {
                write!(
                    f,
                    "Struct({name:?}, <{} fields>, {align}, {rev_sso}, {may_alias})",
                    fields.len()
                )
            },
            Union(name, fields, align, rev_sso, may_alias) => {
                write!(
                    f,
                    "Union({name:?}, <{} fields>, {align}, {rev_sso}, {may_alias})",
                    fields.len()
                )
            },
            Enum(name, values, under) => {
                write!(f, "Enum({name:?}, <{} values>, {under:?})", values.len())
            },
            Func(ret, params) => f.debug_tuple("Func").field(ret).field(params).finish(),
            Named(name) => f.debug_tuple("Named").field(name).finish(),
            Atomic(inner) => f.debug_tuple("Atomic").field(inner).finish(),
            BitInt { bits, unsigned } => write!(f, "BitInt({bits}, {unsigned})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    pub offset: usize,          // 字节偏移 (位域: 存储单元起始字节)
    pub bit_width: Option<u32>, // 位域宽度 (None = 普通字段)
    pub bit_offset: u32,        // 位域: 存储单元内位偏移 (非位域=0)
    /// ISO C 限定符 (const/volatile/restrict) 附着在该字段类型上.
    /// BTF/DWARF 输出时据此生成 BTF_KIND_CONST/VOLATILE/RESTRICT 节点.
    pub quals: QualifierFlags,
    /// 指针层级限定符: 每个元素对应一层指针的限定符.
    /// 例如 `int * const * volatile p` → ptr_quals = [CONST, VOLATILE].
    /// BTF 输出时据此在指针链中插入限定符节点.
    pub ptr_quals: Vec<QualifierFlags>,
    /// 字段级 __attribute__((aligned(N))) 显式指定的对齐值.
    /// None 表示使用类型的自然对齐.
    pub field_align: Option<usize>,
    /// 字段级 __attribute__((packed)) 标记.
    /// 对位域: 允许跨容器类型边界连续排列.
    /// 对非位域: 对齐降为 1 字节.
    pub field_packed: bool,
}

impl Field {
    /// 位域读/写时应加载与回写的**存储单元字节宽度**（单一真源）。
    ///
    /// `offset` 落在存储单元起点、`bit_offset` 是单元内位偏移（见字段注释），
    /// 因此容器必须覆盖到 `bit_offset + bit_width` 位，而不是字段声明类型自身
    /// 宽度。混装声明类型时二者会不一致：
    ///   `uint64_t mant_high:47; unsigned exponent:15;`
    /// gcc 把小类型的 `exponent` 继续打包进那个 8 字节单元的 48..62 位
    /// （`offset=8, bit_offset=48`）。若仍按 `unsigned` 取 4 字节容器，读时
    /// `mov eax,[+8]` 只拿到低 32 位再 `shr 48` 得到 0，写时也只回写低 4 字节
    /// 抹掉同单元的 `mant_high` 高位 —— float128-nan.c 的 `u.nan.exponent`
    /// 正卡在这里。取「覆盖到最高位所需、且不小于声明类型、向上对齐到 1/2/4/8」
    /// 宽度即可命中真实单元；普通位域（字段在自身类型单元内）结果不变。
    pub fn bitfield_unit_size(&self) -> usize {
        let bw = self.bit_width.unwrap_or(0);
        let end_bits = self.bit_offset + bw;
        let needed = (end_bits as usize).div_ceil(8);
        needed.max(self.ty.size()).next_power_of_two().min(8)
    }

    /// 同 [`Field::bitfield_unit_size`]，但能看见**同单元的全部字段**。
    ///
    /// 位域的存储单元宽度是单元的属性，不是单个字段的：
    /// `scalar_storage_order` 大端在布局阶段把 `bit_offset` 镜像到高位起始
    /// 后，单元里原本靠后的字段会落到低位（16 位单元里的 `char c1:1` 镜像到
    /// bit3），只按它自己推容器会缩成 1 字节，读写就落在单元的前半段、覆掉
    /// 别的字段的位（gcc.c-torture 的 20230630-2.c / 20230630-4.c）。
    ///
    /// 同 offset 的位域必然同单元，取最高 end 即为单元宽度。小端布局里
    /// 单元内 end 单调递增，该值与逐字段扫描结果一致，故统一适用。
    pub fn bitfield_unit_size_in(&self, fields: &[Field]) -> usize {
        let bw = self.bit_width.unwrap_or(0);
        let mut max_ty_size = self.ty.size();
        let mut bits_end = self.bit_offset + bw;
        for g in fields {
            if g.bit_width.is_some() && g.offset == self.offset {
                max_ty_size = max_ty_size.max(g.ty.size());
                bits_end = bits_end.max(g.bit_offset + g.bit_width.unwrap_or(0));
            }
        }
        let bytes_for_container = (bits_end as usize).div_ceil(8);
        bytes_for_container
            .max(max_ty_size)
            .next_power_of_two()
            .min(8)
    }
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: Ident,
    pub fields: Vec<Field>,
    pub is_union: bool,
    pub may_alias: bool,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: Ident,
    pub variants: Vec<(Ident, Option<i64>)>,
    pub span: Span,
}

/// `QualType` 的身份串：限定符与地址空间必须入串，否则 `const int *` 与 `int *`
/// 会撞名 —— 值编号按串复用副本，撞名就是错值。
fn qual_identity(q: &QualType, out: &mut String) -> Option<()> {
    let _ = write!(out, "q{:02x}a{:?}:", q.quals.0, q.addr_space);
    q.base.identity_tag_into(out)
}

impl Type {
    pub fn is_may_alias(&self) -> bool {
        matches!(self, Self::Struct(_, _, _, _, true) | Self::Union(_, _, _, _, true))
    }

    pub fn mark_may_alias(mut self) -> Self {
        match &mut self {
            Self::Struct(_, _, _, _, may_alias) | Self::Union(_, _, _, _, may_alias) => {
                *may_alias = true;
            },
            _ => {},
        }
        self
    }

    pub fn aggregate_align_from_offsets(fields: &[Field]) -> usize {
        // Packed union 哨兵: 零宽度位域字段名 "\0__packed__" 表示该
        // union 使用了 __attribute__((packed)). 此时对齐为 1.
        if fields.iter().any(|f| f.name == "\0__packed__") {
            return 1;
        }
        let mut align = fields
            .iter()
            .map(|f| f.ty.align())
            .max()
            .unwrap_or(1)
            .max(1);
        for f in fields {
            let nat = f.ty.align().max(1);
            if nat > 1 && f.offset % nat != 0 {
                let observed = if f.offset == 0 {
                    1
                } else {
                    1usize << f.offset.trailing_zeros()
                };
                align = align.min(observed.max(1).min(nat));
            }
        }
        align.max(1)
    }

    /// Compute struct/union alignment from fields.
    /// - Packed (sentinel `\0__packed__`): 1
    /// - Otherwise: max of field natural alignments, capped by `pack` if any
    pub fn compute_struct_align(fields: &[Field], packed: bool, pack: Option<usize>) -> usize {
        if packed {
            return 1;
        }
        let max_field = fields
            .iter()
            .map(|f| f.ty.align())
            .max()
            .unwrap_or(1)
            .max(1);
        match pack {
            Some(n) if n < max_field => n,
            _ => max_field,
        }
    }

    /// 身份串的长度上限。匿名聚合只能按字段展开，宽度×深度会成倍增长，这里给**串本身**
    /// 定一个上限：超限就放弃（返回 `None`），绝不返回一个可能撞名的截断串。
    /// 上限按字节计，因此无论类型图多大，单次调用的成本都被这一条挡住。
    const TYPE_TAG_MAX_BYTES: usize = 4096;

    /// 类型「身份串」：给值编号、CFI 哈希这类「同类型同串、异类型异串」的场合。
    ///
    /// 为什么不用派生 `Debug`：`Struct`/`Union` 里带着 `Arc<Vec<Field>>`，派生
    /// `Debug` 会把字段树整棵展开，而内核里的 `struct page` 一类类型是一张**共享
    /// DAG**（匿名 union 套匿名 struct，成员又指回同一个 tag），把 DAG 当树展开每层
    /// 翻倍 —— 实测单个类型串要 3.4 GB，`format!` 当场分配失败，整个 TU 表现为被 OOM
    /// 杀掉。`Display`（见本文件 `impl std::fmt::Display for Type`）对匿名聚合又只输出
    /// `struct `（无名），两个不同的匿名类型会撞名 —— 所以两者都不能直接用。
    ///
    /// 本函数按 C 自己的类型同一律走：具名聚合以 **tag 名 + 尺寸 + 对齐 + 字段数**
    /// 为身份（一次命中即返回，不展开字段，成本与聚合大小无关）；匿名聚合才按字段
    /// 展开，长度超过 `TYPE_TAG_MAX_BYTES` ⇒ `None`，由调用方放弃那一次编号。
    pub fn identity_tag(&self) -> Option<String> {
        let mut out = String::new();
        self.identity_tag_into(&mut out)?;
        Some(out)
    }

    fn identity_tag_into(&self, out: &mut String) -> Option<()> {
        if out.len() > Self::TYPE_TAG_MAX_BYTES {
            return None;
        }
        match self {
            Type::Struct(name, fields, align, rev_sso, may_alias)
            | Type::Union(name, fields, align, rev_sso, may_alias) => {
                let is_struct = matches!(self, Type::Struct(..));
                if !name.is_empty() {
                    // 名义同一律：具名聚合以名字 + 布局摘要为身份，不展开字段。
                    out.push_str(if is_struct { "struct " } else { "union " });
                    out.push_str(name);
                    let _ = write!(
                        out,
                        "#sz{}#al{}#nf{}#r{}#ma{}",
                        self.size(),
                        align,
                        fields.len(),
                        rev_sso,
                        may_alias
                    );
                    return Some(());
                }
                // 匿名聚合：名字为空，只能按字段（名/偏移/位域/限定符/类型）展开。
                out.push_str(if is_struct { "anon struct{" } else { "anon union{" });
                let _ = write!(out, "ma{}:", may_alias);
                for f in fields.iter() {
                    let _ = write!(out, "{}@{}", f.name, f.offset);
                    if let Some(w) = f.bit_width {
                        let _ = write!(out, ":b{}/{}", f.bit_offset, w);
                    }
                    let _ = write!(out, "q{:02x}fa{}:", f.quals.0, f.field_align.unwrap_or(0));
                    f.ty.identity_tag_into(out)?;
                    out.push(';');
                }
                out.push('}');
                Some(())
            },
            Type::Enum(name, _, under) => {
                let _ = write!(out, "enum {}", name);
                if let Some(t) = under {
                    out.push('<');
                    qual_identity(t, out)?;
                    out.push('>');
                }
                Some(())
            },
            Type::Complex(q) | Type::Imaginary(q) | Type::Ptr(q) | Type::Atomic(q) => {
                out.push_str(match self {
                    Type::Complex(_) => "complex ",
                    Type::Imaginary(_) => "imaginary ",
                    Type::Ptr(_) => "ptr ",
                    _ => "atomic ",
                });
                qual_identity(q, out)
            },
            Type::Array(elem, sz) => {
                match sz {
                    ArraySize::Const(n) => {
                        let _ = write!(out, "array {}<", n);
                    },
                    ArraySize::Var(_) => out.push_str("vla <"),
                }
                qual_identity(elem, out)?;
                out.push('>');
                Some(())
            },
            Type::Vector(elem, n) => {
                let _ = write!(out, "vector {}<", n);
                qual_identity(elem, out)?;
                out.push('>');
                Some(())
            },
            Type::Func(ret, params) => {
                out.push_str("func ");
                qual_identity(ret, out)?;
                out.push('(');
                for p in params.iter() {
                    qual_identity(p, out)?;
                    out.push(',');
                }
                out.push(')');
                Some(())
            },
            Type::Named(name) => {
                let _ = write!(out, "named {}", name);
                Some(())
            },
            // 叶子标量：变体名就是身份，`Debug` 在此是 O(1)。
            scalar => {
                let _ = write!(out, "{:?}", scalar);
                Some(())
            },
        }
    }

    pub fn size(&self) -> usize {
        // 数据模型决定指针/long/long long/double/long double 的尺寸。
        // 默认 LP64 时下面各分支与改动前逐字节一致；只有 `-m16` 的编译在
        // 作用域守卫里切到 I386（见 target::DataModel）。
        let dm = crate::target::active_data_model();
        match self {
            Type::Void => 0,
            Type::Bool | Type::Char | Type::SChar | Type::UChar | Type::Char8 => 1,
            Type::Char16 | Type::Short | Type::UShort => 2,
            Type::Char32 | Type::Int | Type::UInt | Type::Float | Type::Fract | Type::Accum => 4,
            Type::Enum(_, _, under) => match under {
                // C23 底层类型: enum E : unsigned char 用底层类型大小;
                // 未指定时默认 int (4 字节); packed 编码为 Some(SChar) (1 字节)
                Some(t) => t.size(),
                None => 4,
            },
            Type::Long | Type::ULong => dm.long as usize,
            Type::Ptr(_) => dm.ptr as usize,
            Type::LongLong | Type::ULongLong => dm.long_long as usize,
            Type::Double => 8,
            Type::Int128 | Type::UInt128 => 16,
            Type::BitInt { bits, .. } => Self::bitint_storage_size(*bits),
            Type::Array(elem, ArraySize::Const(n)) => {
                let elem_sz = elem.size();
                // 防止超大数组大小导致内存分配失败 (如 [100000000000000001][3])
                elem_sz.saturating_mul(*n)
            },
            Type::Array(_, ArraySize::Var(_)) => dm.ptr as usize, // VLA 退化为指针
            Type::Vector(elem, n) => elem.size() * n,
            Type::LongDouble => dm.long_double as usize,
            Type::Float128 => 16,
            Type::Func(..) | Type::Named(_) => dm.ptr as usize,
            Type::Complex(inner) => inner.size() * 2,
            Type::Imaginary(inner) => inner.size(),
            Type::Atomic(inner) => inner.size(),
            Type::Struct(_, fields, align, _, _) => {
                // 计算结构体大小: 考虑所有字段 (包括零宽度位域的位置)
                // 零宽度位域不贡献存储, 但其位置决定结构体最小大小
                //
                // 位域跨度用 `bitfield_layout::bitfield_span_bytes` —— 与 C++ 布局层
                // 同一个口径 (那边由 `ClassAbi::size` + 尾部占位字段表达同一算法)。
                let size = fields
                    .iter()
                    .map(|f| {
                        if f.bit_width == Some(0) {
                            // 零宽度位域: 其偏移量决定结构体最小大小
                            f.offset
                        } else if let Some(bw) = f.bit_width {
                            // 位域字段: 结束位置 = offset + ceil((bit_offset + bw) / 8)
                            f.offset
                                + crate::bitfield_layout::bitfield_span_bytes(f.bit_offset, bw)
                                    as usize
                        } else {
                            f.offset + f.ty.size()
                        }
                    })
                    .max()
                    .unwrap_or(0);

                if *align > 1 {
                    (size + align - 1) & !(align - 1)
                } else {
                    size
                }
            },
            Type::Union(_, fields, align, _, _) => {
                let size = fields.iter().map(|f| f.ty.size()).max().unwrap_or(0);
                if *align > 1 {
                    (size + align - 1) & !(align - 1)
                } else {
                    size
                }
            },
            _ => 8,
        }
    }

    /// Get the element type of an array type.
    /// Returns None if the type is not an array.
    pub fn get_array_element_type(&self) -> Option<&Type> {
        match self {
            Type::Array(elem, _) => Some(&elem.base),
            _ => None,
        }
    }

    pub fn align(&self) -> usize {
        let dm = crate::target::active_data_model();
        match self {
            Type::Void => 1,
            Type::Bool | Type::Char | Type::SChar | Type::UChar | Type::Char8 => 1,
            Type::Char16 | Type::Short | Type::UShort => 2,
            Type::Char32 | Type::Int | Type::UInt | Type::Float | Type::Fract | Type::Accum => 4,
            Type::Enum(_, _, under) => match under {
                // C23 底层类型: enum E : unsigned char 用底层类型大小;
                // 未指定时默认 int (4 字节); packed 编码为 Some(SChar) (1 字节)
                Some(t) => t.size(),
                None => 4,
            },
            Type::Long | Type::ULong => dm.long as usize,
            Type::Ptr(_) => dm.ptr as usize,
            Type::LongLong | Type::ULongLong => dm.long_long_align as usize,
            Type::Double => dm.double_align as usize,
            Type::Int128 | Type::UInt128 => 16,
            Type::BitInt { bits, .. } => Self::bitint_storage_size(*bits),
            Type::Array(elem, ArraySize::Const(_)) => elem.align(),
            Type::Array(elem, ArraySize::Var(_)) => elem.align(),
            // SIMD 向量的自然对齐 = 其总字节数 (GCC: V16QI=128b, V8DF=256b,
            // V16SF=512b)。旧实现硬编码 16 会让 32/64 字节向量在 ABI 分类里
            // 逃过 "对齐 > 16 字节 ⇒ 整体走内存" 规则 (SysV ABI 3.2.3 与 GCC
            // `classify_argument` 的 `if (align > 128) return CLASS_MEMORY`)。
            Type::Vector(elem, n) => (elem.size() * n).max(1),
            Type::LongDouble => dm.long_double_align as usize,
            Type::Float128 => 16,
            Type::Func(..) | Type::Named(_) => dm.ptr as usize,
            Type::Complex(inner) => inner.align(),
            Type::Imaginary(inner) => inner.align(),
            Type::Atomic(inner) => inner.align(),
            Type::Struct(_, _, align, _, _) => *align,
            Type::Union(_, _, align, _, _) => *align,
            _ => 8,
        }
    }

    /// 类型是否含 VLA 维度 (任意层数组出现 ArraySize::Var)。
    /// 外层常量但内层可变的多维数组 (int a[2][N] →
    /// Array(Array(Int, Var(N)), Const(2))) 也算 VLA: 总大小是
    /// 运行时值, sizeof 必须运行时求值 (C11 6.5.3.4p2), 静态
    /// size() 的 Var 维度 fallback (8 字节) 会得出错误结果。
    /// 结构体/联合体含 VLA 字段 (variable-sized struct, GCC 扩展)
    /// 同理: 整体大小是运行时值。
    pub fn has_vla(&self) -> bool {
        match self {
            Type::Array(_, ArraySize::Var(_)) => true,
            Type::Array(elem, ArraySize::Const(_)) => elem.base.has_vla(),
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                fields.iter().any(|f| f.ty.has_vla())
            },
            _ => false,
        }
    }

    pub fn is_ptr(&self) -> bool {
        matches!(self, Type::Ptr(_))
    }
    pub fn is_int(&self) -> bool {
        matches!(
            self,
            Type::Bool
                | Type::Char
                | Type::SChar
                | Type::UChar
                | Type::Char8
                | Type::Char16
                | Type::Char32
                | Type::Short
                | Type::UShort
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
                | Type::LongLong
                | Type::ULongLong
                | Type::Int128
                | Type::UInt128
                | Type::BitInt { .. }
        )
    }

    /// `_BitInt(N)` 的**存储**字节数（当前后端能承载的宽度）。
    ///
    /// 语义精度走 [`Type::integer_bits`]；这里只决定 ABI/布局，二者在 N > 64
    /// 时会分叉（后端暂用 8 字节承载，见 [`Type::BitInt`] 的说明）。
    pub fn bitint_storage_size(bits: u32) -> usize {
        if bits <= 8 {
            1
        } else if bits <= 16 {
            2
        } else if bits <= 32 {
            4
        } else {
            8
        }
    }

    /// 整型的**语义**位宽：`_BitInt(N)` 返回 N，其余按存储尺寸换算。
    ///
    /// `__builtin_clzg`/`__builtin_ctzg` 的单参数回退值与 `clz = bits-1-bsr`
    /// 都必须用这个值，不能用 `size()*8`（`_BitInt(256)` 的存储是 8 字节）。
    pub fn integer_bits(&self) -> u32 {
        match self {
            Type::BitInt { bits, .. } => *bits,
            other => (other.size() * 8) as u32,
        }
    }

    pub fn is_bitint(&self) -> bool {
        matches!(self, Type::BitInt { .. })
    }

    /// 把 `_BitInt(N)` 降级成当前后端真正承载它的标准整型（同尺寸、同符号性）。
    ///
    /// 只用于 **codegen 的机械路径**（装载/截断/浮点转换/寄存器宽度）；类型
    /// 同一性与通常算术转换仍用 `BitInt` 本身，否则 `_Generic` 与 `wb` 字面量
    /// 的精度信息会丢。
    pub fn bitint_base(&self) -> Option<Type> {
        match self {
            Type::BitInt { bits, unsigned } => {
                let base = match Self::bitint_storage_size(*bits) {
                    1 => {
                        if *unsigned {
                            Type::UChar
                        } else {
                            Type::SChar
                        }
                    },
                    2 => {
                        if *unsigned {
                            Type::UShort
                        } else {
                            Type::Short
                        }
                    },
                    4 => {
                        if *unsigned {
                            Type::UInt
                        } else {
                            Type::Int
                        }
                    },
                    _ => {
                        if *unsigned {
                            Type::ULongLong
                        } else {
                            Type::LongLong
                        }
                    },
                };
                Some(base)
            },
            _ => None,
        }
    }

    pub fn is_arith(&self) -> bool {
        self.is_int()
            || matches!(
                self,
                Type::Float
                    | Type::Double
                    | Type::LongDouble
                    | Type::Float128
                    | Type::Fract
                    | Type::Accum
                    | Type::Complex(_)
                    | Type::Imaginary(_)
            )
    }

    /// 是否为**实数浮点**标量类型（不含复数/虚数）。
    ///
    /// binary128（`__float128` / `_Float128`）与 float/double/long double 同属
    /// 实数浮点：常量求值必须走 `eval_full` 取**位模式**，走 `eval`（截断成
    /// i128）会把 `4.5` 变成 `4`，全局/静态初始化就会写错值。
    ///
    /// 复数/虚数另走 `Type::Complex` / `Type::Imaginary` 的分量路径，不在此列。
    pub fn is_real_float(&self) -> bool {
        matches!(self, Type::Float | Type::Double | Type::LongDouble | Type::Float128)
    }

    /// 整数提升 (C11 6.3.1.1p2): 比 `int` 秩低的整数类型一律转为 `int`
    /// (或 `unsigned int`, 当 `int` 无法表示其全部值时)。
    ///
    /// 非整数类型原样返回, 便于在混合表达式里直接套用。
    pub fn int_promotion(&self) -> Type {
        match self {
            Type::Bool
            | Type::Char
            | Type::SChar
            | Type::UChar
            | Type::Char8
            | Type::Short
            | Type::UShort => Type::Int,
            other => other.clone(),
        }
    }

    /// C11 6.3.1.8「通常算术转换」的整数部分: 两个操作数的公共类型。
    ///
    /// 全项目**单一真源** —— C 前端 (`parser.rs`)、SSA→AST 重建
    /// (`ssa::expr_rebuild::infer_binop_type`) 与 codegen 共用本函数, 避免任一
    /// 路径自己拍一个「结果都是 int」的近似口径 —— 那会把 `long * int`
    /// 降格成 32 位运算, 后续 `long` 赋值变成 sext(i32), 高 32 位静默丢失。
    ///
    /// 秩表按 ISO C 由低到高; 浮点/复数/指针不在本函数职责内 (调用方需
    /// 先判别, 非整数类型只会在同秩时命中「返回自身」这条保守路径)。
    pub fn usual_arith_type(&self, other: &Type) -> Type {
        use Type::*;
        // C23 位精确整型：**不做**整型提升（`0wb + 0wb` 仍是 `_BitInt(1)`，
        // `~0wb` 仍是 `_BitInt(1)`），结果精度按 N3747 的通常算术转换取两个
        // 操作数精度的最大值；符号性不同时，无符号侧精度不低于有符号侧取
        // 无符号，否则有符号侧更宽、能表示无符号侧全部值而取有符号。
        if let (
            BitInt {
                bits: b1,
                unsigned: u1,
            },
            BitInt {
                bits: b2,
                unsigned: u2,
            },
        ) = (self, other)
        {
            let (bits, unsigned) = if u1 == u2 {
                ((*b1).max(*b2), *u1)
            } else if *u1 {
                if b1 >= b2 {
                    (*b1, true)
                } else {
                    (*b2, false)
                }
            } else if b2 >= b1 {
                (*b2, true)
            } else {
                (*b1, false)
            };
            return BitInt { bits, unsigned };
        }
        // 与标准整型混合：按后端承载 `_BitInt` 的同尺寸标准整型走既有规则
        // (`long long`/`int` 等)，避免把精度表扩成两套。
        if self.is_bitint() || other.is_bitint() {
            let a = self.bitint_base().unwrap_or_else(|| self.clone());
            let b = other.bitint_base().unwrap_or_else(|| other.clone());
            return a.usual_arith_type(&b);
        }
        let a = self.int_promotion();
        let b = other.int_promotion();
        let rank = |t: &Type| -> i32 {
            match t {
                Bool | Char | SChar | UChar => 1,
                Short | UShort => 2,
                Int | UInt => 3,
                Long | ULong => 4,
                LongLong | ULongLong => 5,
                Int128 | UInt128 => 6,
                _ => 0,
            }
        };
        let is_uns =
            |t: &Type| -> bool { matches!(t, UChar | UShort | UInt | ULong | ULongLong | UInt128) };
        let a = &a;
        let b = &b;
        if std::mem::discriminant(a) == std::mem::discriminant(b) {
            return a.clone();
        }
        let ra = rank(a);
        let rb = rank(b);
        let (higher, lower) = if ra >= rb { (a, b) } else { (b, a) };
        if is_uns(higher) {
            return higher.clone();
        }
        if !is_uns(lower) {
            return higher.clone();
        }
        // C11 6.3.1.8p1 末两条: 无符号侧秩不低于有符号侧 ⇒ 有符号侧升到无符号侧类型
        // (上面 `is_uns(higher)` 与同秩分支已覆盖); 有符号侧秩**严格更高**时, 只有当它
        // 能表示无符号侧的**全部值**才停在有符号类型, 否则两侧一起升到「有符号侧对应的
        // 无符号类型」。
        //
        // 旧写法只看秩 (`rank(higher) > rank(lower)`), 把「秩更高」当成了「更宽」—— LP64
        // 上 `long long`(秩 5) 与 `unsigned long`(秩 4) 同为 64 位, `long long` 表示不了
        // `unsigned long` 的 [2^63, 2^64) 那些值, 结果类型却留在有符号侧 ⇒ 比较编成有符号
        // 条件码, `if ((unsigned long)x > 0xffffffffUL)` 对 x<0 静默判假 (实测 -O0/-O2 都错,
        // gcc 给 32 dcc 给 0)。秩相同那一档本来就走「升到对应无符号类型」, 与本判据一致。
        //
        // 可表示性用宽度比较即足够: 标准整型里秩严格更高者的宽度只会 ≥ 秩低者, 故
        // `size()` 严格更大 ⇔ 「能表示无符号侧全部值」; `__int128`(16) vs `unsigned long
        // long`(8) 这类跨档因此仍停在有符号侧, 与 gcc 一致。
        if rank(higher) > rank(lower) && higher.size() > lower.size() {
            return higher.clone();
        }
        // 同秩时: 有符号无法表示无符号的全部值, 转为对应无符号类型
        match higher {
            Int => UInt,
            Long => ULong,
            LongLong => ULongLong,
            Int128 => UInt128,
            _ => higher.clone(),
        }
    }

    /// 复数 / 虚数算术的**实型**公共类型 (C11 6.3.1.8 + G.6.4.4)。
    ///
    /// `_Complex` / `_Imaginary` 运算的结果 shape 由它的**实型**决定, 而实型
    /// 就是两侧实型参加通常算术转换的结果 —— 浮点秩高于任何整数秩, 故只要
    /// 一侧是浮点, 公共实型必为两者中较宽的浮点族类型; 两侧皆整数时退回
    /// 整数【usual_arith_type】这条单一真源。本函数是前端 `_Complex` /
    /// `_Imaginary` 推导与标量浮点臂共用的唯一口径。
    ///
    /// 旧写法在复数/虚数推导里按 `size()` 比较内型, 而 `int` 与 `float` 同为
    /// 4 字节 —— `4 * _Complex_I` 的实型被判成 `int`, 于是浮点分量的**位模式**
    /// 当成整数值 (`zf = 3 + 4*_Complex_I` 虚部读出 0x40800000 = 1082130432)。
    pub fn common_real_type(&self, other: &Type) -> Type {
        let frank = |t: &Type| -> i32 {
            match t {
                Type::LongDouble => 3,
                // binary128 的秩高于 x87 80-bit 扩展精度。
                Type::Float128 => 4,
                Type::Double => 2,
                Type::Float => 1,
                _ => 0,
            }
        };
        if frank(self) > 0 || frank(other) > 0 {
            // 至少一侧是浮点: 整数侧的值表示必须先进入浮点域, 不得当候选实型
            return if frank(self) >= frank(other) {
                self.clone()
            } else {
                other.clone()
            };
        }
        self.usual_arith_type(other)
    }

    pub fn layout_struct(fields: &mut [Field], is_union: bool) {
        Self::layout_struct_with_pack(fields, is_union, None);
    }

    /// 按对齐限制布局: max_align = None 用自然对齐, Some(n) 把字段对齐限制为 n
    /// (实现 #pragma pack(n): 把结构体内部所有字段对齐不超过 n 字节)
    pub fn layout_struct_with_pack(fields: &mut [Field], is_union: bool, max_align: Option<usize>) {
        // 实际应用的对齐: 考虑字段级 aligned 属性, 然后应用 pack 限制
        // field_align > natural alignment, 然后 min(max_align, alignment)
        let eff = |f: &Field| -> usize {
            let nat = match f.field_align {
                Some(a) => a, // 字段级 aligned 覆盖自然对齐
                None => f.ty.align(),
            };
            let nat = nat.max(1); // 防止对齐为 0 导致后续 underflow
            match max_align {
                Some(n) if n < nat => n,
                _ => nat,
            }
        };
        if is_union {
            for f in fields.iter_mut() {
                f.offset = 0;
            }
        } else {
            // 位域位置的唯一算法在 `crate::bitfield_layout` —— C++ 布局层
            // (`cpp::abi_layout::compute_class`) 调的是同一份代码。两侧若各写一份,
            // `offsetof` 折叠值与发射出去的字段表就会漂移, 成员读静默落在错误的位上。
            use crate::bitfield_layout::{BitFieldCursor, BitFieldSpec};
            let mut cur = BitFieldCursor::new(0);

            for f in fields.iter_mut() {
                if let Some(bw) = f.bit_width {
                    let (off, bit) = cur.place_bitfield(&BitFieldSpec {
                        container_bytes: f.ty.size() as u64,
                        align_bytes: eff(f) as u64,
                        bit_width: bw,
                        packed: f.field_packed,
                        named: !f.name.is_empty(),
                    });
                    f.offset = off as usize;
                    f.bit_offset = bit;
                } else {
                    // 位域位置的唯一真源是 `cur`：放普通成员时 `place_object` 会把位位置
                    // 对齐到该成员的字节边界，自然收掉前面未关闭的位域单元（gcc 只把已占用
                    // 位向上取整到字节边界，剩余字节仍可放本成员）。旧算法那四个
                    // `unit_*` / `next_bit` 状态量已由游标的 `pos` 单一表达。
                    // 柔性数组 (零长数组): 不贡献大小
                    if let Type::Array(_, ArraySize::Const(0)) = &f.ty {
                        f.offset = cur.place_object(0, eff(f).max(1) as u64) as usize;
                        continue;
                    }
                    let a = eff(f);
                    let size = if matches!(&f.ty, Type::Array(_, ArraySize::Const(0))) {
                        0
                    } else {
                        f.ty.size()
                    };
                    f.offset = cur.place_object(size as u64, a as u64) as usize;
                }
            }
        }
    }

    /// packed 结构体布局: 所有字段对齐为 1, 无填充
    pub fn layout_struct_packed(fields: &mut [Field], is_union: bool) {
        if is_union {
            for f in fields.iter_mut() {
                f.offset = 0;
            }
        } else {
            // packed 模式: 位域连续排列, 不强制容器类型切换时对齐.
            // 使用全局位位置 (global_bit_pos) 跟踪下一个可用位.
            let mut global_bit_pos: u32 = 0;
            for f in fields.iter_mut() {
                if let Some(bw) = f.bit_width {
                    if bw == 0 {
                        // 零宽度位域: 对齐到容器类型的自然对齐边界
                        // (packed 模式下, 容器的对齐为 1, 但零宽度位域仍需要
                        // 对齐到其类型的自然边界, 如 long long 对齐到 8 字节)
                        let container_align = f.ty.align();
                        let container_bits = (container_align * 8) as u32;
                        let align_bits = container_bits;
                        if !global_bit_pos.is_multiple_of(align_bits) {
                            global_bit_pos = (global_bit_pos + align_bits - 1) & !(align_bits - 1);
                        }
                        f.offset = (global_bit_pos / 8) as usize;
                        f.bit_offset = 0;
                        continue;
                    }
                    f.offset = (global_bit_pos / 8) as usize;
                    f.bit_offset = global_bit_pos % 8;
                    global_bit_pos += bw;
                } else {
                    // 非位域字段: 对齐到下一个字节边界
                    if !global_bit_pos.is_multiple_of(8) {
                        global_bit_pos = (global_bit_pos + 7) & !7;
                    }
                    f.offset = (global_bit_pos / 8) as usize;
                    global_bit_pos += (f.ty.size() * 8) as u32;
                }
            }
        }
    }
}

pub fn int_t() -> Type {
    Type::Int
}

/// Compact one-line summary of a Type for debug prints (avoids noisy {:?} dumps).
pub fn type_kind_summary(ty: &Type) -> String {
    match ty {
        Type::Void => "void".into(),
        Type::Bool => "bool".into(),
        Type::Char => "char".into(),
        Type::SChar => "schar".into(),
        Type::UChar => "uchar".into(),
        Type::Char8 => "char8".into(),
        Type::Char16 => "char16".into(),
        Type::Char32 => "char32".into(),
        Type::Short => "short".into(),
        Type::UShort => "ushort".into(),
        Type::Int => "int".into(),
        Type::UInt => "uint".into(),
        Type::Long => "long".into(),
        Type::ULong => "ulong".into(),
        Type::LongLong => "longlong".into(),
        Type::ULongLong => "ulonglong".into(),
        Type::Int128 => "int128".into(),
        Type::UInt128 => "uint128".into(),
        Type::BitInt { bits, .. } => format!("bitint{}", bits),
        Type::Float => "float".into(),
        Type::Double => "double".into(),
        Type::LongDouble => "longdouble".into(),
        Type::Float128 => "float128".into(),
        Type::Fract => "fract".into(),
        Type::Accum => "accum".into(),
        Type::Complex(inner) => format!("complex({})", type_kind_summary(&inner.base)),
        Type::Imaginary(inner) => format!("imag({})", type_kind_summary(&inner.base)),
        Type::Ptr(inner) => format!("*({})", type_kind_summary(&inner.base)),
        Type::Array(inner, n) => format!("[{:?}]({})", n, type_kind_summary(&inner.base)),
        Type::Vector(inner, n) => format!("vec{}({})", n, type_kind_summary(&inner.base)),
        Type::Func(ret, params) => {
            let params: Vec<String> = params.iter().map(|p| type_kind_summary(&p.base)).collect();
            format!("Func({})({})", type_kind_summary(&ret.base), params.join(","))
        },
        Type::Struct(name, _, _, _, _) => format!("struct {}", name),
        Type::Union(name, _, _, _, _) => format!("union {}", name),
        Type::Enum(name, _, _) => format!("enum {}", name),
        Type::Named(name) => format!("named {}", name),
        Type::Atomic(inner) => format!("atomic({})", type_kind_summary(&inner.base)),
    }
}
pub fn long_t() -> Type {
    Type::Long
}
pub fn void_t() -> Type {
    Type::Void
}
pub fn char_t() -> Type {
    Type::Char
}

/// 简洁的 C 风格类型名 (用于诊断与字符串化)
impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Void => write!(f, "void"),
            Type::Bool => write!(f, "_Bool"),
            Type::Char => write!(f, "char"),
            Type::SChar => write!(f, "signed char"),
            Type::UChar => write!(f, "unsigned char"),
            Type::Char8 => write!(f, "char8_t"),
            Type::Char16 => write!(f, "char16_t"),
            Type::Char32 => write!(f, "char32_t"),
            Type::Short => write!(f, "short"),
            Type::UShort => write!(f, "unsigned short"),
            Type::Int => write!(f, "int"),
            Type::UInt => write!(f, "unsigned int"),
            Type::Long => write!(f, "long"),
            Type::ULong => write!(f, "unsigned long"),
            Type::LongLong => write!(f, "long long"),
            Type::ULongLong => write!(f, "unsigned long long"),
            Type::Int128 => write!(f, "__int128"),
            Type::UInt128 => write!(f, "__uint128_t"),
            Type::BitInt { bits, unsigned } => {
                if *unsigned {
                    write!(f, "unsigned _BitInt({})", bits)
                } else {
                    write!(f, "_BitInt({})", bits)
                }
            },
            Type::Float => write!(f, "float"),
            Type::Double => write!(f, "double"),
            Type::LongDouble => write!(f, "long double"),
            Type::Float128 => write!(f, "__float128"),
            Type::Fract => write!(f, "_Fract"),
            Type::Accum => write!(f, "_Accum"),
            Type::Complex(inner) => write!(f, "_Complex {}", inner),
            Type::Imaginary(inner) => write!(f, "_Imaginary {}", inner),
            Type::Ptr(inner) => write!(f, "{}*", inner),
            Type::Array(inner, sz) => match sz {
                ArraySize::Const(n) => write!(f, "{}[{}]", inner, n),
                ArraySize::Var(_) => write!(f, "{}[]", inner),
            },
            Type::Vector(inner, n) => {
                write!(f, "__attribute__((vector_size({}))){}", n * inner.size() * 8, inner)
            },
            Type::Struct(name, _, _, _, _) => write!(f, "struct {}", name),
            Type::Union(name, _, _, _, _) => write!(f, "union {}", name),
            Type::Enum(name, _, _) => write!(f, "enum {}", name),
            Type::Func(ret, params) => {
                write!(f, "(")?;
                for (i, p) in params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}", p)?;
                }
                write!(f, ") -> {}", ret)
            },
            Type::Named(name) => write!(f, "{}", name),
            Type::Atomic(inner) => write!(f, "_Atomic({})", inner),
        }
    }
}

/// 在字段列表中递归查找字段 (支持匿名 struct/union 透明穿透)
/// 返回 (找到的 Field, 累计偏移)
pub fn find_field<'a>(fields: &'a [Field], name: &str) -> Option<(&'a Field, usize)> {
    // 1. 直接查找
    if let Some(f) = fields.iter().find(|f| f.name == name) {
        return Some((f, 0));
    }
    // 2. 递归查找匿名 struct/union 字段
    for f in fields.iter() {
        if f.name.is_empty() {
            if let Type::Struct(_, inner, _, _, _) | Type::Union(_, inner, _, _, _) = &f.ty {
                if let Some((found, inner_off)) = find_field(inner, name) {
                    return Some((found, f.offset + inner_off));
                }
            }
        }
    }
    None
}

/// 是否为零长度数组 (Flexible Array Member 形式 `T a[]` 或 `T a[0]`).
/// ISO C99 6.7.2.1 规定这种成员必须出现在结构体末尾且结构体必须至少含
/// 一个具名字段 (`more than one named member`). 实际验证在 parser.rs 完成.
pub fn is_zero_sized_array(ty: &Type) -> bool {
    matches!(ty, Type::Array(_, ArraySize::Const(0)))
}

impl Expr {
    pub fn ty(&self) -> Type {
        match self {
            Expr::Int { ty, .. }
            | Expr::Float { ty, .. }
            | Expr::ComplexLit { ty, .. }
            | Expr::ComplexIntLit { ty, .. }
            | Expr::Real { ty, .. }
            | Expr::Imag { ty, .. }
            | Expr::String { ty, .. }
            | Expr::Char { ty, .. }
            | Expr::Ident { ty, .. }
            | Expr::Binop { ty, .. }
            | Expr::Unary { ty, .. }
            | Expr::Call { ty, .. }
            | Expr::Assign { ty, .. }
            | Expr::Cond { ty, .. }
            | Expr::Index { ty, .. }
            | Expr::Member { ty, .. }
            | Expr::AddrOf { ty, .. }
            | Expr::Deref { ty, .. }
            | Expr::PostInc { ty, .. }
            | Expr::PostDec { ty, .. }
            | Expr::PreInc { ty, .. }
            | Expr::PreDec { ty, .. }
            | Expr::Comma { ty, .. }
            | Expr::LabelAddr { ty, .. }
            | Expr::CompoundLit { ty, .. } => ty.clone(),
            Expr::AsmExpr { ty, .. } => ty.clone(),
            Expr::VaArg { ty, .. } => ty.clone(),
            Expr::VaArgPack { ty, .. } => ty.clone(),
            Expr::Cast { ty, .. } => ty.clone(),
            Expr::InitList { ty, .. } => ty.clone(),
            // `sizeof`/`_Alignof`/`offsetof` 的结果类型是 **`size_t`**（C11 6.5.3.4p4 与
            // 7.19p3；LP64 上就是 `unsigned long`），不是 `int`。以前这里写死 `Type::Int`，
            // 子表达式一旦参与类型推导就错：`__auto_type b = sizeof(x) - 1;` 与
            // `typeof(sizeof(x) - 1)` 在 dcc 里推成 **有符号 int**（实测：同一段表达式
            // gcc 给 `unsigned long`，见 `.work_tmp/auto_type_probe.c` 的 a3/a4 两形），
            // 于是内核 `min()/max()` 里的 `is_signed_type(typeof(...))` 判定走错臂，
            // `__compiletime_assert_NNN` 那一族死臂折不掉（实测 `lib/kstrtox.o` 11 条）。
            Expr::SizeofTy { .. }
            | Expr::SizeofExpr { .. }
            | Expr::AlignofTy { .. }
            | Expr::AlignofExpr { .. } => Type::ULong,
            // `offsetof` 自带 `result_ty`（parser 写的），跟着它走而不是另定一套。
            Expr::Offsetof { data, .. } => data.result_ty.clone(),
            Expr::StmtExpr { ty, .. } => ty.clone(),
        }
    }
}

/// 这个声明的**每一次访问本身是不是可观察事件**。
///
/// 为什么需要它（而且只能放在 `ast.rs`）：`volatile`/`_Atomic`/段限定记在
/// [`VarDecl::quals`] / [`VarDecl::addr_space`] 上，**不在表达式里**：发射器与优化器
/// 拿到一条 `Expr::Ident` 时只能看到名字，看到不了限定符。以前同一个判断有两份写法
/// （`codegen::x86_64::emit::func_setup::frame_access_is_volatile` 与 `ast_gvn` 里的
/// `volatile_globals`），而它们面不同（前者只问局部，后者只问文件作用域）。
/// 本函数只回答「这个声明可不可观察」，**谁的**（局部/全局）由调用方的名字集决定。
///
/// 段限定（`__seg_gs`/`__seg_fs`）在本后端不会发段前缀，但它与 volatile 同类：值可能被
/// 外部（per-cpu 基址、信号）改动，所以一并排除，宁可少削一条。
pub fn var_decl_access_is_observable(v: &VarDecl) -> bool {
    v.quals.is_volatile()
        || v.quals.is_atomic()
        || !matches!(v.addr_space, AddrSpace::None)
        || matches!(v.ty, Type::Atomic(_))
}

/// Returns true if the type or any nested QualType carries volatile qualifier.
/// Used by optimization passes to protect volatile accesses from elimination.
pub fn type_has_volatile(ty: &Type) -> bool {
    match ty {
        Type::Ptr(inner)
        | Type::Array(inner, _)
        | Type::Atomic(inner)
        | Type::Complex(inner)
        | Type::Imaginary(inner)
        | Type::Vector(inner, _) => inner.quals.is_volatile() || type_has_volatile(&inner.base),
        Type::Func(ret, params) => {
            ret.quals.is_volatile()
                || type_has_volatile(&ret.base)
                || params
                    .iter()
                    .any(|p| p.quals.is_volatile() || type_has_volatile(&p.base))
        },
        Type::Enum(_, _, Some(inner)) => {
            inner.quals.is_volatile() || type_has_volatile(&inner.base)
        },
        _ => false,
    }
}
