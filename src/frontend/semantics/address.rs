// src/semantics.rs - 后端无关的语义层: 对象解析 + 地址计算
//
// 三层架构:
//   Layer 1: 对象解析 (resolve) -- 源名称 -> 对象身份 + 存储信息
//   Layer 2: 地址计算 (address) -- lvalue 表达式 -> AddressDescriptor
//   Layer 3: 按上下文物化 (materialize) -- 后端特定, 在各后端实现
//
// 本文件仅包含 Layer 1+2 的类型定义和后端无关的计算逻辑。
// Layer 3 的指令发射由各后端 (x86_64, aarch64, riscv64) 自行实现。

use crate::ast::{self, find_field, ArraySize, Expr, Type};

/// Recognise the C idiom `*(T *)&x` when `x` is a scalar object whose storage
/// size matches `T` and both are plain integer/pointer types.  On the target
/// this is a bit-preserving alias of `(T)x` for reads and an assignment to `x`
/// for writes; treating it as such keeps `x` promotable to an SSA value instead
/// of forcing a stack home solely because its address was taken.
pub fn scalar_alias_deref(cast_expr: &Expr, deref_ty: &Type) -> Option<(ast::Ident, Type, Type)> {
    let Expr::Cast {
        ty: Type::Ptr(qt),
        e: inner,
        ..
    } = cast_expr
    else {
        return None;
    };
    if qt.is_volatile() || qt.base != *deref_ty {
        return None;
    }
    let Expr::AddrOf { e: id, .. } = inner.as_ref() else {
        return None;
    };
    let Expr::Ident {
        name, ty: var_ty, ..
    } = id.as_ref()
    else {
        return None;
    };
    fn bit_alias_scalar(ty: &Type) -> bool {
        matches!(
            ty,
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
                | Type::Long
                | Type::ULong
                | Type::LongLong
                | Type::ULongLong
                | Type::Ptr(_)
        )
    }
    if !bit_alias_scalar(var_ty)
        || !bit_alias_scalar(deref_ty)
        || var_ty.size() == 0
        || var_ty.size() != deref_ty.size()
    {
        return None;
    }
    Some((name.clone(), var_ty.clone(), deref_ty.clone()))
}

// Layer 1: 对象解析 (resolve)

/// 源名称解析后的对象身份。
/// 仅回答 "这个名字指的是哪个对象", 不含类型/偏移/地址。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectIdentity {
    /// 栈局部变量 (非 VLA, 非 upvar)
    Local,
    /// VLA (变长数组, 大小在运行时确定)
    Vla,
    /// 全局对象 (文件级全局变量或 static local, 已解析为 globals map 键)
    Global { resolved_key: String },
    /// 嵌套函数的 upvar (来自父帧的捕获变量)
    Upvar,
}

/// 对象的存储信息。
/// 由 Layer 1 产出, 供 Layer 2 地址计算使用。
#[derive(Debug, Clone)]
pub struct StorageInfo {
    pub class: StorageClass,
    pub obj_type: StorageType,
    /// 全局对象的已解析符号键 (用于重定位)。仅 Global 身份有值。
    pub symbol_key: Option<String>,
    /// 栈帧偏移。仅 Local/Vla/Upvar 有值。
    pub stack_offset: Option<i64>,
    /// 是否为 TLS (线程局部存储) 对象。
    pub is_tls: bool,
    /// 该名字当下的家（后端分配器或用户 `register asm` 登记）。`None` 表示后端
    /// 没有为它登记家，按栈槽处理。语义层不解释 `Location` 的内容，只用它回答
    /// 一个事实：**值还在不在 `stack_offset` 那张帧槽里**。非栈家（物理寄存器 /
    /// spill 槽）必须让描述符记住「按名字经家的单一读入口取值」，不能在偏移上
    /// 直接 load —— 否则同一个变量出现了两个家（写寄存器、读栈槽）。
    pub home: Option<crate::location::Location>,
}

/// 存储类别。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageClass {
    /// 栈上局部变量 (固定大小数组或标量)
    Stack,
    /// 全局数据段 (data/bss/rodata)
    GlobalData,
    /// 线程局部存储 (TLS)
    GlobalTLS,
    /// 嵌套函数的 upvar
    Upvar,
}

/// 简化的存储类型 (仅地址计算需要的信息)。
/// 与完整 Type 的区别: 不包含 qualifiers, 不区分 signed/unsigned char 等。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageType {
    Scalar {
        size: usize,
    },
    Array {
        elem_size: usize,
        count: Option<usize>,
    },
    Pointer {
        pointee_size: usize,
    },
    Aggregate {
        size: usize,
    },
    Vector {
        elem_size: usize,
        count: usize,
    },
    Complex {
        inner_size: usize,
    },
    /// VLA: 元素大小已知, 但总大小/计数在运行时确定。
    Vla {
        elem_size: usize,
    },
}

// Layer 2: 地址计算 (address)

/// 地址描述符: 一个 lvalue 表达式的地址语义。
/// 不包含任何寄存器/指令信息, 纯数据。
#[derive(Debug, Clone)]
pub struct AddressDescriptor {
    /// 基址来源
    pub base: AddressBase,
    /// 字节偏移 (可能含运行时分量)
    pub offset: ByteOffset,
    /// 元素信息 (地址指向的对象的类型特征)
    pub element_info: ElementInfo,
}

/// 基址来源: 如何获取对象的起始地址。
#[derive(Debug, Clone)]
pub enum AddressBase {
    /// 栈帧偏移: base = FP + offset (数组取地址, 如 LEA r13+offset)
    StackFrame { offset: i64 },
    /// 栈槽加载: base = LOAD(FP + offset) (指针/VLA 需从栈上加载值)
    StackSlotLoad { offset: i64 },
    /// 全局符号地址: base = &symbol (数组取地址, 如 RIP-relative LEA)
    GlobalSymbolAddr { symbol_key: String },
    /// 全局符号加载: base = LOAD(&symbol) (指针需加载值)
    GlobalSymbolLoad { symbol_key: String },
    /// Upvar 加载: base = LOAD(FP + upvar_offset)
    UpvarLoad { offset: i64 },
    /// 基址是一个**指针值 rvalue** (不是 lvalue): 直接求值该表达式即得地址。
    /// 例如 `*(p + 2)[i]` / `f()[i]` 的下标基址 —— 旧实现在这里返回
    /// `StackFrame { offset: 0 }` 占位描述符, 后端把它当成真帧基址物化,
    /// 于是静默读到栈底垃圾。
    ComputedAddr { expr: Box<Expr> },
    /// 局部标量/指针的名字有**非栈家**（物理寄存器或 spill 槽）：值不在
    /// `stack_offset` 那张槽里，后端必须按名字走 `home_for` 的单一读入口。
    /// 旧实现无条件给 `StackSlotLoad`，于是绑了寄存器的指针（如 Lua 的
    /// `base`/`pc`）在下标/箭头基址处仍读栈槽，读到从未写入的垃圾 —— 这正是
    /// 指针绑定在 364 语料上炸出十个 SEGV 的根因（见）。
    HomeLoad { name: String },
    /// 语义层无法给出基址 (既不是 lvalue 也不是指针 rvalue)。后端遇到它
    /// 必须整体退回自己的旧路径, 不允许用占位地址静默发指令。
    Unknown,
    /// 来自另一个表达式的地址 (递归, 如 s.arr[i])
    ExprAddr { sub: Box<AddressDescriptor> },
    /// 子表达式是指针 lvalue: 先取其地址并加载指针值作为基址。
    PointerValue { sub: Box<AddressDescriptor> },
}

/// 字节偏移: 可能是编译期常量, 也可能含运行时分量。
#[derive(Debug, Clone)]
pub enum ByteOffset {
    /// 编译期常量偏移
    Constant(i64),
    /// 运行时下标项序列 (**外 → 内** 顺序, 至少一项) + 常量补数。
    ///
    /// 每一项描述 `Expr::Index` 链上**一层**运行时下标 (stride + 该层下标
    /// 表达式)。旧表示只有一个运行时槽 (`Runtime { stride, addend }`),
    /// `add_byte_offsets` 遇到第二个运行时项只能保留第一个并静默丢弃后者,
    /// 于是多维下标 (`a[i][j][k]` / `a[i][2][k]` / `a[i][j][3]`) 的地址直接
    /// 算错 —— 行 stride 塌缩。现在描述符自描述每一项, 后端按序累加,
    /// 调用点不再需要「本层 idx 是否就是那个运行时下标」这类猜测。
    Runtime {
        terms: Vec<RuntimeIndexTerm>,
        addend: i64,
    },
    /// VLA 运行时 stride: stride 在运行时才知道 (需要从 VLA 元数据槽加载)。
    /// 只描述**单层** VLA 下标; 与其它运行时项共存时合并为
    /// [`ByteOffset::Unsupported`]。
    VlaRuntime { index: Box<Expr>, addend: i64 },
    /// 语义层无法表达的偏移组合 (两个 VLA 层共存等)。后端遇到它必须整体
    /// 退回自己的旧路径 —— 不允许像旧实现那样静默丢弃一个下标项。
    Unsupported,
}

