// src/codegen/x86_64/elf/static_locals.rs
// Pre-register function-local statics into .data/.bss.

use crate::ast::{Expr, Type};
use crate::codegen::x86_64::mem::global::global_init_bytes;
use crate::codegen::x86_64::{Codegen, GlobalVar};
use crate::codegen::x86_64::SlotSec;

impl Codegen {
    pub fn pre_register_static_locals(&mut self) {
        // 收集需要注册的 static local 信息 (避免借用冲突)
        let infos: Vec<crate::static_locals::StaticLocalInfo> =
            self.static_local_map.iter_all().cloned().collect();
        for info in &infos {
            let needs_rt = self.register_static_global(info);
            if needs_rt {
                self.static_local_map
                    .mark_runtime_init(&info.owner_func, &info.source_name);
            }
        }
    }

    /// 注册单个 static local 到 data/bss 段.
    /// 返回 true 表示需要运行时初始化.
    /// 递归检测初始化表达式是否含 `&&label` (label address)。
    ///
    /// `&&x` 的 label 只在函数体发射到代码段时才登记进 `self.labels`;
    /// 但 static local 的预注册发生在**函数发射之前** (`pre_register_static_locals`),
    /// 此时 `current_func_name` 为空, 经 `c_label_to_asm` 算出的标签名
    /// `.Ll_x` (缺少函数名前缀) 与后续函数体发射时生成的 `.Ll_<func>_x` 不匹配,
    /// 最终导致 `reloc_sym_index` 报 E1103。
    ///
    /// 含 `&&label` 的初始化式无法在编译期解析 label 地址, 必须走运行时初始化
    /// (函数体发射 label 之后, 由 `emit_global_store` 把 label 地址写回 static 槽)。
    fn init_contains_label_addr(e: &Expr) -> bool {
        match e {
            Expr::LabelAddr { .. } => true,
            Expr::InitList { inits, .. } => inits.iter().any(|it| match it {
                crate::ast::InitItem::Expr(x) => Self::init_contains_label_addr(x),
                crate::ast::InitItem::Designated { value, .. } => {
                    Self::init_contains_label_addr(value)
                },
            }),
            Expr::Cast { e: inner, .. } => Self::init_contains_label_addr(inner),
            Expr::Binop { l, r, .. } => {
                Self::init_contains_label_addr(l) || Self::init_contains_label_addr(r)
            },
            Expr::AddrOf { e: inner, .. } => Self::init_contains_label_addr(inner),
            Expr::Index { arr, idx, .. } => {
                Self::init_contains_label_addr(arr) || Self::init_contains_label_addr(idx)
            },
            Expr::CompoundLit { inits, .. } => Self::init_contains_label_addr_list(inits),
            _ => false,
        }
    }
    fn init_contains_label_addr_list(items: &[crate::ast::InitItem]) -> bool {
        items.iter().any(|it| match it {
            crate::ast::InitItem::Expr(x) => Self::init_contains_label_addr(x),
            crate::ast::InitItem::Designated { value, .. } => Self::init_contains_label_addr(value),
        })
    }

    /// `D824`：块作用域的 `static _Thread_local` 走**文件作用域 TLS 那一圈同一批规则**：
    /// 带初值的进 `.tdata`（字节叫 🟢 `D822` 那座 ⇒ 条目落 `.rela.tdata`）、不带初值的进 `.tbss`；
    /// 符号种类由 `elf/rel_symbols.rs` 按 `is_tls` 选 `STT_TLS`，寻址由 🟢 `D795` 那一圈按
    /// `is_tls` 走 local-exec ⇒ 每线程一枚。折不出初值（含 `&&label`）时槽先在 `.tdata` 补零、
    /// 交回 `true` 由函数体在运行时写 —— 那一条写走的也是同一枚 TLS 寻址。
    fn register_static_tls(&mut self, info: &crate::static_locals::StaticLocalInfo) -> bool {
        let sz = info.size;
        let align = info.alignment;
        let initialized = info.init.is_some();
        let label_only = info
            .init
            .as_ref()
            .map_or(false, |e| Self::init_contains_label_addr(e));
        if initialized {
            self.tdata_align = self.tdata_align.max(align as u64);
        } else {
            self.tbss_align = self.tbss_align.max(align as u64);
        }
        let offset = if initialized {
            let off = (self.tdata_section.len() + align - 1) & !(align - 1);
            while self.tdata_section.len() < off {
                self.tdata_section.push(0);
            }
            self.tdata_section.len() as u64
        } else {
            let off = self.tbss_size.div_ceil(align as u64) * align as u64;
            self.tbss_size = off + sz as u64;
            off
        };
        let mut needs_runtime = false;
        if initialized {
            let bytes = if label_only {
                None
            } else {
                info.init
                    .as_ref()
                    .and_then(|init| self.d822_tdata_slot_bytes(&info.ty, init, sz))
            };
            match bytes {
                Some(data) => {
                    let len = data.len();
                    self.tdata_section.extend_from_slice(&data);
                    for _ in len..sz {
                        self.tdata_section.push(0);
                    }
                },
                None => {
                    for _ in 0..sz {
                        self.tdata_section.push(0);
                    }
                    needs_runtime = true;
                },
            }
        }
        self.globals_raw.insert(
            info.mangled_name.clone(),
            GlobalVar {
                offset,
                size: sz,
                ty: info.ty.clone(),
                init: None,
                section: if initialized { 5 } else { 6 },
                is_tls: true,
                in_data_section: false,
            },
        );
        needs_runtime
    }

