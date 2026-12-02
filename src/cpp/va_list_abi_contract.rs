//! `va_list` 的 ABI 耦合契约 (方案 §2.2, 消除 D3 的结构性支点)。
//!
//! # 为什么单独一层
//!
//! 内置符号的拆分判据不是「类型 vs 函数」, 而是**是否携带 ABI 契约**: 有些符号的
//! 结构体名、字段名与字段偏移必须与「C 前端 → typed IR → 三个后端的 `gen_va_start`
//! / `gen_va_arg`」逐字节同步。这类知识原先在 `src/parser.rs` 里被**就地展开**成一份
//! 四字段结构体字面量, 与 C++ 前导各写一遍 (方案 §0.3 D3)。这里把它收成唯一一份
//! 形状记录, 三个消费者全部从这里取:
//!
//! - `src/parser.rs`: `__builtin_va_list` 的类型展开;
//! - `src/cpp/builtin_symbols.rs`: `abi_contract = true` 的条目 (结构体 + 变参内建族);
//! - `src/cpp/builtin_decls_prelude.rs`: 前导文本里的结构体定义 (由 [`render_struct_text`] 生成)。
//!
//! 一致性测试 (`layout_matches_c_frontend_definition` 等) 也住在这里, 因为它们钉的是
//! 「契约 ↔ 后端」而不是「某段手写文本 ↔ 后端」。
#![allow(dead_code)]

use crate::ast::TyBox;
use crate::cpp::builtin_symbols::Arch;

/// va_list 底层结构体的名字 —— C 前端、typed IR (`src/ir.rs`) 与各后端共用的判据。
pub const VA_LIST_STRUCT_NAME: &str = "__dcc_sysv_va_list";

/// GCC 内建 va_list 类型名。
pub const VA_LIST_TYPE_NAME: &str = "__builtin_va_list";

/// [`VA_LIST_TYPE_NAME`] 的别名, glibc `<stdarg.h>` 里 `__gnuc_va_list` 由它派生。
pub const GNUC_VA_LIST_TYPE_NAME: &str = "__gnuc_va_list";

/// 契约字段的类型 (只列 va_list 形状需要的两种)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaFieldTy {
    /// `unsigned int`
    U32,
    /// `void *`
    Ptr,
}

impl VaFieldTy {
    /// C 源码拼写 (前导渲染用)。
    pub fn c_text(self) -> &'static str {
        match self {
            VaFieldTy::U32 => "unsigned int",
            VaFieldTy::Ptr => "void *",
        }
    }

    /// C 前端 (`src/ast.rs`) 的类型。
    pub fn to_c(self) -> crate::ast::Type {
        use crate::ast::Type as T;
        match self {
            VaFieldTy::U32 => T::UInt,
            VaFieldTy::Ptr => T::Ptr(TyBox::new(T::Void.into())),
        }
    }

    /// 该类型自身的字节宽度。
    pub fn size(self) -> usize {
        match self {
            VaFieldTy::U32 => 4,
            VaFieldTy::Ptr => 8,
        }
    }
}

/// 一个字段: 名字 + 字节偏移 + 宽度。
#[derive(Debug, Clone, Copy)]
pub struct VaField {
    pub name: &'static str,
    pub offset: usize,
    pub size: usize,
    pub ty: VaFieldTy,
}

/// 一个目标的 va_list 形状。
#[derive(Debug, Clone, Copy)]
pub struct VaListShape {
    pub arch: Arch,
    pub struct_name: &'static str,
    pub fields: &'static [VaField],
    /// 结构体总字节数
    pub size: usize,
    /// 结构体对齐
    pub align: usize,
    /// `va_list` 是该结构体的**单元素数组**: SysV AMD64 规定 va_list 作函数形参时
    /// 按指针传递 (数组退化), 而 `va_start` 在调用者帧里则是 24 字节对象。
    /// C 前端用 `ArraySize::Const(1)` 表达, C++ 前导用 `typedef <struct> [1]` 表达。
    pub array_len: usize,
}

/// SysV AMD64 的四字段游标: `gp_offset@0 / fp_offset@4 / overflow_arg_area@8 /
/// reg_save_area@16`, 大小 24、对齐 8。
const SYSV_FIELDS: &[VaField] = &[
    VaField {
        name: "gp_offset",
        offset: 0,
        size: 4,
        ty: VaFieldTy::U32,
    },
    VaField {
        name: "fp_offset",
        offset: 4,
        size: 4,
        ty: VaFieldTy::U32,
    },
    VaField {
        name: "overflow_arg_area",
        offset: 8,
        size: 8,
        ty: VaFieldTy::Ptr,
    },
    VaField {
        name: "reg_save_area",
        offset: 16,
        size: 8,
        ty: VaFieldTy::Ptr,
    },
];

