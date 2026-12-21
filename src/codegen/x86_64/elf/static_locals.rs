// src/codegen/x86_64/elf/static_locals.rs
// Pre-register function-local statics into .data/.bss.

use crate::ast::{Expr, Type};
use crate::codegen::x86_64::mem::global::global_init_bytes;
use crate::codegen::x86_64::SlotSec;
use crate::codegen::x86_64::{Codegen, GlobalVar};

impl Codegen {
    pub fn pre_register_static_locals(&mut self) {
        // 收集需要注册的 static local 信息 (避免借用冲突)
        let infos: Vec<crate::static_locals::StaticLocalInfo> =
            self.static_local_map.iter_all().cloned().collect();
        for info in &infos {
            let needs_rt = self.register_static_global(info);
            if needs_rt {
                std::sync::Arc::make_mut(&mut self.static_local_map)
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
            .is_some_and(Self::init_contains_label_addr);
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
        std::sync::Arc::make_mut(&mut self.globals_raw).insert(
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
        // 含 `&&label` 的初始化式：**属主函数不是嵌套函数**时走编译期静态初始化
        // （data 节 + `pending_data_textlabel_rels`），否则旧行为（运行时初始化）。
        //
        // 为什么值得分这条岔路：computed-goto 解释器（Lua `luaV_execute` 的
        // `disptab`）此前只能运行时初始化 —— 函数**每次被调用**都把整张表重填一遍
        // （60 个 opcode = ~120 条 `lea+mov`）。fib(32) 约 7M 次调用 ≈ 8.4 亿条
        // 指令，实测占 dcc/gcc 性能差距的约四分之一。数据节 + 链接期重定位是 GCC
        // 做法（`.data.rel.ro`），零运行时代价。
        //
        // 嵌套函数属主一律退回旧路：它的初始化式可能引用**父函数**的标签，而预注册期
        // 没有 `local_labels` 事实，算不准命名空间（算错就是指向别的函数的跳转表）。
        // TLS 那一圈在上一行已经整条分走，下面这一圈只处理非 TLS 的 static local。
        let has_label_ref = info
            .init
            .as_ref()
            .is_some_and(Self::init_contains_label_addr);
        let label_owner_ok = has_label_ref
            && !self.nested_func_parent.contains_key(&info.owner_func)
            && !info.owner_func.is_empty();
        let use_data = if label_owner_ok {
            true // 由下面的初始化发射成败决定（失败则回退 BSS + 运行时初始化）
        } else if initialized && !has_label_ref {
            let init = info.init.as_ref().unwrap();
            // 花括号初始化表与字符串字面量都先按 DAT 试一次（真正的可行性由
            // `global_init_bytes` 在下面兜底）。
            if Self::static_brace_list(init).is_some() || matches!(init, Expr::String { .. }) {
                true // 尝试, 可能失败
            } else {
                let is_float = info.ty.is_real_float();
                global_init_bytes(init, sz, is_float, &info.ty).is_some()
            }
        } else {
            false // 无初始化式, 或含 &&label 但不能静态化 → 不进静态初始化
        };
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
        // 标签命名空间 + 静态局部跨引用解析：预注册期没有"当前函数"，
        // 但 static local 的初始化式可能引用同函数的其它静态局部
        // (如 `static struct B f3 = { b, ... };` 引用 `static char b[..]`)。
        // 属主函数名必须可见：`c_label_to_asm` 在 `current_func_name` 为空时读它，
        // `eval_const_expr` 也用它把引用的源名解析到 mangled 名
        // `.Lsl<N>.<func>.<name>` —— 否则引用裸名会在链接期 undefined。
        // 注意：只要当前在处理某 static local 的初始化，就设 owner，不限于含
        // &&label 的情况 (label_owner_ok 仅为 &&label 的编译期静态化判断服务)。
        let prev_owner = self.static_local_label_owner.take();
        self.static_local_label_owner = Some(info.owner_func.clone());
        let prev_self = self.static_local_init_self.take();
        self.static_local_init_self = Some((info.source_name.clone(), info.mangled_name.clone()));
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
                            self.pending_data_rodata_rels
                                .push((ref_off, str_off, SlotSec::Data));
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
                    // 花括号列表的三种写法 (`= {…}` / `= (T){…}` / 包裹它的聚合
                    // 类型转换) 与文件作用域全局共用同一份字节生成; 写法判据
                    // 单点在 [`Codegen::static_brace_list`], 本处与
                    // `eval_global_init` 都只问它, 不各自重写形态匹配。
                    e if Self::static_brace_list(e).is_some() => {
                        // 指针目标 + 聚合型字面量是退化取地址（C11 6.3.2.1p3，
                        // 判据见 `ptr_decay_literal`）：物化匿名对象 + 发重定位，
                        // 不能把内容当嵌套列表铺进指针槽。
                        if Self::ptr_decay_literal(&info.ty, e) {
                            let base = self.data_section.len() as u64;
                            let bytes = self.eval_const_expr(
                                e,
                                Some((base, SlotSec::Data)),
                                sz,
                                &info.ty,
                                false,
                            );
                            self.data_section.extend_from_slice(&bytes);
                            for _ in bytes.len()..sz {
                                self.data_section.push(0);
                            }
                            true
                        } else {
                            let inits = Self::static_brace_list(e).expect("guard 已证明");
                            let base = self.data_section.len() as u64;
                            if let Some(init_data) = self.gen_global_init_list(
                                &info.ty,
                                inits,
                                Some((base, SlotSec::Data)),
                                false,
                            ) {
                                self.data_section.extend_from_slice(&init_data);
                                for _ in init_data.len()..sz {
                                    self.data_section.push(0);
                                }
                                true
                            } else {
                                false
                            }
                        }
                    },
                    _ => {
                        let is_float = info.ty.is_real_float();
                        if let Some(bytes) = global_init_bytes(init, sz, is_float, &info.ty) {
                            self.data_section.extend_from_slice(&bytes);
                            true
                        } else if let Expr::LabelAddr { .. } = init {
                            // 标量 `static void *p = &&lab;`：走 eval_const_expr 的
                            // LabelAddr 分支（登记 pending_data_textlabel_rels）。
                            let base = self.data_section.len() as u64;
                            let bytes = self.eval_const_expr(
                                init,
                                Some((base, SlotSec::Data)),
                                sz,
                                &info.ty,
                                false,
                            );
                            self.data_section.extend_from_slice(&bytes);
                            for _ in bytes.len()..sz {
                                self.data_section.push(0);
                            }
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
        self.static_local_label_owner = prev_owner;
        self.static_local_init_self = prev_self;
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
            std::sync::Arc::make_mut(&mut self.globals_raw).insert(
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
            std::sync::Arc::make_mut(&mut self.globals_raw).insert(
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
        // 返回是否需要运行时初始化。
        // 0 字节对象（GCC 零长数组 `T x[] = { };`、空 flex 数组等）没有可写字节：
        // 静态化失败也无所谓，报「需要运行时初始化」只会让发射器把整个聚合先合成
        // 到帧里再写全局（`gen_static_local_init` 的合成复合字面量）—— 白占一个
        // 晚分配槽，预算又扫不到它（tree-ssa/ssa-dse-10 的
        // `static const struct encodedFiletime otherTimes[] = { };` 即此）。
        // 判据必须问 `info.ty.size()` 而不是 `sz`：上面为了段内布局把 0 抬成了
        // 1 字节（`.max(1)`），`sz` 在这里已经看不见零尺寸。
        let zero_sized = info.ty.size() == 0;
        initialized && !has_init && !zero_sized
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
        let seat = &seat[..seat
            .find("\n    fn register_static_global(")
            .unwrap_or(seat.len())];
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
            seat.matches("section: if initialized { 5 } else { 6 }")
                .count(),
            1,
            "D824: 节归属（`.tdata`=5 / `.tbss`=6）只在这一格写死一次"
        );
        assert_eq!(seat.matches("is_tls: true").count(), 1, "D824: `is_tls` 只这一格为真");
        assert_eq!(
            code_only
                .matches("self.tdata_section.extend_from_slice")
                .count(),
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