    fn register_static_global(&mut self, info: &crate::static_locals::StaticLocalInfo) -> bool {
        let sz = info.size;
        let align = info.alignment;
        let initialized = info.init.is_some();
        // `D824`：这一枚带 `_Thread_local` 说明符 ⇒ 整条改走 TLS 那一圈（下面那一批 `.data`/`.bss`
        // 写位一臂都不许走到，否则符号种类与节归属会自相矛盾）
        if info.is_thread_local {
            return self.register_static_tls(info);
        }
        // 含 `&&label` 的初始化式不能走编译期静态初始化: label 地址在函数体发射前
        // 未知; 强制走运行时初始化路径, 由函数体发射 label 后再写回 static 槽。
        let has_label_ref = info
            .init
            .as_ref()
            .map_or(false, |e| Self::init_contains_label_addr(e));
        // 检查初始化式是否可在编译时求值
        let can_static_init = if initialized && !has_label_ref {
            match info.init.as_ref().unwrap() {
                Expr::String { .. } => true,
                Expr::InitList { .. } => true, // 尝试, 可能失败
                _ => {
                    let is_float = matches!(info.ty, Type::Float | Type::Double | Type::LongDouble);
                    global_init_bytes(info.init.as_ref().unwrap(), sz, is_float, &info.ty).is_some()
                },
            }
        } else {
            false // 无初始化式, 或含 &&label → 不进静态初始化
        };
        let use_data = can_static_init && initialized;
        if use_data {
            self.data_align = self.data_align.max(align as u64);
        } else {
            self.bss_align = self.bss_align.max(align as u64);
        }
        let offset = if use_data {
            let off = (self.data_section.len() + align - 1) & !(align - 1);
            while self.data_section.len() < off {
                self.data_section.push(0);
            }
            self.data_section.len() as u64
        } else {
            self.bss_size = self.bss_size.div_ceil(align as u64) * align as u64;
            self.bss_size
        };
        // 尝试写入初始值
        let has_init = if use_data {
            if let Some(init) = &info.init {
                match init {
                    Expr::String { data, .. } => {
                        if matches!(&info.ty, Type::Ptr(_)) {
                            // 指针类型 (static char *s = "..."): 字符串进 rodata 池,
                            // data 节指针槽通过 .rodata section 符号 + R_X86_64_64
                            // 重定位指向字符串 (链接时写入 rodata 基址 + 偏移)。
                            // 与文件作用域全局同一路径 (codegen.rs 的
                            // `char *s = "hello"` 分支) —— 旧实现只 resize 出 sz 个
                            // **零字节**且不发重定位, 于是函数局部 static 指针恒为
                            // NULL (各级别均复现): 实测 sqlite shell.c zAutoColumn 的
                            // zTabFill 在 `.import` 自动列名路径上传给
                            // sqlite3_prepare_v2 的 zSql 是 NULL ⇒ SQLITE_MISUSE ⇒
                            // rc_err_oom_die 断言中止。
                            let data = data.clone();
                            if !self.string_pool.contains_key(&data) {
                                let o = self.rodata.len() as u64;
                                self.rodata.extend_from_slice(&data);
                                self.string_pool.insert(data.clone(), o);
                            }
                            let str_off = *self.string_pool.get(&data).unwrap();
                            let ref_off = self.data_section.len() as u64;
                            self.data_section.resize(ref_off as usize + sz, 0);
                            self.pending_data_rodata_rels.push((ref_off, str_off, SlotSec::Data));
                        } else if matches!(&info.ty, Type::Array(_, _)) {
                            let copy_len = data.len().min(sz);
                            self.data_section.extend_from_slice(&data[..copy_len]);
                            for _ in copy_len..sz {
                                self.data_section.push(0);
                            }
                        } else {
                            self.data_section.extend_from_slice(data);
                            for _ in data.len()..sz {
                                self.data_section.push(0);
                            }
                        }
                        true
                    },
                    Expr::InitList { inits, .. } => {
                        let base = self.data_section.len() as u64;
                        if let Some(init_data) =
                            self.gen_global_init_list(&info.ty, inits, Some((base, SlotSec::Data)), false)
                        {
                            self.data_section.extend_from_slice(&init_data);
                            for _ in init_data.len()..sz {
                                self.data_section.push(0);
                            }
                            true
                        } else {
                            false
                        }
                    },
                    _ => {
                        let is_float =
                            matches!(info.ty, Type::Float | Type::Double | Type::LongDouble);
                        if let Some(bytes) = global_init_bytes(init, sz, is_float, &info.ty) {
                            self.data_section.extend_from_slice(&bytes);
                            true
                        } else {
                            false
                        }
                    },
                }
            } else {
                false
            }
        } else {
            false
        };
        if !has_init {
            if use_data {
                self.data_section.resize(self.data_section.len() + sz, 0);
            } else {
                // 走 BSS 路径的两种情形:
                //  1. 无初始化式 (zero-init) → bss_size 已按 align 分配 offset
                //  2. 含 `&&label` 等运行时初始化式 → bss_size 同样已分配 offset,
                //     需要把 BSS 大小推进到下一个变量
                self.bss_size += sz as u64;
            }
        }
        let section = if has_init { 3 } else { 4 };
        // 如果 data 段分配了空间但初始化失败, 回退到 BSS
        if use_data && !has_init {
            let new_len = offset as usize;
            self.data_section.truncate(new_len);
            self.bss_align = self.bss_align.max(align as u64);
            self.bss_size = self.bss_size.div_ceil(align as u64) * align as u64;
            let bss_off = self.bss_size;
            self.bss_size += sz as u64;
            self.globals_raw.insert(
                info.mangled_name.clone(),
                GlobalVar {
                    offset: bss_off,
                    size: sz,
                    ty: info.ty.clone(),
                    init: None,
                    section: 4,
                    is_tls: false,
                    in_data_section: true,
                },
            );
        } else {
            self.globals_raw.insert(
                info.mangled_name.clone(),
                GlobalVar {
                    offset,
                    size: sz,
                    ty: info.ty.clone(),
                    init: None,
                    section,
                    is_tls: false,
                    in_data_section: true,
                },
            );
        }
        // 返回是否需要运行时初始化
        initialized && !has_init
    }
}

