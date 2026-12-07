// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::codegen::riscv64::codegen::{
    align_rodata, align_up_u64, value_type_size, Riscv64Codegen,
};
use crate::codegen::shared::elf::{self, ElfRela, ElfSym};
use crate::ir::{ExprLiteral, TypedExpr, ValueType};

impl Riscv64Codegen {
    /// `a0 = &<符号>`：函数地址（函数指示符求值、`&func`）以及不在
    /// locals/global_rodata 里的名字都走这里。
    ///
    /// - 同文件符号：`labels` 有绝对偏移，直接按 pc 相对差回填 `auipc+addi`；
    /// - 可重定位输出：`auipc` 挂 `PCREL_HI20`、`addi` 挂 `PCREL_LO12_I`；
    /// - 其余（单块 exec 镜像的外部符号）：占位, 由链接期填。
    pub(crate) fn load_symbol_addr_a0(&mut self, name: &str) {
        let pos = self.pos();
        if let Some(&target) = self.labels.get(name) {
            let (hi, lo) = crate::codegen::riscv64::encoding::auipc_addi(
                10,
                (target as i64 - pos as i64) as i32,
            );
            self.emit_word(hi);
            self.emit_word(lo);
        } else if self.relocatable {
            // psABI 强制: `PCREL_LO12_I` 的符号必须**指向配对的 auipc**（局部标签
            // `.Lhi<pos>`），不能直接指向目标符号。旧写法两条都用目标符号，链接器
            // 报 "dangerous relocation: %pcrel_lo missing matching %pcrel_hi"。
            let idx = self.ensure_sym(name);
            let addi = crate::codegen::riscv64::encoding::auipc_addi(10, 0).1;
            self.emit_literal_ref_reloc(idx, addi);
        } else {
            let (hi, lo) = crate::codegen::riscv64::encoding::auipc_addi(10, 0);
            self.emit_word(hi);
            self.emit_word(lo);
        }
    }

    /// 为 `.rodata` 里的字面量建一个局部符号（`.LC<off>`），返回符号下标。
    ///
    /// 可重定位输出不能再用"绝对偏移回填"（那套假设只对单块 exec 镜像成立），
    /// 必须让 `auipc`/取数指令各自带一条 PCREL 重定位，且符号 = 该字面量。
    pub(crate) fn ensure_literal_sym(&mut self, rodata_off: u64, size: u64) -> u32 {
        let key = format!(".LC{}", rodata_off);
        if let Some(&idx) = self.sym_index.get(&key) {
            return idx;
        }
        self.symbols.push(ElfSym {
            name: key.clone(),
            // 2 = .rodata（0=NULL, 1=.text, 2=.rodata），字面量必然让 .rodata 非空
            section: 2,
            value: rodata_off,
            size,
            bind: elf::STB_LOCAL,
            ty: elf::STT_OBJECT,
            visibility: elf::STV_DEFAULT,
        });
        let idx = self.symbols.len() as u32;
        self.sym_index.insert(key, idx);
        idx
    }

    /// 为 `.text` 内某个位置建局部标签符号（`.Lhi<pos>`），返回符号下标。
    /// psABI 要求 `PCREL_LO12_*` 的符号必须指向对应 `auipc` 的地址，
    /// 而不是最终目标；GNU ld 对此是硬校验（"%pcrel_lo missing matching %pcrel_hi"）。
    pub(crate) fn ensure_text_label_sym(&mut self, pos: u64) -> u32 {
        let key = format!(".Lhi{}", pos);
        if let Some(&idx) = self.sym_index.get(&key) {
            return idx;
        }
        self.symbols.push(ElfSym {
            name: key.clone(),
            section: 1, // .text
            value: pos,
            size: 0,
            bind: elf::STB_LOCAL,
            ty: elf::STT_NOTYPE,
            visibility: elf::STV_DEFAULT,
        });
        let idx = self.symbols.len() as u32;
        self.sym_index.insert(key, idx);
        idx
    }

