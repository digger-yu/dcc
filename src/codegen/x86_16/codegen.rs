// src/codegen/x86_16/codegen.rs —— AST 直译。
//
// 变量模型：全部落栈（`-4(%ebp)` 起，4 字节对齐），表达式求值用 EAX 主累加器、
// ECX/EDX 作副手；`%ebx` 只用于间接调用，函数序言保存到 `-4(%ebp)`。
//
// 帧：`push %ebp; mov %esp,%ebp; sub $N,%esp`，尾声 `leave; retl`。
// ABI：i386 + regparm(N)（默认 3）：第 1/2/3 个 32 位参数走 eax/edx/ecx，
// 其余从右往左压栈、调用者清理。

use super::insn::*;
use super::{Codegen, SEC_BSS, SEC_CUSTOM_BASE, SEC_DATA, SEC_RODATA, SEC_TEXT};
use crate::ast::{
    BinOp, Block, BlockItem, Decl, Expr, FuncDecl, InitItem, Stmt, Type, UnOp, VarDecl,
};
use crate::codegen::shared::elf;
use crate::diagnostics::Span;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
struct Slot {
    off: i32,
    size: usize,
    /// 不允许进寄存器缓存：浮点（x87 栈机器）、聚合、`va_list`。
    /// 尺寸预算下这个标记比“回头再查类型”便宜。
    no_cache: bool,
}

/// i386 ABI 的 `va_list` 在前端被建模成 SysV AMD64 的 `__dcc_sysv_va_list`
/// （单元素数组 / 指向它的指针）。`-m16` 的 ABI 是 **`char *`**：本后端把它
/// 统一按 4 字节指针处理，从不使用那个 24 字节结构体的布局。
const VA_LIST_STRUCT_NAME: &str = "__dcc_sysv_va_list";

fn is_va_list_ty(t: &Type) -> bool {
    match t {
        Type::Struct(name, _, _, _, _) => name == VA_LIST_STRUCT_NAME,
        Type::Array(inner, _) => is_va_list_ty(&inner.base),
        Type::Ptr(inner) => is_va_list_ty(&inner.base),
        _ => false,
    }
}

/// 变量/参数的存储尺寸。`va_list` 是 4 字节指针；其余就是 `Type::size()`。
fn eff_size(t: &Type) -> usize {
    if is_va_list_ty(t) {
        4
    } else {
        t.size()
    }
}

fn eff_align(t: &Type) -> usize {
    if is_va_list_ty(t) {
        4
    } else {
        t.align().max(1)
    }
}

fn is_wide(t: &Type) -> bool {
    eff_size(t) == 8
}

/// 传参占用的**字**数（32 位字）：数组/函数退化指针；`va_list` 是 4 字节。
fn arg_size(t: &Type) -> usize {
    match t {
        Type::Array(..) | Type::Func(..) => 4,
        _ => eff_size(t),
    }
}

fn ty_size(t: &Type) -> usize {
    t.size()
}

fn ty_is_signed(t: &Type) -> bool {
    match t {
        Type::Bool => false,
        Type::Char | Type::SChar | Type::Short | Type::Int | Type::Long | Type::LongLong => true,
        Type::Char8
        | Type::UChar
        | Type::Char16
        | Type::UShort
        | Type::Char32
        | Type::UInt
        | Type::ULong
        | Type::ULongLong
        | Type::Int128
        | Type::UInt128 => false,
        Type::Enum(_, _, under) => under
            .as_ref()
            .map(|u| ty_is_signed(&u.base))
            .unwrap_or(true),
        Type::Ptr(_) | Type::Array(..) | Type::Func(..) => false,
        Type::Atomic(inner) => ty_is_signed(&inner.base),
        _ => false,
    }
}

fn is_aggregate(t: &Type) -> bool {
    matches!(t, Type::Struct(..) | Type::Union(..) | Type::Array(..))
}

fn is_char_array(t: &Type) -> bool {
    matches!(
        t,
        Type::Array(inner, _)
            if matches!(
                inner.base,
                Type::Char | Type::SChar | Type::UChar | Type::Char8 | Type::Char16 | Type::Char32
            )
    )
}

/// 前端把 `memcpy`/`memset` 等宏展开成 `__builtin_*`（见 `boot/string.h`）。
/// `-m16` 没有内建函数降级通道，直接映射回同名库函数：boot 的 `copy.S`
/// 提供 `memcpy`/`memset`，`string.c` 提供 `memcmp`/`strlen` 等。
fn builtin_alias(name: &str) -> &str {
    match name {
        "__builtin_memcpy" => "memcpy",
        "__builtin_memset" => "memset",
        "__builtin_memmove" => "memmove",
        "__builtin_memcmp" => "memcmp",
        "__builtin_strlen" => "strlen",
        "__builtin_strcmp" => "strcmp",
        "__builtin_strncmp" => "strncmp",
        "__builtin_strnlen" => "strnlen",
        "__builtin_strchr" => "strchr",
        "__builtin_strstr" => "strstr",
        _ => name,
    }
}

pub(super) fn ty_is_signed_pub(t: &Type) -> bool {
    ty_is_signed(t)
}

/// 区间排序 + 合并（相邻/重叠的并成一段），用于切掉死函数时的字节切片。
fn sorted_merged(mut v: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    v.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        if b <= a {
            continue;
        }
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// 字段偏移（字节）。
///
/// **必须经 `crate::ast::find_field`**：匿名 struct/union 成员（C11 6.7.2.1p13 与
/// `-fms-anonymous-structs`）在 `Type::Struct/Union` 的 `fields` 里是「名字为空、类型是
/// 匿名聚合」的一层，字段自己的 `offset` 只是**相对其直接宿主**的。旧实现直接在
/// `fields` 里找名字，匿名成员一律 `None`，于是 `p->x` 的地址被当成了聚合基址
/// （实测 `struct T { int a; union { u16 x; }; }` 的 `p->x = 3` 写到了 `p+0`）。
fn field_offset(ty: &Type, field: &str) -> Option<usize> {
    match ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            crate::ast::find_field(fields, field).map(|(f, extra)| f.offset + extra)
        },
        _ => None,
    }
}

/// 字段的完整描述（含位域信息）。
fn field_lookup(ty: &Type, field: &str) -> Option<crate::ast::Field> {
    match ty {
        Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
            crate::ast::find_field(fields, field).map(|(f, _)| f.clone())
        },
        _ => None,
    }
}

/// 指向类型（`*p` / `p->f` 的基类型）。
fn pointee(t: &Type) -> Option<&Type> {
    match t {
        Type::Ptr(q) => Some(&q.base),
        Type::Array(q, _) => Some(&q.base),
        _ => None,
    }
}

/// 可直接寻址的内存操作数。
///
/// `Frame`/`Abs` 不需要任何寄存器参与；`Reg`/`Sib` 表示「基址（和下标）已经算进
/// 寄存器」，用来把 `p[i].f`、`p->f[i]`、“动态下标 + 字段位移” 这类左侧压成一条
/// 带 SIB 的访存指令（旧实现是 lea/push/imul/pop/add 五条）。
#[derive(Clone, Copy, Debug)]
pub(super) enum Mem {
    Frame(i32),
    Abs(u32, i32),
    /// `disp(%reg)`。
    Reg(u8, i32),
    /// `disp(%base,%index,2^scale)`。
    Sib(u8, u8, u8, i32),
    /// **值就在寄存器 `r` 里**（不是内存）：热点标量局部量的「寄存器家」。
    ///
    /// 只由 [`Ctx::reg_cache`] 里的变量产生（宽度恒为 4），编码时发寄存器形态
    /// （`mov %esi,%eax` / `add %esi,%eax` / `inc %esi` …），不再经过栈槽。
    /// 这是尺寸收敛的主手段：`setup` 段只有 32KB，而 AST 直译后端把所有局部量
    /// 放栈上，`*cs++` 这类形状一条语句要 4–6 条访存。
    Val(u8),
}

impl Mem {
    fn add(self, extra: i32) -> Mem {
        match self {
            Mem::Frame(d) => Mem::Frame(d + extra),
            Mem::Abs(s, a) => Mem::Abs(s, a + extra),
            Mem::Reg(b, d) => Mem::Reg(b, d + extra),
            Mem::Sib(b, i, sc, d) => Mem::Sib(b, i, sc, d + extra),
            // `Val` 是 4 字节标量，没有「成员/下标/64 位后半」可加；真到了这里
            // 就是缓存判据漏了某个形状，保持原样让编码器发寄存器形态（最接近
            // 语义的退化），不静默改成访存。
            Mem::Val(r) => Mem::Val(r),
        }
    }

    /// 这个操作数占用了 ECX 吗（下标寄存器）？
    fn uses_ecx(self) -> bool {
        matches!(self, Mem::Sib(_, ECX, _, _))
    }
}

/// 实参的「静态地址」形态：`&obj` / 字符串字面量 / 全局名。
///
/// 这类实参的**值就是地址**（不是内存内容），可以直接 `lea` / `mov $sym`
/// 进目标寄存器；旧路径统一走「求值到 EAX → push → pop 到 %edx/%ecx」，
/// 每条实参白花 4 字节（实测 55 处 `lea …,%eax; push %eax; pop %edx`）。
#[derive(Clone, Copy, Debug)]
enum ArgAddr {
    /// 静态可寻址对象的地址（`lea disp(%ebp),%r` 或 `mov $sym,%r`）。
    Mem(Mem),
    /// 符号地址（字符串字面量等）：`mov $sym+addend,%r`。
    Sym(u32, i32),
}

/// 条件码取反（只覆盖本后端用到的 5 对）。
fn invert_cc(cc: u8) -> u8 {
    match cc {
        4 => 5,     // e  -> ne
        5 => 4,     // ne -> e
        2 => 3,     // b  -> ae
        3 => 2,     // ae -> b
        6 => 7,     // be -> a
        7 => 6,     // a  -> be
        0xc => 0xd, // l  -> ge
        0xd => 0xc, // ge -> l
        0xe => 0xf, // le -> g
        0xf => 0xe, // g  -> le
        other => other,
    }
}

pub(super) struct Ctx<'a> {
    pub(super) cg: &'a mut Codegen,
    slots: HashMap<String, Slot>,
    scopes: Vec<HashMap<String, Slot>>,
    epilogue: u32,
    break_stack: Vec<u32>,
    continue_stack: Vec<u32>,
    user_labels: HashMap<String, u32>,
    variadic: HashSet<String>,
    /// 本函数内的 `static` 局部量：AST 名字 → 唯一的全局符号名。
    statics: HashMap<String, String>,
    /// 本函数体是否碰过 %ebx（临时基址、宽运算的高低字、间接调用目标）。
    ///
    /// 序言先保守地发 `push %ebx`；函数体发完若此位仍为 false（实测 172 个
    /// setup 函数里 130 个如此），就把序言/尾声那一对 push/pop 删掉（4 字节/函数）。
    /// **判据必须保守**：漏标一处只会让 push/pop 留下来（不损失正确性），
    /// 而多标一处也只是少省 2 字节。
    ebx_used: bool,
    /// 寄存器缓存的局部量：**栈槽偏移 → 寄存器**。
    ///
    /// 用槽位偏移而不是名字做键：同名遮蔽（`{ int x; { int x; } }`）在本后端
    /// 共用同名槽，名字键会静默把外层与内层当成同一个量。
    reg_cache: HashMap<i32, u8>,
}

impl<'a> Ctx<'a> {
    fn err(&mut self, code: &'static str, msg: String, span: &Span) {
        self.cg.diag(code, msg, span);
    }

    fn lookup(&self, name: &str) -> Option<Slot> {
        // 函数级槽表是主真源：内联器生成的临时量名（`__inlN_l...`）在整函数内唯一，
        // 而且它们的声明可能被放在语句表达式/嵌套块里、使用点在外层。按块作用域
        // 严格弹出会让这些合法引用变成“未定义全局符号”。同名遮蔽在本后端的
        // 第一版里共用同一槽位。
        if let Some(&slot) = self.slots.get(name) {
            return Some(slot);
        }
        for s in self.scopes.iter().rev() {
            if let Some(&slot) = s.get(name) {
                return Some(slot);
            }
        }
        None
    }

    #[inline]
    pub(super) fn clobber_ebx(&mut self) {
        self.ebx_used = true;
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }
    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    // 直接内存操作数（尺寸优化的核心）
    //
    // 旧实现把所有 lvalue 都变成「先算地址、再经 %ecx 访问」：一次
    // `x = e` 要 `lea`/`push`/`pop`/`mov (%ecx)` 五条。而 boot 里绝大多数
    // lvalue 都是 `EBP+常量` 或全局符号的绝对地址，可以直接当 ModRM 的
    // r/m 用。这里把这类「可静态寻址」的对象识别出来，省掉临时寄存器。

    /// 把表达式识别成可直接寻址的内存操作数；**不产生任何代码**。
    pub(super) fn simple_mem(&mut self, e: &Expr) -> Option<Mem> {
        use Expr as E;
        match e {
            E::Ident { name, ty, .. } => {
                if matches!(ty, Type::Func(..)) || is_va_list_ty(ty) {
                    return None;
                }
                if let Some(slot) = self.lookup(&name.name) {
                    // 缓存变量（`plan_reg_cache`）：值就在寄存器里，读写都走 `Mem::Val`。
                    if let Some(&r) = self.reg_cache.get(&slot.off) {
                        return Some(Mem::Val(r));
                    }
                    return Some(Mem::Frame(slot.off));
                }
                if let Some(sym_name) = self.statics.get(name.name.as_str()).cloned() {
                    let sym = self.cg.symbol(&sym_name, elf::STT_OBJECT);
                    return Some(Mem::Abs(sym, 0));
                }
                if self.cg.reg_vars.contains_key(name.name.as_str()) {
                    return None;
                }
                let sym = self.cg.symbol(&name.name, elf::STT_NOTYPE);
                Some(Mem::Abs(sym, 0))
            },
            E::Member {
                expr,
                field,
                is_arrow: false,
                ..
            } => {
                if field_lookup(&expr.ty(), &field.name)
                    .map(|f| f.bit_width.is_some())
                    .unwrap_or(true)
                {
                    return None;
                }
                let off = field_offset(&expr.ty(), &field.name)? as i32;
                let base = self.simple_mem(expr)?;
                Some(base.add(off))
            },
            E::Index { arr, idx, .. } => {
                if !matches!(arr.ty(), Type::Array(..)) {
                    return None;
                }
                let i = crate::const_eval::eval(idx).ok()? as i64;
                let elem = pointee(&arr.ty()).map(|t| t.size()).unwrap_or(1).max(1) as i64;
                let off = i.checked_mul(elem)?;
                if !(-0x4000_0000..=0x3fff_ffff).contains(&off) {
                    return None;
                }
                let base = self.simple_mem(arr)?;
                Some(base.add(off as i32))
            },
            _ => None,
        }
    }

    /// 实参的「静态地址」形态：字符串字面量、`&obj`、数组名。
    ///
    /// 只覆盖不需要额外寄存器的静态形态（`lea`/`mov $sym` 直接写目标寄存器），
    /// 所以可以在其它实参已就位后再发射，不存在覆盖风险。
    fn arg_static_addr(&mut self, e: &Expr) -> Option<ArgAddr> {
        use Expr as E;
        if let E::String { data, .. } = e {
            let sym = self.cg.rodata_string_symbol(data);
            return Some(ArgAddr::Sym(sym, 0));
        }
        if let E::AddrOf { e: inner, .. } = e {
            if let Some(m) = self.simple_mem(inner) {
                // `Mem::Val` 是「值在寄存器里」，没有可取的内存地址。
                if !matches!(m, Mem::Val(_)) {
                    return Some(ArgAddr::Mem(m));
                }
            }
            return None;
        }
        if matches!(e.ty(), Type::Array(..)) {
            if let Some(m) = self.simple_mem(e) {
                if !matches!(m, Mem::Val(_)) {
                    return Some(ArgAddr::Mem(m));
                }
            }
        }
        None
    }

    /// ALU 的 r/m 操作数只接 1/2/4 字节的整数/指针/枚举：8 字节与聚合类型
    /// （`mem_load` 能处理）不能当 ALU 的 r/m，float/double 走 x87。
    fn alu_rm_ok(ty: &Type) -> bool {
        matches!(eff_size(ty), 1 | 2 | 4)
            && !is_aggregate(ty)
            && !matches!(ty, Type::Float | Type::Double | Type::LongDouble | Type::Func(..))
    }