/// [`ByteOffset::Runtime`] 的一项: `a[...][idx]` 中某一层运行时下标。
#[derive(Debug, Clone)]
pub struct RuntimeIndexTerm {
    /// 该层元素大小 (下标每加一递增的字节数)
    pub stride: usize,
    /// 该层的下标表达式 (运行时求值)
    pub index: Expr,
}

/// 元素信息: 地址计算完成后, 元素是什么类型。
#[derive(Debug, Clone)]
pub struct ElementInfo {
    pub size: usize,
    pub kind: ElementKind,
}

/// 元素种类: 决定 Layer 3 物化时的行为。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementKind {
    /// 标量: 直接加载/存储
    Scalar,
    /// 数组元素: 需要衰减为首元素地址
    Array {
        elem_size: usize,
        count: Option<usize>,
    },
    /// 聚合 (struct/union >8B): 需要地址或整体拷贝
    Aggregate { size: usize },
    /// 复数: 实部 + 虚部
    Complex { inner_size: usize },
    /// SIMD 向量
    Vector { elem_size: usize, count: usize },
}

// Layer 3: 物化动作 (后端特定)

/// 物化动作: 给定地址, 要做什么。
/// 由 Layer 2 产出, Layer 3 (各后端) 消费。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterializeAction {
    /// 取地址: &arr[i] -- 地址本身是结果, 不做加载
    TakeAddress,
    /// 标量加载: arr[i] 作为右值 -- 从地址读取值到寄存器
    LoadScalar,
    /// 标量存储: arr[i] = val 的左侧 -- 向地址写入
    StoreScalar,
    /// 数组衰减: arr[i] 的元素是数组 -- 地址退化为指针 (不加载)
    ArrayDecay,
    /// 聚合加载: 元素是 struct/union >8B -- 返回地址供调用方拷贝
    AggregateLoad,
    /// 聚合存储: 元素是 struct/union >8B -- 整体拷贝 (rep movsb)
    AggregateStore,
    /// 复数加载
    ComplexLoad,
    /// 复数存储: 实部 [addr], 虚部 [addr+inner_size]
    ComplexStore,
}

// ObjectResolver trait: 后端向语义层提供名字查找能力的接口

/// 对象解析上下文。每个后端实现此 trait 提供名字查找能力。
///
/// 这是 Layer 1 与后端的唯一接口。后端通过实现此 trait,
/// 将 var_map / vla_offsets / upvar_offsets / globals / static_local_map
/// 等内部状态统一暴露为语义层的查询结果。
pub trait ObjectResolver {
    /// 解析源名称的对象身份 (纯名字查找, 不查类型)。
    fn resolve_identity(&self, name: &str) -> ObjectIdentity;

    /// 根据对象身份获取存储信息 (查类型、符号、偏移)。
    fn resolve_storage(&self, id: &ObjectIdentity, name: &str) -> StorageInfo;

    /// 判断名称是否为局部名字 (栈变量/VLA/upvar)。
    fn is_local_name(&self, name: &str) -> bool;

    /// 将不完整 (字段为空的前向声明) struct/union 类型补全为完整定义。
    ///
    /// 字段访问链中指针字段携带的类型可能来自结构体**定义之前**的指针
    /// 声明 (SQLite: `typedef struct VdbeSorter VdbeSorter;` 远早于
    /// `struct VdbeSorter {...}`), parser 无法回填已嵌入其它字段类型里的
    /// 不完整实体, 导致语义层在该实体上取字段偏移得到 0。各后端用自己的
    /// 完整类型表补全; 默认实现原样返回 (类型已完整或无补全能力时)。
    fn resolve_complete_ty(&self, ty: &Type) -> Type {
        ty.clone()
    }
}

// Layer 2 核心函数: 地址计算 (后端无关)

/// 地址计算的上下文信息。
/// 提供 Layer 2 需要但不在 ObjectResolver 中的信息。
pub struct AddressContext {
    /// 当前函数是否嵌套函数 (影响 upvar 查找)
    pub is_nested: bool,
}

/// 计算 lvalue 表达式的地址描述符 (后端无关)。
///
/// 递归处理: Ident, Index, Member, Deref, Cast 的组合。
/// 这是 C 语义的核心: arr[i].field->member[j] 的地址计算。
///
/// `ctx` 只携带 `is_nested` (为嵌套函数 upvar 查找预留), 当前地址计算
/// 并不读取它, 故不再沿递归透传 (递归实体见私有 `lvalue_address`),
/// 保留该形参只为不改动后端现有调用点。
pub fn compute_lvalue_address<R: ObjectResolver>(
    resolver: &R,
    expr: &Expr,
    _ctx: &AddressContext,
) -> AddressDescriptor {
    lvalue_address(resolver, expr)
}

/// 下标基座是否是「描述符已经落在指针**值**上」还是「落在指针槽地址上」。
///
/// 需要补一次 LOAD 的只有 `Index` / `Deref`：
/// - `X[i]` 的描述符恒是第 i 个元素的**地址**（哪怕基座自己已经是
///   PointerValue —— 那层下标是在「已 load 出的指针值」上叠加的）；
/// - `*p` 的描述符是 ExprAddr，即对象地址本身。
///
/// 不在此列（描述符就是值，再补 LOAD 会多数一次解引用）：
/// - `Member`（arrow 与 dot 两臂都对指针字段包了 PointerValue，见下方
///   `lvalue_address`）—— dot 臂以前不包、只靠本函数的补偿，现在两侧
///   同时生效就会多 load 一次（SQLite `sqlite3Autoext.aExt[nExt] = xInit`
///   被发成 `**(…)` 写空指针，启动即段错误）；
/// - `Ident` 指针：StackSlotLoad/GlobalSymbolLoad/HomeLoad 求值即加载；
/// - Call / String 等 rvalue 指针：ComputedAddr，其值即地址。
///
/// `Cast` 透明穿透 —— `((char*)foo[0])[0]` 的基座就是 `Cast(Index)`，而
/// Cast arm 原样返回内层描述符（槽地址）。Cast 递归时要求内层操作数
/// 也是指针类型：`((char(*)[4])a[0])[0]` 这种「槽里存的是数组对象」的形状
/// 穿后不是指针，其值即地址，再补 LOAD 会把数组内容当指针解引用。
fn is_memory_ptr_lvalue_base(e: &Expr) -> bool {
    match e {
        Expr::Index { .. } | Expr::Deref { .. } => true,
        Expr::Cast { e, .. } => {
            matches!(e.ty(), Type::Ptr(_)) && is_memory_ptr_lvalue_base(e.as_ref())
        },
        _ => false,
    }
}

