// src/codegen/x86_16/tests.rs —— 黄金字节与数据模型断言（方案 §6.3 / §2.1）。

use super::insn::*;
use super::Codegen;
use crate::cli::{Abi, Arch, Os, TargetTriple};
use crate::diagnostics::Severity;
use crate::target::{with_data_model, DataModel, Target};

fn triple16() -> TargetTriple {
    TargetTriple {
        arch: Arch::X86_64,
        vendor: "unknown".into(),
        os: Os::Linux,
        abi: Abi::Gnu,
        x86_bits: 16,
    }
}

fn codegen() -> Codegen {
    let target = Target::resolve(&triple16());
    assert!(target.code16, "x86_bits=16 必须选择 code16");
    Codegen::new(target, true, "golden.c".to_string())
}

fn parse_i386(src: &str) -> crate::ast::Program {
    with_data_model(DataModel::I386, || {
        let (prog, diags) = crate::parser::parse(src.as_bytes(), "test.c");
        // `_Static_assert` 失败在前端是 W0010 警告；布局测试必须把它也当成失败。
        assert!(diags.is_empty(), "{:?}", diags);
        prog
    })
}

fn compile_src(src: &str) -> Codegen {
    let prog = parse_i386(src);
    with_data_model(DataModel::I386, || {
        let mut cg = codegen();
        cg.compile_program(&prog);
        assert!(
            cg.diagnostics
                .iter()
                .all(|d| !matches!(d.sev, Severity::Error)),
            "{:?}",
            cg.diagnostics
        );
        cg
    })
}

fn golden(expected: &[u8], f: impl FnOnce(&mut Codegen)) {
    let mut cg = codegen();
    f(&mut cg);
    assert_eq!(cg.code, expected);
}

#[test]
fn push_ebp_is_66_55() {
    let mut cg = codegen();
    cg.push32(EBP);
    assert_eq!(cg.code, vec![0x66, 0x55]);
}

#[test]
fn mov_esp_ebp_is_66_89_e5() {
    let mut cg = codegen();
    cg.mov_esp_ebp();
    assert_eq!(cg.code, vec![0x66, 0x89, 0xe5]);
}

#[test]
fn ret_is_66_c3() {
    let mut cg = codegen();
    cg.ret();
    assert_eq!(cg.code, vec![0x66, 0xc3]);
}

#[test]
fn prologue_epilogue_golden_bytes() {
    let mut cg = codegen();
    cg.push32(EBP); // 66 55
    cg.mov_esp_ebp(); // 66 89 e5
    cg.sub_esp_imm(0x2c); // 66 83 ec 2c（imm8 可达时用 83 形态，省 3 字节）
    cg.leave(); // 66 c9
    cg.ret(); // 66 c3
    assert_eq!(
        cg.code,
        vec![0x66, 0x55, 0x66, 0x89, 0xe5, 0x66, 0x83, 0xec, 0x2c, 0x66, 0xc9, 0x66, 0xc3,]
    );
}

#[test]
fn movl_imm32_is_66_b8() {
    let mut cg = codegen();
    cg.mov_r32_imm(EAX, 42);
    assert_eq!(
        cg.code,
        vec![0x66, 0xb8, 0x2a, 0x00, 0x00, 0x00],
        "movl $42,%eax 必须是 66 B8 imm32"
    );
}

#[test]
fn addl_edx_eax_is_66_01_d0() {
    let mut cg = codegen();
    cg.add_rr(EAX, EDX);
    assert_eq!(cg.code, vec![0x66, 0x01, 0xd0]);
}

#[test]
fn local_store_prefers_a16_when_disp_fits() {
    // movl %eax, -28(%ebp)：EBP 基址 + 16 位可达位移可以用 A16（`[bp+disp8]`），
    // 省掉 0x67 前缀 → 66 89 46 e4（裸 A32 形态是 67 66 89 45 e4）。
    let mut cg = codegen();
    cg.mov_mem_r32(EBP, -28, EAX);
    assert_eq!(cg.code, vec![0x66, 0x89, 0x46, 0xe4]);
}

#[test]
fn no_rex_prefix_is_ever_emitted() {
    // 16 位下 0x40–0x4F 是 INC/DEC，不是 REX。编码器整体没有 REX 通道：
    // 这里用一段混合 16/32 位操作/寻址的完整序列锁定字节。序列中出现的
    // 0x45/0x55/0x4? 都是 ModRM 字节（mov [ebp+disp8]）而不是前缀。
    let mut cg = codegen();
    cg.push32(EBP);
    cg.mov_esp_ebp();
    cg.sub_esp_imm(8);
    cg.mov_r32_imm(EAX, 1);
    cg.add_rr(EAX, ECX);
    cg.mov_mem_r32(EBP, -8, EAX);
    cg.mov_r32_mem(EDX, EBP, -8);
    cg.leave();
    cg.ret();
    assert_eq!(
        cg.code,
        vec![
            0x66, 0x55, // push %ebp
            0x66, 0x89, 0xe5, // mov %esp,%ebp
            0x66, 0x83, 0xec, 0x08, // sub $8,%esp（imm8 形态）
            0x66, 0xb8, 0x01, 0x00, 0x00, 0x00, // mov $1,%eax
            0x66, 0x01, 0xc8, // add %ecx,%eax
            0x66, 0x89, 0x46, 0xf8, // mov %eax,-8(%ebp)（A16：46 = ModRM）
            0x66, 0x8b, 0x56, 0xf8, // mov -8(%ebp),%edx（A16：56 = ModRM）
            0x66, 0xc9, // leave
            0x66, 0xc3, // retl
        ]
    );
}