    /// `operand_mem` 的**纯判定**版：只做形状检查，不发射任何指令。
    ///
    /// 与 [`Self::operand_mem`] 必须保持同一套判据：`eval_binop` 先用它决定
    /// 「右操作数能不能直接做 r/m」，判定通过后才去求左值，最后才发地址。
    /// 一旦两边不同步，最多是退化成通用 push/pop 路径（`lhs_in_eax` 那条分支），
    /// 不会生成错码。
    fn mem_direct_ok(&mut self, e: &Expr) -> bool {
        use Expr as E;
        if self.simple_mem(e).is_some() {
            return true;
        }
        if !Self::alu_rm_ok(&e.ty()) {
            return false;
        }
        match e {
            E::Deref { e: inner, .. } => self.simple_mem(inner).is_some(),
            E::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                let owner = if *is_arrow {
                    match pointee(&expr.ty()) {
                        Some(t) => t.clone(),
                        None => return false,
                    }
                } else {
                    expr.ty()
                };
                if field_lookup(&owner, &field.name)
                    .map(|f| f.bit_width.is_some())
                    .unwrap_or(true)
                {
                    return false;
                }
                field_offset(&owner, &field.name).is_some() && self.simple_mem(expr).is_some()
            },
            E::Index { arr, idx, .. } => {
                self.simple_mem(arr).is_some() && self.simple_mem(idx).is_some()
            },
            E::Cast { e: inner, .. } => self.mem_direct_ok(inner),
            _ => false,
        }
    }

    /// 把 `e` 压成「可直接当 ALU r/m 操作数」的 `Mem`：`simple_mem` 优先
    /// （Abs/Frame，零发射），否则只接**纯装载**形态（`allow_eval=false`，
    /// 发射只写 EBX/ECX、不碰 EAX）。
    ///
    /// 调用约束：只能在另一侧已经求进 EAX 之后调（见 `eval_binop` 的注释）。
    fn operand_mem(&mut self, e: &Expr) -> Option<Mem> {
        if let Some(m) = self.simple_mem(e) {
            return Some(m);
        }
        if !Self::alu_rm_ok(&e.ty()) {
            return None;
        }
        self.mem_of_reg(e, EBX, false)
    }

    /// 能否把 `e` 的地址求到任意寄存器里（**纯判定**：`simple_mem` 不产出指令，
    /// 只可能登记符号，所以这里可以当作 `addr_into` 的预检）。
    fn can_addr(&mut self, e: &Expr) -> bool {
        use Expr as E;
        match e {
            E::Ident { name, ty, .. } => {
                if matches!(ty, Type::Func(..)) || is_va_list_ty(ty) {
                    return false;
                }
                !self.cg.reg_vars.contains_key(name.name.as_str())
            },
            E::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                let owner = if *is_arrow {
                    match pointee(&expr.ty()) {
                        Some(t) => t.clone(),
                        None => return false,
                    }
                } else {
                    expr.ty()
                };
                if field_lookup(&owner, &field.name)
                    .map(|f| f.bit_width.is_some())
                    .unwrap_or(true)
                {
                    return false;
                }
                if *is_arrow {
                    self.simple_mem(expr).is_some()
                } else {
                    self.can_addr(expr)
                }
            },
            E::Deref { e: inner, .. } => self.simple_mem(inner).is_some(),
            E::Index { arr, idx, .. } => {
                crate::const_eval::eval(idx).is_ok()
                    && if matches!(arr.ty(), Type::Array(..)) {
                        self.can_addr(arr)
                    } else {
                        // 指针下标：基址是**指针的值**（一条装载指令），不能再往下递归。
                        self.simple_mem(arr).is_some()
                    }
            },
            E::Cast { e: inner, .. } => self.can_addr(inner),
            _ => false,
        }
    }

    /// 把 `e` 的基址求到 `reg`，返回**可以拼进后续访存指令 disp 字段**的剩余位移。
    ///
    /// 只允许发不触碰 EAX/EDX 的指令（`lea` / `mov` / 符号地址装载）—— 调用点都是
    /// 「值已经在 EAX，现在要一条能带位移的访存指令」，这正是旧实现里
    /// `lea → 存临时槽 → push → 重载 → mov %ecx,%eax → pop → 间接存`（`p->f = v`
    /// 实测 34B）要换成 2–3 条指令的那个缺口。
    ///
    /// 先 `can_addr` 再 `addr_emit`：半路失败会在代码流里留下垃圾（发射器没有回滚）。
    fn addr_into(&mut self, e: &Expr, reg: u8) -> Option<i32> {
        if !self.can_addr(e) {
            return None;
        }
        let r = self.addr_emit(e, reg);
        if std::env::var_os("DCC_M16_DBG").is_some() {
            eprintln!("  addr_into reg={} -> {:?}", reg, r);
        }
        r
    }

    fn addr_emit(&mut self, e: &Expr, reg: u8) -> Option<i32> {
        use Expr as E;
        match e {
            E::Ident { name, ty, .. } => {
                if matches!(ty, Type::Func(..)) || is_va_list_ty(ty) {
                    return None;
                }
                if let Some(slot) = self.lookup(&name.name) {
                    self.cg.lea_r_mem(reg, EBP, slot.off);
                    return Some(0);
                }
                if let Some(sym_name) = self.statics.get(name.name.as_str()).cloned() {
                    let sym = self.cg.symbol(&sym_name, elf::STT_OBJECT);
                    self.cg.mov_r32_sym(reg, sym, 0);
                    return Some(0);
                }
                if self.cg.reg_vars.contains_key(name.name.as_str()) {
                    return None;
                }
                let sym = self.cg.symbol(&name.name, elf::STT_NOTYPE);
                self.cg.mov_r32_sym(reg, sym, 0);
                Some(0)
            },
            E::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                if *is_arrow {
                    let st = pointee(&expr.ty())?.clone();
                    let off = field_offset(&st, &field.name)? as i32;
                    self.load_ptr_into(expr, reg)?;
                    Some(off)
                } else {
                    let off = field_offset(&expr.ty(), &field.name)? as i32;
                    Some(self.addr_emit(expr, reg)? + off)
                }
            },
            E::Deref { e: inner, .. } => {
                self.load_ptr_into(inner, reg)?;
                Some(0)
            },
            E::Index { arr, idx, .. } => {
                let i = crate::const_eval::eval(idx).ok()? as i64;
                let elem = pointee(&arr.ty()).map(|t| t.size()).unwrap_or(1).max(1) as i64;
                let off = i.checked_mul(elem)?;
                if !(-0x4000_0000..=0x3fff_ffff).contains(&off) {
                    return None;
                }
                // 数组取地址、指针取值：`p[i]` 的基址是 p 的**值**而不是 &p。
                self.base_into(arr, reg, false)?;
                Some(off as i32)
            },
            E::Cast { e: inner, .. } => self.addr_emit(inner, reg),
            _ => None,
        }
    }

    /// 把 `e` 的**指针值**装进 `reg`（`p->f` / `*p` 的基址）。
    ///
    /// 数组类型取地址（`lea`），其余按 4 字节装载；两者都只在 `simple_mem`
    /// 成功的静态形态上发射，不会碰 EAX/EDX。
    fn load_ptr_into(&mut self, e: &Expr, reg: u8) -> Option<()> {
        let m = self.simple_mem(e)?;
        if matches!(e.ty(), Type::Array(..) | Type::Func(..)) {
            self.enc_lea(m, reg);
        } else {
            self.mem_load_to(m, &e.ty(), reg);
        }
        Some(())
    }

    // 内存操作数的编码分发
    //
    // 四种形态（Frame/Abs/Reg/Sib）在这里统一分派到编码器；上层只跟 `Mem` 打交道，
    // 不再区分「帧槽 / 全局符号 / 寄存器基址 / 寄存器基址+下标」。

    /// 按 `sz`/`signed` 装载到 `dst`（`dst` 只对 1/2/4 字节有意义）。
    fn enc_load(&mut self, m: Mem, sz: usize, signed: bool, dst: u8) {
        // 缓存变量（`Mem::Val`）：值已在寄存器里，`mov %r,%dst` 一条。
        // 宽度恒为 4（`plan_reg_cache` 只收 `eff_size==4`）。
        if let Mem::Val(r) = m {
            self.cg.mov_rr32(dst, r);
            return;
        }
        match sz {
            1 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => {
                    if signed {
                        self.cg.movsbl_mem(dst, EBP, d)
                    } else {
                        self.cg.movzbl_mem(dst, EBP, d)
                    }
                },
                Mem::Reg(b, d) => {
                    if signed {
                        self.cg.movsbl_mem(dst, b, d)
                    } else {
                        self.cg.movzbl_mem(dst, b, d)
                    }
                },
                Mem::Abs(s, a) => {
                    if signed {
                        self.cg.movsbl_abs(dst, s, a)
                    } else {
                        self.cg.movzbl_abs(dst, s, a)
                    }
                },
                Mem::Sib(b, i, sc, d) => {
                    if signed {
                        self.cg.movsbl_sib(dst, b, i, sc, d)
                    } else {
                        self.cg.movzbl_sib(dst, b, i, sc, d)
                    }
                },
            },
            2 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => {
                    if signed {
                        self.cg.movswl_mem(dst, EBP, d)
                    } else {
                        self.cg.movzwl_mem(dst, EBP, d)
                    }
                },
                Mem::Reg(b, d) => {
                    if signed {
                        self.cg.movswl_mem(dst, b, d)
                    } else {
                        self.cg.movzwl_mem(dst, b, d)
                    }
                },
                Mem::Abs(s, a) => {
                    if signed {
                        self.cg.movswl_abs(dst, s, a)
                    } else {
                        self.cg.movzwl_abs(dst, s, a)
                    }
                },
                Mem::Sib(b, i, sc, d) => {
                    if signed {
                        self.cg.movswl_sib(dst, b, i, sc, d)
                    } else {
                        self.cg.movzwl_sib(dst, b, i, sc, d)
                    }
                },
            },
            _ => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_r32_mem(dst, EBP, d),
                Mem::Reg(b, d) => self.cg.mov_r32_mem(dst, b, d),
                Mem::Abs(s, a) => self.cg.mov_r32_abs(dst, s, a),
                Mem::Sib(b, i, sc, d) => self.cg.mov_r32_sib(dst, b, i, sc, d),
            },
        }
    }

    /// 把 `src` 按 `sz` 宽度存进 `m`。
    pub(super) fn enc_store(&mut self, m: Mem, sz: usize, src: u8) {
        if let Mem::Val(r) = m {
            self.cg.mov_rr32(r, src);
            return;
        }
        match sz {
            1 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_r8(EBP, d, src),
                Mem::Reg(b, d) => self.cg.mov_mem_r8(b, d, src),
                Mem::Abs(s, a) => self.cg.mov_abs_r8(s, a, src),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_r8(b, i, sc, d, src),
            },
            2 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_r16(EBP, d, src),
                Mem::Reg(b, d) => self.cg.mov_mem_r16(b, d, src),
                Mem::Abs(s, a) => self.cg.mov_abs_r16(s, a, src),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_r16(b, i, sc, d, src),
            },
            _ => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_r32(EBP, d, src),
                Mem::Reg(b, d) => self.cg.mov_mem_r32(b, d, src),
                Mem::Abs(s, a) => self.cg.mov_abs_r32(s, a, src),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_r32(b, i, sc, d, src),
            },
        }
    }

    /// 常量 `v` 直接落 `m`（`sz` 只能是 1/2/4）。
    fn enc_store_imm(&mut self, m: Mem, sz: usize, v: u32) {
        if let Mem::Val(r) = m {
            if v == 0 {
                self.cg.xor_rr(r, r);
            } else {
                self.cg.mov_r32_imm(r, v as i32);
            }
            return;
        }
        match sz {
            1 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_imm8(EBP, d, v as u8),
                Mem::Reg(b, d) => self.cg.mov_mem_imm8(b, d, v as u8),
                Mem::Abs(s, a) => self.cg.mov_abs_imm8(s, a, v as u8),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_imm8(b, i, sc, d, v as u8),
            },
            2 => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_imm16(EBP, d, v as u16),
                Mem::Reg(b, d) => self.cg.mov_mem_imm16(b, d, v as u16),
                Mem::Abs(s, a) => self.cg.mov_abs_imm16(s, a, v as u16),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_imm16(b, i, sc, d, v as u16),
            },
            _ => match m {
                Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
                Mem::Frame(d) => self.cg.mov_mem_imm32(EBP, d, v),
                Mem::Reg(b, d) => self.cg.mov_mem_imm32(b, d, v),
                Mem::Abs(s, a) => self.cg.mov_abs_imm32(s, a, v),
                Mem::Sib(b, i, sc, d) => self.cg.mov_sib_imm32(b, i, sc, d, v),
            },
        }
    }

    /// `op r32, m`（`op` 为 0x03/0x0b/0x23/0x2b/0x33/0x3b）。
    fn enc_alu_r(&mut self, op: u8, dst: u8, m: Mem) {
        if let Mem::Val(r) = m {
            match op {
                0x03 => self.cg.add_rr(dst, r),
                0x2b => self.cg.sub_rr(dst, r),
                0x23 => self.cg.and_rr(dst, r),
                0x0b => self.cg.or_rr(dst, r),
                0x33 => self.cg.xor_rr(dst, r),
                0x3b => self.cg.cmp_rr(dst, r),
                _ => {},
            }
            return;
        }
        match m {
            Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
            Mem::Frame(d) => self.cg.alu_r_mem(op, dst, EBP, d),
            Mem::Reg(b, d) => self.cg.alu_r_mem(op, dst, b, d),
            Mem::Abs(s, a) => self.cg.alu_r_abs(op, dst, s, a),
            Mem::Sib(b, i, sc, d) => self.cg.alu_r_sib(op, dst, b, i, sc, d),
        }
    }

    /// `op m, r32`（`op` 为 0x01/0x09/0x21/0x29/0x31/0x39）。
    fn enc_alu_mem(&mut self, op: u8, m: Mem, src: u8) {
        if let Mem::Val(r) = m {
            // `op r/m, r32` 的寄存器形态：目标就是缓存寄存器本身。
            match op {
                0x01 => self.cg.add_rr(r, src),
                0x29 => self.cg.sub_rr(r, src),
                0x21 => self.cg.and_rr(r, src),
                0x09 => self.cg.or_rr(r, src),
                0x31 => self.cg.xor_rr(r, src),
                0x39 => self.cg.cmp_rr(r, src),
                _ => {},
            }
            return;
        }
        match m {
            Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
            Mem::Frame(d) => self.cg.alu_rm_mem(op, src, EBP, d),
            Mem::Reg(b, d) => self.cg.alu_rm_mem(op, src, b, d),
            Mem::Abs(s, a) => self.cg.alu_rm_abs(op, src, s, a),
            Mem::Sib(b, i, sc, d) => self.cg.alu_sib_r(op, src, b, i, sc, d),
        }
    }

    /// `op m, imm32`（0x81 /digit，小立即数走 0x83）。
    fn enc_alu_imm(&mut self, op_imm: u8, digit: u8, m: Mem, imm: i32) {
        if let Mem::Val(r) = m {
            self.cg.alu_r_imm(op_imm, digit, r, imm);
            return;
        }
        match m {
            Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
            Mem::Frame(d) => self.cg.alu_mem_imm32(op_imm, digit, EBP, d, imm),
            Mem::Reg(b, d) => self.cg.alu_mem_imm32(op_imm, digit, b, d, imm),
            Mem::Abs(s, a) => self.cg.alu_abs_imm32(op_imm, digit, s, a, imm),
            Mem::Sib(b, i, sc, d) => self.cg.alu_sib_imm32(op_imm, digit, b, i, sc, d, imm),
        }
    }

    /// `m <<= / >>= imm8`。
    fn enc_shift_imm(&mut self, digit: u8, m: Mem, imm: u8) {
        if let Mem::Val(r) = m {
            self.cg.shift_imm(r, digit, imm);
            return;
        }
        match m {
            Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
            Mem::Frame(d) => self.cg.shift_mem_imm(digit, EBP, d, imm),
            Mem::Reg(b, d) => self.cg.shift_mem_imm(digit, b, d, imm),
            Mem::Abs(s, a) => self.cg.shift_abs_imm(digit, s, a, imm),
            Mem::Sib(b, i, sc, d) => self.cg.shift_sib_imm(digit, b, i, sc, d, imm),
        }
    }

    /// 取 `m` 的地址到 `dst`（聚合类型的「装载」就是取地址）。
    pub(super) fn enc_lea(&mut self, m: Mem, dst: u8) {
        // `Val` 是标量值，没有「地址」可言；缓存判据已排除聚合/数组，
        // 真到了这里就按值搬（与 `Mem::add` 同一个退化约定）。
        if let Mem::Val(r) = m {
            self.cg.mov_rr32(dst, r);
            return;
        }
        match m {
            Mem::Val(_) => unreachable!("Mem::Val 由 enc_* 入口的寄存器形态分派"),
            Mem::Frame(d) => self.cg.lea_r_mem(dst, EBP, d),
            Mem::Reg(b, d) => self.cg.lea_r_mem(dst, b, d),
            Mem::Abs(s, a) => self.cg.mov_r32_sym(dst, s, a),
            Mem::Sib(b, i, sc, d) => self.cg.lea_sib(dst, b, i, sc, d),
        }
    }

    /// `call *m`：函数指针本身就是静态可寻址的 r/m 操作数时直接发间接调用。
    ///
    /// `arch/x86/boot/io.h` 把 `inb`/`outb`/`outw` 重定向成 `pio_ops.f_*`（全局
    /// 结构体成员），实测 42 处间接调用里绝大多数是这种形态。旧路径「装载到
    /// EAX → 搬进 EBX → `call *%ebx`」还要为实参寄存器各加一对 push/pop；
    /// `call *m` 一条不碰任何通用寄存器，两者都省掉。
    fn call_memop(&mut self, m: Mem) {
        match m {
            Mem::Val(r) => self.cg.call_r(r),
            Mem::Frame(d) => self.cg.call_mem(EBP, d),
            Mem::Reg(b, d) => self.cg.call_mem(b, d),
            Mem::Abs(s, a) => self.cg.call_abs(s, a),
            Mem::Sib(b, i, sc, d) => self.cg.call_sib(b, i, sc, d),
        }
    }

    // 地址形态的构造（可能发射「装载基址/下标」）

    /// `arr` 在 `arr[idx]` 里的基址：**数组取地址、指针取值**。
    ///
    /// 旧实现无条件 `emit_addr(arr)`，指针下标 `p[i]` 被算成 `&p + i*sizeof`，
    /// 访问到的是存放 p 的那个栈槽而不是 p 指向的数据（真 bug）。
    fn base_into(&mut self, arr: &Expr, reg: u8, allow_eval: bool) -> Option<()> {
        if matches!(arr.ty(), Type::Array(..)) {
            if let Some(m) = self.simple_mem(arr) {
                self.enc_lea(m, reg);
                return Some(());
            }
            if !allow_eval {
                return None;
            }
            self.emit_addr(arr);
            if reg != EAX {
                self.cg.mov_rr32(reg, EAX);
            }
            return Some(());
        }
        self.ptr_into(arr, reg, allow_eval)
    }

    /// 把 `e` 的**指针值**装进 `reg`。
    fn ptr_into(&mut self, e: &Expr, reg: u8, allow_eval: bool) -> Option<()> {
        if self.simple_mem(e).is_some() {
            return self.load_ptr_into(e, reg);
        }
        if !allow_eval {
            return None;
        }
        self.eval(e);
        if reg != EAX {
            self.cg.mov_rr32(reg, EAX);
        }
        Some(())
    }

    /// `arr[idx + extra]` 的访存形态：下标进 ECX、基址进 `base_reg`。
    ///
    /// 失败判定全部发生在发射之前（`allow_eval=false` 时不会留下半截代码）。
    fn index_mem(
        &mut self,
        arr: &Expr,
        idx: &Expr,
        extra: i32,
        base_reg: u8,
        allow_eval: bool,
    ) -> Option<Mem> {
        let elem = pointee(&arr.ty()).map(|t| t.size()).unwrap_or(1).max(1) as i32;
        // 1) 常量下标：折进 disp，不需要下标寄存器。
        if let Some(c) = self.ci(idx) {
            let off = (c as i64).checked_mul(elem as i64)?;
            if !(-0x4000_0000..=0x3fff_ffff).contains(&off) {
                return None;
            }
            self.base_into(arr, base_reg, allow_eval)?;
            return Some(Mem::Reg(base_reg, extra + off as i32));
        }
        let idx_m = self.simple_mem(idx);
        if idx_m.is_none() && !allow_eval {
            return None;
        }
        let base_simple = self.simple_mem(arr).is_some();
        if !base_simple && (idx_m.is_none() || !allow_eval) {
            // 基址要 eval 会覆盖 ECX，下标再要 eval 就无寄存器可用了。
            return None;
        }
        let scale = match elem {
            1 => 0,
            2 => 1,
            4 => 2,
            8 => 3,
            _ => 0,
        };
        let scaled = matches!(elem, 1 | 2 | 4 | 8);
        if !base_simple {
            // 先算基址（eval 只用 EAX/EDX/ECX），再装下标。
            self.base_into(arr, base_reg, true)?;
            if let Some(m) = idx_m {
                self.mem_load_to(m, &idx.ty(), ECX);
            }
        } else {
            match idx_m {
                Some(m) => self.mem_load_to(m, &idx.ty(), ECX),
                None => {
                    self.eval(idx);
                    self.cg.mov_rr32(ECX, EAX);
                },
            }
            if !scaled {
                self.cg.imul_r_imm(ECX, elem);
            }
            self.base_into(arr, base_reg, allow_eval)?;
        }
        if !scaled && base_simple {
            // imul 已经把比例吃掉了。
            return Some(Mem::Sib(base_reg, ECX, 0, extra));
        }
        if !scaled {
            return Some(Mem::Sib(base_reg, ECX, 0, extra));
        }
        Some(Mem::Sib(base_reg, ECX, scale, extra))
    }

    /// 把左值 `e` 压成 `Mem`：基址落 `base_reg`、下标落 `ECX`。
    ///
    /// `allow_eval` 为 false 时只允许「纯装载」形态（存值快路径用 EBX 作基址，
    /// 这样 RHS 求值用 EAX/EDX 不会与地址寄存器冲突）。
    fn mem_of_reg(&mut self, e: &Expr, base_reg: u8, allow_eval: bool) -> Option<Mem> {
        use Expr as E;
        if let Some(m) = self.simple_mem(e) {
            return Some(m);
        }
        if base_reg == EBX {
            self.clobber_ebx();
        }
        match e {
            E::Index { arr, idx, .. } => self.index_mem(arr, idx, 0, base_reg, allow_eval),
            E::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                let owner = if *is_arrow {
                    pointee(&expr.ty())?.clone()
                } else {
                    expr.ty()
                };
                if field_lookup(&owner, &field.name)
                    .map(|f| f.bit_width.is_some())
                    .unwrap_or(true)
                {
                    return None;
                }
                let off = field_offset(&owner, &field.name)? as i32;
                if *is_arrow {
                    self.ptr_into(expr, base_reg, allow_eval)?;
                    Some(Mem::Reg(base_reg, off))
                } else {
                    Some(self.mem_of_reg(expr, base_reg, allow_eval)?.add(off))
                }
            },
            E::Deref { e: inner, .. } => {
                self.ptr_into(inner, base_reg, allow_eval)?;
                Some(Mem::Reg(base_reg, 0))
            },
            E::Cast { e: inner, .. } => self.mem_of_reg(inner, base_reg, allow_eval),
            _ => None,
        }
    }

    /// 编译期常量值（含枚举/`const` 变量）；失败时返回 `None`。
    pub(super) fn ci(&self, e: &Expr) -> Option<i32> {
        match e {
            Expr::Int { v, .. } | Expr::Char { v, .. } => Some(*v as i32),
            _ => crate::const_eval::eval(e).ok().map(|v| v as i32),
        }
    }

    /// 装载 `m`（按 `ty` 宽度）到 EAX（宽类型同时填 EDX）。
    pub(super) fn mem_load(&mut self, m: Mem, ty: &Type) {
        self.mem_load_to(m, ty, EAX);
    }

    /// 同上，但结果落到 `dst`（8 字节形态仍固定 EAX:EDX）。
    pub(super) fn mem_load_to(&mut self, m: Mem, ty: &Type, dst: u8) {
        let sz = eff_size(ty);
        let signed = ty_is_signed(ty);
        match sz {
            1 | 2 | 4 => self.enc_load(m, sz, signed, dst),
            8 => {
                self.enc_load(m.add(4), 4, false, EDX);
                self.enc_load(m, 4, false, EAX);
            },
            _ => self.enc_lea(m, dst),
        }
    }

    /// 把 `src`（宽类型还要看 EDX）按 `ty` 宽度存进 `m`。
    pub(super) fn mem_store_reg(&mut self, m: Mem, ty: &Type, src: u8) {
        let sz = eff_size(ty);
        match sz {
            1 | 2 | 4 => self.enc_store(m, sz, src),
            8 => {
                self.enc_store(m.add(4), 4, EDX);
                self.enc_store(m, 4, src);
            },
            _ => {},
        }
    }

    /// 把常量 `v` 直接写进 `m`（省掉「先装进 EAX 再存」的 3–4 字节）。
    ///
    /// `sz` 为 8 时写成两条 32 位立即数存储；聚合类型返回 false（调用方另走
    /// 字节拷贝路径），这一步发生在任何发射之前。
    pub(super) fn mem_store_imm(&mut self, m: Mem, ty: &Type, v: i32) -> bool {
        match eff_size(ty) {
            1 => self.enc_store_imm(m, 1, v as u32),
            2 => self.enc_store_imm(m, 2, v as u32),
            // 置零不用 `movl $0, m`（`66 c7 /0 imm32`，8B）：`andl $0, m`
            // （`66 83 /4 imm8`，5B）直接把整个 32 位字抹掉。实测 24 个
            // setup 对象里有 52 处 4 字节局部量/字段置零（共省 156B）。
            4 if v == 0 && !matches!(m, Mem::Val(_)) => {
                self.alu_memop_imm(0x81, 4, m, 0);
            },
            4 => self.enc_store_imm(m, 4, v as u32),
            8 => {
                self.enc_store_imm(m.add(4), 4, (v as i64 >> 31) as u32);
                self.enc_store_imm(m, 4, v as u32);
            },
            _ => return false,
        }
        true
    }

    /// `op r32, m`（见 `enc_alu_r`）。
    fn alu_r_memop(&mut self, op: u8, dst: u8, m: Mem) {
        self.enc_alu_r(op, dst, m);
    }

    /// `op m, r32`（见 `enc_alu_mem`）。
    fn alu_memop_r(&mut self, op: u8, m: Mem, src: u8) {
        self.enc_alu_mem(op, m, src);
    }

    /// `op m, imm32`（见 `enc_alu_imm`）。
    fn alu_memop_imm(&mut self, op_imm: u8, digit: u8, m: Mem, imm: i32) {
        self.enc_alu_imm(op_imm, digit, m, imm);
    }

    /// `shift m, imm8`。
    fn shift_memop_imm(&mut self, m: Mem, digit: u8, imm: u8) {
        self.enc_shift_imm(digit, m, imm);
    }

    /// `m += v`（`v == ±1` 且是帧槽/寄存器基址时用 inc/dec 内存形态，更短）。
    fn add_memop_imm(&mut self, m: Mem, v: i32) {
        if v == 0 {
            return;
        }
        match m {
            Mem::Frame(d) => {
                if v == 1 {
                    self.cg.inc_mem32(EBP, d);
                    return;
                }
                if v == -1 {
                    self.cg.dec_mem32(EBP, d);
                    return;
                }
            },
            Mem::Reg(b, d) => {
                if v == 1 {
                    self.cg.inc_mem32(b, d);
                    return;
                }
                if v == -1 {
                    self.cg.dec_mem32(b, d);
                    return;
                }
            },
            Mem::Val(r) => {
                if v == 1 {
                    self.cg.inc_r(r);
                    return;
                }
                if v == -1 {
                    self.cg.dec_r(r);
                    return;
                }
            },
            _ => {},
        }
        self.alu_memop_imm(0x81, 0, m, v);
    }

    /// 「编译期常量在左」的归一化：把常量交换到右侧。
    ///
    /// 立即数快速路径（`cmp $imm, m`、ALU 立即数）只认**右**侧常量。前端把
    /// `c >= '0'` 规范化成 `'0' <= c` 之后，不交换就只能退化成
    /// `mov $0x30,%eax; cmp m,%eax; jg`（13B）而不是 `cmp $0x30,m; jl`（7B）——
    /// `string.c:_parse_integer`、`cpuflags.c:get_cpuflags` 里每处比较都是这个形状。
    ///
    /// 只交换**可交换运算**（`+ * & | ^ == !=`）与可反向的比较；`- / % << >>` 不动。
    fn norm_const_left<'e>(
        &self,
        op: BinOp,
        l: &'e Expr,
        r: &'e Expr,
    ) -> (BinOp, &'e Expr, &'e Expr) {
        if self.ci(r).is_some() || self.ci(l).is_none() {
            return (op, l, r);
        }
        let swapped = match op {
            BinOp::Add
            | BinOp::Mul
            | BinOp::And
            | BinOp::Or
            | BinOp::Xor
            | BinOp::EqEq
            | BinOp::Ne => op,
            BinOp::Lt => BinOp::Gt,
            BinOp::Gt => BinOp::Lt,
            BinOp::Le => BinOp::Ge,
            BinOp::Ge => BinOp::Le,
            _ => return (op, l, r),
        };
        (swapped, r, l)
    }

    /// `l op r` 为真时的条件码；不是比较运算时返回 `None`。
    fn cmp_cc(&self, op: BinOp, signed: bool) -> Option<u8> {
        Some(match op {
            BinOp::EqEq => 4,
            BinOp::Ne => 5,
            BinOp::Lt => {
                if signed {
                    0xc
                } else {
                    2
                }
            },
            BinOp::Le => {
                if signed {
                    0xe
                } else {
                    6
                }
            },
            BinOp::Gt => {
                if signed {
                    0xf
                } else {
                    7
                }
            },
            BinOp::Ge => {
                if signed {
                    0xd
                } else {
                    3
                }
            },
            _ => return None,
        })
    }

    /// 把刚比较完的标志折成 EAX = 0/1。
    fn finish_cmp(&mut self, op: BinOp, signed: bool) {
        if let Some(cc) = self.cmp_cc(op, signed) {
            self.cg.setcc_al(cc);
            self.cg.movzbl_al();
        }
    }

    /// 发射 `l op r` 的比较（只置标志），返回 false 表示没有合适形态。
    fn emit_compare(&mut self, l: &Expr, r: &Expr) -> bool {
        if !is_wide(&l.ty()) {
            // 常量右操作数：`cmp $imm, m` / `cmp $imm, %eax`，不再走 push/pop。
            if let Some(v) = self.ci(r) {
                if let Some(lm) = self.simple_mem(l) {
                    if eff_size(&l.ty()) == 4 {
                        self.alu_memop_imm(0x81, 7, lm, v);
                        return true;
                    }
                }
                self.eval(l);
                self.cg.cmp_r_imm(EAX, v);
                return true;
            }
        }
        if let Some(rm) = self.simple_mem(r) {
            match self.simple_mem(l) {
                Some(lm) => {
                    self.mem_load(lm, &l.ty());
                },
                None => self.eval(l),
            }
            self.alu_r_memop(0x3b, EAX, rm); // cmp %eax, m → flags = l - r
            return true;
        }
        if let Some(lm) = self.simple_mem(l) {
            self.eval(r);
            self.alu_memop_r(0x39, lm, EAX); // cmp m, %eax → flags = l - r
            return true;
        }
        self.eval(l);
        self.cg.push32(EAX);
        self.eval(r);
        self.cg.pop32(ECX);
        self.cg.cmp_rr(ECX, EAX);
        true
    }

    /// 条件分支：`when_true` 为真表示条件成立时跳到 `label`。
    fn branch_cond(&mut self, cond: &Expr, label: u32, when_true: bool) {
        use Expr as E;
        match cond {
            // `&&` / `||` / `!` 必须递归下降：旧实现把整个条件折成 0/1 再 `test`，
            // 每个操作数多出 setcc+movzbl+test（9 字节）。boot 的卫语句全是这种形状。
            E::Binop {
                op: BinOp::AndAnd,
                l,
                r,
                ..
            } => {
                if when_true {
                    let skip = self.cg.new_label();
                    self.branch_cond(l, skip, false);
                    self.branch_cond(r, label, true);
                    self.cg.bind_label(skip);
                } else {
                    self.branch_cond(l, label, false);
                    self.branch_cond(r, label, false);
                }
                return;
            },
            E::Binop {
                op: BinOp::OrOr,
                l,
                r,
                ..
            } => {
                if when_true {
                    self.branch_cond(l, label, true);
                    self.branch_cond(r, label, true);
                } else {
                    let skip = self.cg.new_label();
                    self.branch_cond(l, skip, true);
                    self.branch_cond(r, label, false);
                    self.cg.bind_label(skip);
                }
                return;
            },
            E::Unary {
                op: UnOp::Not,
                e: inner,
                ..
            } => {
                self.branch_cond(inner, label, !when_true);
                return;
            },
            E::Binop { op, l, r, .. } if !is_wide(&l.ty()) && !is_wide(&r.ty()) => {
                // 同 eval_binop：常量在左时换个方向，才能走 `cmp $imm, m`。
                let (op, l, r) = self.norm_const_left(*op, l, r);
                if let Some(cc) = self.cmp_cc(op, ty_is_signed(&l.ty())) {
                    if self.emit_compare(l, r) {
                        let cc = if when_true { cc } else { invert_cc(cc) };
                        self.cg.jcc_label(cc, label);
                        return;
                    }
                }
            },
            _ => {},
        }
        // 常量条件：只有一侧可达。
        if let Some(v) = self.ci(cond) {
            if (v != 0) == when_true {
                self.cg.jmp_label(label);
            }
            return;
        }
        // 标量左值直接 `cmp $0, m`（5–7 字节）代替「装载 + test」（8–11 字节）。
        if !is_wide(&cond.ty()) && eff_size(&cond.ty()) == 4 {
            if let Some(m) = self.simple_mem(cond) {
                self.alu_memop_imm(0x81, 7, m, 0);
                self.cg.jcc_label(if when_true { 5 } else { 4 }, label);
                return;
            }
        }
        self.eval(cond);
        self.test_truthy(&cond.ty());
        self.cg.jcc_label(if when_true { 5 } else { 4 }, label);
    }

    // 表达式

    pub(super) fn eval(&mut self, e: &Expr) {
        use Expr as E;
        let wide = is_wide(&e.ty());
        match e {
            E::Int { v, .. } | E::Char { v, .. } => {
                self.cg.mov_r32_imm(EAX, *v as i32);
                if wide {
                    self.cg.mov_r32_imm(EDX, (*v >> 32) as i32);
                }
            },
            E::SizeofTy { ty, .. } => {
                let n = ty_size(ty) as i32;
                self.cg.mov_r32_imm(EAX, n);
            },
            E::SizeofExpr { e: inner, .. } => {
                let n = inner.ty().size() as i32;
                self.cg.mov_r32_imm(EAX, n);
            },
            E::Ident { name, ty, span } => self.eval_ident(&name.name, ty, span),
            E::String { data, .. } => {
                let sym = self.cg.rodata_string_symbol(data);
                self.cg.mov_r32_sym(EAX, sym, 0);
            },
            E::Unary { op, e: inner, .. } => {
                self.eval(inner);
                match op {
                    UnOp::Neg => {
                        if wide {
                            // 64 位取负：not/not/add/adc
                            self.cg.not_r(EAX);
                            self.cg.not_r(EDX);
                            self.cg.add_r_imm(EAX, 1);
                            self.cg.adc_r_imm(EDX, 0);
                        } else {
                            self.cg.neg_r(EAX);
                        }
                    },
                    UnOp::Plus => {},
                    UnOp::BitNot => {
                        self.cg.not_r(EAX);
                        if wide {
                            self.cg.not_r(EDX);
                        }
                    },
                    UnOp::Not => {
                        if wide {
                            self.cg.mov_rr32(ECX, EAX);
                            self.cg.or_rr(ECX, EDX);
                            self.cg.test_rr(ECX, ECX);
                        } else {
                            self.cg.test_rr(EAX, EAX);
                        }
                        self.cg.setcc_al(4); // sete
                        self.cg.movzbl_al();
                    },
                }
            },
            E::Cast { ty, e: inner, .. } => {
                self.eval(inner);
                self.truncate_from(ty, &inner.ty());
            },
            E::AddrOf { e: inner, .. } => self.emit_addr(inner),
            E::Deref { e: inner, ty, .. } => {
                // 基址直接落 EAX：`eval` 的最后一步就是把基址放进 EAX，
                // 再用 EBX 中转只是一条白扔的 `mov %eax,%ebx`（每个间接访问 3 字节）。
                if let Some(m) = self.mem_of_reg(e, EAX, true) {
                    self.mem_load(m, ty);
                    return;
                }
                self.eval(inner);
                self.load_from_eax(ty);
            },
            E::Member {
                expr,
                field,
                ty,
                is_arrow,
                ..
            } => {
                let owner = if *is_arrow {
                    pointee(&expr.ty()).cloned().unwrap_or(Type::Void)
                } else {
                    expr.ty()
                };
                if field_lookup(&owner, &field.name)
                    .map(|f| f.bit_width.is_some())
                    .unwrap_or(false)
                {
                    self.err(
                        "E0360",
                        "x86-16 backend: bitfield member access is not supported yet".to_string(),
                        &field.span,
                    );
                    self.cg.mov_r32_imm(EAX, 0);
                    return;
                }
                // `p->f` 这类「基址要先装载」的成员：`mov p,%eax; mov disp(%eax),%eax`。
                // 基址用 EAX（`ptr_into`/`eval` 本来就落在 EAX，省一条中转）。
                if let Some(m) = self.mem_of_reg(e, EAX, true) {
                    self.mem_load(m, ty);
                    return;
                }
                self.emit_addr_member(expr, &field.name, *is_arrow);
                self.load_from_eax(ty);
            },
            E::Index { arr, idx, ty, .. } => {
                // `p[i]`/`a[i]`：基址进 EAX、下标进 ECX，一条 `(%eax,%ecx,4)` 搞定。
                if let Some(m) = self.mem_of_reg(e, EAX, true) {
                    self.mem_load(m, ty);
                    return;
                }
                self.emit_addr_index(arr, idx);
                self.load_from_eax(ty);
            },
            E::Binop { op, l, r, span, .. } => self.eval_binop(*op, l, r, span),
            E::Assign { op, l, r, ty, span } => self.eval_assign(*op, l, r, ty, span),
            E::Cond {
                cond, then_, else_, ..
            } => {
                let l_else = self.cg.new_label();
                let l_end = self.cg.new_label();
                self.branch_cond(cond, l_else, false);
                self.eval(then_);
                self.cg.jmp_label(l_end);
                self.cg.bind_label(l_else);
                self.eval(else_);
                self.cg.bind_label(l_end);
            },
            E::Call {
                callee,
                args,
                ty,
                span,
            } => self.eval_call(callee, args, ty, span),
            E::Comma { l, r, .. } => {
                self.eval(l);
                self.eval(r);
            },
            E::PostInc { e: inner, .. } => self.eval_incdec(inner, 1, true),
            E::PostDec { e: inner, .. } => self.eval_incdec(inner, -1, true),
            E::PreInc { e: inner, .. } => self.eval_incdec(inner, 1, false),
            E::PreDec { e: inner, .. } => self.eval_incdec(inner, -1, false),
            E::VaArg { ap, ty, .. } => self.eval_va_arg(ap, ty),
            E::StmtExpr { block, .. } => {
                let mut last_is_value = false;
                for item in &block.items {
                    match item {
                        BlockItem::Stmt(Stmt::Expr { e, .. }) => {
                            self.eval(e);
                            last_is_value = true;
                        },
                        BlockItem::Stmt(s) => {
                            self.emit_stmt(s);
                            last_is_value = false;
                        },
                        BlockItem::Decl(d) => {
                            self.emit_decl(d);
                            last_is_value = false;
                        },
                    }
                }
                if !last_is_value {
                    self.cg.mov_r32_imm(EAX, 0);
                }
            },
            E::Offsetof { ty, data, .. } => {
                let mut off = field_offset(ty, &data.member).unwrap_or(0) as i32;
                let mut cur = ty.clone();
                // 简单下标：按元素大小线性推进。
                for idx in &data.indices {
                    let elem = pointee(&cur).cloned().unwrap_or(Type::Int);
                    let sz = elem.size() as i32;
                    // 常量下标
                    if let E::Int { v, .. } | E::Char { v, .. } = &**idx {
                        off += *v as i32 * sz;
                    }
                    cur = elem;
                }
                self.cg.mov_r32_imm(EAX, off);
            },
            E::AsmExpr { data, span, .. } => {
                let crate::ast::AsmPayload {
                    asm_str,
                    outputs,
                    output_constraints,
                    inputs,
                    input_constraints,
                    ..
                } = &**data;
                let r = self.emit_inline_asm(
                    asm_str,
                    outputs,
                    output_constraints,
                    inputs,
                    input_constraints,
                    span,
                );
                if let Err(d) = r {
                    self.cg.diagnostics.push(d);
                }
            },
            _ => {
                let dbg = format!("{:?}", e);
                self.err(
                    "E0360",
                    format!(
                        "x86-16 backend does not support this expression yet: {}",
                        &dbg[..dbg.len().min(200)]
                    ),
                    &Span::point("", 0, 0),
                );
                self.cg.mov_r32_imm(EAX, 0);
            },
        }
    }

    fn eval_ident(&mut self, name: &str, ty: &Type, span: &Span) {
        if let Some(slot) = self.lookup(name) {
            // 缓存变量：`mov %esi,%eax`（2B）代替帧装载（5B）。
            if let Some(&r) = self.reg_cache.get(&slot.off) {
                if eff_size(ty) == 4 {
                    self.cg.mov_rr32(EAX, r);
                    return;
                }
            }
            self.load_slot(slot, ty);
            return;
        }
        // 静态局部量：按唯一的全局符号访问（先取地址、再按类型装载）。
        if let Some(sym_name) = self.statics.get(name).cloned() {
            if is_va_list_ty(ty) {
                let sym = self.cg.symbol(&sym_name, elf::STT_OBJECT);
                self.cg.mov_r32_sym(EAX, sym, 0);
                self.cg.mov_r32_mem(EAX, EAX, 0);
                return;
            }
            let sym = self.cg.symbol(&sym_name, elf::STT_OBJECT);
            if is_va_list_ty(ty) {
                self.cg.mov_r32_sym(EAX, sym, 0);
                self.cg.mov_r32_mem(EAX, EAX, 0);
                return;
            }
            if matches!(ty, Type::Array(..) | Type::Func(..)) {
                self.cg.mov_r32_sym(EAX, sym, 0);
                return;
            }
            self.mem_load(Mem::Abs(sym, 0), ty);
            return;
        }
        // 函数名/数组名 → 地址；`va_list` 局部量是 `char *`，要装载它的值。
        if matches!(ty, Type::Func(..)) || (matches!(ty, Type::Array(..)) && !is_va_list_ty(ty)) {
            let sym = self.cg.symbol(name, elf::STT_FUNC);
            self.cg.mov_r32_sym(EAX, sym, 0);
            return;
        }
        if let Some(&reg) = self.cg.reg_vars.get(name) {
            self.cg.mov_rr32(EAX, reg);
            return;
        }
        let sym = self.cg.symbol(name, elf::STT_NOTYPE);
        if is_va_list_ty(ty) {
            self.cg.mov_r32_sym(EAX, sym, 0);
            self.cg.mov_r32_mem(EAX, EAX, 0);
            return;
        }
        self.mem_load(Mem::Abs(sym, 0), ty);
        let _ = span;
    }

    /// `va_arg(ap, T)`：i386 的 `va_list` 是 `char *`，参数全在栈上、4 字节对齐。
    fn eval_va_arg(&mut self, ap: &Expr, ty: &Type) {
        let va_ty = ap.ty();
        let step = ((eff_size(ty) + 3) & !3) as i32;
        match &va_ty {
            // 局部 `va_list`（数组形态）：游标存在 4 字节槽里，读后要回写。
            Type::Array(..) => {
                self.emit_addr(ap); // EAX = &slot
                self.cg.push32(EAX);
                self.cg.mov_r32_mem(ECX, EAX, 0); // ECX = cursor
                self.cg.mov_rr32(EDX, ECX);
                self.cg.add_r_imm(ECX, step);
                self.cg.pop32(EAX); // EAX = &slot
                self.cg.mov_mem_r32(EAX, 0, ECX); // 回写新游标
                                                  // EDX = 旧游标
                self.load_from_ptr(EDX, ty);
            },
            // 形参 `va_list`（指针形态）：游标就是它的值，用完即弃。
            Type::Ptr(_) => {
                self.eval(ap); // EAX = cursor
                self.cg.mov_rr32(EDX, EAX);
                self.load_from_ptr(EDX, ty);
            },
            _ => {
                self.err(
                    "E0362",
                    "x86-16 backend: unsupported va_list form".to_string(),
                    &Span::point("", 0, 0),
                );
                self.cg.mov_r32_imm(EAX, 0);
            },
        }
    }

    /// 从 `base` 指向的内存装载标量（宽类型 EDX:EAX）。
    fn load_from_ptr(&mut self, base: u8, ty: &Type) {
        self.cg.mov_r32_mem(EAX, base, 0);
        if eff_size(ty) == 8 {
            self.cg.mov_r32_mem(EDX, base, 4);
        }
    }

    fn load_slot(&mut self, slot: Slot, ty: &Type) {
        let sz = eff_size(ty).min(slot.size.max(1));
        if is_va_list_ty(ty) {
            self.cg.mov_r32_mem(EAX, EBP, slot.off);
            return;
        }
        match sz {
            1 => {
                if ty_is_signed(ty) {
                    self.cg.movsbl_mem(EAX, EBP, slot.off);
                } else {
                    self.cg.movzbl_mem(EAX, EBP, slot.off);
                }
            },
            2 => {
                if ty_is_signed(ty) {
                    self.cg.movswl_mem(EAX, EBP, slot.off);
                } else {
                    self.cg.movzwl_mem(EAX, EBP, slot.off);
                }
            },
            4 => self.cg.mov_r32_mem(EAX, EBP, slot.off),
            8 => {
                self.cg.mov_r32_mem(EAX, EBP, slot.off);
                self.cg.mov_r32_mem(EDX, EBP, slot.off + 4);
            },
            _ => {
                // 聚合：返回地址（聚合按值只在内存里操作）。
                self.cg.lea_r_mem(EAX, EBP, slot.off);
            },
        }
    }

    /// 按目标类型截断/扩展 EAX（必要时填 EDX），`src` 是值的原类型。
    fn truncate_from(&mut self, ty: &Type, src: &Type) {
        let dst = eff_size(ty);
        let from = eff_size(src);
        match dst {
            1 => {
                if ty_is_signed(ty) {
                    self.cg.movsbl_al();
                } else {
                    self.cg.movzbl_al();
                }
            },
            2 => {
                if ty_is_signed(ty) {
                    self.cg.movswl_ax();
                } else {
                    self.cg.movzwl_ax();
                }
            },
            4 => {},
            8 if from < 8 => {
                if ty_is_signed(src) {
                    self.cg.cdq();
                } else {
                    self.cg.xor_edx_edx();
                }
            },
            _ => {},
        }
    }

    fn truncate_to(&mut self, ty: &Type) {
        self.truncate_from(ty, ty);
    }

    fn load_from_eax(&mut self, ty: &Type) {
        if is_aggregate(ty) || matches!(ty, Type::Func(..)) {
            return;
        }
        if is_va_list_ty(ty) {
            self.cg.mov_r32_mem(EAX, EAX, 0);
            return;
        }
        match eff_size(ty) {
            1 => {
                if ty_is_signed(ty) {
                    self.cg.movsbl_mem(EAX, EAX, 0);
                } else {
                    self.cg.movzbl_mem(EAX, EAX, 0);
                }
            },
            2 => {
                if ty_is_signed(ty) {
                    self.cg.movswl_mem(EAX, EAX, 0);
                } else {
                    self.cg.movzwl_mem(EAX, EAX, 0);
                }
            },
            4 => self.cg.mov_r32_mem(EAX, EAX, 0),
            8 => {
                self.cg.mov_r32_mem(EDX, EAX, 4);
                self.cg.mov_r32_mem(EAX, EAX, 0);
            },
            _ => {},
        }
    }

    /// 装载 `[ecx]` 到 EAX。
    pub(super) fn load_from_ecx(&mut self, ty: &Type) {
        if is_va_list_ty(ty) {
            self.cg.mov_r32_mem(EAX, ECX, 0);
            return;
        }
        match eff_size(ty) {
            1 => {
                if ty_is_signed(ty) {
                    self.cg.movsbl_mem(EAX, ECX, 0);
                } else {
                    self.cg.movzbl_mem(EAX, ECX, 0);
                }
            },
            2 => {
                if ty_is_signed(ty) {
                    self.cg.movswl_mem(EAX, ECX, 0);
                } else {
                    self.cg.movzwl_mem(EAX, ECX, 0);
                }
            },
            4 => self.cg.mov_r32_mem(EAX, ECX, 0),
            8 => {
                self.cg.mov_r32_mem(EAX, ECX, 0);
                self.cg.mov_r32_mem(EDX, ECX, 4);
            },
            _ => {},
        }
    }

    /// 把 EAX（宽类型 EDX:EAX）存到 `[ecx]`。
    pub(super) fn store_to_ecx(&mut self, ty: &Type) {
        if is_va_list_ty(ty) {
            self.cg.mov_mem_r32(ECX, 0, EAX);
            return;
        }
        match eff_size(ty) {
            1 => self.cg.mov_mem_r8(ECX, 0, EAX),
            2 => self.cg.mov_mem_r16(ECX, 0, EAX),
            8 => {
                self.cg.mov_mem_r32(ECX, 0, EAX);
                self.cg.mov_mem_r32(ECX, 4, EDX);
            },
            _ => self.cg.mov_mem_r32(ECX, 0, EAX),
        }
    }

    pub(super) fn emit_addr(&mut self, e: &Expr) {
        use Expr as E;
        match e {
            E::Ident { name, span, .. } => {
                if let Some(slot) = self.lookup(&name.name) {
                    self.cg.lea_r_mem(EAX, EBP, slot.off);
                } else if let Some(sym_name) = self.statics.get(name.name.as_str()).cloned() {
                    let sym = self.cg.symbol(&sym_name, elf::STT_OBJECT);
                    self.cg.mov_r32_sym(EAX, sym, 0);
                } else if let Some(&reg) = self.cg.reg_vars.get(name.name.as_str()) {
                    // `register asm("esp")` 不能取地址；按当前寄存器值处理。
                    self.cg.mov_rr32(EAX, reg);
                } else {
                    let sym = self.cg.symbol(&name.name, elf::STT_NOTYPE);
                    self.cg.mov_r32_sym(EAX, sym, 0);
                }
                let _ = span;
            },
            E::Member {
                expr,
                field,
                is_arrow,
                ..
            } => {
                self.emit_addr_member(expr, &field.name, *is_arrow);
            },
            E::Index { arr, idx, .. } => self.emit_addr_index(arr, idx),
            E::Deref { e: inner, .. } => self.eval(inner),
            E::Cast { e: inner, .. } => self.emit_addr(inner),
            _ => {
                self.err(
                    "E0360",
                    "x86-16 backend: expression is not an lvalue".to_string(),
                    &Span::point("", 0, 0),
                );
                self.cg.mov_r32_imm(EAX, 0);
            },
        }
    }

    fn emit_addr_member(&mut self, base: &Expr, field: &str, is_arrow: bool) {
        if is_arrow {
            // `p->f`：p 的值就是基址。
            self.eval(base);
            let struct_ty = pointee(&base.ty()).cloned();
            if let Some(st) = struct_ty {
                if let Some(off) = field_offset(&st, field) {
                    if off != 0 {
                        self.cg.alu_r_imm(0x81, 0, EAX, off as i32);
                    }
                }
            }
        } else {
            self.emit_addr(base);
            if let Some(off) = field_offset(&base.ty(), field) {
                if off != 0 {
                    self.cg.alu_r_imm(0x81, 0, EAX, off as i32);
                }
            }
        }
    }

    fn emit_addr_index(&mut self, arr: &Expr, idx: &Expr) {
        self.emit_addr(arr);
        self.cg.push32(EAX);
        self.eval(idx);
        let elem_sz = pointee(&arr.ty()).map(|t| t.size()).unwrap_or(1).max(1);
        if elem_sz != 1 {
            self.cg.push32(EAX);
            self.cg.mov_r32_imm(ECX, elem_sz as i32);
            self.cg.pop32(EAX);
            self.cg.imul_rr(EAX, ECX);
        }
        self.cg.pop32(ECX);
        self.cg.add_rr(EAX, ECX);
    }

    /// `x++` / `x--` 的步长：指针按指向类型宽度走，其余是 1。
    fn incdec_step(e: &Expr, delta: i32) -> i32 {
        let ty = e.ty();
        let step = if matches!(ty, Type::Ptr(_)) {
            pointee(&ty).map(eff_size).unwrap_or(1).max(1) as i32
        } else {
            1
        };
        step * delta
    }

    fn eval_incdec(&mut self, e: &Expr, delta: i32, post: bool) {
        let ty = e.ty();
        let wide = is_wide(&ty);
        let step = Self::incdec_step(e, delta);
        if !wide {
            if let Some(m) = self.simple_mem(e) {
                let sz = eff_size(&ty);
                if sz == 4 {
                    if post {
                        self.mem_load(m, &ty);
                        self.add_memop_imm(m, step);
                    } else {
                        self.add_memop_imm(m, step);
                        self.mem_load(m, &ty);
                    }
                    return;
                }
                if sz <= 2 {
                    self.mem_load(m, &ty);
                    if post {
                        // 后缀形态：旧值先入栈，算完新值写回后再弹回 EAX。
                        self.cg.push32(EAX);
                        self.cg.add_r_imm(EAX, step);
                        self.mem_store_reg(m, &ty, EAX);
                        self.cg.pop32(EAX);
                    } else {
                        self.cg.add_r_imm(EAX, step);
                        self.mem_store_reg(m, &ty, EAX);
                    }
                    return;
                }
            }
        }
        self.emit_addr(e);
        self.cg.mov_rr32(ECX, EAX);
        self.cg.push32(ECX); // address
        self.load_from_ecx(&ty);
        if wide {
            self.cg.push32(EDX);
            self.cg.push32(EAX);
        } else {
            self.cg.push32(EAX);
        }
        if step > 0 {
            self.cg.add_r_imm(EAX, step);
            if wide {
                self.cg.adc_r_imm(EDX, 0);
            }
        } else {
            self.cg.sub_r_imm(EAX, -step);
            if wide {
                self.cg.alu_r_imm(0x81, 3, EDX, 0); // sbb $0, %edx
            }
        }
        self.cg.pop32(ECX); // address
        self.store_to_ecx(&ty);
        if post {
            if wide {
                self.cg.pop32(EDX);
            }
            self.cg.pop32(EAX);
        } else if wide {
            self.cg.pop32(ECX);
            self.cg.pop32(ECX);
        } else {
            self.cg.pop32(ECX);
        }
    }

    fn eval_assign(&mut self, op: BinOp, l: &Expr, r: &Expr, _ty: &Type, span: &Span) {
        if !matches!(
            op,
            BinOp::Add
                | BinOp::Sub
                | BinOp::And
                | BinOp::Or
                | BinOp::Xor
                | BinOp::Shl
                | BinOp::Shr
                | BinOp::Mul
                | BinOp::Div
                | BinOp::Mod
        ) && !is_plain_assign(op)
        {
            self.err("E0360", format!("unsupported assignment operator: {:?}", op), span);
            return;
        }
        let ty = &l.ty();
        if std::env::var_os("DCC_M16_DBG").is_some() {
            let shape = match l {
                Expr::Ident { name, .. } => format!("Ident({})", name.name),
                Expr::Member {
                    field,
                    is_arrow,
                    expr,
                    ..
                } => {
                    format!("Member({}, arrow={}, base_ty={:?})", field.name, is_arrow, expr.ty())
                },
                Expr::Index { .. } => "Index".to_string(),
                Expr::Deref { .. } => "Deref".to_string(),
                _ => "other".to_string(),
            };
            eprintln!(
                "ASSIGN lty={:?} wide={} simple={} can_addr={} l={}",
                ty,
                is_wide(ty),
                self.simple_mem(l).is_some(),
                self.can_addr(l),
                shape
            );
        }
        // 存宽度只看**左值类型**：`Assign.ty` 在语句位置的赋值上是 `Void`（parser 不
        // 给无值使用的赋值算类型），拿它当宽度来源会让 `u16 g = 3` 写成 4 字节、
        // 把紧邻的 `u8` 抹掉（实测 `unsigned short g1; unsigned char h1; g1 = 3; h1 = 4;`
        // 两条都是 `mov %eax,0(g)`），并且 `mem_store_imm`/`mov_mem_imm16` 这些
        // 「立即数直接落内存」的快路径全部失效。
        let wide = is_wide(ty);
        if is_plain_assign(op) {
            // 聚合赋值（`*desc++ = buf`、`s = t`）：必须真的把 eff_size 个字节搬过去。
            //
            // 这里以前是**静默空操作**：聚合左值落到 `mem_store_reg(m, ty, EAX)`，
            // 而它的 `match sz` 只处理 1/2/4/8，其余 `_ => {}`，于是
            // `arch/x86/boot/memory.c` 的 `*desc++ = buf;` 只留下
            //   `mov $buf,%eax; push %eax; ... mov %eax,%ebx; pop %eax`
            // 而真正的 20 字节拷贝整段消失 ⇒ `boot_params.e820_entries` 的
            // `desc` 指针推进了但表没写；内核侧表现为 e820 表为空：
            //   `.text .data .bss are not marked as E820_TYPE_RAM!` →
            //   `No sub-1M memory is available for the trampoline` →
            //   `Kernel panic - not syncing: alloc_low_pages: can not alloc memory`。
            // 聚合右值在求值器里就是**地址**（`load_from_eax` 对聚合提前返回），
            // 所以这里只需要「源地址 → 目标地址」的 memcpy。
            if is_aggregate(ty) {
                self.cg.tag("asg:aggcopy");
                let size = eff_size(ty) as i32;
                self.eval(r); // EAX = 源地址
                self.cg.push32(EAX);
                self.emit_addr(l); // EAX = 目标地址（会求值 `desc++` 这类副作用）
                self.cg.mov_rr32(EDX, EAX);
                self.cg.pop32(EAX); // EAX = 源
                self.cg.push32(EAX);
                self.cg.mov_rr32(EAX, EDX); // EAX = 目标
                self.cg.pop32(EDX); // EDX = 源
                                    // regparm(3)：arg0=EAX(dst)、arg1=EDX(src)、arg2=ECX(n)。
                self.cg.mov_r32_imm(ECX, size);
                let sym = self.cg.symbol("memcpy", elf::STT_NOTYPE);
                self.cg.call_sym(sym);
                return;
            }
            // 8 字节局部量直接落槽：`res = 0`（u64）在 `_parse_integer` 里旧形态是
            // `push %edx; push %eax; lea -0x18(%ebp),%eax; mov %eax,%ecx; pop %eax;
            //  pop %edx; mov %eax,(%ecx); mov %edx,0x4(%ecx)`（26B），
            // 直接 `xor %eax,%eax; xor %edx,%edx; mov %eax,-0x18(%ebp);
            //  mov %edx,-0x14(%ebp)`（12B）。
            if wide {
                if let Some(m) = self.simple_mem(l) {
                    self.cg.tag("asg:simple64");
                    self.eval(r);
                    if eff_size(&r.ty()) < 8 {
                        if ty_is_signed(&r.ty()) {
                            self.cg.cdq();
                        } else {
                            self.cg.xor_edx_edx();
                        }
                    }
                    self.mem_store_reg(m, ty, EAX);
                    return;
                }
            }
            if !wide {
                if let Some(m) = self.simple_mem(l) {
                    self.cg.tag("asg:simple");
                    // 常量初值/赋值直接落内存：`movl $imm, -x(%ebp)` 比
                    // 「mov $imm,%eax; mov %eax,-x(%ebp)」少 3–4 字节。
                    if !matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
                        if let Some(v) = self.ci(r) {
                            if self.mem_store_imm(m, ty, v) {
                                return;
                            }
                        }
                    }
                    self.eval(r);
                    self.mem_store_reg(m, ty, EAX);
                    return;
                }
                // 动态可寻址左值（`p->f`、`*(p+1)`、`a[i]`、`s.f`）：
                //
                // **次序必须是「先值后址」**：地址落 EBX（下标落 ECX）之后再去求 RHS，
                // RHS 求值本身就会用 EBX/ECX 做基址/下标寄存器，会把还没落库的地址
                // 覆盖掉。实测（`saved.x = boot_params.screen_info.orig_video_cols`）
                // 旧写法生成的是 `mov &saved,%ebx; mov &boot_params,%ebx; movzbl 7(%ebx);
                // mov %eax,(%ebx)` —— 4 字节存回了 boot_params，不是 saved。
                //
                // 现在的形态：RHS → EAX 先压栈，再构造地址（可用 EBX/ECX），弹出后落库。
                // 比「先址后值」多一对 push/pop（4B），但不依赖「RHS 不碰哪个寄存器」
                // 这类无法与求值器保持同步的假设。常量 RHS 仍按「先址后立即数」走。
                if !matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
                    if let Some(v) = self.ci(r) {
                        if let Some(m) = self.mem_of_reg(l, EBX, true) {
                            if self.mem_store_imm(m, ty, v) {
                                return;
                            }
                        }
                    }
                    self.eval(r);
                    self.cg.push32(EAX);
                    if let Some(m) = self.mem_of_reg(l, EBX, true) {
                        self.cg.tag("asg:memreg");
                        self.cg.pop32(EAX);
                        self.mem_store_reg(m, ty, EAX);
                        return;
                    }
                    self.cg.pop32(EAX);
                    self.emit_addr(l);
                    self.cg.mov_rr32(ECX, EAX);
                    self.store_to_ecx(ty);
                    return;
                }
            }
            self.eval(r);
            if wide {
                self.cg.push32(EDX);
                self.cg.push32(EAX);
            } else {
                self.cg.push32(EAX);
            }
            self.emit_addr(l);
            self.cg.mov_rr32(ECX, EAX);
            if wide {
                self.cg.pop32(EAX);
                self.cg.pop32(EDX);
            } else {
                self.cg.pop32(EAX);
            }
            self.store_to_ecx(ty);
            return;
        }
        if wide {
            // old (EDX:EAX) 压栈 → 求 rhs → lhs 进 EBX:ECX → 合并
            self.emit_addr(l);
            self.cg.mov_rr32(ECX, EAX);
            self.cg.push32(ECX);
            self.load_from_ecx(ty);
            self.cg.push32(EDX);
            self.cg.push32(EAX);
            self.eval(r);
            if eff_size(&r.ty()) < 8 {
                if ty_is_signed(&r.ty()) {
                    self.cg.cdq();
                } else {
                    self.cg.xor_edx_edx();
                }
            }
            self.cg.pop32(ECX);
            self.cg.pop32(EBX);
            match op {
                BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Mul => {
                    self.combine_wide(op, span);
                },
                _ => {
                    self.err(
                        "E0362",
                        format!("x86-16 backend: unsupported 64-bit compound assignment {:?}", op),
                        span,
                    );
                    self.cg.mov_r32_imm(EAX, 0);
                    self.cg.mov_r32_imm(EDX, 0);
                },
            }
            self.cg.pop32(ECX); // address
            self.store_to_ecx(ty);
            return;
        }
        // 复合赋值快速路径：目标可静态寻址时绕过 `%ecx` 中转。
        if let Some(m) = self.simple_mem(l) {
            self.cg.tag("asg:cpd");
            if eff_size(ty) == 4 {
                if let Some(v) = self.ci(r) {
                    let imm_form = match op {
                        BinOp::Add => Some((0x81, 0)),
                        BinOp::Sub => Some((0x81, 5)),
                        BinOp::And => Some((0x81, 4)),
                        BinOp::Or => Some((0x81, 1)),
                        BinOp::Xor => Some((0x81, 6)),
                        _ => None,
                    };
                    if let Some((opc, digit)) = imm_form {
                        self.alu_memop_imm(opc, digit, m, v);
                        self.mem_load(m, ty);
                        return;
                    }
                    match op {
                        BinOp::Shl | BinOp::Shr => {
                            let digit = if op == BinOp::Shl {
                                4
                            } else if ty_is_signed(ty) {
                                7
                            } else {
                                5
                            };
                            self.shift_memop_imm(m, digit, (v & 31) as u8);
                            self.mem_load(m, ty);
                            return;
                        },
                        BinOp::Mul => {
                            self.mem_load(m, ty);
                            self.cg.imul_r_imm(EAX, v);
                            self.mem_store_reg(m, ty, EAX);
                            return;
                        },
                        _ => {},
                    }
                }
                if let Some(rm) = self.simple_mem(r) {
                    let opc = match op {
                        BinOp::Add => Some(0x03),
                        BinOp::Sub => Some(0x2b),
                        BinOp::And => Some(0x23),
                        BinOp::Or => Some(0x0b),
                        BinOp::Xor => Some(0x33),
                        _ => None,
                    };
                    if let Some(opc) = opc {
                        self.mem_load(m, ty);
                        self.alu_r_memop(opc, EAX, rm);
                        self.mem_store_reg(m, ty, EAX);
                        return;
                    }
                }
            }
        }
        // 复合赋值：old op rhs
        self.cg.tag("asg:cpd2");
        self.emit_addr(l);
        self.cg.mov_rr32(ECX, EAX);
        self.cg.push32(ECX);
        self.load_from_ecx(ty);
        self.cg.push32(EAX); // old
        self.eval(r); // rhs in eax
        self.cg.pop32(ECX); // old
        match op {
            BinOp::Add => self.cg.add_rr(EAX, ECX),
            BinOp::Sub => {
                self.cg.mov_rr32(EDX, EAX);
                self.cg.mov_rr32(EAX, ECX);
                self.cg.sub_rr(EAX, EDX);
            },
            BinOp::And => self.cg.and_rr(EAX, ECX),
            BinOp::Or => self.cg.or_rr(EAX, ECX),
            BinOp::Xor => self.cg.xor_rr(EAX, ECX),
            BinOp::Mul => self.cg.imul_rr(EAX, ECX),
            BinOp::Shl | BinOp::Shr => {
                self.cg.mov_rr32(EDX, EAX);
                self.cg.mov_rr32(EAX, ECX);
                self.cg.mov_rr32(ECX, EDX);
                let digit = if op == BinOp::Shl { 4 } else { 5 };
                self.cg.shift_cl(digit);
            },
            _ => {},
        }
        self.cg.pop32(ECX); // address
        self.store_to_ecx(ty);
    }

    /// 64 位二元运算：进入时 lhs 在 `EBX:ECX`、rhs 在 `EDX:EAX`，结果 `EDX:EAX`。
    fn combine_wide(&mut self, op: BinOp, span: &Span) {
        self.clobber_ebx();
        match op {
            BinOp::Add => {
                self.cg.add_rr(EAX, ECX);
                self.cg.adc_rr(EDX, EBX);
            },
            BinOp::Sub => {
                self.cg.sub_rr(ECX, EAX);
                self.cg.sbb_rr(EBX, EDX);
                self.cg.mov_rr32(EAX, ECX);
                self.cg.mov_rr32(EDX, EBX);
            },
            BinOp::And => {
                self.cg.and_rr(EAX, ECX);
                self.cg.and_rr(EDX, EBX);
            },
            BinOp::Or => {
                self.cg.or_rr(EAX, ECX);
                self.cg.or_rr(EDX, EBX);
            },
            BinOp::Xor => {
                self.cg.xor_rr(EAX, ECX);
                self.cg.xor_rr(EDX, EBX);
            },
            BinOp::Mul => self.wide_mul(),
            _ => {
                self.err(
                    "E0362",
                    format!("x86-16 backend: unsupported 64-bit operation {:?}", op),
                    span,
                );
                self.cg.mov_r32_imm(EAX, 0);
                self.cg.mov_r32_imm(EDX, 0);
            },
        }
    }

    /// 64x64 → 低 64 位乘法（lhs `EBX:ECX`，rhs `EDX:EAX`）。
    fn wide_mul(&mut self) {
        self.clobber_ebx();
        self.cg.push32(EBX);
        self.cg.push32(ECX);
        self.cg.push32(EDX);
        self.cg.push32(EAX);
        // [esp]=rhs.lo [esp+4]=rhs.hi [esp+8]=lhs.lo [esp+12]=lhs.hi
        self.cg.mov_r32_mem(ECX, ESP, 8);
        self.cg.mov_r32_mem(EAX, ESP, 0);
        self.cg.mul_r(ECX); // EDX:EAX = lhs.lo * rhs.lo
        self.cg.mov_rr32(EBX, EAX);
        self.cg.mov_rr32(ECX, EDX);
        self.cg.mov_r32_mem(EAX, ESP, 0);
        self.cg.mul_mem32(ESP, 12); // rhs.lo * lhs.hi
        self.cg.add_rr(ECX, EAX);
        self.cg.mov_r32_mem(EAX, ESP, 8);
        self.cg.mul_mem32(ESP, 4); // lhs.lo * rhs.hi
        self.cg.add_rr(ECX, EAX);
        self.cg.mov_rr32(EAX, EBX);
        self.cg.mov_rr32(EDX, ECX);
        self.cg.add_r_imm(ESP, 16);
    }

    /// 64 位比较：lhs `EBX:ECX`，rhs `EDX:EAX`，结果 EAX = 0/1。
    fn wide_compare(&mut self, op: BinOp, signed: bool) {
        self.clobber_ebx();
        let l_true = self.cg.new_label();
        let l_false = self.cg.new_label();
        let l_end = self.cg.new_label();
        self.cg.cmp_rr(EBX, EDX); // 高字
        let (cc_true, cc_false, cc_low): (Option<u8>, Option<u8>, u8) = match op {
            BinOp::EqEq => (None, Some(5), 4), // ne 提前失败；低字 e
            BinOp::Ne => (Some(5), None, 5),   // ne 提前成功；低字 ne
            BinOp::Lt => {
                if signed {
                    (Some(0xc), Some(0xf), 0xc)
                } else {
                    (Some(2), Some(7), 2)
                }
            },
            BinOp::Le => {
                if signed {
                    (Some(0xc), Some(0xf), 0xe)
                } else {
                    (Some(2), Some(7), 6)
                }
            },
            BinOp::Gt => {
                if signed {
                    (Some(0xf), Some(0xc), 0xf)
                } else {
                    (Some(7), Some(2), 7)
                }
            },
            BinOp::Ge => {
                if signed {
                    (Some(0xf), Some(0xc), 0xd)
                } else {
                    (Some(7), Some(2), 3)
                }
            },
            _ => unreachable!(),
        };
        if let Some(cc) = cc_true {
            self.cg.jcc_label(cc, l_true);
        }
        if let Some(cc) = cc_false {
            self.cg.jcc_label(cc, l_false);
        }
        self.cg.cmp_rr(ECX, EAX); // 低字
        self.cg.jcc_label(cc_low, l_true);
        self.cg.bind_label(l_false);
        self.cg.mov_r32_imm(EAX, 0);
        self.cg.jmp_label(l_end);
        self.cg.bind_label(l_true);
        self.cg.mov_r32_imm(EAX, 1);
        self.cg.bind_label(l_end);
    }

    fn eval_binop_wide(&mut self, op: BinOp, l: &Expr, r: &Expr) {
        self.clobber_ebx();
        let wl = eff_size(&l.ty());
        let wr = eff_size(&r.ty());
        self.eval(l);
        if wl == 8 {
            self.cg.push32(EDX);
            self.cg.push32(EAX);
        } else {
            self.cg.push32(EAX);
        }
        self.eval(r);
        if wr < 8 {
            if ty_is_signed(&r.ty()) {
                self.cg.cdq();
            } else {
                self.cg.xor_edx_edx();
            }
        }
        // lhs → EBX:ECX
        if wl == 8 {
            self.cg.pop32(ECX);
            self.cg.pop32(EBX);
        } else {
            self.cg.pop32(ECX);
            self.cg.mov_rr32(EBX, ECX);
            if ty_is_signed(&l.ty()) {
                self.cg.shift_imm(EBX, 7, 31); // sar $31,%ebx
            } else {
                self.cg.xor_rr(EBX, EBX);
            }
        }
        match op {
            BinOp::Shl | BinOp::Shr => {
                // count 在 EAX；lhs 先落栈，腾出 EAX/EDX
                self.cg.push32(EBX);
                self.cg.push32(ECX);
                self.cg.mov_rr32(ECX, EAX);
                self.cg.pop32(EAX);
                self.cg.pop32(EDX);
                if op == BinOp::Shl {
                    self.cg.shld_cl(EDX, EAX);
                    self.cg.shift_cl(4); // shl %cl,%eax
                } else {
                    self.cg.shrd_cl(EAX, EDX);
                    let digit = if ty_is_signed(&l.ty()) { 7 } else { 5 };
                    self.cg.shift_r_cl(EDX, digit);
                }
            },
            BinOp::Div | BinOp::Mod => self.wide_div(op, l, r),
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::EqEq | BinOp::Ne => {
                self.wide_compare(op, ty_is_signed(&l.ty()));
            },
            _ => self.combine_wide(op, &Span::point("", 0, 0)),
        }
    }

    fn wide_div(&mut self, op: BinOp, l: &Expr, r: &Expr) {
        self.clobber_ebx();
        if eff_size(&r.ty()) == 8 || ty_is_signed(&l.ty()) {
            self.err(
                "E0362",
                "x86-16 backend: only unsigned 64/32 division is supported".to_string(),
                &Span::point("", 0, 0),
            );
            self.cg.mov_r32_imm(EAX, 0);
            self.cg.mov_r32_imm(EDX, 0);
            return;
        }
        // rhs(divisor) 在 EAX；lhs 在 EBX:ECX
        self.cg.push32(EAX);
        self.cg.mov_rr32(EAX, EBX);
        self.cg.xor_edx_edx();
        self.cg.div_mem32(ESP, 0); // q_hi = hi/divisor, rem
        self.cg.mov_rr32(EBX, EAX);
        self.cg.mov_rr32(EAX, ECX);
        self.cg.div_mem32(ESP, 0); // q_lo, rem
        self.cg.add_r_imm(ESP, 4);
        if op == BinOp::Mod {
            self.cg.mov_rr32(EAX, EDX);
            self.cg.xor_edx_edx();
        } else {
            self.cg.mov_rr32(EDX, EBX);
        }
    }

    fn eval_binop(&mut self, op: BinOp, l: &Expr, r: &Expr, span: &Span) {
        // 常量在左 → 换到右侧（否则立即数快速路径全部失效，见 norm_const_left）。
        let (op, l, r) = self.norm_const_left(op, l, r);
        let wide_l = is_wide(&l.ty());
        let wide_r = is_wide(&r.ty());
        match op {
            BinOp::AndAnd => {
                // 值语义的 `a && b`：左右两侧都走 `branch_cond` 直接分支，不再把
                // 每个子条件折成 0/1 再 `test`（旧形态 `setcc;movzbl;test;jcc` 12 字节
                // /操作数，改完只剩一条 `jcc`）。
                let l_false = self.cg.new_label();
                let l_end = self.cg.new_label();
                self.branch_cond(l, l_false, false);
                self.branch_cond(r, l_false, false);
                self.cg.mov_r32_imm(EAX, 1);
                self.cg.jmp_label(l_end);
                self.cg.bind_label(l_false);
                self.cg.mov_r32_imm(EAX, 0);
                self.cg.bind_label(l_end);
                return;
            },
            BinOp::OrOr => {
                let l_true = self.cg.new_label();
                let l_end = self.cg.new_label();
                self.branch_cond(l, l_true, true);
                self.branch_cond(r, l_true, true);
                self.cg.mov_r32_imm(EAX, 0);
                self.cg.jmp_label(l_end);
                self.cg.bind_label(l_true);
                self.cg.mov_r32_imm(EAX, 1);
                self.cg.bind_label(l_end);
                return;
            },
            _ => {},
        }

        // 64 位运算（指针仍是 32 位，不参与）。
        let l_is_ptr = matches!(l.ty(), Type::Ptr(_) | Type::Array(..));
        let r_is_ptr = matches!(r.ty(), Type::Ptr(_) | Type::Array(..));
        if (wide_l || wide_r) && !l_is_ptr && !r_is_ptr {
            self.eval_binop_wide(op, l, r);
            return;
        }

        let elem_size = pointee(&l.ty()).map(eff_size).unwrap_or(1).max(1);
        let is_cmp =
            matches!(op, BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::EqEq | BinOp::Ne);

        // 快速路径 1：右操作数是编译期常量
        //
        // `x + 1`、`p->a & 3`、`i << 2` 这类在 boot 里占绝大多数；旧实现
        // 要 push/pop 各一次再算，这里直接改成「寄存器 + 立即数」形态。
        if !wide_r && !r_is_ptr {
            let usable = is_cmp
                || matches!(
                    op,
                    BinOp::Add
                        | BinOp::Sub
                        | BinOp::And
                        | BinOp::Or
                        | BinOp::Xor
                        | BinOp::Mul
                        | BinOp::Shl
                        | BinOp::Shr
                );
            if usable {
                if let Some(v0) = self.ci(r) {
                    let scaled = if l_is_ptr && matches!(op, BinOp::Add | BinOp::Sub) {
                        v0.wrapping_mul(elem_size as i32)
                    } else {
                        v0
                    };
                    if is_cmp {
                        // `x < 5` 且 x 在内存：`cmp $5, m` 比「装载 + cmp」少一条。
                        self.cg.tag("bin:imm");
                        if let Some(lm) = self.simple_mem(l) {
                            if eff_size(&l.ty()) == 4 {
                                self.alu_memop_imm(0x81, 7, lm, v0);
                                self.finish_cmp(op, ty_is_signed(&l.ty()));
                                return;
                            }
                        }
                        self.eval(l);
                        self.cg.cmp_r_imm(EAX, v0);
                        self.finish_cmp(op, ty_is_signed(&l.ty()));
                        return;
                    }
                    self.eval(l);
                    match op {
                        BinOp::Add => {
                            if scaled != 0 {
                                self.cg.add_r_imm(EAX, scaled);
                            }
                        },
                        BinOp::Sub => {
                            if scaled != 0 {
                                self.cg.sub_r_imm(EAX, scaled);
                            }
                        },
                        BinOp::And => self.cg.alu_r_imm(0x81, 4, EAX, v0),
                        BinOp::Or => self.cg.alu_r_imm(0x81, 1, EAX, v0),
                        BinOp::Xor => self.cg.alu_r_imm(0x81, 6, EAX, v0),
                        BinOp::Mul => {
                            if v0 == 0 {
                                self.cg.mov_r32_imm(EAX, 0);
                            } else if v0 == -1 {
                                self.cg.neg_r(EAX);
                            } else if v0 != 1 {
                                if v0 > 0 && (v0 as u32).is_power_of_two() {
                                    self.cg.shift_imm(EAX, 4, v0.trailing_zeros() as u8);
                                } else {
                                    self.cg.imul_r_imm(EAX, v0);
                                }
                            }
                        },
                        BinOp::Shl => {
                            let n = (v0 & 31) as u8;
                            if n != 0 {
                                self.cg.shift_imm(EAX, 4, n);
                            }
                        },
                        BinOp::Shr => {
                            let n = (v0 & 31) as u8;
                            if n != 0 {
                                let d = if ty_is_signed(&l.ty()) { 7 } else { 5 };
                                self.cg.shift_imm(EAX, d, n);
                            }
                        },
                        _ => {},
                    }
                    return;
                }
            }
        }

        // 快速路径 2：操作数本身可直接做 ALU 的 r/m 操作数
        //
        // 旧实现把两侧都装进寄存器再用 push/pop 腾位置；这里让简单的那一侧
        // 直接充当 ALU 的 r/m 操作数。
        //
        // 「简单」不只是 `simple_mem`（EBP+disp / 全局符号）：`-Os` 的前端会把
        // `s.f`、`p->f` 这类访存降成「地址临时量 + 解引用」（`__t = &s; *__t`），
        // 于是操作数在 AST 里长得像 `Deref{Ident}`，`simple_mem` 一个都不认，全部
        // 落到末尾的 push/pop 路径（实测 24 个 setup 对象里 1644 条 push / 1366 条
        // pop，合计约 6KB）。所以这里放宽到 [`Self::operand_mem`]：纯装载形态
        // （`allow_eval=false`：基址进 EBX、下标进 ECX）也算。
        //
        // 次序上必须**先**求另一侧（`eval(l)`），**后**算这侧的地址：地址发射
        // （`load_ptr_into`/`mem_load_to`）只写 EBX/ECX，不碰 EAX，所以另一侧的
        // 结果在 EAX 里是安全的；反过来先发地址就不行了。
        // 左值是否已经求进 EAX（r/m 快路命中后又理论性失败时用）。
        let mut lhs_in_eax = false;
        if !l_is_ptr && !r_is_ptr && !wide_l && !wide_r && Self::alu_rm_ok(&l.ty()) {
            let direct = match op {
                BinOp::Add => Some(0x03),
                BinOp::Sub => Some(0x2b),
                BinOp::And => Some(0x23),
                BinOp::Or => Some(0x0b),
                BinOp::Xor => Some(0x33),
                _ => None,
            };
            if (direct.is_some() || is_cmp) && self.mem_direct_ok(r) {
                self.cg.tag("bin:rm");
                // **先求左值**，再发右操作数的地址（顺序反了就会把地址冲掉）。
                self.eval(l);
                if let Some(rm) = self.operand_mem(r) {
                    if let Some(opc) = direct {
                        self.alu_r_memop(opc, EAX, rm);
                    } else {
                        self.alu_r_memop(0x3b, EAX, rm); // cmp %eax, m
                        self.finish_cmp(op, ty_is_signed(&l.ty()));
                    }
                    return;
                }
                // 理论上不会到这里（`mem_direct_ok` 与 `operand_mem` 同一套形状）；
                // 真到了也不能重求左值：EAX 里就是它，接着走通用收尾。
                lhs_in_eax = true;
            } else if let Some(lm) = self.simple_mem(l) {
                // 左操作数做 r/m 时**不能**用 `operand_mem`：它可能要发「基址进 EBX」
                // 装载，而接下来还要 `eval(r)`，EBX 会把地址冲掉。`simple_mem`
                // 不产指令（Abs/Frame 形态），安全。
                let comm = match op {
                    BinOp::Add => Some(0x03),
                    BinOp::And => Some(0x23),
                    BinOp::Or => Some(0x0b),
                    BinOp::Xor => Some(0x33),
                    _ => None,
                };
                if let Some(opc) = comm {
                    self.eval(r);
                    self.alu_r_memop(opc, EAX, lm);
                    return;
                }
                if is_cmp {
                    self.eval(r);
                    self.alu_memop_r(0x39, lm, EAX); // cmp m, %eax → flags = l - r
                    self.finish_cmp(op, ty_is_signed(&l.ty()));
                    return;
                }
                if op == BinOp::Sub {
                    self.eval(r);
                    self.cg.mov_rr32(ECX, EAX);
                    self.mem_load(lm, &l.ty());
                    self.cg.sub_rr(EAX, ECX);
                    return;
                }
            }
        }

        if !lhs_in_eax {
            self.eval(l);
        }
        self.cg.tag("bin:push");
        self.cg.push32(EAX);
        self.eval(r);
        if matches!(op, BinOp::Add) && l_is_ptr && !r_is_ptr && elem_size != 1 {
            self.cg.imul_r_imm(EAX, elem_size as i32);
        }
        if matches!(op, BinOp::Sub) && l_is_ptr && !r_is_ptr && elem_size != 1 {
            self.cg.imul_r_imm(EAX, elem_size as i32);
        }
        self.cg.pop32(ECX); // lhs
        if matches!(op, BinOp::Add) && r_is_ptr && !l_is_ptr && elem_size != 1 {
            self.cg.imul_r_imm(ECX, elem_size as i32);
        }

        match op {
            BinOp::Add | BinOp::Sub | BinOp::And | BinOp::Or | BinOp::Xor | BinOp::Mul => {
                match op {
                    BinOp::Add => self.cg.add_rr(EAX, ECX),
                    BinOp::Sub => {
                        self.cg.mov_rr32(EDX, EAX);
                        self.cg.mov_rr32(EAX, ECX);
                        self.cg.sub_rr(EAX, EDX);
                        // 指针相减：差值按元素大小缩放（结果类型是 ptrdiff/int）
                        if l_is_ptr && r_is_ptr && elem_size != 1 {
                            self.cg.mov_r32_imm(ECX, elem_size as i32);
                            self.cg.cdq();
                            self.cg.idiv_r(ECX);
                        }
                    },
                    BinOp::And => self.cg.and_rr(EAX, ECX),
                    BinOp::Or => self.cg.or_rr(EAX, ECX),
                    BinOp::Xor => self.cg.xor_rr(EAX, ECX),
                    BinOp::Mul => self.cg.imul_rr(EAX, ECX),
                    _ => unreachable!(),
                }
            },
            BinOp::Div | BinOp::Mod => {
                // EAX=rhs(除/模数), ECX=lhs。先把除数搬到 ECX，被除数回 EAX：
                // 旧实现在 `xor %edx,%edx`/`cdq` 之前就把除数放进了 EDX，被覆盖后
                // 变成“除以 0/被除数高半”，这是必须修的真 bug。
                self.cg.mov_rr32(EDX, ECX); // dividend temp
                self.cg.mov_rr32(ECX, EAX); // divisor
                self.cg.mov_rr32(EAX, EDX); // dividend
                if ty_is_signed(&l.ty()) {
                    self.cg.cdq();
                    self.cg.idiv_r(ECX);
                } else {
                    self.cg.xor_edx_edx();
                    self.cg.div_r(ECX);
                }
                if op == BinOp::Mod {
                    self.cg.mov_rr32(EAX, EDX);
                }
            },
            BinOp::Shl | BinOp::Shr => {
                self.cg.mov_rr32(EDX, EAX); // count
                self.cg.mov_rr32(EAX, ECX); // value
                self.cg.mov_rr32(ECX, EDX); // count -> cl
                let digit = if op == BinOp::Shl {
                    4
                } else if ty_is_signed(&l.ty()) {
                    7
                } else {
                    5
                };
                self.cg.shift_cl(digit);
            },
            BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::EqEq | BinOp::Ne => {
                self.cg.cmp_rr(ECX, EAX); // flags = lhs - rhs
                let signed = ty_is_signed(&l.ty());
                let cc = match op {
                    BinOp::EqEq => 4, // e
                    BinOp::Ne => 5,   // ne
                    BinOp::Lt => {
                        if signed {
                            0xc
                        } else {
                            2
                        }
                    },
                    BinOp::Le => {
                        if signed {
                            0xe
                        } else {
                            6
                        }
                    },
                    BinOp::Gt => {
                        if signed {
                            0xf
                        } else {
                            7
                        }
                    },
                    BinOp::Ge => {
                        if signed {
                            0xd
                        } else {
                            3
                        }
                    },
                    _ => unreachable!(),
                };
                self.cg.setcc_al(cc);
                self.cg.movzbl_al();
            },
            BinOp::AndAnd | BinOp::OrOr => unreachable!(),
        }
        let _ = span;
    }

    /// 把 EAX（宽类型还要看 EDX）折成 ZF 可用的标志。
    fn test_truthy(&mut self, ty: &Type) {
        if is_wide(ty) {
            self.cg.mov_rr32(ECX, EAX);
            self.cg.or_rr(ECX, EDX);
            self.cg.test_rr(ECX, ECX);
        } else {
            self.cg.test_rr(EAX, EAX);
        }
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr], ty: &Type, span: &Span) {
        let direct = match callee {
            Expr::Ident { name, .. } if self.lookup(&name.name).is_none() => Some(name.name),
            _ => None,
        };
        if let Some(name) = direct.as_deref() {
            match name {
                "__builtin_va_start" | "__builtin_c23_va_start" => {
                    self.emit_va_start(args, span);
                    return;
                },
                "__builtin_va_end" => return,
                "__builtin_va_copy" => {
                    self.emit_va_copy(args, span);
                    return;
                },
                "__builtin_expect" | "__builtin_expect_with_probability" => {
                    // 纯提示：值就是第一个参数。
                    if let Some(a) = args.first() {
                        self.eval(a);
                    }
                    return;
                },
                _ => {},
            }
        }
        let regparm = self.cg.target.regparm.min(3) as usize;
        let is_variadic = direct
            .as_deref()
            .map(|n| self.variadic.contains(n))
            .unwrap_or(false);
        // 参数布局：按 32 位字计。`long long` 占两个字；聚合按值不支持。
        let mut total_words = 0usize;
        for a in args {
            let aty = a.ty();
            if matches!(aty, Type::Struct(..) | Type::Union(..)) && !is_va_list_ty(&aty) {
                self.err(
                    "E0362",
                    "x86-16 backend: aggregate arguments are not supported yet".to_string(),
                    span,
                );
                return;
            }
            let sz = arg_size(&aty);
            if sz > 4 && sz != 8 {
                self.err("E0362", "x86-16 backend: unsupported argument width".to_string(), span);
                return;
            }
            total_words += if sz > 4 { 2 } else { 1 };
        }
        // 变参函数：命名参数也全部走栈（-mregparm 对可变参无效）。
        let reg_count = if is_variadic { 0 } else { regparm.min(total_words) };
        let regs = [EAX, EDX, ECX];
        let all_word = args.iter().all(|a| arg_size(&a.ty()) <= 4);
        let nreg = if all_word { reg_count.min(args.len()) } else { 0 };
        // 寄存器参数里「常量 / 可静态寻址左值」这两类可以**直接**装进目标寄存器，
        // 不必 eval→push→pop（每次省 3 条指令）。先把它们的形态算出来（不产生代码），
        // 复杂参数则先求值压栈，弹回后再发射这些直装。
        let mut arg_imm: Vec<Option<i32>> = vec![None; nreg];
        let mut arg_mem: Vec<Option<Mem>> = vec![None; nreg];
        let mut arg_addr: Vec<Option<ArgAddr>> = vec![None; nreg];
        for i in 0..nreg {
            if let Some(v) = self.ci(&args[i]) {
                arg_imm[i] = Some(v);
            } else if let Some(a) = self.arg_static_addr(&args[i]) {
                arg_addr[i] = Some(a);
            } else if let Some(m) = self.simple_mem(&args[i]) {
                arg_mem[i] = Some(m);
            }
        }
        // 多字参数（`long long`）走「全压栈再弹回」的保守路径。
        if !all_word {
            for a in args.iter().rev() {
                if let Some(v) = self.ci(a) {
                    self.cg.push32_imm(v);
                    continue;
                }
                self.eval(a);
                if arg_size(&a.ty()) > 4 {
                    self.cg.push32(EDX);
                }
                self.cg.push32(EAX);
            }
            for r in regs.iter().take(reg_count) {
                self.cg.pop32(*r);
            }
        }
        // 栈参数（最后一个先压）。
        let stack_from = nreg;
        for a in args.iter().skip(stack_from).rev() {
            if let Some(v) = self.ci(a) {
                self.cg.push32_imm(v);
                continue;
            }
            self.eval(a);
            if arg_size(&a.ty()) > 4 {
                self.cg.push32(EDX); // 高字先入栈，低字在栈顶
            }
            self.cg.push32(EAX);
        }
        // 复杂寄存器参数：逆序求值。arg0 最后求值、正好留在 EAX，不必压栈。
        let mut pending: Vec<usize> = Vec::new();
        for i in (0..nreg).rev() {
            if arg_imm[i].is_some() || arg_mem[i].is_some() || arg_addr[i].is_some() {
                continue;
            }
            self.eval(&args[i]);
            if i == 0 {
                continue;
            }
            self.cg.push32(EAX);
            pending.push(i);
        }
        for &i in pending.iter().rev() {
            self.cg.pop32(regs[i]);
        }
        // 直装：每条只写自己的目标寄存器，互不干扰（arg0 若已求值则跳过）。
        let arg0_done =
            nreg > 0 && arg_imm[0].is_none() && arg_mem[0].is_none() && arg_addr[0].is_none();
        for i in if arg0_done { 1 } else { 0 }..nreg {
            if let Some(v) = arg_imm[i] {
                self.cg.mov_r32_imm(regs[i], v);
            } else if let Some(a) = arg_addr[i] {
                match a {
                    ArgAddr::Mem(m) => self.enc_lea(m, regs[i]),
                    ArgAddr::Sym(s, off) => self.cg.mov_r32_sym(regs[i], s, off),
                }
            } else if let Some(m) = arg_mem[i] {
                self.mem_load_to(m, &args[i].ty(), regs[i]);
            }
        }
        let extra_words = total_words - reg_count;
        match direct {
            Some(name) => {
                let sym = self.cg.symbol(builtin_alias(&name), elf::STT_NOTYPE);
                self.cg.call_sym(sym);
            },
            None => {
                // 函数指针就在静态可寻址的内存里（`pio_ops.f_outb` 这类）：
                // `call *m` 不碰通用寄存器，实参寄存器不需要 push/pop 保护。
                if let Some(m) = self.simple_mem(callee) {
                    self.call_memop(m);
                } else {
                    self.clobber_ebx();
                    for r in regs.iter().take(reg_count) {
                        self.cg.push32(*r);
                    }
                    self.eval(callee);
                    self.cg.mov_rr32(EBX, EAX);
                    for r in regs.iter().take(reg_count).rev() {
                        self.cg.pop32(*r);
                    }
                    self.cg.call_r(EBX);
                }
            },
        }
        if extra_words != 0 {
            self.cg.add_r_imm(ESP, (extra_words * 4) as i32);
        }
        self.truncate_to(ty);
    }

    /// `va_start(ap, last)`：`ap = (char *)&last + align4(sizeof(last))`。
    fn emit_va_start(&mut self, args: &[Expr], span: &Span) {
        if args.len() < 2 {
            self.err("E0362", "va_start expects 2 arguments".to_string(), span);
            return;
        }
        let step = ((arg_size(&args[1].ty()) + 3) & !3) as i32;
        self.emit_addr(&args[1]);
        self.cg.add_r_imm(EAX, step);
        self.cg.push32(EAX);
        self.emit_addr(&args[0]);
        self.cg.mov_rr32(ECX, EAX);
        self.cg.pop32(EAX);
        self.cg.mov_mem_r32(ECX, 0, EAX);
    }

    fn emit_va_copy(&mut self, args: &[Expr], span: &Span) {
        if args.len() < 2 {
            self.err("E0362", "va_copy expects 2 arguments".to_string(), span);
            return;
        }
        self.eval(&args[1]);
        self.cg.push32(EAX);
        self.emit_addr(&args[0]);
        self.cg.mov_rr32(ECX, EAX);
        self.cg.pop32(EAX);
        self.cg.mov_mem_r32(ECX, 0, EAX);
    }

    // 语句

    fn emit_block(&mut self, b: &Block) {
        self.push_scope();
        for item in &b.items {
            match item {
                BlockItem::Stmt(s) => self.emit_stmt(s),
                BlockItem::Decl(d) => self.emit_decl(d),
            }
        }
        self.pop_scope();
    }

    fn emit_decl(&mut self, d: &Decl) {
        match d {
            Decl::Var(v) => self.emit_local_var(v),
            Decl::Func(_) => {},
            _ => {},
        }
    }

    fn emit_local_var(&mut self, v: &VarDecl) {
        // 注意：**不**因为 `register_name` 跳过。优化器（x86_64 侧）会给内联临时量
        // 写一个 `register_name`/`home` 提示，但本后端只有栈；照它跳过就会让
        // `__inlN_l...` 变成未定义全局符号。这里一律按栈槽处理。
        if v.is_static {
            // 静态局部量在函数入口前已经作为（局部可见的）全局对象发射过。
            return;
        }
        if v.is_thread_local {
            self.err(
                "E0360",
                format!("x86-16 backend: thread-local local '{}' is not supported", v.name.name),
                &v.span,
            );
            return;
        }
        if v.is_extern {
            return;
        }
        let key = v.name.name.to_string();
        let Some(slot) = self.slots.get(key.as_str()).copied() else {
            return;
        };
        // 缓存变量的初始化必须落到寄存器，不能写死帧槽（否则后续读寄存器的
        // 地方会看到垃圾值，而写帧槽的那份永远没人读）。
        let slot_mem = match self.reg_cache.get(&slot.off) {
            Some(&r) => Mem::Val(r),
            None => Mem::Frame(slot.off),
        };
        if let Some(init) = &v.init {
            match init {
                Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                    if is_aggregate(&v.ty) || is_va_list_ty(&v.ty) {
                        self.init_local_list(slot.off, &v.ty, inits);
                    } else if let Some(InitItem::Expr(e)) = inits.first() {
                        self.eval(e);
                        self.mem_store_reg(slot_mem, &v.ty, EAX);
                    }
                },
                Expr::String { data, .. } if is_char_array(&v.ty) => {
                    self.init_local_bytes(slot.off, data, eff_size(&v.ty));
                },
                _ => {
                    if !matches!(&v.ty, Type::Float | Type::Double | Type::LongDouble) {
                        if let Some(k) = self.ci(init) {
                            if self.mem_store_imm(slot_mem, &v.ty, k) {
                                self.scopes
                                    .last_mut()
                                    .unwrap()
                                    .insert(v.name.name.to_string(), slot);
                                return;
                            }
                        }
                    }
                    self.eval(init);
                    self.mem_store_reg(slot_mem, &v.ty, EAX);
                },
            }
        }
        self.scopes
            .last_mut()
            .unwrap()
            .insert(v.name.name.to_string(), slot);
    }

    /// 局部聚合初始化：把初始化列表逐元素写进栈槽。
    fn init_local_list(&mut self, off: i32, ty: &Type, inits: &[InitItem]) {
        match ty {
            Type::Array(elem, _) => {
                let esz = eff_size(&elem.base).max(1);
                let mut idx = 0usize;
                for item in inits {
                    match item {
                        InitItem::Expr(Expr::String { data, .. }) if is_char_array(&elem.base) => {
                            self.init_local_bytes(off + (idx * esz) as i32, data, esz);
                            idx += data.len().max(1);
                        },
                        InitItem::Expr(e) => {
                            self.init_local_scalar(off + (idx * esz) as i32, &elem.base, e);
                            idx += 1;
                        },
                        InitItem::Designated { designator, value } => match &**designator {
                            crate::ast::Designator::Index(e) => {
                                let k = crate::const_eval::eval(e).unwrap_or(idx as i128).max(0);
                                idx = k as usize;
                                self.init_local_scalar(off + (idx * esz) as i32, &elem.base, value);
                                idx += 1;
                            },
                            crate::ast::Designator::Range(f, l) => {
                                let a = crate::const_eval::eval(f).unwrap_or(0).max(0) as usize;
                                let b = crate::const_eval::eval(l).unwrap_or(0).max(0) as usize;
                                for k in a..=b.max(a) {
                                    self.init_local_scalar(
                                        off + (k * esz) as i32,
                                        &elem.base,
                                        value,
                                    );
                                }
                                idx = b + 1;
                            },
                            _ => {},
                        },
                    }
                }
            },
            Type::Struct(_, fields, _, _, _) | Type::Union(_, fields, _, _, _) => {
                let is_union = matches!(ty, Type::Union(..));
                let mut fidx = 0usize;
                for item in inits {
                    match item {
                        InitItem::Expr(e) => {
                            if fidx < fields.len() {
                                let f = &fields[fidx];
                                self.init_local_scalar(off + f.offset as i32, &f.ty, e);
                                fidx = if is_union { fidx } else { fidx + 1 };
                            }
                        },
                        InitItem::Designated { designator, value } => {
                            if let crate::ast::Designator::Field(name) = &**designator {
                                if let Some(i) = fields.iter().position(|f| *f.name == *name.name) {
                                    let f = &fields[i];
                                    self.init_local_scalar(off + f.offset as i32, &f.ty, value);
                                    fidx = i + 1;
                                }
                            }
                        },
                    }
                }
            },
            _ => {
                if let Some(InitItem::Expr(e)) = inits.first() {
                    self.init_local_scalar(off, ty, e);
                }
            },
        }
    }

    fn init_local_scalar(&mut self, off: i32, ty: &Type, e: &Expr) {
        if let Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } = e {
            if is_aggregate(ty) {
                self.init_local_list(off, ty, inits);
                return;
            }
        }
        if let Expr::String { data, .. } = e {
            if is_char_array(ty) {
                self.init_local_bytes(off, data, eff_size(ty));
                return;
            }
        }
        if let Some(v) = self.ci(e) {
            // 常量初始化直接写成「内存,立即数」，省掉一次 mov+lea。
            let m = Mem::Frame(off);
            let sz = eff_size(ty);
            match sz {
                1 => self.cg.mov_mem_imm8(EBP, off, v as u8),
                2 => self.cg.mov_mem_imm16(EBP, off, v as u16),
                4 if !is_wide(ty) => self.cg.mov_mem_imm32(EBP, off, v as u32),
                _ => {
                    self.eval(e);
                    self.mem_store_reg(m, ty, EAX);
                },
            }
            return;
        }
        self.eval(e);
        self.mem_store_reg(Mem::Frame(off), ty, EAX);
    }

    /// 把一串字节写进栈槽（每 4 字节一个立即数，余数按字节）。
    fn init_local_bytes(&mut self, off: i32, data: &[u8], size: usize) {
        let n = data.len().min(size);
        let mut i = 0;
        while i + 4 <= n {
            let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
            self.cg.mov_mem_imm32(EBP, off + i as i32, v);
            i += 4;
        }
        while i < n {
            self.cg.mov_r32_imm(EAX, data[i] as i32);
            self.cg.mov_mem_r8(EBP, off + i as i32, EAX);
            i += 1;
        }
    }

    fn emit_stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Return { val, .. } => {
                if let Some(e) = val {
                    self.eval(e);
                }
                self.cg.jmp_label(self.epilogue);
            },
            Stmt::Expr { e, .. } => {
                // 语句位置的 `i++` / `--i`：表达式的值**没人要**，只要存回内存就行。
                // `eval_incdec` 会为了「值」多发一条 `mov m,%eax`（4B）；实测
                // 24 个 setup 对象里这类 for 循环步进有几十处。
                if let Expr::PostInc { e: inner, .. }
                | Expr::PostDec { e: inner, .. }
                | Expr::PreInc { e: inner, .. }
                | Expr::PreDec { e: inner, .. } = e
                {
                    let delta = if matches!(e, Expr::PostDec { .. } | Expr::PreDec { .. }) {
                        -1
                    } else {
                        1
                    };
                    if eff_size(&inner.ty()) == 4 {
                        if let Some(m) = self.simple_mem(inner) {
                            self.cg.tag("stmt:incdec");
                            let step = Self::incdec_step(inner, delta);
                            self.add_memop_imm(m, step);
                            return;
                        }
                    }
                }
                self.eval(e)
            },
            Stmt::Block { b, .. } => self.emit_block(b),
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let l_else = self.cg.new_label();
                self.branch_cond(cond, l_else, false);
                self.emit_stmt(then_);
                if let Some(e) = else_ {
                    let l_end = self.cg.new_label();
                    self.cg.jmp_label(l_end);
                    self.cg.bind_label(l_else);
                    self.emit_stmt(e);
                    self.cg.bind_label(l_end);
                } else {
                    self.cg.bind_label(l_else);
                }
            },
            Stmt::While { cond, body, .. } => {
                let l_top = self.cg.new_label();
                let l_end = self.cg.new_label();
                self.cg.bind_label(l_top);
                self.branch_cond(cond, l_end, false);
                self.break_stack.push(l_end);
                self.continue_stack.push(l_top);
                self.emit_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                self.cg.jmp_label(l_top);
                self.cg.bind_label(l_end);
            },
            Stmt::Do { body, cond, .. } => {
                let l_top = self.cg.new_label();
                let l_end = self.cg.new_label();
                let l_cont = self.cg.new_label();
                self.cg.bind_label(l_top);
                self.break_stack.push(l_end);
                self.continue_stack.push(l_cont);
                self.emit_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                self.cg.bind_label(l_cont);
                self.branch_cond(cond, l_top, true);
                self.cg.bind_label(l_end);
            },
            Stmt::For {
                init,
                cond,
                step,
                body,
                ..
            } => {
                if let Some(i) = init {
                    self.emit_stmt(i);
                }
                let l_top = self.cg.new_label();
                let l_end = self.cg.new_label();
                let l_cont = self.cg.new_label();
                self.cg.bind_label(l_top);
                if let Some(c) = cond {
                    self.branch_cond(c, l_end, false);
                }
                self.break_stack.push(l_end);
                self.continue_stack.push(l_cont);
                self.emit_stmt(body);
                self.break_stack.pop();
                self.continue_stack.pop();
                self.cg.bind_label(l_cont);
                if let Some(st) = step {
                    self.eval(st);
                }
                self.cg.jmp_label(l_top);
                self.cg.bind_label(l_end);
            },
            Stmt::Break { .. } => {
                if let Some(l) = self.break_stack.last().copied() {
                    self.cg.jmp_label(l);
                }
            },
            Stmt::Continue { .. } => {
                if let Some(l) = self.continue_stack.last().copied() {
                    self.cg.jmp_label(l);
                }
            },
            Stmt::Goto { target, .. } => {
                let l = self.user_label(&target.name);
                self.cg.jmp_label(l);
            },
            Stmt::Label { name, stmt, .. } => {
                let l = self.user_label(&name.name);
                self.cg.bind_label(l);
                self.emit_stmt(stmt);
            },
            Stmt::Switch {
                expr,
                cases,
                prelude,
                span,
            } => {
                self.emit_switch(expr, cases, prelude, span);
            },
            Stmt::Fallthrough { .. } => {},
            _ => {
                self.err(
                    "E0360",
                    "x86-16 backend does not support this statement yet".to_string(),
                    &stmt_span(s).clone(),
                );
            },
        }
    }

    fn user_label(&mut self, name: &str) -> u32 {
        if let Some(&l) = self.user_labels.get(name) {
            return l;
        }
        let l = self.cg.new_label();
        self.user_labels.insert(name.to_string(), l);
        l
    }

    fn emit_switch(
        &mut self,
        expr: &Expr,
        cases: &[crate::ast::Case],
        prelude: &[BlockItem],
        span: &Span,
    ) {
        // 比较链（boot 的 switch 规模很小）。选择子留在 EAX：
        // `cmp` 不写 EAX，所以不必要每轮 pop/push 一次。
        self.eval(expr);
        let l_end = self.cg.new_label();
        let mut labels = Vec::with_capacity(cases.len());
        for c in cases {
            let l = self.cg.new_label();
            labels.push(l);
            if let Some(v) = &c.val {
                if let Some(n) = self.ci(v) {
                    self.cg.cmp_r_imm(EAX, n);
                    self.cg.jcc_label(4, l);
                }
            }
        }
        let l_default = cases
            .iter()
            .position(|c| c.val.is_none())
            .map(|i| labels[i])
            .unwrap_or(l_end);
        self.cg.jmp_label(l_default);
        for item in prelude {
            match item {
                BlockItem::Stmt(s) => self.emit_stmt(s),
                BlockItem::Decl(d) => self.emit_decl(d),
            }
        }
        for (i, c) in cases.iter().enumerate() {
            self.cg.bind_label(labels[i]);
            self.break_stack.push(l_end);
            self.emit_block(&c.body);
            self.break_stack.pop();
        }
        self.cg.bind_label(l_end);
        let _ = span;
    }
}