/// `compute_lvalue_address` 的递归实现: 只携带真正参与地址计算的参数。
fn lvalue_address<R: ObjectResolver>(resolver: &R, expr: &Expr) -> AddressDescriptor {
    match expr {
        Expr::Ident { name, ty, .. } => {
            let id = resolver.resolve_identity(&name.name);
            let storage = resolver.resolve_storage(&id, &name.name);
            address_from_storage(storage, ty, &name.name)
        },

        Expr::Index {
            arr,
            idx,
            ty: elem_ty,
            ..
        } => {
            // Index 臂按上游成套装法：`is_memory_ptr_lvalue_base` 既服务本臂，也服务
            // 下面 `Expr::Member` arrow 臂（非冲突区）的 `needs_ptr_load`，两处必须同
            // 口径；否则 Member 臂会多/少一次解引用。本仓的 `value_address` /
            // `needs_load_for_value` 仍服务于 `Expr::Deref` 臂，那条真源不在这里丢。
            // 数组/向量对象下标: 基址就是对象地址。
            // 指针下标分两种:
            // - arr 是 Ident Ptr (如 p[0], ep->rx_ring[i]): lvalue_address 已
            //   StackSlotLoad 出指针值本身, 直接加下标即可, 无需补 LOAD。
            // - arr 是 Member (arrow 或 dot, 如 s.p[i] / row->cells[i]): 两个
            //   member arm 都对指针字段包了 PointerValue, 描述符就是指针值,
            //   同样无需补 LOAD。
            // - arr 是 Index (嵌套下标, 如 argv[n][0], 其中 argv: char**): 内层
            //   Index 返回的是「&argv[n]」(指针槽地址), 不是 argv[n] 这个 char*
            //   值; 需 LOAD 一次 8 字节才能拿到内层字符串地址.
            let base_addr = lvalue_address(resolver, arr);
            // 是否需要补一次 LOAD 才能拿到指针值? 判据单一入口见
            // [`is_memory_ptr_lvalue_base`]。
            // 适用场景:
            //   - arr 是 Index (嵌套下标, 如 argv[n][0]) —— 内层 Index
            //     给出「&argv[n]」(指针槽地址), 需再 load 8 字节取 char*.
            //   - arr 是 Deref (如 (*f())[i], 其中 f(): T**) —— lvalue_address
            //     给出的是「&(*f())」(即 f() 返回的 T* 指针所在槽的地址),
            //     需再 load 8 字节取出真正的 T* 才能做下标算术.
            //     glibc isspace 宏展开为 (*__ctype_b_loc())[c], 正属此形状.
            //   - arr 是 Cast (如 ((char*)foo[0])[0]) —— Cast arm 透明穿透到
            //     内层, 描述符仍是「指针槽地址」; 漏判时下标基址被当成槽地址
            //     本身, 少一次解引用 (921019-1.c 段错误/abort 的根因).
            // 不适用:
            //   - arr 是 Ident Ptr (p[i]) —— StackSlotLoad 已 load 出指针值
            //   - arr 是 Member Ptr (s.p[i] / row->cells[i]) —— member 臂已包
            //     PointerValue, 在这里再补一次就是多一次解引用
            //   - arr 是 String / Call / 其他 rvalue 指针 —— 其值本身就是地址,
            //     套上 PointerValue 会多 load 一次 (把字符串首 8 字节当指针,
            //     导致 L"..."[i] 解引用垃圾地址 segfault).
            //
            // 这里**不能**再加「基址已是 PointerValue 就跳过」的守卫: PointerValue
            // 只有配合 Constant 偏移时才表示「已 load 出的指针值」; 一旦本描述符
            // 还带运行时下标 (`p->pp[i]` / `s.pp[i]`), 它表示的是**第 i 个指针槽的
            // 地址**, 下一层 [j] 必须先 load 那个槽。旧守卫把这层区分吞掉, 于是
            // `volatile u32 **ap; ap[i][j]` 被物化成 `*(u32*)(ap + i*8 + j*4)` ——
            // 少一次解引用, 读到的是指针数组自己的字节 (SQLite walFramePgno 返回
            // 指针高低半当页号, walfault-10 九例「wrong # of entries in index」根因)。
            let needs_pointer_load =
                matches!(arr.ty(), Type::Ptr(_)) && is_memory_ptr_lvalue_base(arr.as_ref());
            let base_addr = if needs_pointer_load {
                AddressDescriptor {
                    base: AddressBase::PointerValue {
                        sub: Box::new(base_addr),
                    },
                    offset: ByteOffset::Constant(0),
                    element_info: element_info_from_type(elem_ty),
                }
            } else {
                base_addr
            };
            let idx_offset = compute_index_offset(idx, elem_ty);
            combine_address(base_addr, idx_offset, elem_ty)
        },

        Expr::Member {
            expr: base,
            field,
            is_arrow,
            ty: member_ty,
            ..
        } => {
            if *is_arrow {
                // ptr->field: 基地址 = base 的 lvalue 地址, 再加字段偏移.
                // 若字段本身是指针 (如 elt1 是 bitmap_element*), 后续还会
                // 在它上面继续 ->field / [idx]。此时描述符指向的是 "指针字段
                // 所在的地址" (&ptr->field), 必须再 load 一次才能拿到指针值,
                // 否则内层偏移会被错误地叠加到基指针上 (如 bi->elt1->bits[0]
                // 被错算成 *(bi + 0x18) 而非 *(bi->elt1 + 0x18))。
                // 用 PointerValue 包一层: 后端物化时先算 &ptr->field, 再 load
                // 8 字节得到字段值 (指针), 后续偏移继续叠加在该值上。
                // 注意: 数组字段 (如 elt1->bits) 不包 — 数组退化为地址本身,
                // 不需要额外 load。
                let ptr_addr = lvalue_address(resolver, base);
                // 三种基址 (`StackFrame` / `GlobalSymbolAddr` / `ExprAddr`) 物化出来是
                // 「指针槽的地址」而不是「指针值」: `apOld[0]->aData` 的基址描述符是
                // &apOld[0], `(*pp)->f` 的是 pp 的值 (= &*pp)。字段偏移若直接叠在它们
                // 上就少了一次解引用 —— 读的是 apOld[10] 而非 apOld[0]->aData。
                // 包一层 PointerValue: 后端先物化槽地址、load 8 字节得到指针值,
                // 之后本层的字段偏移才加在值上 (与下方 Index 臂的 needs_pointer_load 同构)。
                //
                // **仅当基座本身是指针类型**才包: 数组/结构体基座的描述符虽然
                // 也是这三种形态之一, 但它物化出来就是对象地址 (C11 6.3.2.1p3
                // 数组衰减后的指针值)。再包一层 PointerValue 会把对象首 8 字节
                // 错当指针解引用 —— 20010409-1 的 `d->a[d->b]` (d: `B d[1]`)
                // 因此多 load 一次, 拿到 `a` (NULL) 而非 `&a`, 段错误。
                // 指针下标的描述符 (`t[i]`, t: T**) 物化出来是**第 i 个指针槽的
                // 地址**而不是指针值 —— 与 StackFrame / GlobalSymbolAddr / ExprAddr
                // 同属「槽地址」一类, 必须再 load 一次。旧判据只看描述符基址种类,
                // 而 `t[i]` 的基址在此已是 StackSlotLoad / PointerValue (值已加载),
                // 下标偏移叠在值上后恰好又是槽地址, 于是被误判为「已是值」:
                // `t[i]->sym[j]` 被发成 `t + i*8 + off(sym) + j` (少一次解引用),
                // 而 `t[i]->len` (字段偏移 0) 恰好掩盖了它 —— 内核 scripts/kallsyms
                // insert_real_symbols_in_table 因此在 O2 内联后读栈垃圾, 生成的
                // kallsyms_token_table 含控制字符, 汇编期 unterminated string。
                // 判据复用 Index 臂的单一入口 [`is_memory_ptr_lvalue_base`]:
                // Member (指针字段) 的描述符已是**值**, 不能进这一支, 否则
                // `a->b->c` 会被多数一次解引用。
                let needs_ptr_load = matches!(base_expr_ty(base), Type::Ptr(_))
                    && (is_memory_ptr_lvalue_base(base.as_ref())
                        || matches!(
                            ptr_addr.base,
                            AddressBase::StackFrame { .. }
                                | AddressBase::GlobalSymbolAddr { .. }
                                | AddressBase::ExprAddr { .. }
                        ));
                let ptr_addr = if needs_ptr_load {
                    let element_info = ptr_addr.element_info.clone();
                    AddressDescriptor {
                        base: AddressBase::PointerValue {
                            sub: Box::new(ptr_addr),
                        },
                        offset: ByteOffset::Constant(0),
                        element_info,
                    }
                } else {
                    ptr_addr
                };
                let field_offset = member_field_offset(resolver, base, field);
                let combined = add_constant_offset(ptr_addr, field_offset);
                // 若字段本身是指针 (如 elt1 是 bitmap_element*), 后续还会
                // 在它上面继续 ->field / [idx]。此时描述符指向的是 "指针字段
                // 所在的地址" (&ptr->field), 必须再 load 一次才能拿到指针值,
                // 否则内层偏移会被错误地叠加到基指针上 (如 bi->elt1->bits[0]
                // 被错算成 *(bi + 0x18) 而非 *(bi->elt1 + 0x18))。
                // 用 PointerValue 包一层: 后端物化时先算 &ptr->field, 再 load
                // 8 字节得到字段值 (指针), 后续偏移继续叠加在该值上。
                // 注意: 数组字段 (如 elt1->bits) 不包 — 数组退化为地址本身,
                // 不需要额外 load。
                // 链式箭头场景 (row->cells->data, 其中 cells 和 data 都是指针)
                // 也必须无条件再包一层: 内层 PointerValue 已经 load 过 cells
                // 指针值, 但 data 字段还需要从 cells 指向的 struct A 里再 load
                // 一次。之前的 `!matches!(combined.base, PointerValue)` guard
                // 在这里把第二层包装吞掉了, 导致 row->cells->data[col] 被编译
                // 成 row->cells[col] (少了一次 ->data 解引用)。
                if matches!(member_ty, Type::Ptr(_)) {
                    AddressDescriptor {
                        base: AddressBase::PointerValue {
                            sub: Box::new(combined),
                        },
                        offset: ByteOffset::Constant(0),
                        element_info: element_info_from_type(member_ty),
                    }
                } else {
                    AddressDescriptor {
                        element_info: element_info_from_type(member_ty),
                        ..combined
                    }
                }
            } else {
                // s.field: 在结构体地址上加字段偏移
                let struct_addr = lvalue_address(resolver, base);
                let field_offset = member_field_offset(resolver, base, field);
                let combined = add_constant_offset(struct_addr, field_offset);
                // VM struct (含 VLA 字段的 struct): 目标字段在首 VLA 字段之后时,
                // 静态字段偏移是基于 sizeof(VLA)=8 退化值算出来的, 不是真实运行时
                // 偏移 (真实偏移 = align_up(首 VLA 运行时大小 + 之前静态字段, 字段对齐)).
                // 语义层无法表达运行时偏移, 返回 Unsupported 让后端退回旧路径,
                // 由 gen_vm_member_offset 在运行时求值.
                let resolved_base_ty = resolver.resolve_complete_ty(&base_expr_ty(base));
                if is_vm_field_after_first_vla(&resolved_base_ty, &field.name) {
                    return AddressDescriptor {
                        offset: ByteOffset::Unsupported,
                        element_info: element_info_from_type(member_ty),
                        ..combined
                    };
                }
                // 与上方 is_arrow 臂同构: dot 指针成员的描述符同样指向
                // 「指针槽地址」(&s.p), 在其之上继续 ->field / [idx] 前必须
                // 先 load 出指针值。此前非 arrow 臂从不包 PointerValue, 只靠
                // Index 臂的 needs_pointer_load 补偿; 但首字段 (offset 0) 指针
                // 槽在描述符里没有可见边界, 且守卫会因外层链已含 PointerValue
                // 而跳过补偿, 这次必需的 load 被静默吞掉 —— 如
                // p->y.pTab->aCol[i] (aCol 是 Table 首字段) 被错算成
                // *(pTab + i*es) 而非 *(pTab->aCol + i*es), 少一次 load
                // (SQLite sqlite3ExprCanBeNull 段错误根因)。
                if matches!(member_ty, Type::Ptr(_)) {
                    AddressDescriptor {
                        base: AddressBase::PointerValue {
                            sub: Box::new(combined),
                        },
                        offset: ByteOffset::Constant(0),
                        element_info: element_info_from_type(member_ty),
                    }
                } else {
                    AddressDescriptor {
                        element_info: element_info_from_type(member_ty),
                        ..combined
                    }
                }
            }
        },

        Expr::Deref { e, ty, .. } => {
            // *p: p 的值就是目标地址。后端对 [`AddressBase::ExprAddr`] 的承诺是
            // 「递归物化子描述符即得本 lvalue 的地址」, 所以这里放进去的必须是
            // **p 的值** 而不是「p 所在的地址」—— 与 `Expr::Index` 的基数同一个
            // 问题、同一个真源 (见 [`value_address`])。C 前端很少生成 `*` 套 `*`
            // / `*` 套成员, 但 C++ native 把 lvalue→rvalue 统一降级成
            // `Deref(AddrOf(x))` 链, 于是 `(*pp)[i]` 变成 `Deref(Deref(AddrOf(pp)))`、
            // `hp->p` 变成 `Member(Deref(AddrOf(hp)))` —— 少一次加载就是拿「存放
            // 指针的位置」当指针用 (D80 的 C++ 面)。
            let ptr_addr = value_address(resolver, e);
            AddressDescriptor {
                base: AddressBase::ExprAddr {
                    sub: Box::new(ptr_addr),
                },
                offset: ByteOffset::Constant(0),
                element_info: element_info_from_type(ty),
            }
        },

        Expr::Cast { e, ty, .. } => {
            // (T)e 作为 lvalue: 穿透 cast, 直接计算内层地址
            let inner = lvalue_address(resolver, e);
            AddressDescriptor {
                element_info: element_info_from_type(ty),
                ..inner
            }
        },

        _ => {
            // 不是 lvalue: 若它是个指针 rvalue, 其**值**就是目标地址
            // (`*(e + 2)` / `f()[i]` 等形态的下标基址)。
            if matches!(expr.ty(), Type::Ptr(_)) {
                return AddressDescriptor {
                    base: AddressBase::ComputedAddr {
                        expr: Box::new(expr.clone()),
                    },
                    offset: ByteOffset::Constant(0),
                    element_info: ElementInfo {
                        size: expr.ty().size(),
                        kind: ElementKind::Scalar,
                    },
                };
            }
            // 其余非 lvalue: 明确标记为无法物化, 让后端退回旧路径
            // (旧实现返回 `StackFrame { offset: 0 }` 占位符 —— 那是个看起来
            // 合法的地址, 会把错误静默地编译进去)。
            AddressDescriptor {
                base: AddressBase::Unknown,
                offset: ByteOffset::Constant(0),
                element_info: ElementInfo {
                    size: expr.ty().size(),
                    kind: ElementKind::Scalar,
                },
            }
        },
    }
}