#[test]
fn i386_data_model_layout() {
    use crate::ast::Type;
    crate::target::with_data_model(DataModel::I386, || {
        assert_eq!(Type::Ptr(Box::new(Type::Int.into())).size(), 4);
        assert_eq!(Type::Long.size(), 4);
        assert_eq!(Type::ULong.size(), 4);
        assert_eq!(Type::LongLong.size(), 8);
        assert_eq!(Type::LongLong.align(), 4);
        assert_eq!(Type::Double.size(), 8);
        assert_eq!(Type::Double.align(), 4);
        assert_eq!(Type::LongDouble.size(), 12);
        assert_eq!(Type::LongDouble.align(), 4);
    });
    // 守卫退出后必须回到 LP64。
    assert_eq!(crate::ast::Type::Long.size(), 8);
}

// ===== §2.1 典型形态 + 编码器黄金字节 =====

#[test]
fn call_rel32_golden() {
    let mut cg = codegen();
    let sym = cg.symbol("target", crate::codegen::shared::elf::STT_FUNC);
    cg.call_sym(sym);
    assert_eq!(cg.code, vec![0x66, 0xe8, 0xfc, 0xff, 0xff, 0xff]);
    assert_eq!(cg.relocations.len(), 1);
    assert_eq!(cg.relocations[0].rel_type, crate::codegen::shared::elf::R_386_PC32);
    assert_eq!(cg.relocations[0].offset, 2);
}

#[test]
fn movsbl_mem_golden() {
    golden(&[0x67, 0x66, 0x0f, 0xbe, 0x10], |cg| {
        cg.movsbl_mem(EDX, EAX, 0);
    });
}

#[test]
fn setne_al_golden() {
    golden(&[0x0f, 0x95, 0xc0], |cg| cg.setcc_al(5));
}

#[test]
fn sixteen_bit_forms_have_no_0x66() {
    // movw %ax,-2(%ebp)：16 位操作数本来就不带 0x66，A16 可达时也不带 0x67
    golden(&[0x89, 0x46, 0xfe], |cg| {
        cg.mov_mem_r16(EBP, -2, EAX);
    });
}

#[test]
fn cr0_moves_golden() {
    golden(&[0x0f, 0x20, 0xc2], |cg| cg.mov_r32_from_cr(0, EDX));
    golden(&[0x0f, 0x22, 0xc0], |cg| cg.mov_cr_from_r32(0, EAX));
}

#[test]
fn system_insns_golden() {
    golden(&[0xdb, 0xe3], |cg| cg.fninit());
    golden(&[0x67, 0xdd, 0x3b], |cg| cg.fnstsw_m16(EBX, 0));
    golden(&[0x67, 0xd9, 0x3b], |cg| cg.fnstcw_m16(EBX, 0));
    golden(&[0x0f, 0x32], |cg| cg.rdmsr());
    golden(&[0x0f, 0x30], |cg| cg.wrmsr());
    golden(&[0x0f, 0xa2], |cg| cg.cpuid());
    golden(&[0x66, 0x9c], |cg| cg.pushfl());
    golden(&[0x66, 0x9d], |cg| cg.popfl());
}

#[test]
fn descriptor_and_far_call_golden() {
    golden(&[0x67, 0x66, 0x0f, 0x01, 0x13], |cg| cg.lgdt_m(EBX, 0));
    golden(&[0x67, 0x66, 0x0f, 0x01, 0x1b], |cg| cg.lidt_m(EBX, 0));
    golden(&[0x67, 0xff, 0x1b], |cg| cg.lcall_m(EBX, 0));
}

#[test]
fn bit_and_string_insns_golden() {
    golden(&[0x67, 0x66, 0x0f, 0xba, 0x23, 0x05], |cg| {
        cg.bt_imm_mem(EBX, 0, 5);
    });
    golden(&[0x67, 0x66, 0x0f, 0xba, 0x2b, 0x05], |cg| {
        cg.bts_imm_mem(EBX, 0, 5);
    });
    golden(&[0x67, 0x66, 0x0f, 0xa3, 0x13], |cg| {
        cg.bt_r_mem(EBX, 0, EDX);
    });
    golden(&[0xf3, 0xa6], |cg| cg.repe_cmpsb());
    golden(&[0x66, 0xf3, 0xab], |cg| cg.rep_stosl());
    golden(&[0xab], |cg| cg.stosw());
    golden(&[0x06], |cg| cg.pushw_es());
    golden(&[0x07], |cg| cg.popw_es());
    golden(&[0xd1, 0xe9], |cg| cg.shr_r16_1(ECX));
    golden(&[0x73, 0x01], |cg| cg.jcc_short(3, 1));
}