fn is_plain_assign(op: BinOp) -> bool {
    // AST 用 `Assign { op }` 表示 `=`: parser 以 `Add` 作为“无复合”的占位符。
    // 见 `ast::Expr::Assign` 与 x86_64 后端的同口径处理。
    op == BinOp::Add
}

fn stmt_span(s: &Stmt) -> &Span {
    use Stmt as S;
    match s {
        S::Return { span, .. }
        | S::Expr { span, .. }
        | S::If { span, .. }
        | S::While { span, .. }
        | S::Do { span, .. }
        | S::For { span, .. }
        | S::Block { span, .. }
        | S::Break { span }
        | S::Continue { span }
        | S::Goto { span, .. }
        | S::GotoIndirect { span, .. }
        | S::Label { span, .. }
        | S::Switch { span, .. }
        | S::AsmGoto { span, .. }
        | S::Fallthrough { span }
        | S::Invoke { span, .. }
        | S::EhLandingPad { span, .. } => span,
    }
}

// 程序级：保留集合、帧分配、函数发射

impl Codegen {
    pub fn compile_program(&mut self, prog: &crate::ast::Program) {
        let funcs: Vec<&FuncDecl> = prog
            .decls
            .iter()
            .filter_map(|d| match d {
                Decl::Func(f) if f.body.is_some() => Some(f.as_ref()),
                _ => None,
            })
            .collect();

        // 引用集合：静态 inline 定义只有被引用时才发射（GNU89/C99 语义，
        // 也避免编译头文件里整片未用到的 helper）。
        let mut referenced: HashSet<String> = HashSet::new();
        let mut retained: Vec<&FuncDecl> = funcs
            .iter()
            .copied()
            .filter(|f| !(f.is_static && (f.is_inline || f.is_always_inline)) || f.is_used_attr)
            .collect();
        for f in &retained {
            collect_fn_refs(f, &mut referenced);
        }
        loop {
            let mut added = false;
            for f in funcs.iter().copied() {
                if retained.iter().any(|r| std::ptr::eq(*r, f)) {
                    continue;
                }
                if referenced.contains(f.name.name.as_str()) {
                    retained.push(f);
                    collect_fn_refs(f, &mut referenced);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        retained.sort_by_key(|f| funcs.iter().position(|x| std::ptr::eq(*x, *f)).unwrap_or(0));

        // 先登记函数符号，保证前向调用可解析。按 bind 排序（局部在前），
        // 使 ELF32 写者的「局部/全局重排」成为恒等变换，1-based 下标保持稳定。
        let mut defs: Vec<&FuncDecl> = retained.clone();
        defs.sort_by_key(|f| {
            if f.is_static {
                0u8
            } else if f.is_weak {
                2
            } else {
                1
            }
        });
        for f in &defs {
            let bind = if f.is_static {
                elf::STB_LOCAL
            } else if f.is_weak {
                elf::STB_WEAK
            } else {
                elf::STB_GLOBAL
            };
            self.define_symbol(&f.name.name, SEC_TEXT, 0, 0, bind, elf::STT_FUNC);
        }

        // `register ... asm("esp")` 等全局寄存器变量：收集名字 → 寄存器号，
        // 不分配存储（`current_stack_pointer` 是唯一用例）。
        for d in &prog.decls {
            if let Decl::Var(v) = d {
                if let Some(rn) = &v.register_name {
                    if let Some(reg) = reg_name_to_num(rn) {
                        self.reg_vars.insert(v.name.name.to_string(), reg);
                    }
                }
            }
        }

        // 文件级变量必须在函数体之前发射：函数里的引用走 `symbol()`，
        // 若先出现 UND 占位、后再追加定义，同一对象里会有两个同名符号。
        //
        // 同名声明要合并：内核里常见 `static __videocard video_vesa;`（tentative）
        // 之后再来 `static __videocard video_vesa = {…};`。两份都发射会在
        // `.videocards` 里留下前一份零字节，符号也会指到后一份。
        let mut chosen: HashMap<String, &VarDecl> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for d in &prog.decls {
            if let Decl::Var(v) = d {
                if v.is_extern || v.register_name.is_some() || v.is_thread_local {
                    continue;
                }
                let name = v.name.name.to_string();
                match chosen.get(name.as_str()) {
                    None => {
                        chosen.insert(name.to_string(), v);
                        order.push(name.to_string());
                    },
                    Some(prev) => {
                        if prev.init.is_none() && v.init.is_some() {
                            chosen.insert(name.to_string(), v);
                        }
                    },
                }
            }
        }
        let empty_statics: HashMap<String, String> = HashMap::new();
        for name in order {
            if let Some(v) = chosen.get(&name) {
                self.emit_static_var(v, &name, &empty_statics);
            }
        }

        let variadic: HashSet<String> = prog
            .decls
            .iter()
            .filter_map(|d| match d {
                Decl::Func(f) if f.is_variadic => Some(f.name.name.to_string()),
                _ => None,
            })
            .collect();

        for f in &retained {
            let statics = self.emit_function_statics(f);
            self.compile_function(f, &statics, &variadic);
        }

        if self.apply_fixups().is_err() {
            self.diag(
                "E0360",
                "x86-16 backend: unresolved local jump target".to_string(),
                &Span::point(&self.source_name, 0, 0),
            );
        }
        self.sweep_dead_functions();
    }

    /// 切掉 `.text` 里没有任何引用的**局部函数**（等价于 gcc 把
    /// “已全部内联、且没人取地址”的 `static` 函数丢掉）。
    ///
    /// 上层的 [`Self::compile_program`] 只能按**源码层面**的名字判引用，而
    /// 内联发生在发射阶段 ——`static inline u32 rdgs32(...)` 的调用点全被内联后，
    /// 那里仍然“看得见” `rdgs32`，于是每个 TU 都白留一份（a20/video*/boot.h 的
    /// `rdfs8`/`__get_heap` 共 4.0KB，gcc 侧这些符号根本不存在）。
    ///
    /// 这里按**真实重定位**重算引用，迭代到不动点（A 只在死函数 B 里被引用时
    /// A 也是死的），然后把字节切掉并重映射符号值/重定位/func_sizes。
    fn sweep_dead_functions(&mut self) {
        let is_local_func = |s: &elf::ElfSym| {
            s.ty == elf::STT_FUNC && s.bind == elf::STB_LOCAL && s.section == SEC_TEXT && s.size > 0
        };
        let mut cand: Vec<(u32, u64, u64)> = Vec::new();
        for (i, s) in self.symbols.iter().enumerate() {
            if is_local_func(s) {
                cand.push((i as u32 + 1, s.value, s.size));
            }
        }
        if cand.is_empty() {
            return;
        }
        let in_range =
            |pos: u64, dead: &[(u64, u64)]| dead.iter().any(|&(a, b)| pos >= a && pos < b);
        let mut dead: Vec<(u64, u64)> = Vec::new();
        loop {
            // 活代码里出现的全部符号引用：.text 自身的重定位 + 自定义节的重定位。
            let mut live_refs: HashSet<u32> = HashSet::new();
            for r in &self.relocations {
                if !in_range(r.offset, &dead) {
                    live_refs.insert(r.sym_index);
                }
            }
            for sec in &self.extra_sections {
                for r in &sec.relocs {
                    live_refs.insert(r.sym_index);
                }
            }
            for r in &self.rodata_relocations {
                live_refs.insert(r.sym_index);
            }
            for r in &self.data_relocations {
                live_refs.insert(r.sym_index);
            }
            let new_dead: Vec<(u64, u64)> = cand
                .iter()
                .filter(|&&(idx, _, _)| !live_refs.contains(&idx))
                .map(|&(_, v, sz)| (v, v + sz))
                .collect();
            let new_dead = sorted_merged(new_dead);
            if new_dead == dead {
                break;
            }
            dead = new_dead;
        }
        if dead.is_empty() {
            return;
        }
        // 切片：把死区间从 .text 里删掉，同时建「旧偏移 → 新偏移」的映射。
        let old = std::mem::take(&mut self.code);
        let mut new_code: Vec<u8> = Vec::with_capacity(old.len());
        // 分段：(旧起点, 旧终点, 新起点)
        let mut segs: Vec<(u64, u64, u64)> = Vec::new();
        let mut cursor = 0u64;
        for &(a, b) in &dead {
            if a > cursor {
                segs.push((cursor, a, new_code.len() as u64));
                new_code.extend_from_slice(&old[cursor as usize..a as usize]);
            }
            cursor = b;
        }
        if cursor < old.len() as u64 {
            segs.push((cursor, old.len() as u64, new_code.len() as u64));
            new_code.extend_from_slice(&old[cursor as usize..]);
        }
        let remap = |pos: u64| -> Option<u64> {
            for &(a, b, n) in &segs {
                if pos >= a && pos < b {
                    return Some(n + (pos - a));
                }
            }
            // 落在死区间（或文件末尾）：给出「切除点」的新偏移。
            let mut acc = 0u64;
            for &(a, b, n) in &segs {
                if a < pos {
                    acc = n + (b - a);
                }
            }
            Some(acc)
        };
        self.code = new_code;
        let mut relocs = std::mem::take(&mut self.relocations);
        relocs.retain(|r| !in_range(r.offset, &dead));
        for r in relocs.iter_mut() {
            if let Some(np) = remap(r.offset) {
                r.offset = np;
            }
        }
        self.relocations = relocs;
        for s in self.symbols.iter_mut() {
            if s.section != SEC_TEXT || s.size == 0 {
                continue;
            }
            let (v, _) = (s.value, s.size);
            if in_range(v, &dead) {
                // 被切掉的局部函数：留成零长度符号（不重编符号表下标）。
                s.size = 0;
                s.value = remap(v).unwrap_or(0);
            } else if let Some(np) = remap(v) {
                s.value = np;
            }
        }
        // func_sizes 只用于统计，按新值重算（死函数已归一为零长度）。
        let live: Vec<(String, u64)> = self
            .symbols
            .iter()
            .filter(|s| s.ty == elf::STT_FUNC && s.section == SEC_TEXT && s.size > 0)
            .map(|s| (s.name.clone(), s.size))
            .collect();
        self.func_sizes = live.into_iter().collect();
    }

    /// 发射一个文件级变量或 `static` 局部量（`sym_name` 是 ELF 符号名）。
    fn emit_static_var(&mut self, v: &VarDecl, sym_name: &str, statics: &HashMap<String, String>) {
        let ty = &v.ty;
        let size = eff_size(ty).max(1);
        let align = v.alignment.unwrap_or_else(|| eff_align(ty)).max(1) as u64;
        let bind = if v.is_static {
            elf::STB_LOCAL
        } else if v.is_weak {
            elf::STB_WEAK
        } else {
            elf::STB_GLOBAL
        };
        let is_const = v.quals.is_const();
        let section = if let Some(sec) = &v.section {
            self.ensure_section(sec, elf::SHT_PROGBITS, elf::SHF_ALLOC | elf::SHF_WRITE, align)
        } else if v.init.is_none() {
            SEC_BSS
        } else if is_const {
            SEC_RODATA
        } else {
            SEC_DATA
        };
        let mut out = InitOut::new(size);
        if let Some(init) = &v.init {
            if !self.serialize_init(ty, init, &mut out, statics) {
                self.diag(
                    "E0360",
                    format!("x86-16 backend: unsupported static initializer for '{}'", sym_name),
                    &v.span,
                );
            }
        }
        // 显式 `section` 的变量即使无初值也按 PROGBITS 发（gcc 对 `.videocards`
        // 这类自定义节不会拆出 NOBITS 子节）。
        let off = self.append_to_section(section, align, &out.bytes);
        self.define_object_symbol(sym_name, section, off, size as u64, bind, elf::STT_OBJECT);
        for (ro, sym, rt) in out.relocs {
            self.add_reloc_to_section(section, off + ro as u64, sym, rt);
        }
    }

    fn add_reloc_to_section(&mut self, section: u16, off: u64, sym: u32, rt: u32) {
        let rel = elf::ElfRela {
            offset: off,
            sym_index: sym,
            rel_type: rt,
            addend: 0,
        };
        match section {
            SEC_TEXT => self.relocations.push(rel),
            SEC_RODATA => self.rodata_relocations.push(rel),
            SEC_DATA => self.data_relocations.push(rel),
            SEC_BSS => {},
            _ => {
                let idx = (section - SEC_CUSTOM_BASE) as usize;
                if let Some(sec) = self.extra_sections.get_mut(idx) {
                    sec.relocs.push(rel);
                }
            },
        }
    }

    /// 发射函数内的全部 `static` 局部量，返回「AST 名 → 全局符号名」映射。
    fn emit_function_statics(&mut self, f: &FuncDecl) -> HashMap<String, String> {
        let Some(body) = &f.body else {
            return HashMap::new();
        };
        let mut decls: Vec<&VarDecl> = Vec::new();
        collect_statics_block(body, &mut decls);
        let mut map: HashMap<String, String> = HashMap::new();
        for v in decls {
            let base = format!("{}.{}", f.name.name, v.name.name);
            let mut name = base.clone();
            let mut k = 1u32;
            while self.sym_index.contains_key(&name) || map.values().any(|m| m == &name) {
                name = format!("{}.{}", base, k);
                k += 1;
            }
            self.emit_static_var(v, &name, &map);
            map.insert(v.name.name.to_string(), name);
        }
        map
    }

    fn symbol_for_ref(&mut self, name: &str, statics: &HashMap<String, String>) -> u32 {
        let real = statics.get(name).map(|s| s.as_str()).unwrap_or(name);
        self.symbol(real, elf::STT_NOTYPE)
    }

    fn serialize_at(
        &mut self,
        ty: &Type,
        e: &Expr,
        out: &mut InitOut,
        off: usize,
        statics: &HashMap<String, String>,
    ) -> bool {
        let mut tmp = InitOut::new(eff_size(ty).max(1));
        if !self.serialize_init(ty, e, &mut tmp, statics) {
            return false;
        }
        let end = off + tmp.bytes.len();
        if end > out.bytes.len() {
            out.bytes.resize(end, 0);
        }
        out.bytes[off..end].copy_from_slice(&tmp.bytes);
        for (r, s, t) in tmp.relocs {
            out.relocs.push((off + r, s, t));
        }
        true
    }

    /// 静态初始化：把 `init` 编码成 `ty` 的对象表示（含 `R_386_32` 重定位）。
    fn serialize_init(
        &mut self,
        ty: &Type,
        init: &Expr,
        out: &mut InitOut,
        statics: &HashMap<String, String>,
    ) -> bool {
        use crate::const_eval::{self, ConstValue};
        // 花括号列表 / 聚合类型复合字面量
        match init {
            Expr::InitList { inits, .. } | Expr::CompoundLit { inits, .. } => {
                return self.serialize_list(ty, inits, out, statics);
            },
            Expr::Cast { ty: ct, e, .. } if is_aggregate(ct) || matches!(ct, Type::Array(..)) => {
                return self.serialize_init(ty, e, out, statics);
            },
            _ => {},
        }
        // 字符数组的字符串初始化（C11 6.7.9p14）
        if is_char_array(ty) {
            if let Expr::String { data, .. } = init {
                let n = out.bytes.len().min(data.len());
                out.bytes[..n].copy_from_slice(&data[..n]);
                return true;
            }
        }
        match const_eval::eval_full(init, false) {
            Ok(ConstValue::Int(v)) => {
                write_le(&mut out.bytes, v);
                true
            },
            Ok(ConstValue::Addr { name, offset }) => {
                let sym = self.symbol_for_ref(&name, statics);
                write_le(&mut out.bytes, offset);
                out.relocs.push((0, sym, elf::R_386_32));
                true
            },
            Ok(ConstValue::Str { data, .. }) => {
                if matches!(ty, Type::Ptr(_)) {
                    let sym = self.rodata_string_symbol(&data);
                    out.relocs.push((0, sym, elf::R_386_32));
                    true
                } else if is_char_array(ty) {
                    let n = out.bytes.len().min(data.len());
                    out.bytes[..n].copy_from_slice(&data[..n]);
                    true
                } else {
                    false
                }
            },
            Ok(ConstValue::Bytes { data, .. }) => {
                let n = out.bytes.len().min(data.len());
                out.bytes[..n].copy_from_slice(&data[..n]);
                true
            },
            _ => false,
        }
    }

    fn serialize_list(
        &mut self,
        ty: &Type,
        inits: &[InitItem],
        out: &mut InitOut,
        statics: &HashMap<String, String>,
    ) -> bool {
        match ty {
            Type::Array(elem, _) => {
                let esz = eff_size(&elem.base).max(1);
                let count = if out.bytes.is_empty() { 0 } else { out.bytes.len() / esz };
                let mut idx = 0usize;
                for item in inits {
                    match item {
                        InitItem::Expr(Expr::String { data, .. }) if is_char_array(&elem.base) => {
                            let off = idx * esz;
                            let n = esz.min(data.len());
                            if off + n <= out.bytes.len() {
                                out.bytes[off..off + n].copy_from_slice(&data[..n]);
                            }
                            idx += 1;
                        },
                        InitItem::Expr(e) => {
                            if count > 0 && idx >= count {
                                break;
                            }
                            let off = idx * esz;
                            if !self.serialize_at(&elem.base, e, out, off, statics) {
                                return false;
                            }
                            idx += 1;
                        },
                        InitItem::Designated { designator, value } => match &**designator {
                            crate::ast::Designator::Index(e) => {
                                let k = crate::const_eval::eval(e).unwrap_or(idx as i128).max(0);
                                idx = k as usize;
                                let off = idx * esz;
                                if !self.serialize_at(&elem.base, value, out, off, statics) {
                                    return false;
                                }
                                idx += 1;
                            },
                            crate::ast::Designator::Range(f, l) => {
                                let a = crate::const_eval::eval(f).unwrap_or(0).max(0) as usize;
                                let b = crate::const_eval::eval(l).unwrap_or(0).max(0) as usize;
                                for k in a..=b.max(a) {
                                    let off = k * esz;
                                    if !self.serialize_at(&elem.base, value, out, off, statics) {
                                        return false;
                                    }
                                }
                                idx = b + 1;
                            },
                            _ => return false,
                        },
                    }
                }
                true
            },
            Type::Struct(_, fields, _, _, _) => {
                let mut fidx = 0usize;
                for item in inits {
                    match item {
                        InitItem::Expr(e) => {
                            if fidx >= fields.len() {
                                break;
                            }
                            let f = &fields[fidx];
                            if !self.serialize_at(&f.ty, e, out, f.offset, statics) {
                                return false;
                            }
                            fidx += 1;
                        },
                        InitItem::Designated { designator, value } => {
                            if let crate::ast::Designator::Field(name) = &**designator {
                                if let Some(i) = fields.iter().position(|f| *f.name == *name.name) {
                                    let f = &fields[i];
                                    if !self.serialize_at(&f.ty, value, out, f.offset, statics) {
                                        return false;
                                    }
                                    fidx = i + 1;
                                }
                            }
                        },
                    }
                }
                true
            },
            Type::Union(_, fields, _, _, _) => {
                // 联合：`{ v }` 写第一个成员；指定成员按它的偏移写。
                let mut first = true;
                for item in inits {
                    match item {
                        InitItem::Expr(e) => {
                            if first {
                                if let Some(f) = fields.first() {
                                    if !self.serialize_at(&f.ty, e, out, f.offset, statics) {
                                        return false;
                                    }
                                }
                                first = false;
                            }
                        },
                        InitItem::Designated { designator, value } => {
                            if let crate::ast::Designator::Field(name) = &**designator {
                                if let Some(f) = fields.iter().find(|f| *f.name == *name.name) {
                                    if !self.serialize_at(&f.ty, value, out, f.offset, statics) {
                                        return false;
                                    }
                                }
                            }
                        },
                    }
                }
                true
            },
            _ => {
                if let Some(InitItem::Expr(e)) = inits.first() {
                    self.serialize_init(ty, e, out, statics)
                } else {
                    false
                }
            },
        }
    }

    fn compile_function(
        &mut self,
        f: &FuncDecl,
        statics: &HashMap<String, String>,
        variadic: &HashSet<String>,
    ) {
        let Some(body) = &f.body else {
            return;
        };
        // 帧：先为形参与所有局部量分配槽位（4 字节对齐；-4 留给保存的 %ebx）。
        // 两次布局：第一次只为「哪些局部量值得钉进寄存器」提供类型/尺寸/槽位，
        // 第二次按“保存区 = ebx + 缓存寄存器”打底出最终槽位。
        let (probe, _, _) = layout_frame(f, body, 4);
        let cache = plan_reg_cache(f, body, &probe);
        let cache_map: HashMap<i32, u8> = cache.iter().copied().collect();
        let (slots, base_scope, cursor) = layout_frame(f, body, 4 * (1 + cache.len() as i32));

        let frame_size = cursor as u32;
        if std::env::var_os("DCC_M16_SLOTS").is_some() {
            let mut v: Vec<_> = slots
                .iter()
                .map(|(n, s)| (s.off, n.clone(), s.size))
                .collect();
            v.sort();
            eprintln!("SLOTS {}: {:?}", f.name.name, v);
        }

        // 有 `__section("...")` 的函数（`.inittext`）编进自定义节：先把当前
        // `.text` 缓冲换出，函数内的标签/重定位都相对本节起点。
        let sec_id = f.section.as_deref().map(|name| {
            self.ensure_section(name, elf::SHT_PROGBITS, elf::SHF_ALLOC | elf::SHF_EXECINSTR, 4)
        });
        let saved = if sec_id.is_some() {
            Some((std::mem::take(&mut self.code), std::mem::take(&mut self.relocations)))
        } else {
            None
        };

        // 函数对齐：**不做**。`-m16` 的 setup 镜像没有任何对齐需求（无 SSE、无
        // 跳转表、无 4 字节原子读），`-Os` 下 gcc 也不对齐；而每函数最多 3 字节
        // `nop` 填充，实测 24 个 setup 对象共 251 字节纯填充。
        let _ = f.alignment;
        let align: u64 = 1;
        let start = self.code.len();

        // 序言：66 55 / 66 89 e5 / 66 53 / 66 81 ec N。
        //
        // 保存 %ebx 用 `push`（2B）而不是 `mov %ebx,-4(%bp)`（5B）：帧槽位一律是
        // `-off(%bp)` 的 BP 相对寻址，在 `sub` **之前** push 正好落在 `[ebp-4]`，
        // 与 `cursor` 从 4 起算的槽位分配完全一致（局部量从 `[ebp-8]` 开始），
        // 尾声的 `pop %ebx` 读的也是同一处（体内部 push/pop 成对）。
        //
        // 两处尺寸优化（合计实测 −~700B / 20 个 setup 对象）：
        //  1. 没有局部量/形参槽的函数不需要帧指针（`-fomit-frame-pointer` 本来
        //     就不要求）：跳过 `push %ebp; mov %esp,%ebp; sub` 与尾声的 `leave`。
        //  2. `%ebx` 是纯临时寄存器：函数体从头到尾不碰它时，序言/尾声那一对
        //     push/pop 在函数体发完后用 [`Codegen::delete_code`] 删掉。
        let need_frame = !slots.is_empty();
        self.tag("prologue");
        if need_frame {
            self.push32(EBP);
            self.mov_esp_ebp();
        }
        let ebx_push_at = self.code.len();
        self.push32(EBX);
        for (_, r) in &cache {
            self.push32(*r);
        }
        if need_frame {
            self.sub_esp_imm(frame_size);
        }
        self.tag("entry");

        let mut ctx = Ctx {
            cg: self,
            slots,
            scopes: vec![base_scope],
            epilogue: 0,
            break_stack: Vec::new(),
            continue_stack: Vec::new(),
            user_labels: HashMap::new(),
            variadic: variadic.clone(),
            statics: statics.clone(),
            ebx_used: false,
            reg_cache: cache.iter().copied().collect(),
        };
        ctx.epilogue = ctx.cg.new_label();

        // 形参落槽。i386 regparm(3)：前 3 个**32 位字**进 eax/edx/ecx，
        // 其余按字序在 ebp+8 起；`long long` 占两个连续字；变参函数全部走栈。
        let regs = [EAX, EDX, ECX];
        let regparm = ctx.cg.target.regparm.min(3) as usize;
        let mut word = 0usize;
        for p in f.params.iter() {
            let sz = eff_size(&p.ty).max(1);
            let words = if sz > 4 { 2 } else { 1 };
            let slot = p
                .name
                .as_ref()
                .and_then(|n| ctx.slots.get(n.name.as_str()).copied());
            for w in 0..words {
                if let Some(slot) = slot {
                    let dst = slot.off + (w * 4);
                    if !f.is_variadic && word < regparm {
                        // 命中寄存器缓存的形参：直接从 ABI 寄存器搬进缓存寄存器
                        // （`mov %eax,%esi` 2B，而不是落帧槽 5B + 每次都重载）。
                        if let Some(&cr) = cache_map.get(&slot.off) {
                            ctx.cg.mov_rr32(cr, regs[word]);
                        } else {
                            ctx.cg.mov_mem_r32(EBP, dst, regs[word]);
                        }
                    } else {
                        let base = if f.is_variadic { 0 } else { regparm };
                        let src = 8 + 4 * (word - base) as i32;
                        ctx.cg.mov_r32_mem(EAX, EBP, src);
                        ctx.cg.mov_mem_r32(EBP, dst, EAX);
                    }
                }
                word += 1;
            }
        }

        ctx.emit_block(body);

        let epi = ctx.epilogue;
        ctx.cg.tag("epilogue");
        ctx.cg.bind_label(epi);
        for (_, r) in cache.iter().rev() {
            ctx.cg.pop32(*r);
        }
        let ebx_pop_at = ctx.cg.code.len();
        ctx.cg.pop32(EBX);
        if need_frame {
            ctx.cg.leave();
        }
        ctx.cg.ret();
        let ebx_used = ctx.ebx_used;
        drop(ctx);
        if !ebx_used {
            // 从后往前删，前面的偏移才不会被弄脏。
            self.delete_code(ebx_pop_at, 2);
            self.delete_code(ebx_push_at, 2);
        }

        // 函数体已发完、标签全部绑定：把跳转缩到最短形态（rel8/rel16）并删掉
        // 空跳，同时把重定位/标签偏移重新映射。失败（目标未绑定）时退回 rel32。
        if self.relax_jumps(start).is_err() {
            self.apply_fixups().ok();
        }
        let name = &f.name.name;
        if let Some((prev_code, prev_relocs)) = saved {
            let buf = std::mem::replace(&mut self.code, prev_code);
            let rels = std::mem::replace(&mut self.relocations, prev_relocs);
            let id = sec_id.unwrap();
            let idx = (id - SEC_CUSTOM_BASE) as usize;
            let sec = &mut self.extra_sections[idx];
            while !(sec.data.len() as u64).is_multiple_of(align) {
                sec.data.push(0x90);
            }
            let base = sec.data.len() as u64;
            sec.data.extend_from_slice(&buf);
            for mut r in rels {
                r.offset += base;
                sec.relocs.push(r);
            }
            if let Some(&si) = self.sym_index.get(name.as_str()) {
                let slot = (si as usize) - 1;
                self.symbols[slot].section = id;
                self.symbols[slot].value = base;
                self.symbols[slot].size = buf.len() as u64;
            }
            self.func_sizes.insert(name.to_string(), buf.len() as u64);
            return;
        }

        let end = self.code.len();
        let size = (end - start) as u64;
        if let Some(&idx) = self.sym_index.get(name.as_str()) {
            let slot = (idx as usize) - 1;
            self.symbols[slot].value = start as u64;
            self.symbols[slot].size = size;
        }
        self.func_sizes.insert(name.to_string(), size);
    }
}

/// 静态初始化缓冲：对象表示 + 待登记的 `R_386_32`（偏移, 符号, 类型）。
struct InitOut {
    bytes: Vec<u8>,
    relocs: Vec<(usize, u32, u32)>,
}

impl InitOut {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
            relocs: Vec::new(),
        }
    }
}

/// 把整数按小端写进缓冲（取低 `bytes.len()` 字节，最多 8）。
fn write_le(out: &mut [u8], v: i128) {
    let raw = v.to_le_bytes();
    let n = out.len().min(8);
    out[..n].copy_from_slice(&raw[..n]);
}

fn reg_name_to_num(name: &str) -> Option<u8> {
    let n = name.trim().trim_start_matches('%').trim_start_matches('%');
    Some(match n {
        "eax" | "ax" | "al" | "ah" => EAX,
        "ecx" | "cx" | "cl" | "ch" => ECX,
        "edx" | "dx" | "dl" | "dh" => EDX,
        "ebx" | "bx" | "bl" | "bh" => EBX,
        "esp" | "sp" => ESP,
        "ebp" | "bp" => EBP,
        "esi" | "si" => ESI,
        "edi" | "di" => EDI,
        _ => return None,
    })
}

/// 收集函数体内的 `static` 局部声明（局部聚合初始化不递归进初始化表达式）。
fn collect_statics_block<'a>(b: &'a Block, out: &mut Vec<&'a VarDecl>) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => {
                if v.is_static {
                    out.push(v);
                }
            },
            BlockItem::Stmt(s) => collect_statics_stmt(s, out),
            BlockItem::Decl(_) => {},
        }
    }
}