/// per-arch 形状表。
///
/// 现状 (方案 §0.3 与 Step 8): dcc 的三个后端都按同一份 SysV 四字段布局读写
/// `gen_va_start` / `gen_va_arg`, 所以三条记录的形状相同 —— 但**必须**逐条列出,
/// 因为「aarch64/riscv64 的真实 ABI 也是这个形状」并不成立, 它们只是复用了同一条
/// dcc 内部布局。表在这里的意义是: 任何一侧要分叉, 必须改这张表并通过一致性测试。
pub static SHAPES: &[VaListShape] = &[
    VaListShape {
        arch: Arch::X86_64,
        struct_name: VA_LIST_STRUCT_NAME,
        fields: SYSV_FIELDS,
        size: 24,
        align: 8,
        array_len: 1,
    },
    VaListShape {
        arch: Arch::AArch64,
        struct_name: VA_LIST_STRUCT_NAME,
        fields: SYSV_FIELDS,
        size: 24,
        align: 8,
        array_len: 1,
    },
    VaListShape {
        arch: Arch::RiscV64,
        struct_name: VA_LIST_STRUCT_NAME,
        fields: SYSV_FIELDS,
        size: 24,
        align: 8,
        array_len: 1,
    },
];

/// 当前前端 (C 与 C++) 建模的那一份形状。
///
/// 内置前导本身不分目标编译, 所以 C++ 侧的类型定义与 C 侧的类型展开都必须走这
/// **同一个**函数; 若将来出现 per-target 前导, 调用方要带上 target 而不是各自写字面量。
pub fn canonical() -> &'static VaListShape {
    SHAPES
        .iter()
        .find(|s| s.arch == Arch::X86_64)
        .expect("x86_64 的 va_list 形状必须存在")
}

/// 按目标取形状。
pub fn shape_for(arch: Arch) -> Option<&'static VaListShape> {
    SHAPES.iter().find(|s| s.arch == arch)
}

/// `builtin_symbols` 里 `abi_contract = true` 的条目能否在这里找到形状记录。
///
/// 结构体条目按名字命中; 变参内建族 (`__builtin_va_start` 等) 操作的就是这份形状,
/// 因此同样以契约记录为准 —— 但它们的 `targets` 必须由后端拦截扫描确认 (见测试),
/// 否则「声明了一个后端不实现的内建」又会回到链接期才爆。
pub fn shape_for_symbol(name: &str) -> Option<&'static VaListShape> {
    if name == VA_LIST_STRUCT_NAME || crate::cpp::builtin_symbols::VA_BUILTIN_FUNCS.contains(&name)
    {
        Some(canonical())
    } else {
        None
    }
}

/// C 前端是否把该标识符当作**类型说明符** (`va_arg`/`sizeof` 位置上的内建类型名)。
///
/// 只有 `__builtin_va_list` 这一种: `__gnuc_va_list` 与结构体名都由 typedef /
/// struct 登记走正常路径, 放开它们会让 C 前端把任意同名标识符当类型。
pub fn is_va_list_type_name(text: &str) -> bool {
    text == VA_LIST_TYPE_NAME
}

