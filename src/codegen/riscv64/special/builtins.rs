// RISC-V 64 backend - mechanically split from the monolithic
// implementation. Pure move: semantics preserved; only visibility and
// import paths were adjusted for the modular layout.
use crate::codegen::riscv64::codegen::Riscv64Codegen;
use crate::ir::{TypedExpr, ValueType};

impl Riscv64Codegen {
    /// fenv.h 内联实现 (C11 7.6): RISCV64 CSR 指令序列
    /// frm CSR (0x002): 舍入模式 [7:5]
    /// fflags CSR (0x001): 异常标志 [4:0]
    /// fcsr CSR (0x003): 完整浮点控制/状态寄存器
    pub(crate) fn gen_fenv_builtin(&mut self, name: &str, args: &[TypedExpr]) {
        match name {
            // fegetround(): FRRM a0; SRLI a0, a0, 5
            //
            // 编码一律按 CSR 地址现算: frm=0x002, fflags=0x001。
            // 旧常量把 CSR 号写成了 0xC01（那是**只读的 `time` CSR**），
            // 于是 `fesetround()` 编成 `csrw time, a0` —— 运行时直接 SIGILL。
            "fegetround" => {
                // csrr a0, frm = 0x00202573
                //
                // `frm` 是 3 bit 的 CSR，读回来的就是舍入模式本身，
                // **不需要**再 `srli 5`（那是读整个 `fcsr` 才需要的位移）。
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0x00202573));
            },
            // fesetround(mode): SLLI a0, a0, 5; CSRRW x0, frm, a0; li a0, 0
            "fesetround" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]); // a0 = mode
                                         // 只保留 3 位: frm 是 3 bit 字段，写入 >4 会让此后所有浮点
                                         // 指令触发非法指令异常。
                self.emit_andi(10, 10, 7);
                // csrw frm, a0 = 0x00251073
                //
                // CSR 写只取 rs1 的**低 3 位**（frm 是 3 bit 字段），
                // 所以不能再 `slli 5`（那是写整个 `fcsr` 的位布局）。
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0x00251073));
                self.li_a0(0); // 返回 0
            },
            // feclearexcept(excepts): CSRC x0, fflags, a0; li a0, 0
            "feclearexcept" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]); // a0 = excepts
                                         // ANDI a0, a0, 0x1F (保留 5 位)
                self.emit_andi(10, 10, 0x1F);
                // csrc fflags, a0 = 0x00153073
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0x00153073));
                self.li_a0(0);
            },
            // feraiseexcept(excepts): CSRS x0, fflags, a0; li a0, 0
            "feraiseexcept" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]);
                self.emit_andi(10, 10, 0x1F);
                // csrs fflags, a0 = 0x00152073
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0x00152073));
                self.li_a0(0);
            },
            // fetestexcept(excepts): CSRRS a0, fflags, x0; AND a0, a0, a1
            "fetestexcept" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]); // a0 = excepts
                self.emit_andi(10, 10, 0x1F);
                // MV a1, a0 (保存)
                self.mv_a1_a0();
                // csrr a0, fflags = 0x00102573
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0x00102573));
                // AND a0, a0, a1
                self.emit_and(10, 10, 11);
            },
            // fegetenv/fesetenv/feholdexcept/feupdateenv:
            // 简化实现: 保存/恢复 fcsr 到/从内存
            "fegetenv" | "feholdexcept" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]); // a0 = envp
                                         // CSRRS a1, fcsr, x0 (读取 fcsr)
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0xC03025F3)); // CSRRS a1, fcsr, x0
                                                                                       // SW a1, 0(a0) (存储到 [envp])
                self.emit_sw(11, 10, 0);
                if name == "feholdexcept" {
                    // CSRW fcsr, x0 (清除所有标志)
                    self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0xC0301073));
                }
                self.li_a0(0);
            },
            "fesetenv" | "feupdateenv" => {
                if args.is_empty() {
                    self.li_a0(0);
                    return;
                }
                self.gen_expr(&args[0]); // a0 = envp
                                         // LW a1, 0(a0) (从 [envp] 加载)
                self.emit_lw(11, 10, 0);
                // CSRRW x0, fcsr, a1 (写入 fcsr)
                self.emit_insn(&crate::codegen::riscv64::insn::Insn::raw(0xC0359073));
                self.li_a0(0);
            },
            _ => {
                self.li_a0(0);
            },
        }
    }

    // 初始化 RISC-V va_list 变量.
    // 简化: ap = 指向保存区的指针 (addi a0, sp, va_save_base_off).
    // va_list 现在是 24 字节结构体:
    //   { gp_offset(4B), fp_offset(4B), overflow_arg_area(8B), reg_save_area(8B) }
    pub(crate) fn gen_va_start(&mut self, ap_name: &str) {
        let ap_off = match self.locals.get(ap_name) {
            Some(&o) => o,
            None => return,
        };
        // gp_offset = 命名 GP 参数已占用的字节数 (+8 若本函数 sret 返回占 a0)。
        // RV64 psABI: 首个 __builtin_va_arg 从命名参数之后开始读寄存器保存区。
        let gp_start = self.va_named_gp * 8 + if self.sret_save_off >= 0 { 8 } else { 0 };
        let flt_start = self.va_named_flt * 8;
        self.li_reg(10, gp_start); // a0 = gp_offset
        self.emit_sw(10, 2, ap_off); // sw a0, ap_off(sp)
                                     // fp_offset = 命名 FP 参数已占用的字节数
        self.li_reg(10, flt_start); // a0 = fp_offset
        self.emit_sw(10, 2, ap_off + 4); // sw a0, ap_off+4(sp)
                                         // overflow_arg_area = sp + frame_bytes
        self.li_reg(10, self.frame_bytes);
        self.emit_add(10, 2, 10); // a0 = sp + frame_bytes
        self.emit_sd(10, 2, ap_off + 8); // sd a0, ap_off+8(sp)
                                         // reg_save_area = sp + va_save_base_off
        self.li_reg(10, self.va_save_base_off);
        self.emit_add(10, 2, 10); // a0 = sp + va_save_base_off
        self.emit_sd(10, 2, ap_off + 16); // sd a0, ap_off+16(sp)
    }

    // 读取下一个变参 (整数路径) 到 a0.
    // 从 va_list 结构体读取 gp_offset, 判断寄存器保存区还是溢出区.
    pub(crate) fn gen_va_arg_int(&mut self, ap_name: &str) {
        let ap_off = match self.locals.get(ap_name) {
            Some(&o) => o,
            None => return,
        };
        // a5 = va_list 地址
        self.emit_addi(15, 2, ap_off); // addi a5, sp, ap_off
                                       // a0 = gp_offset (从 va_list[0])
        self.emit_lw(10, 15, 0); // lw a0, 0(a5)
                                 // 比较: a6 = 48
        self.li_reg(11, 64); // a1 = 64 (8 个 GP 槽)
        let overflow = self.fresh_label("va_int_of");
        let done = self.fresh_label("va_int_done");
        // bge a0, a1, overflow
        self.emit_bge_label(10, 11, &overflow);
        // 寄存器保存区路径
        // a1 = reg_save_area (从 va_list[16])
        self.emit_ld(11, 15, 16); // ld a1, 16(a5)
                                  // a0 = a1 + a0 (reg_save_area + gp_offset)
        self.emit_add(10, 11, 10);
        // a0 = [a0] (加载参数值)
        self.emit_ld(10, 10, 0); // ld a0, 0(a0)
                                 // gp_offset += 8
        self.emit_lw(11, 15, 0); // a1 = 旧 gp_offset
        self.emit_addi(11, 11, 8); // a1 += 8
        self.emit_sw(11, 15, 0); // sw a1, 0(a5)
        self.j(&done);
        // 溢出区路径
        self.label(&overflow);
        // a1 = overflow_arg_area (从 va_list[8])
        self.emit_ld(11, 15, 8); // ld a1, 8(a5)
                                 // a0 = [a1]
        self.emit_ld(10, 11, 0); // ld a0, 0(a1)
                                 // a1 += 8
        self.emit_addi(11, 11, 8);
        // 写回 overflow_arg_area
        self.emit_sd(11, 15, 8); // sd a1, 8(a5)
        self.label(&done);
    }

    // 读取下一个变参 (浮点路径) 到 fa0.
    //
    // psABI: 变参调用里的**匿名**浮点实参走整数寄存器（gcc 实测
    // `printf("%f", 2.5)` → `ld a1,.LC0`），因此 va_arg(double) 必须从
    // **GP 保存区**按 gp_offset 取 8 字节位型，而不是 FP 保存区。
    // 旧实现读 fa0..fa7 槽，永远读到未写入的垃圾。
    pub(crate) fn gen_va_arg_float(&mut self, ap_name: &str) {
        let ap_off = match self.locals.get(ap_name) {
            Some(&o) => o,
            None => return,
        };
        // a5 = va_list 地址
        self.emit_addi(15, 2, ap_off);
        // a0 = gp_offset
        self.emit_lw(10, 15, 0);
        self.li_reg(11, 64); // a1 = 64 (8 个 GP 槽)
        let overflow = self.fresh_label("va_flt_of");
        let done = self.fresh_label("va_flt_done");
        self.emit_bge_label(10, 11, &overflow);
        // 寄存器保存区路径: a0 = reg_save_area + gp_offset
        self.emit_ld(11, 15, 16);
        self.emit_add(10, 11, 10);
        self.emit_ld(10, 10, 0); // a0 = 位型
        self.emit_fmv_d_x(10, 10); // fa0 = a0
                                   // gp_offset += 8
        self.emit_lw(11, 15, 0);
        self.emit_addi(11, 11, 8);
        self.emit_sw(11, 15, 0);
        self.j(&done);
        // 溢出区路径
        self.label(&overflow);
        self.emit_ld(11, 15, 8);
        self.emit_fld(10, 11, 0);
        self.emit_addi(11, 11, 8);
        self.emit_sd(11, 15, 8);
        self.label(&done);
    }

    /// 聚合类型 va_arg: `va_arg(ap, struct S)`。
    ///
    /// dcc 的聚合实参一律**按引用**传（caller 压的是对象指针，见 `gen_call`
    /// 的 `is_aggregate` 分支），因此这里和整数路径完全同构：从 GP 保存区 /
    /// 溢出区取一个 8 字节槽，那 8 字节**就是对象地址**，直接作为 a0 返回，
    /// 由调用方（局部初始化 / 赋值）负责从该地址拷 size 字节。
    ///
    /// 旧实现按"按值摊在 GP 槽里"逐块复制，与 caller 的按引用约定不一致，
    /// `va_arg(ap, struct S)` 会读到指针本身而不是对象。
    pub(crate) fn gen_va_arg_struct(&mut self, ap_name: &str, _arg_ty: &ValueType) {
        self.gen_va_arg_int(ap_name);
    }
}