fn collect_statics_stmt<'a>(s: &'a Stmt, out: &mut Vec<&'a VarDecl>) {
    match s {
        Stmt::Block { b, .. } => collect_statics_block(b, out),
        Stmt::If { then_, else_, .. } => {
            collect_statics_stmt(then_, out);
            if let Some(e) = else_ {
                collect_statics_stmt(e, out);
            }
        },
        Stmt::While { body, .. } | Stmt::Do { body, .. } => collect_statics_stmt(body, out),
        Stmt::For { body, .. } => collect_statics_stmt(body, out),
        Stmt::Label { stmt, .. } => collect_statics_stmt(stmt, out),
        Stmt::Switch { cases, prelude, .. } => {
            for item in prelude {
                match item {
                    BlockItem::Decl(Decl::Var(v)) => {
                        if v.is_static {
                            out.push(v);
                        }
                    },
                    BlockItem::Stmt(s) => collect_statics_stmt(s, out),
                    _ => {},
                }
            }
            for c in cases {
                collect_statics_block(&c.body, out);
            }
        },
        Stmt::Expr { e, .. } | Stmt::Return { val: Some(e), .. } => collect_statics_expr(e, out),
        _ => {},
    }
}

fn collect_statics_expr<'a>(e: &'a Expr, out: &mut Vec<&'a VarDecl>) {
    use Expr as E;
    match e {
        E::StmtExpr { block, .. } => collect_statics_block(block, out),
        E::Unary { e: x, .. }
        | E::Cast { e: x, .. }
        | E::AddrOf { e: x, .. }
        | E::Deref { e: x, .. }
        | E::PostInc { e: x, .. }
        | E::PostDec { e: x, .. }
        | E::PreInc { e: x, .. }
        | E::PreDec { e: x, .. }
        | E::Member { expr: x, .. }
        | E::Real { e: x, .. }
        | E::Imag { e: x, .. }
        | E::SizeofExpr { e: x, .. }
        | E::VaArg { ap: x, .. } => collect_statics_expr(x, out),
        E::Binop { l, r, .. } | E::Assign { l, r, .. } | E::Comma { l, r, .. } => {
            collect_statics_expr(l, out);
            collect_statics_expr(r, out);
        },
        E::Index { arr, idx, .. } => {
            collect_statics_expr(arr, out);
            collect_statics_expr(idx, out);
        },
        E::Cond {
            cond, then_, else_, ..
        } => {
            collect_statics_expr(cond, out);
            collect_statics_expr(then_, out);
            collect_statics_expr(else_, out);
        },
        E::Call { callee, args, .. } => {
            collect_statics_expr(callee, out);
            for a in args {
                collect_statics_expr(a, out);
            }
        },
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => {
            for it in inits {
                if let InitItem::Expr(x) = it {
                    collect_statics_expr(x, out);
                }
            }
        },
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_statics_expr(x, out);
            }
        },
        _ => {},
    }
}

