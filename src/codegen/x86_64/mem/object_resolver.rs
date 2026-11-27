// src/codegen/x86_64/mem/object_resolver.rs
//
// `ObjectResolver` trait 实现：lvalue 地址计算的后端无关层（crate::semantics）
// 通过它查询标识符的存储类别。原先寄居在迁移期的 stubs.rs 里，stubs.rs 作废后
// 按职责归位到 mem/。
#![allow(unused_imports)]

use crate::codegen::x86_64::Codegen;

// `ObjectResolver` trait 实现（lvalue 地址计算的后端无关层需要）。
// 语义与 monolith (28a9063) 的 resolve_identity_semantic /
// resolve_storage_semantic 一致：查找优先级 vla_offsets > var_map >
// upvar_offsets(嵌套) > globals（经 resolve_global_key，含 static local）。
// （旧顺序把 var_map 排在 vla_offsets 前面，同一个 VLA 对象因此有两套身份判据，
// 详见下面 `resolve_identity` 的注释。）
// 旧存根直查 globals_raw[name] 导致块级 static 数组被误分类为
// StackFrame{0}，元素访问从 r13+0 读垃圾（st2 类段错误）。
impl crate::semantics::ObjectResolver for Codegen {
    fn resolve_identity(&self, name: &str) -> crate::semantics::ObjectIdentity {
        use crate::semantics::ObjectIdentity;
        // 嵌套函数 upvar 必须排在 vla_offsets 前面: 嵌套函数 g 读取外层
        // VLA `a` 时, g 的 upvar_offsets 含 "a" (经父帧静态链访问), 而
        // g 自己的 vla_offsets 已在 compile_func 开头 clear 为空 ——
        // 但若 g 内又声明了同名局部 VLA (或父函数 vla_offsets 残留),
        // 仍按本帧 [off] 寻址会把垃圾当基址 (921017-1.c: g 返回 a[1]
        // 时 SIGSEGV, 因 rax 被解引用为父帧 -0x58 槽的 int 4 而非父帧
        // VLA 数据区首址)。
        if self.current_func_is_nested && self.upvar_offsets.contains_key(name) {
            return ObjectIdentity::Upvar;
        }
        // `vla_offsets` 必须排在 `var_map` 前面：一个 VLA/VM 聚合对象**同时**在
        // 两张表里（`register_var` 先登记名字，`gen_vla_alloc` 再登记描述符槽），
        // 而「这个槽的内容才是对象地址」是更强的那条事实。旧顺序把它报成 Local，
        // 于是 `obj_type` 由 var_map 里那份类型快照推导 —— SSA 重建可以把它
        // 恢复成不含运行时维度的形状，`-O2` 于是把元数据槽的地址当数组基址
        // （实测 `lea -104(%r13)` 而非 `mov -104(%r13)`，与 `emit/addr.rs`、
        // `mem/access.rs::emit_ident_base_addr` 这些**先看 vla_offsets** 的站点不一致）。
        if self.vla_offsets.contains_key(name) {
            return ObjectIdentity::Vla;
        }
        if self.var_map.contains_key(name) {
            return ObjectIdentity::Local;
        }
        let key = self.resolve_global_key(name);
        if self.globals_raw.contains_key(key) {
            return ObjectIdentity::Global {
                resolved_key: key.to_string(),
            };
        }
        // 兜底: 懒分配路径 (与 var_offset 行为一致)
        ObjectIdentity::Local
    }

    fn resolve_storage(
        &self,
        id: &crate::semantics::ObjectIdentity,
        name: &str,
    ) -> crate::semantics::StorageInfo {
        use crate::semantics::{ObjectIdentity, StorageClass, StorageInfo, StorageType};
        // 家的单一真源就是这张表（`Codegen::homes`）。语义层只把它带进描述符，
        // 不解释坐标：寄存器家的值不在 `stack_offset` 里，读法必须由后端按名字
        // 走 `home_for`（见 `AddressBase::HomeLoad`）。
        let home = self.homes.get(name).map(|(loc, _)| *loc);
        match id {
            ObjectIdentity::Local => {
                let (offset, ty) = self
                    .var_map
                    .get(name)
                    .cloned()
                    .unwrap_or((0, crate::ast::Type::Int));
                StorageInfo {
                    class: StorageClass::Stack,
                    obj_type: crate::semantics::storage_type_from_ast(&ty),
                    symbol_key: None,
                    stack_offset: Some(offset),
                    is_tls: false,
                    home,
                }
            },
            ObjectIdentity::Vla => {
                let offset = self.vla_offsets.get(name).copied().unwrap_or(0);
                StorageInfo {
                    class: StorageClass::Stack,
                    obj_type: StorageType::Vla { elem_size: 1 },
                    symbol_key: None,
                    stack_offset: Some(offset),
                    is_tls: false,
                    home,
                }
            },
            ObjectIdentity::Global { resolved_key } => {
                let g = self.globals_raw.get(resolved_key);
                let ty = g.map(|g| g.ty.clone()).unwrap_or(crate::ast::Type::Int);
                let is_tls = g.map(|g| g.is_tls).unwrap_or(false);
                let class = if is_tls {
                    StorageClass::GlobalTLS
                } else {
                    StorageClass::GlobalData
                };
                StorageInfo {
                    class,
                    obj_type: crate::semantics::storage_type_from_ast(&ty),
                    symbol_key: Some(resolved_key.clone()),
                    stack_offset: None,
                    is_tls,
                    home,
                }
            },
            ObjectIdentity::Upvar => {
                let offset = self.upvar_offsets.get(name).copied().unwrap_or(0);
                StorageInfo {
                    class: StorageClass::Upvar,
                    obj_type: StorageType::Pointer { pointee_size: 8 },
                    symbol_key: None,
                    stack_offset: Some(offset),
                    is_tls: false,
                    home,
                }
            },
        }
    }

    fn is_local_name(&self, name: &str) -> bool {
        self.var_map.contains_key(name)
            || self.vla_offsets.contains_key(name)
            || (self.current_func_is_nested && self.upvar_offsets.contains_key(name))
            // 有寄存器家的局部不占帧槽 ⇒ `var_map` 里没有它，但它仍是局部（否则会
            // 被当全局对象读写，见 `local_scope_names` 字段注释）。
            || self.local_scope_names.contains(name)
    }

    fn resolve_complete_ty(&self, ty: &crate::ast::Type) -> crate::ast::Type {
        // 语义层取字段偏移前, 把前向声明残留的不完整 struct/union
        // (fields 为空) 补全为 compile_module 收集的完整定义。
        self.resolve_complete_struct_ty(ty.clone())
    }
}