#[test]
fn wide_arith_insns_golden() {
    golden(&[0x66, 0x11, 0xda], |cg| cg.adc_rr(EDX, EBX));
    golden(&[0x66, 0x19, 0xd3], |cg| cg.sbb_rr(EBX, EDX));
    golden(&[0x66, 0x0f, 0xa5, 0xc2], |cg| cg.shld_cl(EDX, EAX));
    golden(&[0x66, 0x0f, 0xad, 0xd0], |cg| cg.shrd_cl(EAX, EDX));
    golden(&[0x66, 0xc1, 0xfb, 0x1f], |cg| cg.shift_imm(EBX, 7, 31));
    golden(&[0x66, 0xf7, 0xe1], |cg| cg.mul_r(ECX));
    golden(&[0x67, 0x66, 0xf7, 0x34, 0x24], |cg| cg.div_mem32(ESP, 0));
    golden(&[0x67, 0x66, 0xf7, 0x64, 0x24, 0x0c], |cg| {
        cg.mul_mem32(ESP, 12);
    });
}

#[test]
fn local_imm_store_golden() {
    // movl $0x11223344,-4(%ebp) → 66 c7 /0 + ModRM 46（A16）+ disp8 + imm32
    golden(&[0x66, 0xc7, 0x46, 0xfc, 0x44, 0x33, 0x22, 0x11], |cg| {
        cg.mov_mem_imm32(EBP, -4, 0x1122_3344)
    });
}

#[test]
fn inc_never_uses_low_opcode_byte() {
    // 16 位下 0x40+r 是 INC，不是 REX；本后端只用 FF /0。
    golden(&[0x66, 0xff, 0xc0], |cg| cg.inc_r(EAX));
    golden(&[0x66, 0xff, 0xc8], |cg| cg.dec_r(EAX));
}

// ===== ABI：regparm(3) 的 intcall 调用形态 =====

#[test]
fn intcall_call_site_uses_al_dx_cx_and_pc32() {
    let cg = compile_src(
        "void intcall(unsigned char, void *, void *);\n\
         void probe(unsigned char n, void *ireg, void *oreg) { intcall(n, ireg, oreg); }\n",
    );
    // 序言 / 尾声（retl）
    assert!(cg.code.starts_with(&[0x66, 0x55, 0x66, 0x89, 0xe5]));
    assert!(cg.code.ends_with(&[0x66, 0xc9, 0x66, 0xc3]));
    // calll rel32，加数 -4
    let needle = [0x66, 0xe8, 0xfc, 0xff, 0xff, 0xff];
    let pos = cg
        .code
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap_or_else(|| panic!("call rel32 must be 66 E8 fc ff ff ff, code={:02x?}", cg.code));
    // call 前三个实参按 regparm(3) 依次进 eax/edx/ecx（AL/DX/CX 正是 bioscall.S 的契约）。
    // 当前形态是「序言把入参落到帧槽 → 调用前再从帧槽装回寄存器」，
    // u8 参数走 movzbl 零扩展（movzbl -8(%ebp),%eax = 66 0f b6 46 f8）。
    for (w, what) in [
        (&[0x66u8, 0x0f, 0xb6, 0x46, 0xf8][..], "AL"),
        (&[0x66, 0x8b, 0x56, 0xf4][..], "DX"),
        (&[0x66, 0x8b, 0x4e, 0xf0][..], "CX"),
    ] {
        assert!(
            cg.code[..pos].windows(w.len()).any(|x| x == w),
            "regparm arg {} 装入缺失（call 前），code={:02x?}",
            what,
            cg.code
        );
    }
    let rel = cg
        .relocations
        .iter()
        .find(|r| r.rel_type == crate::codegen::shared::elf::R_386_PC32)
        .expect("call 必须产生 R_386_PC32");
    assert_eq!(
        &cg.code[rel.offset as usize..rel.offset as usize + 4],
        &0xffff_fffcu32.to_le_bytes()
    );
    let target = &cg.symbols[rel.sym_index as usize - 1];
    assert_eq!(target.name, "intcall");
}

#[test]
fn register_asm_esp_variable_reads_sp() {
    let cg = compile_src(
        "register unsigned long current_stack_pointer asm(\"esp\");\n\
         unsigned long f(void) { return current_stack_pointer; }\n",
    );
    // movl %esp,%eax
    let mv = [0x66, 0x89, 0xe0];
    assert!(
        cg.code.windows(mv.len()).any(|w| w == mv),
        "register asm(\"esp\") must read ESP, code={:02x?}",
        cg.code
    );
}