fn collect_locals_block(b: &Block, slots: &mut HashMap<String, Slot>, cursor: &mut i32) {
    for item in &b.items {
        match item {
            BlockItem::Decl(Decl::Var(v)) => alloc_local(v, slots, cursor),
            BlockItem::Decl(_) => {},
            BlockItem::Stmt(s) => collect_locals_stmt(s, slots, cursor),
        }
    }
}

fn alloc_local(v: &VarDecl, slots: &mut HashMap<String, Slot>, cursor: &mut i32) {
    // `register_name` 是 x86_64 分配器留下的提示；本后端只有栈，必须分配槽位。
    // `static` 局部量不占栈（由 `emit_function_statics` 放进 .data/.bss）。
    if v.is_extern || v.is_static || v.is_thread_local {
        return;
    }
    let sz = eff_size(&v.ty).max(1);
    let rounded = ((sz + 3) & !3) as i32;
    *cursor += rounded;
    slots.insert(
        v.name.name.to_string(),
        Slot {
            off: -*cursor,
            size: sz,
            no_cache: matches!(v.ty, Type::Float | Type::Double | Type::LongDouble)
                || is_aggregate(&v.ty)
                || is_va_list_ty(&v.ty),
        },
    );
}

/// 选「热点 4 字节标量局部量」并把它们钉在 ESI/EDI 上，返回（栈槽偏移，寄存器）。
///
/// 动机：本后端没有寄存器分配，每个局部量的读写都是一次帧访存
/// （实测 24 个 setup 对象：帧存 1183 条 4790B + 帧取 909 条 3625B = 全字节数的 26%）。
/// `setup.ld` 的 `_end <= 0x8000` 把尺寸卡死，所以把最热的 1–2 个 4 字节局部量
/// 钉进寄存器：一次读写从 5–6B 降到 2B，而且比较/ALU 可以直接吃寄存器操作数。
///
/// 判据必须保守（错了是静默错码，不会报错）：
/// - `eff_size == 4` 且不是浮点/聚合/`va_list`（由 [`Slot::no_cache`] 标记）；
/// - 地址从未被取走（`&x`、`"m"(x)` 都算）—— 用 `ast_gvn::walk_addr_of` 判定；
/// - 函数体里没有任何内联汇编（`asm` 的 scratch 分配会拿走 ESI/EDI）；
/// - 函数体内出现至少 2 次（否则 4B 的保存/恢复成本不划算）。
fn plan_reg_cache(f: &FuncDecl, body: &Block, slots: &HashMap<String, Slot>) -> Vec<(i32, u8)> {
    const CACHE_REGS: [u8; 2] = [ESI, EDI];
    // **默认关闭**（`DCC_M16_REGCACHE=1` 才开）。实测 24 个 setup 对象：开启 27334 B，
    // 关闭 27181 B —— 这个后端没有“寄存器里的值跨语句存活”的概念，缓存变量反而
    // 逼出 `push %esi/%edi` + 每次读写仍要 `mov`（4B↔3B）的净值亏损。
    if std::env::var_os("DCC_M16_REGCACHE").is_none() {
        return Vec::new();
    }
    // 实验开关：定位“缓存导致的错码”时用 DCC_M16_NO_REGCACHE=1 关掉。
    if std::env::var_os("DCC_M16_NO_REGCACHE").is_some() {
        return Vec::new();
    }
    let _ = f;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut has_asm = false;
    crate::opt::walk_block_ref(body, &mut |e| match e {
        Expr::AsmExpr { .. } => has_asm = true,
        Expr::Ident { name, .. } => *counts.entry(name.name.as_str()).or_insert(0) += 1,
        _ => {},
    });
    if has_asm {
        return Vec::new();
    }
    let mut addr_taken: HashSet<String> = HashSet::new();
    crate::ast_gvn::walk_addr_of(body, &mut |n| {
        addr_taken.insert(n.to_string());
    });
    let mut cands: Vec<(&str, i32, usize)> = slots
        .iter()
        .filter(|(name, s)| s.size == 4 && !s.no_cache && !addr_taken.contains(name.as_str()))
        .map(|(name, s)| (name.as_str(), s.off, *counts.get(name.as_str()).unwrap_or(&0)))
        .filter(|(_, _, c)| *c >= 2)
        .collect();
    cands.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)));
    cands
        .into_iter()
        .take(CACHE_REGS.len())
        .zip(CACHE_REGS)
        .map(|((_, off, _), reg)| (off, reg))
        .collect()
}