#[cfg(test)]
mod tests {
    /// `D824` 的形状账：TLS 那一圈一座、分岔一处、字节仍叫 🟢 `D822` 那座。
    #[test]
    fn d824_tls_placement_has_one_seat_and_one_branch() {
        let code_only: String = include_str!("static_locals.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("")
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            code_only.matches("fn register_static_tls(").count(),
            1,
            "D824: TLS 那一圈只许一座"
        );
        assert_eq!(
            code_only.matches("if info.is_thread_local {").count(),
            1,
            "D824: 分岔只许一处（`.data` 那一圈不许再问一次）"
        );
        let seat = &code_only[code_only.find("fn register_static_tls(").unwrap()..];
        let seat = &seat[..seat.find("\n    fn register_static_global(").unwrap_or(seat.len())];
        assert_eq!(
            seat.matches("d822_tdata_slot_bytes").count(),
            1,
            "D824: 字节仍叫 🟢 `D822` 那座，且只叫一处"
        );
        for banned in [
            "global_init_bytes",
            "gen_global_init_list",
            "emit_string_ptr_slot",
            "eval_const_expr",
        ] {
            assert!(
                !seat.contains(banned),
                "D824: 座里不许出现 {banned} —— 那是 🟢 `D822` 那座的活，抄第二份就会飘"
            );
        }
        assert_eq!(
            seat.matches("section: if initialized { 5 } else { 6 }").count(),
            1,
            "D824: 节归属（`.tdata`=5 / `.tbss`=6）只在这一格写死一次"
        );
        assert_eq!(seat.matches("is_tls: true").count(), 1, "D824: `is_tls` 只这一格为真");
        assert_eq!(
            code_only.matches("self.tdata_section.extend_from_slice").count(),
            1,
            "D824: 往 `.tdata` 铺字节只一处（`.data` 那一圈不许再铺一次 TLS 字节）"
        );
    }

    /// 事实产地在分析 pass：`StaticLocalInfo` 里只一格，写入点只一处。
    #[test]
    fn d824_fact_is_recorded_once_in_the_analysis_pass() {
        let pass: String = include_str!("../../../static_locals.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("")
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(pass.matches("pub is_thread_local: bool").count(), 1, "D824: 账里只一格");
        assert_eq!(
            pass.matches("is_thread_local: v.is_thread_local").count(),
            1,
            "D824: 事实只许一处产地"
        );
        // IR 那一圈不许再把这一格写死成 `false`
        let ir = include_str!("../../../ir.rs")
            .split("\n#[cfg(test)]")
            .next()
            .unwrap_or("");
        assert!(
            !ir.contains("is_tls: false,\n            is_static_local: true"),
            "D824: static local 的 `is_tls` 要读物，不许写死"
        );
    }
}