#[test]
fn variadic_function_takes_params_from_stack() {
    let cg = compile_src(
        "typedef __builtin_va_list va_list;\n\
         int sum(int first, ...) {\n\
            va_list ap; __builtin_va_start(ap, first);\n\
            return first + __builtin_va_arg(ap, int);\n\
         }\n",
    );
    // 变参函数：命名参数也从 ebp+8 起读，而不是 regparm 的 eax/edx/ecx。
    // EBP 基址 + disp8 走 A16，所以 ModRM 是 46（`[bp+disp8]`），不带 0x67。
    let load_stack = [0x66, 0x8b, 0x46, 0x08];
    assert!(
        cg.code.windows(load_stack.len()).any(|w| w == load_stack),
        "variadic params must come from 8(%ebp), code={:02x?}",
        cg.code
    );
}

// ===== 布局 hard asserts（i386 psABI） =====

#[test]
fn i386_layout_static_asserts() {
    // 直接用前端的 `_Static_assert` 钉死 i386 布局（与内核 boot 语料同形）。
    let _ = parse_i386(
        "typedef unsigned int u32;\n\
         typedef unsigned short u16;\n\
         typedef unsigned char u8;\n\
         struct biosregs { union {\n\
            struct { u32 edi, esi, ebp, _esp, ebx, edx, ecx, eax, _fsgs, _dses, eflags; };\n\
            struct { u16 di,hdi,si,hsi,bp,hbp,_sp,_hsp,bx,hbx,dx,hdx,cx,hcx,ax,hax,gs,fs,es,ds,flags,hflags; };\n\
            struct { u8 b[44]; };\n\
         }; };\n\
         _Static_assert(sizeof(void *) == 4, \"ptr\");\n\
         _Static_assert(sizeof(long) == 4, \"long\");\n\
         _Static_assert(sizeof(long long) == 8, \"llong\");\n\
         _Static_assert(sizeof(long long) % 4 == 0, \"llong align\");\n\
         _Static_assert(sizeof(struct biosregs) == 44, \"biosregs\");\n\
         _Static_assert(__builtin_offsetof(struct biosregs, eax) == 28, \"biosregs.eax\");\n",
    );
}

#[test]
fn i386_va_list_is_four_bytes() {
    let cg = compile_src(
        "typedef __builtin_va_list va_list;\n\
         int f(int a, ...) { va_list ap; __builtin_va_start(ap, a);\n\
            return __builtin_va_arg(ap, int); }\n",
    );
    // 帧里只给 va_list 留 4 字节（不是 SysV 的 24 字节结构体）。
    // 序言 sub 立即数 ≥ 8（返回地址槽不在帧内；4 字节 ebx 槽 + 4 字节 va_list）。
    // 立即数形态两种都认：帧 ≤127 时编码器用 `66 83 ec imm8`，否则 `66 81 ec imm32`。
    let (pos, n) = if let Some(p) = cg.code.windows(3).position(|w| w == [0x66, 0x83, 0xec]) {
        (p, cg.code[p + 3] as u32)
    } else if let Some(p) = cg.code.windows(3).position(|w| w == [0x66, 0x81, 0xec]) {
        (
            p,
            u32::from_le_bytes([
                cg.code[p + 3],
                cg.code[p + 4],
                cg.code[p + 5],
                cg.code[p + 6],
            ]),
        )
    } else {
        panic!("prologue must sub esp, code={:02x?}", cg.code);
    };
    let _ = pos;
    assert!(n <= 16, "va_list 局部量必须是 4 字节，frame={}", n);
}

// ===== 全局/静态初始化与自定义节 =====

#[test]
fn globals_land_in_expected_sections_with_relocations() {
    let cg = compile_src(
        "int f(void);\n\
         int x = 1;\n\
         int zero;\n\
         int *p = &x;\n\
         const char *s = \"hi\";\n\
         int (*fp)(void) = f;\n",
    );
    let sym = |n: &str| {
        let i = *cg.sym_index.get(n).expect(n) as usize - 1;
        cg.symbols[i].clone()
    };
    assert_eq!(sym("x").section, super::SEC_DATA);
    assert_eq!(sym("zero").section, super::SEC_BSS);
    assert_eq!(sym("zero").size, 4);
    assert_eq!(sym("p").section, super::SEC_DATA);
    assert_eq!(sym("s").section, super::SEC_DATA);
    // `int *p = &x;` / `const char *s = "hi";` / 函数指针 → 三条 R_386_32
    let r32 = cg
        .data_relocations
        .iter()
        .filter(|r| r.rel_type == crate::codegen::shared::elf::R_386_32)
        .count();
    assert_eq!(r32, 3, "data relocs: {:?}", cg.data_relocations);
}