/// 帧布局：保存区（`ebx` + 缓存寄存器）×4 字节打底，然后形参、局部量依次落槽。
///
/// 返回（槽表，函数级作用域，帧尺寸）。调用两次：第一次用 `base = 4` 探出
/// 类型/尺寸以便做缓存规划，第二次用真实 `base` 出最终布局。
fn layout_frame(
    f: &FuncDecl,
    body: &Block,
    base: i32,
) -> (HashMap<String, Slot>, HashMap<String, Slot>, i32) {
    let mut slots: HashMap<String, Slot> = HashMap::new();
    let mut base_scope: HashMap<String, Slot> = HashMap::new();
    let mut cursor: i32 = base;
    for p in &f.params {
        let sz = eff_size(&p.ty).max(1);
        let rounded = ((sz + 3) & !3) as i32;
        cursor += rounded;
        let slot = Slot {
            off: -cursor,
            size: sz,
            no_cache: matches!(p.ty, Type::Float | Type::Double | Type::LongDouble)
                || is_va_list_ty(&p.ty),
        };
        if let Some(n) = &p.name {
            slots.insert(n.name.to_string(), slot);
            base_scope.insert(n.name.to_string(), slot);
        }
    }
    collect_locals_block(body, &mut slots, &mut cursor);
    (slots, base_scope, cursor)
}