    /// 字面量取址（可重定位）: `auipc a0, %pcrel_hi(.LC)` + `PCREL_LO12_I`。
    /// `second` 是第二条指令的编码（必须是 rd=10 的 `flw/fld/ld`）。
    ///
    /// LO12 的符号必须指向 auipc 本身（局部标签 `.Lhi<pos>`），否则链接器报
    /// "dangerous relocation: %pcrel_lo missing matching %pcrel_hi"。
    pub(crate) fn emit_literal_ref_reloc(&mut self, lit_sym: u32, second: u32) {
        let pos = self.pos();
        self.emit_auipc_a0(0);
        self.relocations.push(ElfRela {
            offset: pos,
            sym_index: lit_sym,
            rel_type: elf::R_RISCV_PCREL_HI20,
            addend: 0,
        });
        let hi_sym = self.ensure_text_label_sym(pos);
        let pos2 = self.pos();
        self.emit_word(second);
        self.relocations.push(ElfRela {
            offset: pos2,
            sym_index: hi_sym,
            rel_type: elf::R_RISCV_PCREL_LO12_I,
            addend: 0,
        });
    }

    /// 字符串字面量 → a0（其地址）。内容追加进 `.rodata` 并补 NUL。
    pub(crate) fn load_string_a0(&mut self, bytes: &[u8]) {
        let off = align_rodata(&mut self.rodata, 1);
        self.rodata.extend_from_slice(bytes);
        self.rodata.push(0);
        if self.relocatable {
            let sym = self.ensure_literal_sym(off, bytes.len() as u64 + 1);
            let addi = crate::codegen::riscv64::encoding::auipc_addi(10, 0).1;
            self.emit_literal_ref_reloc(sym, addi);
        } else {
            let addr = self.entry + align_up_u64(self.code.len() as u64, 8) + off;
            self.li_a0(addr as i32);
        }
    }

    /// 取全局符号/字符串字面量的**地址**（不是它的值）到 a0。
    ///
    /// 旧实现有两条错：可重定位时发的是 `ld a0,0(a0)`（取值，且 LO12 被塞进
    /// `.rela.rodata`），非重定位时符号没有对应 label，导致 `puts("hi")` 的
    /// 实参被算成 0。现在统一成 `auipc + addi`（地址），字面量挂 `.LC<off>`
    /// 局部符号、LO12 指向 auipc 本身。
    pub(crate) fn load_global_addr_a0(&mut self, name: &str) {
        // TLS 全局变量: 分发 TLS 访问序列 (获取 TLS 变量地址到 a0)
        if self.tls_globals.contains_key(name) {
            self.emit_tls_le_access(name);
            return;
        }
        if let Some(&off) = self.global_rodata.get(name) {
            // `.data`/`.bss` 里的对象不能借用 `.LC<off>` 那种"rodata 字面量"符号
            // （那条路径把节号写死成 2）。它们自己的符号已经带着正确的 st_shndx，
            // 直接按符号取址即可。
            let sec = self.global_sec.get(name).copied().unwrap_or(2);
            if sec != 2 {
                self.load_symbol_addr_a0(name);
                return;
            }
            let addi = crate::codegen::riscv64::encoding::auipc_addi(10, 0).1;
            if self.relocatable {
                let sym = self.ensure_literal_sym(off, 8);
                self.emit_literal_ref_reloc(sym, addi);
            } else {
                // 单块镜像: 直接按绝对地址装常量（原行为）
                let addr = self.entry + align_up_u64(self.code.len() as u64, 8) + off;
                self.li_a0(addr as i32);
            }
            return;
        }
        // 未在本 TU 定义的符号: 走通用符号取址
        self.load_symbol_addr_a0(name);
    }

    // 原子操作内建函数 (__atomic_* 系列)

    /// 获取指针参数所指元素的大小
    pub(crate) fn atomic_elem_size(&self, args: &[TypedExpr], idx: usize) -> usize {
        if idx >= args.len() {
            return 8;
        }
        match &args[idx].ty {
            ValueType::Pointer(inner) => value_type_size(inner),
            ValueType::Array(inner, _) => value_type_size(inner),
            _ => 8,
        }
    }