#[test]
fn custom_sections_get_their_own_section_and_relocs() {
    let cg = compile_src(
        "int f(void) __attribute__((section(\".inittext\")));\n\
         int f(void) __attribute__((section(\".inittext\"))) { return 7; }\n\
         struct s { int x; int (*fp)(void); };\n\
         static struct s g __attribute__((section(\".videocards\"), used)) = { 1, f };\n",
    );
    let init_id = *cg.section_ids.get(".inittext").expect(".inittext");
    let vc_id = *cg.section_ids.get(".videocards").expect(".videocards");
    assert!(init_id >= super::SEC_CUSTOM_BASE);
    assert!(vc_id >= super::SEC_CUSTOM_BASE);
    let fi = *cg.sym_index.get("f").unwrap() as usize - 1;
    assert_eq!(cg.symbols[fi].section, init_id);
    assert!(!cg.extra_sections[(vc_id - super::SEC_CUSTOM_BASE) as usize]
        .relocs
        .is_empty());
}

#[test]
fn unsupported_asm_is_a_hard_error() {
    let prog = parse_i386("void f(void) { __asm__ volatile(\"ud2\"); }\n");
    let cg = with_data_model(DataModel::I386, || {
        let mut cg = codegen();
        cg.compile_program(&prog);
        cg
    });
    assert!(
        cg.diagnostics.iter().any(|d| d.code == "E0361"),
        "unknown mnemonic must be E0361, got {:?}",
        cg.diagnostics
    );
}

// ===== W52：boot 内联 asm 清单的逐条黄金字节 =====

fn assert_window(cg: &Codegen, w: &[u8]) {
    assert!(
        cg.code.windows(w.len()).any(|x| x == w),
        "missing window {:02x?} in code {:02x?}",
        w,
        cg.code
    );
}

#[test]
fn empty_asm_template_compiles() {
    // asm/asm.h::absolute_pointer：`asm("" : "=r"(p) : "0"(p))`。
    // 模板为空，编码器不应发任何指令，也不应报 E0361。
    // 注意：函数不能是 static——static 且未被引用时会被整体丢弃，代码为空就
    // 不再能证明「空模板编译通过」。
    let cg = compile_src(
        r#"void *abs_ptr(unsigned long a) {
             void *p;
             __asm__("" : "=r"(p) : "0"((void *)a));
             return p;
           }"#,
    );
    assert!(!cg.code.is_empty());
}

#[test]
fn boot_asm_pause_golden() {
    let cg = compile_src("void f(void) { __asm__ volatile(\"pause\"); }");
    assert_window(&cg, &[0xf3, 0x90]);
}

#[test]
fn boot_asm_seg_register_moves_golden() {
    let cg = compile_src(
        r#"unsigned short ds_read(void) { unsigned short s; __asm__("movw %%ds,%0" : "=rm"(s)); return s; }
           void fs_set(unsigned short s) { __asm__ volatile("movw %0,%%fs" : : "rm"(s)); }
           unsigned short fs_read(void) { unsigned short s; __asm__ volatile("movw %%fs,%0" : "=rm"(s)); return s; }
           void gs_set(unsigned short s) { __asm__ volatile("movw %0,%%gs" : : "rm"(s)); }
           unsigned short gs_read(void) { unsigned short s; __asm__ volatile("movw %%gs,%0" : "=rm"(s)); return s; }"#,
    );
    assert_window(&cg, &[0x8c, 0xd8]); // mov %ds,%ax
    assert_window(&cg, &[0x8e, 0xe0]); // mov %ax,%fs
    assert_window(&cg, &[0x8c, 0xe0]); // mov %fs,%ax
    assert_window(&cg, &[0x8e, 0xe8]); // mov %ax,%gs
    assert_window(&cg, &[0x8c, 0xe8]); // mov %gs,%ax
}