/// 计算索引偏移 (后端无关)。
///
/// 尝试编译期求值; 若失败则产生运行时偏移描述。
pub fn compute_index_offset(idx: &Expr, elem_ty: &Type) -> ByteOffset {
    // VLA 元素 (多维 VLA 的外层行): stride 在运行时才知道, 即使 idx 是常量
    // 下标也不能用 elem_ty.size() 的退化值 (VLA 维 size() 返回 8)。必须走
    // VlaRuntime 让后端从 VLA 元数据槽加载实际行 stride。
    if elem_ty.has_vla() {
        return ByteOffset::VlaRuntime {
            index: Box::new(idx.clone()),
            addend: 0,
        };
    }

    let stride = element_stride(elem_ty);

    // 尝试编译期求值索引：**只收结构上无副作用的形态**（与优化器
    // `const_eval_through_comma` 同一道闸）。`const_eval` 对赋值表达式走宽松
    // 口径（返回右值、把 store 留给运行期），而这里的结果会把整个下标表达式
    // **替换成常量**：`g[(s.n = 4) + 1]` 的赋值因此永远不执行（dcc -O0/-O1
    // 实测整条 store 消失，gcc 不变；第二个缺陷）。
    if !discarded_value_needs_code(idx) || dropping_value_is_safe(idx) {
        if let Ok(val) = crate::const_eval::eval(idx) {
            let byte_off = (val as i64).wrapping_mul(stride as i64);
            return ByteOffset::Constant(byte_off);
        }
    }

    ByteOffset::Runtime {
        terms: vec![RuntimeIndexTerm {
            stride,
            index: idx.clone(),
        }],
        addend: 0,
    }
}

// 辅助函数