/// 渲染前导里的结构体定义 —— 字段顺序 = 偏移递增顺序。
pub fn render_struct_text(struct_name: &str) -> String {
    let shape = canonical();
    debug_assert_eq!(shape.struct_name, struct_name);
    let mut s = format!("struct {struct_name} {{\n");
    for f in shape.fields {
        s.push_str(&format!("    {0} {1};\n", f.ty.c_text(), f.name));
    }
    s.push_str("};\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 形状自身的算术必须自洽: 字段按偏移递增、无重叠、总大小 = 末字段尾、
    /// 对齐 = 最宽字段。手写文本里这两条很容易被改错, 表里则由测试兜住。
    #[test]
    fn shape_internals_are_consistent() {
        for shape in SHAPES {
            let mut prev_end = 0usize;
            for f in shape.fields {
                assert_eq!(
                    f.size,
                    f.ty.size(),
                    "{0}.{1}: 宽度与类型不符",
                    shape.struct_name,
                    f.name
                );
                assert!(
                    f.offset >= prev_end,
                    "{0}.{1}: 偏移 {2} 与前一个字段尾 {3} 重叠",
                    shape.struct_name,
                    f.name,
                    f.offset,
                    prev_end
                );
                prev_end = f.offset + f.size;
            }
            assert_eq!(shape.struct_name, VA_LIST_STRUCT_NAME);
            assert_eq!(
                shape.array_len, 1,
                "{0:?}: va_list 必须是单元素数组 (形参退化为指针)",
                shape.arch
            );
            assert_eq!(shape.size, prev_end, "{0:?}: size 与字段尾部不符", shape.arch);
            assert_eq!(
                shape.align,
                shape.fields.iter().map(|f| f.size).max().unwrap(),
                "{0:?}: align 与最宽字段不符",
                shape.arch
            );
        }
    }

    /// 三个目标都要有记录, 且 `Arch` 新增变体时这里必须同步 (不许静默漏)。
    #[test]
    fn every_arch_has_a_shape() {
        for arch in [Arch::X86_64, Arch::AArch64, Arch::RiscV64] {
            assert!(shape_for(arch).is_some(), "{arch:?} 缺少 va_list 形状记录");
        }
        assert_eq!(SHAPES.len(), 3, "SHAPES 必须与 Arch 的变体数一一对应");
    }

    /// D3 的真正判据: C 前端**不再自己写这份形状**, 而是从契约取。
    /// 字段名/结构体名再出现在 `src/parser.rs` 里就说明手写分支复活了。
    #[test]
    fn c_frontend_builds_va_list_from_the_contract() {
        let c_side = include_str!("../parser.rs");
        assert!(
            c_side.contains("va_list_abi_contract"),
            "C 前端必须从 va_list_abi_contract 取 va_list 形状 (方案 §0.3 D3)"
        );
        for f in canonical().fields {
            assert!(
                !c_side.contains(&format!("\"{0}\"", f.name)),
                "C 前端仍手写字段 {0} —— 契约与内联分支又变成两套真源",
                f.name
            );
        }
        assert!(
            !c_side.contains(VA_LIST_STRUCT_NAME),
            "C 前端不应再出现结构体名字面量 {VA_LIST_STRUCT_NAME}"
        );
    }

    /// typed IR 仍以结构体名作为 va_list 对象的判据。
    #[test]
    fn typed_ir_still_identifies_by_struct_name() {
        assert!(
            include_str!("../ir.rs").contains(VA_LIST_STRUCT_NAME),
            "src/ir.rs 的 va_list 判据已改名, 必须同步契约"
        );
    }

    /// 三个后端的 `gen_va_start` 写入器必须覆盖契约里的每个非零偏移。
    ///
    /// 判据是文本级的 (后端直接手写字节偏移, 没有类型层可以挂钩): 契约改了偏移,
    /// 后端源码里对应的位移量必须同步出现, 否则本测试失败。
    #[test]
    fn backends_write_the_contract_offsets() {
        let x86 = include_str!("../codegen/x86_64/emit/expr/va_arg_store.rs");
        let aarch = include_str!("../codegen/aarch64/special/builtins.rs");
        let riscv = include_str!("../codegen/riscv64/special/builtins.rs");
        let mut missing: Vec<String> = Vec::new();
        for f in canonical().fields {
            if f.offset == 0 {
                continue;
            }
            // x86_64: emit_va_start_at 用 (base, <偏移>) 形式写四个字段
            if !x86.contains(&format!("base, {0}", f.offset)) {
                missing.push(format!("x86_64 缺少 {0}@{1}", f.name, f.offset));
            }
            // aarch64 / riscv64: gen_va_start 用 (ap_off + <偏移>) 形式
            if !aarch.contains(&format!("ap_off + {0}", f.offset)) {
                missing.push(format!("aarch64 缺少 {0}@{1}", f.name, f.offset));
            }
            if !riscv.contains(&format!("ap_off + {0}", f.offset)) {
                missing.push(format!("riscv64 缺少 {0}@{1}", f.name, f.offset));
            }
        }
        assert!(missing.is_empty(), "后端 va_start 写入器与契约偏移不符: {missing:?}");
    }

    /// 变参内建族的 `targets` 必须等于「真正把名字拦截下来的后端」集合。
    ///
    /// 现状只有 x86_64 的 `special/builtins.rs` 里有 `"__builtin_va_start"` 字面量
    /// (aarch64 / riscv64 在 `emit/expr/call.rs` 里分派), 所以表里写 `X86_64_ONLY`。
    /// 这条测试同时钉住两件事: 后端拦截位置变了要改表; 表放宽了必须有后端字面量支撑。
    #[test]
    fn va_family_targets_match_backend_interception() {
        use crate::cpp::builtin_symbols;
        let backends: [(Arch, &str); 3] = [
            (Arch::X86_64, include_str!("../codegen/x86_64/special/builtins.rs")),
            (Arch::AArch64, include_str!("../codegen/aarch64/special/builtins.rs")),
            (Arch::RiscV64, include_str!("../codegen/riscv64/special/builtins.rs")),
        ];
        for name in builtin_symbols::VA_BUILTIN_FUNCS {
            let sym = builtin_symbols::lookup(name)
                .unwrap_or_else(|| panic!("{name} 必须内置符号表里有条目"));
            let hit: Vec<Arch> = backends
                .iter()
                .filter(|(_, src)| src.contains(&format!("\"{name}\"")))
                .map(|(a, _)| *a)
                .collect();
            assert_eq!(
                sym.targets.to_vec(),
                hit,
                "{name}: 表里的 targets 与后端字面量拦截集合不一致"
            );
        }
    }

    /// 前导渲染出的结构体必须与契约逐字段一致 (名字 + 顺序 + 拼写)。
    #[test]
    fn rendered_struct_matches_the_contract() {
        let text = render_struct_text(VA_LIST_STRUCT_NAME);
        assert!(text.starts_with(&format!("struct {VA_LIST_STRUCT_NAME} {{\n")));
        let mut pos = 0usize;
        for f in canonical().fields {
            let needle = format!("{0} {1};", f.ty.c_text(), f.name);
            let at = text[pos..]
                .find(&needle)
                .unwrap_or_else(|| panic!("渲染的结构体缺少字段 {needle} (或顺序不对)"));
            pos += at + needle.len();
        }
        assert!(text.trim_end().ends_with("};"));
    }
}