#[test]
fn boot_asm_fs_gs_byte_moves_use_segment_prefix() {
    let cg = compile_src(
        r#"unsigned char rdfs8(unsigned int a) { unsigned char *p=(unsigned char *)a; unsigned char v; __asm__ volatile("movb %%fs:%1,%0" : "=q"(v) : "m"(*p)); return v; }
           unsigned short rdfs16(unsigned int a) { unsigned short *p=(unsigned short *)a; unsigned short v; __asm__ volatile("movw %%fs:%1,%0" : "=r"(v) : "m"(*p)); return v; }
           unsigned int rdfs32(unsigned int a) { unsigned int *p=(unsigned int *)a; unsigned int v; __asm__ volatile("movl %%fs:%1,%0" : "=r"(v) : "m"(*p)); return v; }
           void wrfs8(unsigned char v, unsigned int a) { unsigned char *p=(unsigned char *)a; __asm__ volatile("movb %1,%%fs:%0" : "+m"(*p) : "qi"(v)); }
           void wrfs16(unsigned short v, unsigned int a) { unsigned short *p=(unsigned short *)a; __asm__ volatile("movw %1,%%fs:%0" : "+m"(*p) : "ri"(v)); }
           void wrfs32(unsigned int v, unsigned int a) { unsigned int *p=(unsigned int *)a; __asm__ volatile("movl %1,%%fs:%0" : "+m"(*p) : "ri"(v)); }
           unsigned char rdgs8(unsigned int a) { unsigned char *p=(unsigned char *)a; unsigned char v; __asm__ volatile("movb %%gs:%1,%0" : "=q"(v) : "m"(*p)); return v; }
           unsigned short rdgs16(unsigned int a) { unsigned short *p=(unsigned short *)a; unsigned short v; __asm__ volatile("movw %%gs:%1,%0" : "=r"(v) : "m"(*p)); return v; }
           unsigned int rdgs32(unsigned int a) { unsigned int *p=(unsigned int *)a; unsigned int v; __asm__ volatile("movl %%gs:%1,%0" : "=r"(v) : "m"(*p)); return v; }
           void wrgs8(unsigned char v, unsigned int a) { unsigned char *p=(unsigned char *)a; __asm__ volatile("movb %1,%%gs:%0" : "+m"(*p) : "qi"(v)); }
           void wrgs16(unsigned short v, unsigned int a) { unsigned short *p=(unsigned short *)a; __asm__ volatile("movw %1,%%gs:%0" : "+m"(*p) : "ri"(v)); }
           void wrgs32(unsigned int v, unsigned int a) { unsigned int *p=(unsigned int *)a; __asm__ volatile("movl %1,%%gs:%0" : "+m"(*p) : "ri"(v)); }"#,
    );
    for w in [
        &[0x64u8, 0x67, 0x8a][..],
        &[0x64, 0x67, 0x8b],
        &[0x64, 0x67, 0x66, 0x8b],
        &[0x64, 0x67, 0x88],
        &[0x64, 0x67, 0x89],
        &[0x64, 0x67, 0x66, 0x89],
        &[0x65, 0x67, 0x8a],
        &[0x65, 0x67, 0x8b],
        &[0x65, 0x67, 0x66, 0x8b],
        &[0x65, 0x67, 0x88],
        &[0x65, 0x67, 0x89],
        &[0x65, 0x67, 0x66, 0x89],
    ] {
        assert_window(&cg, w);
    }
}

#[test]
fn boot_asm_repe_cmpsb_golden() {
    let cg = compile_src(
        r#"int memcmp2(const void *s1, const void *s2, unsigned len) {
             char diff; __asm__("repe cmpsb" : "=@ccnz"(diff), "+D"(s1), "+S"(s2), "+c"(len)); return diff;
           }
           int memcmp_fs(const void *s1, unsigned s2, unsigned len) {
             char diff; __asm__ volatile("fs repe cmpsb" : "=@ccnz"(diff), "+D"(s1), "+S"(s2), "+c"(len)); return diff;
           }
           int memcmp_gs(const void *s1, unsigned s2, unsigned len) {
             char diff; __asm__ volatile("gs repe cmpsb" : "=@ccnz"(diff), "+D"(s1), "+S"(s2), "+c"(len)); return diff;
           }"#,
    );
    assert_window(&cg, &[0xf3, 0xa6]);
    assert_window(&cg, &[0x64, 0xf3, 0xa6]);
    assert_window(&cg, &[0x65, 0xf3, 0xa6]);
}

#[test]
fn boot_asm_bitops_golden() {
    // bitops.h 的位号是运行期变量（"Ir" 的非常量路径），走 BT/BTS 的寄存器形态。
    let cg = compile_src(
        r#"int bt_probe(const unsigned int *p, int nr) {
             int v; __asm__("btl %2,%1" : "=@ccc"(v) : "m"(*p), "Ir"(nr)); return v;
           }
           void bts_probe(unsigned int *p, int nr) {
             __asm__ volatile("btsl %1,%0" : "+m"(*p) : "Ir"(nr));
           }"#,
    );
    assert_window(&cg, &[0x67, 0x66, 0x0f, 0xa3]);
    assert_window(&cg, &[0x67, 0x66, 0x0f, 0xab]);
}

#[test]
fn boot_asm_rep_string_ops_golden() {
    let cg = compile_src(
        r#"void f_stosw(unsigned int *d, unsigned int n) { __asm__ volatile("rep stosw" : "+D"(d), "+c"(n) : "a"(0)); }
           void f_movsl(unsigned int *d, const unsigned int *s, unsigned int n) {
             __asm__ volatile("rep movsl" : "+D"(d), "+S"(s), "+c"(n) : : "memory");
           }"#,
    );
    assert_window(&cg, &[0xf3, 0xab]);
    assert_window(&cg, &[0x66, 0xf3, 0xa5]);
}

#[test]
fn boot_asm_video_es_fill_sequence_golden() {
    let cg = compile_src(
        r#"void fill(unsigned short video_segment, unsigned long dst, int npad) {
             __asm__ volatile("pushw %%es ; movw %2,%%es ; shrw %%cx ; jnc 1f ; stosw \n\t"
                              "1: rep stosl ; popw %%es"
                              : "+D"(dst), "+c"(npad) : "bdS"(video_segment), "a"(0x07200720));
           }"#,
    );
    assert_window(
        &cg,
        &[
            0x06, 0x8e, 0xc3, 0xd1, 0xe9, 0x73, 0x01, 0xab, 0x66, 0xf3, 0xab, 0x07,
        ],
    );
}