/// 根据存储信息确定基址 (Layer 1 -> Layer 2 的桥梁)。
fn address_from_storage(storage: StorageInfo, ty: &Type, name: &str) -> AddressDescriptor {
    // 非栈家优先：描述符只记录「按名字取」，坐标的翻译留给后端 `home_for`。
    // 聚合/数组/向量不在分配器的可绑类型里（`ssa::regalloc::bindable_ty`），
    // 它们即便出现非栈家也仍是内存对象，按原分类走。
    let non_stack_home = storage
        .home
        .is_some_and(|l| !matches!(l, crate::location::Location::Stack(_)));
    let home_is_object_address = matches!(
        ty,
        Type::Array(_, _)
            | Type::Vector(_, _)
            | Type::Struct(_, _, _, _, _)
            | Type::Union(_, _, _, _, _)
    );
    let base = if non_stack_home && !home_is_object_address {
        AddressBase::HomeLoad {
            name: name.to_string(),
        }
    } else {
        match (&storage.class, ty) {
            // VLA / VM 聚合: 帧里的那个槽是**元数据槽**，它的内容才是动态数据区
            // 基址（`gen_vla_alloc` 发 `mov %rsp,[off]`）。它与下面「槽位即对象
            // 地址」的普通栈上聚合形状相反：这里走 StackFrame 会 `lea` 出描述符本身，
            // 于是 a[i] 的读写全部落回固定帧区，先踩掉自己的 stride/size 槽。
            // 后端侧同类判断见 mem/access.rs::emit_ident_base_addr 与 lvalue.rs：
            // 判据取两份的并 —— `obj_type` 是解析器给出的身份，`ty.has_vla()` 直接
            // 描述类型（它能兼顾 `int a[2][n]` 这种外层常量、内层运行时的形状，
            // `storage_type_from_ast` 对它们只报 Array）。
            (StorageClass::Stack, _)
                if matches!(storage.obj_type, StorageType::Vla { .. }) || ty.has_vla() =>
            {
                AddressBase::StackSlotLoad {
                    offset: storage.stack_offset.unwrap_or(0),
                }
            },
            // 栈上数组/向量/结构体/联合体: 槽位即对象地址, 取地址 (LEA FP+offset)。
            // 聚合是 lvalue, 标识符的值约定为其栈槽地址 (见 x86_64 gen_lvalue_addr
            // Ident 分支)。若误走 StackSlotLoad 会把槽内数据当指针解引用
            // (如 s.v[0] 对含向量字段的结构体参数访问时段错误)。
            (StorageClass::Stack, Type::Array(_, _))
            | (StorageClass::Stack, Type::Vector(_, _))
            | (StorageClass::Stack, Type::Struct(_, _, _, _, _))
            | (StorageClass::Stack, Type::Union(_, _, _, _, _)) => AddressBase::StackFrame {
                offset: storage.stack_offset.unwrap_or(0),
            },
            // 栈上标量/指针: 需要加载值 (LOAD [FP+offset])
            (StorageClass::Stack, _) => AddressBase::StackSlotLoad {
                offset: storage.stack_offset.unwrap_or(0),
            },
            // 全局数组/聚合: 取符号地址 (RIP-relative LEA)
            (StorageClass::GlobalData, Type::Array(_, _))
            | (StorageClass::GlobalData, Type::Vector(_, _))
            | (StorageClass::GlobalData, Type::Struct(_, _, _, _, _))
            | (StorageClass::GlobalData, Type::Union(_, _, _, _, _))
            | (StorageClass::GlobalTLS, Type::Array(_, _))
            | (StorageClass::GlobalTLS, Type::Vector(_, _))
            | (StorageClass::GlobalTLS, Type::Struct(_, _, _, _, _))
            | (StorageClass::GlobalTLS, Type::Union(_, _, _, _, _)) => {
                AddressBase::GlobalSymbolAddr {
                    symbol_key: storage.symbol_key.unwrap_or_default(),
                }
            },
            // 全局标量/指针: 加载符号值
            (StorageClass::GlobalData, _) | (StorageClass::GlobalTLS, _) => {
                AddressBase::GlobalSymbolLoad {
                    symbol_key: storage.symbol_key.unwrap_or_default(),
                }
            },
            // Upvar: 从父帧加载
            (StorageClass::Upvar, _) => AddressBase::UpvarLoad {
                offset: storage.stack_offset.unwrap_or(0),
            },
        }
    };

    AddressDescriptor {
        base,
        offset: ByteOffset::Constant(0),
        element_info: element_info_from_type(ty),
    }
}

/// 「取 `expr` 的值」的地址描述符 —— D80 的单一真源。
///
/// [`lvalue_address`] 回答的是「访问 `expr` 所代表的那个对象时基址从哪里来」:
/// 标量 / 指针走 [`address_from_storage`] 的 `StackSlotLoad` /
/// `GlobalSymbolLoad` / `UpvarLoad` 各臂 —— 已经是**加载后的值**; 数组 / 聚合
/// 走 `StackFrame` / `GlobalSymbolAddr` —— 首元素地址即衰减后的指针值。
/// 但 [`Expr::Index`] 的下标基数与 [`Expr::Deref`] 的所指对象要的都是
/// 「`expr` 这个指针表达式的**值**」: 当 `expr` 不是恒等式而是别的算子
/// (`*pp` / `hp->p` / `gpp[0]` / C++ native 降级出的 `Deref(AddrOf(x))` 链) 时,
/// [`lvalue_address`] 给的是「存放 `expr` 的那个对象所在的地址」, 必须再从
/// 那里加载一次才是指针值 —— 少这一次就是拿存放指针的位置当指针用。
fn value_address<R: ObjectResolver>(resolver: &R, expr: &Expr) -> AddressDescriptor {
    let addr = lvalue_address(resolver, expr);
    if !needs_load_for_value(expr, &addr) {
        return addr;
    }
    // 加载后的基址指向「`expr` 所指的那个对象」, element_info 跟着走;
    // 不是指针类型时进不了这个分支, `_` 仅为穷尽性保留。
    let ty = expr.ty();
    let element_info = match &ty {
        Type::Ptr(pointee) => element_info_from_type(&pointee.base),
        _ => addr.element_info.clone(),
    };
    AddressDescriptor {
        base: AddressBase::PointerValue {
            sub: Box::new(addr),
        },
        offset: ByteOffset::Constant(0),
        element_info,
    }
}

/// 上面的「要值还是要地址」判据: 只问类型与算子, 不猜描述符的臂型。
///
/// [`AddressBase::ComputedAddr`] 直接放过: 那是非 lvalue 的指针 rvalue
/// (`f()[i]` / `(p + 1)[i]` / `*(p + 2)`), 物化表达式即得指针值, 再加载一次就是
/// 二次解引用。[`AddressBase::Unknown`] 也放过: 语义层本来就给不出基址时必须
/// 让后端整体退回自己的旧路径, 本判据不得新增拒绝。
///
/// 也不能拿「基址臂是不是 [`AddressBase::PointerValue`]」当值形态的标记:
/// `gpp[0]` 这种常量下标的 Index 结果就带 `PointerValue` 臂, 但它说的是
/// 「元素所在的地址」(已经叠过下标), 外层再下标仍要加载一次 —— 值 / 地址
/// 是相对「哪个表达式」而言的, 不是描述符臂的固有属性。
///
///
/// 为什么不能只看描述符形态: `ghp->p` (字段偏移 0) 与 `gp` 的基臂形状可以完全
/// 相同, 而「值 / 地址」是相对「哪个表达式」而言的, 不是描述符臂的固有属性 ——
/// 区分它们的只能是「这个基数是不是恒等表达式」, 即语义层自己的算子分派。
/// 所以判据跟 [`lvalue_address`] 同层做, 不再把信息丢给后端去猜语法形状。
///
/// 唯一的算子例外是 [`Expr::Member`]: 它的两个臂 (`p->f` / `s.f`) 在本层就把
/// 指针字段包成了值形态 (见上方 arrow 臂的 `needs_ptr_load` 与两个臂末尾那条
/// 「字段本身是指针 ⇒ 无条件再包一层 `PointerValue`」), 交回来的描述符已经**是**
/// 指针值而不是「存放字段的那个地址」。这里若再补一跳就是二次解引用
/// (`ghp->p[i]` 会从 `ga[i]` 变成读 `ga` 的头 8 字节)。数组字段不受影响:
/// `expr.ty()` 不是 `Ptr`, 第一道守卫已经放它过去了。
fn needs_load_for_value(expr: &Expr, base_addr: &AddressDescriptor) -> bool {
    if !matches!(expr.ty(), Type::Ptr(_)) {
        return false;
    }
    if matches!(expr, Expr::Member { .. }) {
        return false;
    }
    match &base_addr.base {
        AddressBase::Unknown | AddressBase::ComputedAddr { .. } => false,
        _ => !is_identity_lvalue(expr),
    }
}

/// 穿透 `Cast` 后是否仍是 id-expression。
///
/// `Cast` 在地址计算里是透传的 (`lvalue_address` 直接用内层描述符), 所以
/// `(int *)gp[i]` 这类括号强转不改变「基数就是那个对象」的事实。
fn is_identity_lvalue(expr: &Expr) -> bool {
    match expr {
        Expr::Ident { .. } => true,
        Expr::Cast { e, .. } => is_identity_lvalue(e),
        _ => false,
    }
}