    /// 原子操作的元素是否为无符号整型 (min/max 选 amominu/amomin)。
    pub(crate) fn atomic_elem_unsigned(&self, args: &[TypedExpr], idx: usize) -> bool {
        if idx >= args.len() {
            return false;
        }
        match &args[idx].ty {
            ValueType::Pointer(inner) | ValueType::Array(inner, _) => {
                matches!(inner.as_ref(), ValueType::Integer { signed: false, .. })
            },
            _ => false,
        }
    }

    /// 尝试从 IR 表达式中提取原子内存序常量值.
    pub(crate) fn eval_mem_order(&self, arg: &TypedExpr) -> i32 {
        match &arg.literal {
            Some(ExprLiteral::Int(v)) => *v as i32,
            _ => 5, // default SEQ_CST for safety
        }
    }

    /// 原子内建函数 codegen: 返回 true 表示已处理
    /// 参数约定: args[0]=ptr (a0), args[1]=val (a0)
    /// 结果返回在 a0
    pub(crate) fn gen_atomic_builtin(&mut self, name: &str, args: &[TypedExpr]) -> bool {
        match name {
            "__atomic_load_n" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let ord = self.eval_mem_order(&args[1]);
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr (save)
                match ord {
                    0 => {}, // RELAXED: no fence
                    2 => {
                        // ACQUIRE: fence r, rw
                        self.emit_fence();
                    },
                    _ => {
                        // SEQ_CST/RELEASE: fence rw, rw
                        self.emit_fence();
                    },
                }
                // load from [a1] to a0
                self.emit_load_sz(10, 11, 0, sz);
                true
            },
            "__atomic_store_n" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let ord = self.eval_mem_order(&args[2]);
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                                  // a0 = val
                self.gen_expr(&args[1]);
                match ord {
                    0 => {}, // RELAXED: no fence
                    _ => {
                        // SEQ_CST/ACQUIRE/RELEASE: fence before store
                        self.emit_fence();
                    },
                }
                // store a0 to [a1]
                self.emit_store_sz(10, 11, 0, sz);
                true
            },
            "__atomic_exchange_n" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                                  // a0 = val
                self.gen_expr(&args[1]);
                self.mv_a_reg(2); // a2 = val
                                  // amoswap [a1], a2 -> a0 (old value)
                self.emit_amoswap(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_add" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                // fence rw, rw only for SEQ_CST before AMO
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                // amoadd [a1], a2 -> a0 (old value)
                self.emit_amoadd(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_sub" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                // negate a0 (a0 = -val)
                self.emit_neg(10, 10);
                self.mv_a_reg(2);
                // fence rw, rw only for SEQ_CST before AMO
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                // amoadd [a1], a2 -> a0 (old value, adding negative)
                self.emit_amoadd(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_and" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                // fence rw, rw only for SEQ_CST before AMO
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                // amoand [a1], a2 -> a0
                self.emit_amoand(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_or" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                // fence rw, rw only for SEQ_CST before AMO
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                // amoor [a1], a2 -> a0
                self.emit_amoor(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_xor" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                // fence rw, rw only for SEQ_CST before AMO
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                // amoxor [a1], a2 -> a0
                self.emit_amoxor(sz, 10, 12, 11);
                true
            },
            "__atomic_fetch_min" | "__atomic_fetch_max" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                let unsigned = self.atomic_elem_unsigned(args, 0);
                let is_max = name.ends_with("_max");
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                                  // a0 = val
                self.gen_expr(&args[1]);
                self.mv_a_reg(2); // a2 = val
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                match (is_max, unsigned) {
                    (true, true) => self.emit_amomaxu(sz, 10, 12, 11),
                    (true, false) => self.emit_amomax(sz, 10, 12, 11),
                    (false, true) => self.emit_amominu(sz, 10, 12, 11),
                    (false, false) => self.emit_amomin(sz, 10, 12, 11),
                }
                true
            },
            "__atomic_fetch_nand" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                self.gen_expr(&args[1]);
                self.mv_a_reg(2); // a2 = val
                let ord = self.eval_mem_order(&args[2]);
                if ord == 5 {
                    self.emit_fence();
                }
                let l_retry = self.fresh_label("atomic_nand");
                let l_done = self.fresh_label("atomic_nand_done");
                self.label(&l_retry);
                self.emit_lr(sz, 10, 11); // a0 = old
                self.emit_and(13, 10, 12); // a3 = old & val
                self.emit_xori(13, 13, -1); // a3 = ~(old & val)
                self.emit_sc(sz, 15, 13, 11);
                self.emit_bnez(15, &l_retry);
                self.label(&l_done);
                true
            },
            "__atomic_compare_exchange_n" => {
                // args: (ptr, expected, desired, weak, success_order, failure_order)
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                                  // a0 = *expected (dereference expected pointer)
                self.gen_expr(&args[1]);
                self.mv_a_reg(3); // a3 = expected_ptr
                                  // load *expected_ptr to a2
                self.emit_load_sz(12, 13, 0, sz); // a2 = *expected
                                                  // a0 = desired
                self.gen_expr(&args[2]);
                self.mv_a_reg(4); // a4 = desired
                                  // fence rw, rw only for SEQ_CST before LR/SC
                let sord = if args.len() > 4 {
                    self.eval_mem_order(&args[4])
                } else {
                    5
                };
                if sord == 5 {
                    self.emit_fence();
                }
                // LR/SC CAS loop
                let l_retry = self.fresh_label("atomic_cas");
                let l_fail = self.fresh_label("atomic_cas_fail");
                let l_done = self.fresh_label("atomic_cas_done");
                self.label(&l_retry);
                // lr.w/d a0, [a1] (load current value)
                self.emit_lr(sz, 10, 11);
                // bne a0, a2, fail (compare current with expected)
                self.emit_bne(10, 12, &l_fail);
                // sc.w/d a5, a4, [a1] (store desired)
                self.emit_sc(sz, 15, 14, 11);
                // bnez a5, retry (if store failed, retry)
                self.emit_bnez(15, &l_retry);
                // success: a0 = 1
                self.li_a0(1);
                self.j(&l_done);
                // failure: store current to *expected, a0 = 0
                self.label(&l_fail);
                self.emit_store_sz(10, 13, 0, sz); // *expected = current
                self.li_a0(0);
                self.label(&l_done);
                true
            },
            "__atomic_compare_exchange" => {
                // Non-_n variant: desired is also a pointer (must dereference)
                // args: (ptr, expected_ptr, desired_ptr, weak, succ_order, fail_order)
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                // a0 = ptr
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                                  // a0 = expected_ptr
                self.gen_expr(&args[1]);
                self.mv_a_reg(3); // a3 = expected_ptr
                                  // load *expected_ptr to a2
                self.emit_load_sz(12, 13, 0, sz); // a2 = *expected
                                                  // a0 = desired_ptr -> dereference to get desired
                self.gen_expr(&args[2]);
                self.mv_a_reg(5); // a5 = desired_ptr (reuse for temp)
                self.emit_load_sz(14, 15, 0, sz); // a4 = *desired_ptr
                                                  // fence only for SEQ_CST
                let sord = if args.len() > 4 {
                    self.eval_mem_order(&args[4])
                } else {
                    5
                };
                if sord == 5 {
                    self.emit_fence();
                }
                // LR/SC CAS loop
                let l_retry = self.fresh_label("atomic_cas");
                let l_fail = self.fresh_label("atomic_cas_fail");
                let l_done = self.fresh_label("atomic_cas_done");
                self.label(&l_retry);
                self.emit_lr(sz, 10, 11);
                self.emit_bne(10, 12, &l_fail);
                self.emit_sc(sz, 15, 14, 11);
                self.emit_bnez(15, &l_retry);
                self.li_a0(1);
                self.j(&l_done);
                self.label(&l_fail);
                self.emit_store_sz(10, 13, 0, sz); // *expected = current
                self.li_a0(0);
                self.label(&l_done);
                true
            },
            "__atomic_thread_fence" => {
                self.emit_fence();
                true
            },
            "__atomic_signal_fence" => {
                // Compiler barrier only, no hardware instruction
                true
            },
            "__atomic_test_and_set" => {
                // args: (ptr, mem_order)
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                self.li_reg(12, 1); // a2 = 1
                self.emit_amoswap(sz, 10, 12, 11); // a0 = old
                true
            },
            "__atomic_clear" => {
                // args: (ptr, mem_order)
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1); // a1 = ptr
                self.li_reg(12, 0); // a2 = 0
                let ord = self.eval_mem_order(&args[1]);
                if ord == 5 {
                    self.emit_fence();
                }
                self.emit_store_sz(10, 11, 0, sz);
                true
            },
            "__atomic_is_lock_free" => {
                self.li_a0(1);
                true
            },
            // __sync_* legacy atomic operations
            "__sync_fetch_and_add" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.emit_amoadd(sz, 10, 12, 11);
                true
            },
            "__sync_fetch_and_sub" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.emit_neg(10, 10);
                self.mv_a_reg(2);
                self.emit_amoadd(sz, 10, 12, 11);
                true
            },
            "__sync_fetch_and_or" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.emit_amoor(sz, 10, 12, 11);
                true
            },
            "__sync_fetch_and_and" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.emit_amoand(sz, 10, 12, 11);
                true
            },
            "__sync_fetch_and_xor" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.emit_amoxor(sz, 10, 12, 11);
                true
            },
            "__sync_fetch_and_nand" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_fn");
                let ld = self.fresh_label("sy_fn_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_and(13, 10, 12);
                self.emit_xori(13, 13, -1);
                self.emit_sc(sz, 15, 13, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_add_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_af");
                let ld = self.fresh_label("sy_af_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_add(10, 10, 12);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_sub_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_sf");
                let ld = self.fresh_label("sy_sf_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_sub(10, 10, 12);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_or_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_of");
                let ld = self.fresh_label("sy_of_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_or(10, 10, 12);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_and_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_anf");
                let ld = self.fresh_label("sy_anf_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_and(10, 10, 12);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_xor_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_xf");
                let ld = self.fresh_label("sy_xf_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_xor(10, 10, 12);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_nand_and_fetch" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                let lr = self.fresh_label("sy_nf");
                let ld = self.fresh_label("sy_nf_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_and(10, 10, 12);
                self.emit_xori(10, 10, -1);
                self.emit_sc(sz, 15, 10, 11);
                self.emit_bnez(15, &lr);
                self.label(&ld);
                true
            },
            "__sync_bool_compare_and_swap" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.gen_expr(&args[2]);
                self.mv_a_reg(3);
                let lr = self.fresh_label("sy_cas");
                let lf = self.fresh_label("sy_cas_f");
                let ld = self.fresh_label("sy_cas_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_bne(10, 12, &lf);
                self.emit_sc(sz, 15, 13, 11);
                self.emit_bnez(15, &lr);
                self.li_a0(1);
                self.j(&ld);
                self.label(&lf);
                self.li_a0(0);
                self.label(&ld);
                true
            },
            "__sync_val_compare_and_swap" => {
                if args.len() < 3 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.gen_expr(&args[2]);
                self.mv_a_reg(3);
                let lr = self.fresh_label("sy_casv");
                let lf = self.fresh_label("sy_casv_f");
                let ld = self.fresh_label("sy_casv_d");
                self.label(&lr);
                self.emit_lr(sz, 10, 11);
                self.emit_bne(10, 12, &lf);
                self.emit_sc(sz, 15, 13, 11);
                self.emit_bnez(15, &lr);
                self.j(&ld);
                self.label(&lf); // a0 = old value from lr
                self.label(&ld);
                true
            },
            "__sync_lock_test_and_set" => {
                if args.len() < 2 {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.gen_expr(&args[1]);
                self.mv_a_reg(2);
                self.emit_amoswap(sz, 10, 12, 11);
                true
            },
            "__sync_lock_release" => {
                if args.is_empty() {
                    return false;
                }
                let sz = self.atomic_elem_size(args, 0);
                self.gen_expr(&args[0]);
                self.mv_a_reg(1);
                self.li_reg(12, 0);
                self.emit_store_sz(10, 11, 0, sz);
                true
            },
            "__sync_synchronize" => {
                self.emit_fence();
                true
            },
            _ => false,
        }
    }
}