fn collect_locals_stmt(s: &Stmt, slots: &mut HashMap<String, Slot>, cursor: &mut i32) {
    match s {
        Stmt::Block { b, .. } => collect_locals_block(b, slots, cursor),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_locals_expr(cond, slots, cursor);
            collect_locals_stmt(then_, slots, cursor);
            if let Some(e) = else_ {
                collect_locals_stmt(e, slots, cursor);
            }
        },
        Stmt::While { cond, body, .. } | Stmt::Do { body, cond, .. } => {
            collect_locals_expr(cond, slots, cursor);
            collect_locals_stmt(body, slots, cursor)
        },
        Stmt::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_locals_stmt(i, slots, cursor);
            }
            if let Some(c) = cond {
                collect_locals_expr(c, slots, cursor);
            }
            if let Some(st) = step {
                collect_locals_expr(st, slots, cursor);
            }
            collect_locals_stmt(body, slots, cursor);
        },
        Stmt::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_locals_expr(expr, slots, cursor);
            for item in prelude {
                match item {
                    BlockItem::Decl(Decl::Var(v)) => alloc_local(v, slots, cursor),
                    BlockItem::Stmt(s) => collect_locals_stmt(s, slots, cursor),
                    _ => {},
                }
            }
            for c in cases {
                collect_locals_block(&c.body, slots, cursor);
            }
        },
        Stmt::Label { stmt, .. } => collect_locals_stmt(stmt, slots, cursor),
        Stmt::Expr { e, .. } => collect_locals_expr(e, slots, cursor),
        Stmt::Return { val: Some(e), .. } => collect_locals_expr(e, slots, cursor),
        _ => {},
    }
}