/// 合并基址地址和索引偏移。
fn combine_address(
    mut base_addr: AddressDescriptor,
    idx_offset: ByteOffset,
    elem_ty: &Type,
) -> AddressDescriptor {
    // 合并偏移量
    base_addr.offset = add_byte_offsets(base_addr.offset, idx_offset);
    // 更新元素信息
    base_addr.element_info = element_info_from_type(elem_ty);
    base_addr
}

/// 两个字节偏移相加 (`a` = 已累加的外层, `b` = 新加入的内层)。
fn add_byte_offsets(a: ByteOffset, b: ByteOffset) -> ByteOffset {
    use ByteOffset::*;
    match (a, b) {
        (Constant(x), Constant(y)) => Constant(x + y),
        (Constant(c), Runtime { terms, addend }) | (Runtime { terms, addend }, Constant(c)) => {
            Runtime {
                terms,
                addend: addend + c,
            }
        },
        // 两个运行时项序列: 按 外 → 内 顺序拼接, 常量补数相加
        (
            Runtime {
                terms: mut outer,
                addend: a1,
            },
            Runtime {
                terms: inner,
                addend: a2,
            },
        ) => {
            outer.extend(inner);
            Runtime {
                terms: outer,
                addend: a1 + a2,
            }
        },
        (Constant(c), VlaRuntime { index, addend })
        | (VlaRuntime { index, addend }, Constant(c)) => VlaRuntime {
            index,
            addend: addend + c,
        },
        // VLA 层与任何其它运行时项共存: 现有物化协议只有一个 VLA stride 槽,
        // 无法表达第二层动态 stride —— 明确标记为不支持, 让后端整体退回
        // 旧路径 (旧实现是保留第一个 + 丢弃第二个, 即静默算错地址)。
        (VlaRuntime { .. }, Runtime { .. })
        | (Runtime { .. }, VlaRuntime { .. })
        | (VlaRuntime { .. }, VlaRuntime { .. }) => Unsupported,
        (Unsupported, _) | (_, Unsupported) => Unsupported,
    }
}

/// 在地址描述符上加一个常量偏移。
fn add_constant_offset(mut desc: AddressDescriptor, offset: i64) -> AddressDescriptor {
    desc.offset = add_byte_offsets(desc.offset, ByteOffset::Constant(offset));
    desc
}

/// 从 Type 提取 ElementInfo。
fn element_info_from_type(ty: &Type) -> ElementInfo {
    let size = ty.size();
    let kind = match ty {
        Type::Array(elem, ArraySize::Const(n)) => ElementKind::Array {
            elem_size: elem.size(),
            count: Some(*n),
        },
        Type::Array(elem, ArraySize::Var(_)) => ElementKind::Array {
            elem_size: elem.size(),
            count: None,
        },
        Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) => ElementKind::Aggregate { size },
        Type::Complex(inner) => ElementKind::Complex {
            inner_size: inner.size(),
        },
        Type::Vector(elem, n) => ElementKind::Vector {
            elem_size: elem.size(),
            count: *n,
        },
        _ => ElementKind::Scalar,
    };
    ElementInfo { size, kind }
}

/// 计算元素 stride (一个元素占多少字节)。
/// stride = 元素类型的完整大小 (含内层数组维度)。
/// 如 elem_ty = int[3] (从 int[2][3] 索引后), stride = 12 (3*4)。
pub fn element_stride(elem_ty: &Type) -> usize {
    elem_ty.size()
}

/// 计算结构体/联合体成员字段的字节偏移。
///
/// 与后端 `gen_expr_member_rvalue` 的口径严格一致: 先把不完整 (字段为空的
/// 前向声明) struct/union 经 resolver 补全为完整定义, 再用 `find_field`
/// 递归查找 (支持匿名 struct/union 穿透并累计 extra 偏移)。
fn member_field_offset<R: ObjectResolver>(
    resolver: &R,
    base_expr: &Expr,
    field: &ast::Ident,
) -> i64 {
    let base_ty = base_expr.ty();
    // 穿透指针: ptr->field 的基类型是指针指向的类型
    let struct_ty = match &base_ty {
        Type::Ptr(qt) => &qt.base,
        other => other,
    };
    // 前向声明导致的不完整类型: 字段嵌入的实体可能为空, 用完整定义补全。
    let resolved;
    let complete_ty = match struct_ty {
        Type::Struct(name, fields, _, _, _) | Type::Union(name, fields, _, _, _)
            if fields.is_empty() =>
        {
            resolved = resolver.resolve_complete_ty(struct_ty);
            // 补全失败时退回原类型, 保持旧行为 (偏移 0, 后端可再自行兜底)
            if matches!(&resolved, Type::Struct(n, f, _, _, _) | Type::Union(n, f, _, _, _)
                if n == name && !f.is_empty())
            {
                &resolved
            } else {
                struct_ty
            }
        },
        _ => struct_ty,
    };
    match complete_ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            find_field(fields, &field.name)
                .map(|(f, extra)| (f.offset + extra) as i64)
                .unwrap_or(0)
        },
        _ => 0,
    }
}

/// 判断该字段是否是 VM struct 中位于首 VLA 字段之后的字段。
/// VM struct (含 VLA 字段的 struct) 的静态字段偏移是基于 sizeof(VLA)=8 退化值
/// 算出来的, 不是真实运行时偏移. 这种字段必须由后端运行时求值 (gen_vm_member_offset),
/// 不能在语义层用静态偏移.
fn is_vm_field_after_first_vla(base_ty: &Type, field_name: &str) -> bool {
    // 穿透指针
    let struct_ty = match base_ty {
        Type::Ptr(qt) => &qt.base,
        other => other,
    };
    // 仅对 reverse_sso=false 的普通 struct 判定 (Union 字段偏移全为 0, 无运行时偏移)
    let fields = match struct_ty {
        Type::Struct(_, fields, _, false, _) => fields,
        _ => return false,
    };
    // 首 VLA 字段位置
    let Some(fv_idx) = fields.iter().position(|f| f.ty.has_vla()) else {
        return false; // struct 不含 VLA, 无运行时偏移
    };
    // 目标字段位置
    let Some(tf_idx) = fields.iter().position(|f| f.name == field_name) else {
        return false;
    };
    // 目标在首 VLA 字段之后 (或本身就是 VLA 字段 — VLA 字段的 offset 也是基于退化值)
    tf_idx >= fv_idx
}

/// 取 base 表达式的类型 (穿透必要的类型包装).
fn base_expr_ty(base: &Expr) -> Type {
    base.ty()
}

/// 根据元素类型和加载/存储上下文确定物化动作。
pub fn determine_action(elem_ty: &Type, is_load: bool) -> MaterializeAction {
    match elem_ty {
        Type::Array(_, _) => MaterializeAction::ArrayDecay,
        Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) if elem_ty.size() > 8 => {
            if is_load {
                MaterializeAction::AggregateLoad
            } else {
                MaterializeAction::AggregateStore
            }
        },
        Type::Complex(_) => {
            if is_load {
                MaterializeAction::ComplexLoad
            } else {
                MaterializeAction::ComplexStore
            }
        },
        _ => {
            if is_load {
                MaterializeAction::LoadScalar
            } else {
                MaterializeAction::StoreScalar
            }
        },
    }
}

/// 根据元素类型确定存储动作 (用于赋值左侧)。
pub fn determine_store_action(elem_ty: &Type) -> MaterializeAction {
    determine_action(elem_ty, false)
}

/// 从 Type 转换为 StorageType (Layer 1 辅助)。
pub fn storage_type_from_ast(ty: &Type) -> StorageType {
    match ty {
        Type::Array(elem, ArraySize::Const(n)) => StorageType::Array {
            elem_size: elem.size(),
            count: Some(*n),
        },
        Type::Array(elem, ArraySize::Var(_)) => StorageType::Vla {
            elem_size: elem.size(),
        },
        Type::Ptr(_) => StorageType::Pointer {
            pointee_size: ty.size(),
        },
        Type::Vector(elem, n) => StorageType::Vector {
            elem_size: elem.size(),
            count: *n,
        },
        Type::Complex(inner) => StorageType::Complex {
            inner_size: inner.size(),
        },
        Type::Struct(_, _, _, _, _) | Type::Union(_, _, _, _, _) => {
            StorageType::Aggregate { size: ty.size() }
        },
        _ => StorageType::Scalar { size: ty.size() },
    }
}

// 共享的表达式判据（codegen 与 SSA 降级共用）