#[test]
fn boot_asm_eflag_sequence_golden() {
    let cg = compile_src(
        r#"unsigned long has_eflag(unsigned long mask) {
             unsigned long f0, f1;
             __asm__ volatile("pushfl\n\tpushfl\n\tpop %0\n\tmov %0,%1\n\txor %2,%1\n\t"
                              "push %1\n\tpopfl\n\tpushfl\n\tpop %1\n\tpopfl"
                              : "=&r"(f0), "=&r"(f1) : "ri"(mask));
             return ((f0 ^ f1) & mask);
           }"#,
    );
    // pushfl、pushfl：两个 66 9C 连续出现；popfl 是 66 9D。
    assert_window(&cg, &[0x66, 0x9c, 0x66, 0x9c]);
    assert_window(&cg, &[0x66, 0x9d]);
}

#[test]
fn boot_asm_cpuid_cr0_x87_golden() {
    let cg = compile_src(
        r#"void cpuid_count(unsigned int id, unsigned int count, unsigned int *a,
                             unsigned int *b, unsigned int *c, unsigned int *d) {
             __asm__ volatile("cpuid" : "=a"(*a), "=b"(*b), "=c"(*c), "=d"(*d) : "0"(id), "2"(count));
           }
           unsigned long get_cr0(void) { unsigned long v; __asm__ volatile("mov %%cr0,%0" : "=r"(v)); return v; }
           void set_cr0(unsigned long v) { __asm__ volatile("mov %0,%%cr0" : : "r"(v)); }
           int has_fpu(void) {
             unsigned short fcw = -1, fsw = -1;
             __asm__ volatile("fninit ; fnstsw %0 ; fnstcw %1" : "+m"(fsw), "+m"(fcw));
             return fsw == 0 && (fcw & 0x103f) == 0x003f;
           }"#,
    );
    assert_window(&cg, &[0x0f, 0xa2]);
    assert_window(&cg, &[0x0f, 0x20]);
    assert_window(&cg, &[0x0f, 0x22]);
    assert_window(&cg, &[0xdb, 0xe3]);
    assert_window(&cg, &[0x67, 0xdd]);
    assert_window(&cg, &[0x67, 0xd9]);
}

#[test]
fn boot_asm_cli_golden() {
    let cg = compile_src("void f(void) { __asm__ volatile(\"cli\"); }");
    assert_window(&cg, &[0xfa]);
}

#[test]
fn boot_asm_divl_golden() {
    let cg = compile_src(
        r#"unsigned long long udiv(unsigned long long dividend, unsigned int divisor, unsigned int *rem) {
             union { unsigned long long v64; unsigned int v32[2]; } d = { dividend };
             unsigned int upper = d.v32[1];
             d.v32[1] = 0;
             if (upper >= divisor) { d.v32[1] = upper / divisor; upper %= divisor; }
             __asm__("divl %2" : "=a"(d.v32[0]), "=d"(*rem)
                     : "rm"(divisor), "0"(d.v32[0]), "1"(upper));
             return d.v64;
           }"#,
    );
    // "rm" 的非常量路径分配内存基址：67 66 F7 /6。
    assert_window(&cg, &[0x67, 0x66, 0xf7]);
}

#[test]
fn boot_asm_descriptor_far_call_golden() {
    let cg = compile_src(
        r#"struct gdt_ptr { unsigned short len; unsigned int ptr; } __attribute__((packed));
           static struct gdt_ptr gdt;
           void load_gdt(void) { gdt.len = 7; gdt.ptr = 0x1000; __asm__ volatile("lgdtl %0" : : "m"(gdt)); }
           void load_idt(void) { static const struct gdt_ptr null_idt = { 0, 0 };
             __asm__ volatile("lidtl %0" : : "m"(null_idt)); }
           void hook(void (*p)(void)) { __asm__ volatile("lcallw *%0" : : "m"(p) : "eax", "ebx", "ecx", "edx"); }"#,
    );
    assert_window(&cg, &[0x67, 0x66, 0x0f, 0x01, 0x13]);
    assert_window(&cg, &[0x67, 0x66, 0x0f, 0x01, 0x1b]);
    assert_window(&cg, &[0x67, 0xff, 0x1b]);
}