/// 语句表达式 `({...})` 里的声明也要分配槽位（内联器会把整段体放进 StmtExpr）。
fn collect_locals_expr(e: &Expr, slots: &mut HashMap<String, Slot>, cursor: &mut i32) {
    use Expr as E;
    match e {
        E::StmtExpr { block, .. } => collect_locals_block(block, slots, cursor),
        E::Unary { e: x, .. }
        | E::Cast { e: x, .. }
        | E::AddrOf { e: x, .. }
        | E::Deref { e: x, .. }
        | E::PostInc { e: x, .. }
        | E::PostDec { e: x, .. }
        | E::PreInc { e: x, .. }
        | E::PreDec { e: x, .. }
        | E::Real { e: x, .. }
        | E::Imag { e: x, .. }
        | E::SizeofExpr { e: x, .. }
        | E::AlignofExpr { e: x, .. }
        | E::VaArg { ap: x, .. }
        | E::Member { expr: x, .. } => collect_locals_expr(x, slots, cursor),
        E::Binop { l, r, .. }
        | E::Assign { l, r, .. }
        | E::Comma { l, r, .. }
        | E::Index { arr: l, idx: r, .. } => {
            collect_locals_expr(l, slots, cursor);
            collect_locals_expr(r, slots, cursor);
        },
        E::Cond {
            cond, then_, else_, ..
        } => {
            collect_locals_expr(cond, slots, cursor);
            collect_locals_expr(then_, slots, cursor);
            collect_locals_expr(else_, slots, cursor);
        },
        E::Call { callee, args, .. } => {
            collect_locals_expr(callee, slots, cursor);
            for a in args {
                collect_locals_expr(a, slots, cursor);
            }
        },
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => {
            for it in inits {
                if let InitItem::Expr(x) = it {
                    collect_locals_expr(x, slots, cursor);
                }
            }
        },
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_locals_expr(x, slots, cursor);
            }
        },
        _ => {},
    }
}

fn collect_fn_refs(f: &FuncDecl, out: &mut HashSet<String>) {
    if let Some(b) = &f.body {
        collect_block_names(b, out);
    }
}

fn collect_block_names(b: &Block, out: &mut HashSet<String>) {
    for item in &b.items {
        match item {
            BlockItem::Stmt(s) => collect_stmt_names(s, out),
            BlockItem::Decl(Decl::Var(v)) => {
                if let Some(init) = &v.init {
                    collect_expr_names(init, out);
                }
            },
            BlockItem::Decl(_) => {},
        }
    }
}

fn collect_stmt_names(s: &Stmt, out: &mut HashSet<String>) {
    use Stmt as S;
    match s {
        S::Return { val: Some(e), .. } => collect_expr_names(e, out),
        S::Expr { e, .. } => collect_expr_names(e, out),
        S::If {
            cond, then_, else_, ..
        } => {
            collect_expr_names(cond, out);
            collect_stmt_names(then_, out);
            if let Some(e) = else_ {
                collect_stmt_names(e, out);
            }
        },
        S::While { cond, body, .. } | S::Do { body, cond, .. } => {
            collect_expr_names(cond, out);
            collect_stmt_names(body, out);
        },
        S::For {
            init,
            cond,
            step,
            body,
            ..
        } => {
            if let Some(i) = init {
                collect_stmt_names(i, out);
            }
            if let Some(c) = cond {
                collect_expr_names(c, out);
            }
            if let Some(st) = step {
                collect_expr_names(st, out);
            }
            collect_stmt_names(body, out);
        },
        S::Block { b, .. } => collect_block_names(b, out),
        S::Label { stmt, .. } => collect_stmt_names(stmt, out),
        S::Switch {
            expr,
            cases,
            prelude,
            ..
        } => {
            collect_expr_names(expr, out);
            for item in prelude {
                match item {
                    BlockItem::Stmt(s) => collect_stmt_names(s, out),
                    BlockItem::Decl(Decl::Var(v)) => {
                        if let Some(init) = &v.init {
                            collect_expr_names(init, out);
                        }
                    },
                    _ => {},
                }
            }
            for c in cases {
                collect_block_names(&c.body, out);
            }
        },
        S::AsmGoto { data, .. } => {
            let crate::ast::AsmGotoPayload {
                outputs, inputs, ..
            } = &**data;
            for e in outputs.iter().chain(inputs.iter()) {
                collect_expr_names(e, out);
            }
        },
        _ => {},
    }
}

fn collect_expr_names(e: &Expr, out: &mut HashSet<String>) {
    use Expr as E;
    match e {
        E::Ident { name, .. } => {
            out.insert(name.name.to_string());
        },
        E::Call { callee, args, .. } => {
            if let E::Ident { name, .. } = &**callee {
                out.insert(name.name.to_string());
            } else {
                collect_expr_names(callee, out);
            }
            for a in args {
                collect_expr_names(a, out);
            }
        },
        E::Binop { l, r, .. } | E::Assign { l, r, .. } | E::Comma { l, r, .. } => {
            collect_expr_names(l, out);
            collect_expr_names(r, out);
        },
        E::Index { arr, idx, .. } => {
            collect_expr_names(arr, out);
            collect_expr_names(idx, out);
        },
        E::Unary { e: x, .. }
        | E::Cast { e: x, .. }
        | E::AddrOf { e: x, .. }
        | E::Deref { e: x, .. }
        | E::PostInc { e: x, .. }
        | E::PostDec { e: x, .. }
        | E::PreInc { e: x, .. }
        | E::PreDec { e: x, .. }
        | E::Member { expr: x, .. } => collect_expr_names(x, out),
        E::Cond {
            cond, then_, else_, ..
        } => {
            collect_expr_names(cond, out);
            collect_expr_names(then_, out);
            collect_expr_names(else_, out);
        },
        E::StmtExpr { block, .. } => collect_block_names(block, out),
        E::AsmExpr { data, .. } => {
            let crate::ast::AsmPayload {
                outputs, inputs, ..
            } = &**data;
            for x in outputs.iter().chain(inputs.iter()) {
                collect_expr_names(x, out);
            }
        },
        E::CompoundLit { inits, .. } | E::InitList { inits, .. } => {
            for it in inits {
                if let InitItem::Expr(x) = it {
                    collect_expr_names(x, out);
                }
            }
        },
        _ => {},
    }
}