/// 这条表达式求值是否带副作用（自增自减/赋值/调用/它们嵌套在任何子表达式里）。
///
/// 为什么放在后端无关的语义层而不是某个后端里：「先算地址、读—改—写只用那一个地址」
/// 这一类降级在 **codegen**（`x86_64` 的复合赋值单求值路径）与 **SSA 构建器**（自增
/// 自减、复合赋值）两侧都需要同一个判据。以前它只在 x86_64 里有，于是 SSA 侧根本
/// 没法区分「重复降级子表达式无害」与「会把 `i++` 跑两遍」—— 实测 -O2 下
/// `a[i] += 7` 的返回值是未初始化垃圾、`a[i++] += 5` 写错位置。
/// 判据只写一份，两侧都从这里取。
pub fn expr_has_side_effects(e: &Expr) -> bool {
    match e {
        Expr::Unary {
            op, e: inner, ty, ..
        } => {
            // 整数/指针取负不写内存、不调用、不触发异常，重复求值无害；只有浮点
            // （可能带 sNaN 的 fenv 异常）才保持「有副作用」。这一条以前对所有类型
            // 都判真，代价是内核 `BUILD_BUG_ON_ZERO(e)` 的 `-!!(e)` 让**整条实参**
            // 被当成有副作用，`__always_inline` 因此拒展开（实测 `field_multiplier`
            // 留在 `__bad_mask` 引用上，见）。
            (matches!(op, ast::UnOp::Neg)
                && matches!(
                    ty,
                    Type::Float
                        | Type::Double
                        | Type::LongDouble
                        | Type::Float128
                        | Type::Complex(_)
                        | Type::Imaginary(_)
                ))
                || expr_has_side_effects(inner) // PreDecr/PostDecr/PreIncr/PostIncr 是独立变体
        },
        Expr::Binop { l, r, .. } | Expr::Comma { l, r, .. } => {
            expr_has_side_effects(l) || expr_has_side_effects(r)
        },
        Expr::Assign { .. } => true,
        Expr::Call { .. } => true,
        Expr::PreInc { .. } | Expr::PreDec { .. } | Expr::PostInc { .. } | Expr::PostDec { .. } => {
            true
        },
        Expr::Deref { e, .. }
        | Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. } => expr_has_side_effects(e),
        Expr::Index { arr, idx, .. } => expr_has_side_effects(arr) || expr_has_side_effects(idx),
        Expr::Member { expr, .. } => expr_has_side_effects(expr),
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            expr_has_side_effects(cond)
                || expr_has_side_effects(then_)
                || expr_has_side_effects(else_)
        },
        _ => false,
    }
}

/// 这个调用是否「按 C 库约定不返回」。`abort`/`exit`/`_exit`/`_Exit`
/// 是 libc 的 noreturn 函数，GCC 即使只看得到 `extern void abort(void);`
/// 这种无属性声明也照认（torture/builtin-noret-1.c/-2.c 正测这一点，
/// `abort(); link_failure();` 里的死调用必须不发码）；
/// `__builtin_trap`/`__builtin_unreachable` 按定义不返回。
pub fn call_is_noreturn(e: &Expr) -> bool {
    let Expr::Call { callee, .. } = e else {
        return false;
    };
    let Expr::Ident { name, .. } = &**callee else {
        return false;
    };
    matches!(
        name.name.as_str(),
        "abort" | "exit" | "_exit" | "_Exit" | "__builtin_trap" | "__builtin_unreachable"
    )
}

/// 「值被丢弃」的语境下，这条表达式是否还有必须发出来的代码。
///
/// 为什么不能拿 [`expr_has_side_effects`] 顶替：那个谓词回答的是「重复求值是否有害」，
/// 默认臂 `_ => false` 是**白名单式的不敏感** —— `StmtExpr`、`AsmExpr`、`VaArg` 都落到
/// 默认臂被判成「无副作用」，而那三类里完全可能藏着 call。用它当「整条不发」的依据，
/// 就是静默删代码。本谓词方向相反：**只有结构上确定碰不到世界的形状才返回 false**，
/// 认不认识的一律 true（宁可多发，不可少发）。
///
/// 这条判据要解决的现场（内核全树未定义引用之一）：
/// `include/linux/compiler-context-analysis.h:242` 的 `token_context_lock(RCU, ...)`
/// 在关掉上下文分析时展开成 `extern const struct __ctx_lock_RCU *RCU;` —— 注释原话是
/// 「not backed by a real data structure (linker error if accidentally referenced)」，
/// 它**只当类型令牌用、永远没有定义**。而 `include/linux/rcupdate.h:456` 的
/// `lockdep_assert_in_rcu_read_lock()` 展开成 `do { (void)(RCU); } while (0)`：
/// gcc 对丢弃值的纯读一个字节都不发，dcc 以前发 `mov RCU(%rip),%rax`，于是产物里凭空
/// 多一条 `R_X86_64_PC32 RCU` 重定位 + `UND RCU`，最终链接报
/// `undefined reference to 'RCU'`（实测 `io_uring/tw.o`）。
pub fn discarded_value_needs_code(e: &Expr) -> bool {
    // volatile 限定类型的读本身就是可观察效果（C11 6.7.3p6），必须留着。
    if crate::ast::type_has_volatile(&e.ty()) {
        return true;
    }
    match e {
        // 字面量：连求值都不算。
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. } => false,
        // 对象/函数的地址与值：纯读，丢弃后不留痕迹。`RCU` 就是这一支。
        Expr::Ident { .. } | Expr::LabelAddr { .. } => false,
        // `sizeof(T)`/`_Alignof(T)`/`offsetof` 无下标形：不求值。
        Expr::SizeofTy { .. } | Expr::AlignofTy { .. } => false,
        // `sizeof(expr)`/`_Alignof(expr)`：C 里操作数**不被求值**，只有它的类型是 VLA 时
        // 才真的去算维度（C11 6.7.6.3p9，副作用计入）。旧规则里这两形直接归「可删」，
        // 这里保持同样的覆盖面，但多一道 `has_vla()` 的拦网（拿不准就留）。
        Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => e.ty().has_vla(),
        Expr::Offsetof { data, .. } => data.indices.iter().any(|i| discarded_value_needs_code(i)),
        Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Unary { e, .. }
        | Expr::Deref { e, .. } => discarded_value_needs_code(e),
        Expr::Member { expr, .. } => discarded_value_needs_code(expr),
        Expr::Index { arr, idx, .. } => {
            discarded_value_needs_code(arr) || discarded_value_needs_code(idx)
        },
        Expr::Binop { op, l, r, .. } => {
            // 整数除/模会 #DE 陷入，算不出来「不发」改变了运行期可见的行为 ⇒ 留着。
            matches!(op, ast::BinOp::Div | ast::BinOp::Mod)
                || discarded_value_needs_code(l)
                || discarded_value_needs_code(r)
        },

        Expr::Comma { l, r, .. } => discarded_value_needs_code(l) || discarded_value_needs_code(r),
        // 赋值/自增自减/调用/汇编/语句表达式/可变参数读取/复合字面量：一律留。
        // `VaArg` 每次求值都推进游标；`AsmExpr` 就算不 volatile 也不允许编译器删；
        // `StmtExpr`/`CompoundLit`/`InitList` 里面能塞任何语句，拆开看不划算。
        //
        // 这一格曾试过两条放宽（已删掉，别再拿实测当理由）：「`&&`/`||`/`?:` 左侧能折成
        // 常量时只问会被求值的那一侧」与「`StmtExpr` 的 `eval` 算得出整数就不留码」。
        // 逐条单独摘除后重跑靶件与 18 个真对象：两者**都不承重** —— 因为条件已折成常量时，
        // 留在树里的那句 `(void)cond` 会被后续的 `fold_expr` 再拆一层，`0 && 调用` 自己就
        // 塌成 `0`；这一族的真承重格在 `const_eval::interp_block_item`（内联实体化的纯读
        // 拷贝把整块 `({...})` 钉成非常量）。判据不是「听起来更对」，是拆了会红的用例。
        _ => true,
    }
}