#[test]
fn boot_asm_port_io_golden() {
    let cg = compile_src(
        r#"void o8(void) { __asm__ volatile("outb %0,%1" : : "a"(1), "Nd"(0x80)); }
           void i8(void) { unsigned char v; __asm__ volatile("inb %1,%0" : "=a"(v) : "Nd"(0x64)); }
           void o16(unsigned int p, unsigned int v) { __asm__ volatile("outw %0,%1" : : "a"(v), "Nd"(p)); }
           void o32(unsigned int p, unsigned int v) { __asm__ volatile("outl %0,%1" : : "a"(v), "Nd"(p)); }
           void i32(unsigned int p) { unsigned int v; __asm__ volatile("inl %1,%0" : "=a"(v) : "Nd"(p)); }"#,
    );
    assert_window(&cg, &[0xe6, 0x80]); // outb imm8 端口
    assert_window(&cg, &[0xe4, 0x64]); // inb imm8 端口
    assert_window(&cg, &[0xef]); // outw %ax,(%dx)
    assert_window(&cg, &[0x66, 0xef]); // outl %eax,(%dx)
    assert_window(&cg, &[0x66, 0xed]); // inl (%dx),%eax
}

#[test]
fn rip_relative_leaq_is_explicit_e0361() {
    let prog = parse_i386(
        r#"void *rip_rel_ptr(void *p) { __asm__("leaq %c1(%%rip), %0" : "=r"(p) : "i"(p)); return p; }"#,
    );
    let cg = with_data_model(DataModel::I386, || {
        let mut cg = codegen();
        cg.compile_program(&prog);
        cg
    });
    let d = cg
        .diagnostics
        .iter()
        .find(|d| d.code == "E0361")
        .expect("leaq %rip must be E0361");
    assert!(
        d.msg.contains("RIP-relative") && d.msg.contains("E0361"),
        "degrade must say why: {}",
        d.msg
    );
}

#[test]
fn uninstantiated_header_asm_is_hard_error() {
    // 这些模板只存在于 boot 可达头文件的未实例化 inline 里；一旦实例化必须硬错，
    // 不能静默透传给 GAS。
    for src in [
        "void f(unsigned v) { __asm__ volatile(\"bswapl %0\" : : \"r\"(v)); }",
        "void f(unsigned a, unsigned b) { __asm__ volatile(\"xchgl %0,%1\" : \"+r\"(a) : \"r\"(b)); }",
        "void f(unsigned short s) { __asm__ volatile(\"1:\\tmovl %k0,%%fs\" : : \"r\"(s)); }",
        "void f(void *d, void *s, unsigned n) { __asm__ volatile(\"rep movsq\" : \"+D\"(d), \"+S\"(s), \"+c\"(n)); }",
        // `shrw` 只支持 boot 的 `%%cx` 形态；换寄存器必须硬错而不是静默改 ECX。
        "void f(void) { __asm__ volatile(\"shrw %%dx\"); }",
    ] {
        let prog = parse_i386(src);
        let cg = with_data_model(DataModel::I386, || {
            let mut cg = codegen();
            cg.compile_program(&prog);
            cg
        });
        assert!(
            cg.diagnostics.iter().any(|d| d.code == "E0361"),
            "{src} must be E0361, got {:?}",
            cg.diagnostics
        );
    }
}

// ===== W52：清单元数据自检 =====

#[test]
fn boot_asm_inventory_is_classified() {
    use super::inventory::{Encoding, BOOT_ASM_FILES, BOOT_INLINE_ASM};

    assert_eq!(BOOT_ASM_FILES.len(), 4, "boot 的 -m16 .S 是 4 个");
    for e in BOOT_ASM_FILES.iter().chain(BOOT_INLINE_ASM) {
        assert!(!e.template.is_empty(), "entry without template");
        assert!(!e.origin.is_empty(), "{} missing origin", e.template);
        assert!(!e.test.is_empty(), "{} missing test", e.template);
        match e.encoding {
            Encoding::Bytes(b) => assert!(!b.is_empty(), "{} has empty bytes", e.template),
            Encoding::Operand(n) | Encoding::Delegated(n) | Encoding::HardError(n) => {
                assert!(!n.is_empty(), "{} missing degrade note", e.template)
            },
        }
    }
    let (total, bytes, operand, delegated, hard) = super::inventory::counts();
    assert_eq!(total, BOOT_ASM_FILES.len() + BOOT_INLINE_ASM.len());
    assert_eq!(delegated, 4, "只有 4 个 .S 是 Delegated");
    assert!(bytes >= 15, "fixed-bytes entries = {bytes}");
    assert!(operand >= 10, "operand-driven entries = {operand}");
    assert!(hard >= 2, "explicit hard-error entries = {hard}");
}

#[test]
fn boot_s_files_delegate_to_host_assembler() {
    // `.S` 不经本编码器，走 driver 的 as --32 分支；这里只钉住清单里的文件集合，
    // 真实产物比对由 W53 的 `dcc -m16 -c` 重放与 alloc 节字节比较完成。
    use super::inventory::BOOT_ASM_FILES;
    let names: Vec<&str> = BOOT_ASM_FILES.iter().map(|e| e.template).collect();
    for f in [
        "arch/x86/boot/bioscall.S",
        "arch/x86/boot/copy.S",
        "arch/x86/boot/header.S",
        "arch/x86/boot/pmjump.S",
    ] {
        assert!(names.contains(&f), "missing {f} in .S inventory");
    }
}