/// 「整条不求值也安全」—— 拿到常量结果后要**顶替**原表达式的地方用的闸门
/// （`emit/stmt.rs` 的 `If` 常量条件折叠）。
///
/// 为什么不能用 [`discarded_value_needs_code`] 直接顶：那个谓词问的是「丢弃值还需不需要
/// 发码」，对 `Call` 一律保守地答「需要」（它认不认识都当有副作用）—— 而这里必须
/// 放行**编译期折叠型内建调用**（`__builtin_strcmp("<", "<")`），否则
/// `if (__builtin_strcmp(rel, "<") < 0)` 这类死臂再也折不掉（实测
/// `vruntime_cmp` 夹具在 -O0 留下 `undefined reference to trap_vruntime_cmp`）。
///
/// 另一边必须拦住的现场：`const_eval::eval_full` 对 `Expr::Assign` 走「返回右值」的
/// 宽松口径（见 const_eval.rs 那条分支），值语境里那不是常量 —— `if ((v = 7) != 0)`
/// 会被算成常量真，store 与比较一起消失（实测 `v` 停在初值 -1，gcc 为 7）。
///
/// 所以本函数是「同构重写、只在 Call/StmtExpr 两支上分歧」：
///   * `Call`：只放行「名字是 `__builtin_constant_p`」或「`const_eval` 能算出常量」的直接
///     调用（能算出常量 ⇒ 它就是折叠表里的纯内建），且实参各自也要过同一道闸；
///   * `StmtExpr`：一律不放行（体里能塞任何语句，拆开看不划算）。
pub fn dropping_value_is_safe(e: &Expr) -> bool {
    // volatile 限定类型的读本身就是可观察效果（C11 6.7.3p6）。
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    match e {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::ComplexLit { .. }
        | Expr::ComplexIntLit { .. }
        | Expr::String { .. }
        | Expr::Ident { .. }
        | Expr::LabelAddr { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => true,
        // `sizeof(expr)` 的操作数不被求值，只有 VLA 维度会真的去算。
        Expr::SizeofExpr { e, .. } | Expr::AlignofExpr { e, .. } => !e.ty().has_vla(),
        Expr::Offsetof { data, .. } => data.indices.iter().all(|i| dropping_value_is_safe(i)),
        Expr::Cast { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Unary { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Member { expr: e, .. } => dropping_value_is_safe(e),
        Expr::Index { arr, idx, .. } => dropping_value_is_safe(arr) && dropping_value_is_safe(idx),
        // 整数除/模会 #DE 陷入：求值本身就是可观察行为。浮点除法不会陷
        // （默认 fenv 下 1.0/0.0 = ±Inf），可放行；torture/builtin-logb-1.c
        // 的 `__builtin_logbf(-100/3.0)` 折成常量后，条件里这层 Div 不
        // 放行就会把整条条件作为语句保留，运行期白白发一次 logbf 调用。
        Expr::Binop { op, l, r, ty, .. } => {
            let float_div = *op == ast::BinOp::Div
                && matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Float128);
            (!matches!(op, ast::BinOp::Div | ast::BinOp::Mod) || float_div)
                && dropping_value_is_safe(l)
                && dropping_value_is_safe(r)
        },
        Expr::Cond {
            cond, then_, else_, ..
        } => {
            dropping_value_is_safe(cond)
                && dropping_value_is_safe(then_)
                && dropping_value_is_safe(else_)
        },
        Expr::Comma { l, r, .. } => dropping_value_is_safe(l) && dropping_value_is_safe(r),
        Expr::Call { callee, args, .. } => {
            let Expr::Ident { name, .. } = &**callee else {
                return false;
            };
            // `__builtin_constant_p` 的参数按定义**不求值**，恒放行。
            if name.name == "__builtin_constant_p" {
                return true;
            }
            crate::const_eval::eval(e).is_ok() && args.iter().all(dropping_value_is_safe)
        },
        // 赋值/自增自减/汇编/语句表达式/可变参数读取/复合字面量：一律不放行。
        _ => false,
    }
}

/// `a = X ⊕ a`（**读在右**）这一形是否与复合赋值 `a ⊕= X` 等价。
///
/// parser 把复合赋值 `LV op= R` 脱糖成 `Assign{l: LV, r: Binop{op, …}}`，并对
/// **可交换**的整型算子把操作数对调（`x += f()` ⇒ `x = f() + x`，读在右），
/// 好让 RHS 先求值。于是「读在右」这一形有两处来源：parser 的对调（此时它**就是**
/// 复合赋值）与用户手写的反向表达式（`x = 5 - x`，此时它**不是**复合赋值）。
///
/// 两侧的判据必须分开，否则会把用户写的 `x = 5 - x` 当成 `x -= 5`：
/// 减法**不可交换**，`5 - x` 与 `x - 5` 是两个不同的值。实测代价：SQLite 的
/// `src/test_md5.c::MD5Final` 里 `count = 64 - 1 - count;` 被折叠成
/// `count -= 63`，md5 摘要因此全错（`bigfile-1.1` 哈希不符），
/// 且 `count` 变成 `0xffffffc3` 后喂给 `memset` 的长度是 4 294 967 227 ⇒ 段错误。
///
/// 判据与 parser 的对调条件**逐字一致**（`src/parser.rs` 的 `is_commutative`）：
/// 整型类型 + `Add|Mul|Or|And|Xor`。浮点/指针类型 parser 从不对调，
/// 所以「读在右」出现在它们身上时一定是用户手写的反向表达式 ⇒ 不算复合赋值。
pub fn reversed_compound_equivalent(op: ast::BinOp, ty: &Type) -> bool {
    ty.is_int()
        && !matches!(ty, Type::Ptr(_) | Type::Array(_, _))
        && matches!(
            op,
            ast::BinOp::Add | ast::BinOp::Mul | ast::BinOp::Or | ast::BinOp::And | ast::BinOp::Xor
        )
}

/// 两棵表达式子树是否**结构相同**（同一对象 + 同样的下标/字段链）。
///
/// 用途：parser 把复合赋值 `LV op= R` 展开成 `Assign{l: LV, r: Binop{op, LV_拷贝, R}}`，
/// 于是「r 里那一半边是不是 LV 的拷贝」必须靠结构相等判断，两侧（codegen 的单求值
/// 路径、SSA 的读—改—写降级）用的是同一份实现。
///
/// 注意：这里**不**比较类型与 span，只比形态与名字 —— 这是刻意的：拷贝子树在
/// 整数提升等处可能带不同 span，比 span 会让判定失效而退回双求值的错路。
pub fn exprs_structurally_equal(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Ident { name: na, .. }, Expr::Ident { name: nb, .. }) => na.name == nb.name,
        (Expr::Int { v: va, .. }, Expr::Int { v: vb, .. }) => va == vb,
        (Expr::Deref { e: ea, .. }, Expr::Deref { e: eb, .. }) => exprs_structurally_equal(ea, eb),
        (
            Expr::Index {
                arr: aa, idx: ia, ..
            },
            Expr::Index {
                arr: ab, idx: ib, ..
            },
        ) => exprs_structurally_equal(aa, ab) && exprs_structurally_equal(ia, ib),
        (
            Expr::Member {
                expr: ea,
                field: fa,
                is_arrow: aa,
                ..
            },
            Expr::Member {
                expr: eb,
                field: fb,
                is_arrow: ab,
                ..
            },
        ) => aa == ab && fa.name == fb.name && exprs_structurally_equal(ea, eb),
        (Expr::Unary { op: oa, e: ea, .. }, Expr::Unary { op: ob, e: eb, .. }) => {
            oa == ob && exprs_structurally_equal(ea, eb)
        },
        (Expr::PreInc { e: ea, .. }, Expr::PreInc { e: eb, .. })
        | (Expr::PreDec { e: ea, .. }, Expr::PreDec { e: eb, .. })
        | (Expr::PostInc { e: ea, .. }, Expr::PostInc { e: eb, .. })
        | (Expr::PostDec { e: ea, .. }, Expr::PostDec { e: eb, .. }) => {
            exprs_structurally_equal(ea, eb)
        },
        (
            Expr::Binop {
                op: oa,
                l: la,
                r: ra,
                ..
            },
            Expr::Binop {
                op: ob,
                l: lb,
                r: rb,
                ..
            },
        ) => oa == ob && exprs_structurally_equal(la, lb) && exprs_structurally_equal(ra, rb),
        (Expr::Cast { e: ea, .. }, Expr::Cast { e: eb, .. }) => exprs_structurally_equal(ea, eb),
        (Expr::Comma { l: la, r: ra, .. }, Expr::Comma { l: lb, r: rb, .. }) => {
            exprs_structurally_equal(la, lb) && exprs_structurally_equal(ra, rb)
        },
        (Expr::AddrOf { e: ea, .. }, Expr::AddrOf { e: eb, .. }) => {
            exprs_structurally_equal(ea, eb)
        },
        _ => false,
    }
}
