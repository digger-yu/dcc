// src/link/mod.rs - 多 TU 链接器入口
//
// 包含：
//   - ELF ET_REL 目标文件解析（object.rs）
//   - 跨 TU 符号解析（resolve.rs）
//   - 节合并 + 虚拟地址布局（layout.rs）
//   - 重定位引擎（relocate.rs）
//   - PLT / GOT 生成（plt_got.rs）
//   - ET_EXEC 输出（elf_exec.rs）
//   - ET_DYN 输出（PIE / .so）（elf_dyn.rs）
//   - 自有 LTO 位码（lto_bitcode.rs）
//   - GNU hash TIE 压缩（gnu_hash.rs）
//   - .eh_frame_hdr 搜索表（eh_frame.rs）
//   - .note.gnu.build-id 段生成（build_id.rs）
//   - IFUNC 间接函数解析（ifunc.rs）
//
// 用法：
//   let r = link::link_multi_tu(&[a.o, b.o], &output, &LinkConfig::default());
//   let r = link::link_pie(&[a.o, b.o], &output, &LinkConfig::default());
//   let r = link::link_shared(&[a.o, b.o], &output, &LinkConfig::default());
//   let r = link::link_with_lto(&[a.o, b.o], &output, &LinkConfig::default(), &[("a.c", module), ...]);

pub mod ar_archive;
pub mod build_id;
pub mod dso_cache;
pub mod eh_frame;
pub mod elf_dyn;
pub mod elf_exec;
pub mod fini_dispatch;
pub mod gnu_hash;
pub mod host_ld;
pub mod ifunc;
pub mod layout;
pub mod legacy;
pub mod link_opts;
pub mod linker_script;
pub mod lto_bitcode;
pub mod lto_call_graph_stubs; // Placeholder (stub implementation)
pub mod object;
pub mod pe;
pub mod plt_got;
pub mod relocate;
pub mod resolve;
pub mod symver;
pub mod target_clones;
pub mod vdso;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::debug::ArchKind;
use crate::diagnostics::{Diagnostic, Span};

pub use elf_dyn::{
    write_elf_pie_aarch64, write_elf_pie_arm, write_elf_pie_mips64, write_elf_pie_riscv32,
    write_elf_pie_riscv64, write_elf_pie_x86_64, write_elf_shared_aarch64, write_elf_shared_arm,
    write_elf_shared_mips64, write_elf_shared_riscv32, write_elf_shared_riscv64,
    write_elf_shared_x86_64,
};
pub use elf_exec::{
    write_elf_exec_aarch64, write_elf_exec_arm, write_elf_exec_mips64, write_elf_exec_riscv32,
    write_elf_exec_riscv64, write_elf_exec_x86_64, write_elf_relocatable_aarch64,
    write_elf_relocatable_arm, write_elf_relocatable_mips64, write_elf_relocatable_riscv32,
    write_elf_relocatable_riscv64, write_elf_relocatable_x86_64,
};
pub use layout::LayoutBuilder;
pub use legacy::link_relocatable;
pub use lto_bitcode::{deserialize_module, run_cross_tu_lto, serialize_module, BitcodeModule};
pub use object::InputBundle;
pub use pe::write_pe_exec_x86_64;
pub use relocate::{apply_relocations, collect_pie_dynamic_relas};

/// 输出文件格式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    /// ELF (Linux, BSD, etc.)
    #[default]
    Elf,
    /// PE/COFF (Windows)
    Pe,
}

/// 链接配置
#[derive(Debug, Clone)]
pub struct LinkConfig {
    /// 输出类型
    pub output_kind: OutputKind,
    /// 是否启用 IR 级 LTO
    pub lto: bool,
    /// 入口符号
    pub entry: String,
    /// 基础地址（ET_EXEC 默认 0x400000，PIE/.so 默认 0）
    pub base_addr: u64,
    /// 共享库 SONAME
    pub soname: Option<String>,
    /// 需要的共享库列表（.so）
    pub needed: Vec<String>,
    /// 是否丢弃 debug 节
    pub strip_debug: bool,
    /// gc-sections
    pub gc_sections: bool,
    /// 显式 unresolved 允许列表（运行时入口/弱 libc）
    pub allowed_undef: Vec<String>,
    /// --exclude-libs：需要隐藏的静态库符号集合（all / libname1,libname2）
    pub exclude_libs: Vec<String>,
    /// --build-id：build-id 风格 (None / Sha1 / Uuid / Md5 / Hex)
    pub build_id: BuildIdStyle,
    /// --no-undefined-version：拒绝无版本 undef 符号
    pub no_undefined_version: bool,
    /// 详细日志
    pub verbose: bool,
    /// 扩展链接选项 (-z *, -rpath, -fuse-ld= 等)
    pub opts: link_opts::LinkOpts,
    /// DT_NEEDED: 需要的共享库列表 (-lxxx 转化的 so 名)
    pub libs: Vec<String>,
    /// 显式 unresolved 根符号 (--entry 之外的 gc-sections 根)
    pub gc_sections_root: Vec<String>,
    /// -fno-semantic-interposition / -fsemantic-interposition
    pub no_semantic_interposition: bool,
    /// -fuse-ld=
    pub fuse_ld: Option<String>,
    /// VersionTable (--no-undefined-version 等)
    pub version_table: symver::VersionTable,
    /// target_clones 收集表
    pub target_clones: target_clones::TargetClonesTable,
    /// FiniArray builder (__cxa_atexit / destructor 调度)
    pub fini_builder: fini_dispatch::FiniArrayBuilder,
    /// 目标架构 (决定 ELF e_machine 及链接行为)
    pub arch: ArchKind,
    /// 自定义动态链接器路径 (-Wl,--dynamic-linker=)
    pub dynamic_linker: Option<String>,
    /// vDSO ELF 文件路径 (--vdso=)，用于嵌入 vDSO 文本和符号
    pub vdso: Option<PathBuf>,
    /// DSO 解析缓存 (跨 link invocation 复用, 按 path/mtime/size 去重)
    pub dso_cache: dso_cache::DsoCache,
    /// 库搜索路径 (-L flags)
    pub lib_search_paths: Vec<PathBuf>,
    /// 链接器脚本路径 (-T script.lds)
    pub linker_script: Option<PathBuf>,
    /// 输出文件格式 (ELF / PE)
    pub output_format: OutputFormat,
    /// --whole-archive 强制提取的静态库列表
    /// 这些库的所有成员都会被提取, 而不仅是解析未定义符号的成员
    pub whole_archive_libs: Vec<String>,
    /// LTO DCE 识别的死函数符号，链接时从符号表和节中剥离
    pub dead_symbols: Vec<String>,
}

/// build-id 风格
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuildIdStyle {
    #[default]
    None,
    Sha1,
    FastSha1, // 优化版：复用已计算 hash，避免重算
    Uuid,
    Md5,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            output_kind: OutputKind::Executable,
            lto: false,
            entry: "_start".into(),
            base_addr: 0x400000,
            soname: None,
            needed: vec![],
            strip_debug: false,
            gc_sections: true,
            allowed_undef: vec![
                "memcpy".into(),
                "memmove".into(),
                "memset".into(),
                "memcmp".into(),
                "printf".into(),
                "puts".into(),
                "exit".into(),
                "abort".into(),
                "malloc".into(),
                "free".into(),
                "__stack_chk_fail".into(),
                "__cxa_atexit".into(),
                "__cxa_finalize".into(),
                "_start".into(),
                "main".into(),
            ],
            exclude_libs: vec![],
            build_id: BuildIdStyle::None,
            no_undefined_version: false,
            verbose: false,
            opts: link_opts::LinkOpts::from_env(),
            libs: vec![],
            gc_sections_root: vec![],
            no_semantic_interposition: false,
            fuse_ld: None,
            version_table: symver::VersionTable::new(),
            target_clones: target_clones::TargetClonesTable::new(),
            fini_builder: fini_dispatch::FiniArrayBuilder::new(),
            arch: ArchKind::X86_64,
            dynamic_linker: None,
            vdso: None,
            dso_cache: dso_cache::DsoCache::new(),
            lib_search_paths: vec![],
            linker_script: None,
            output_format: OutputFormat::Elf,
            whole_archive_libs: vec![],
            dead_symbols: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::upper_case_acronyms)]
pub enum OutputKind {
    Executable,  // ET_EXEC
    PIE,         // ET_DYN, entry != 0
    Shared,      // ET_DYN, entry = 0
    Relocatable, // ET_REL, -r 自研合并
}

/// 链接诊断
#[derive(Debug)]
pub struct LinkDiagnostic {
    pub msg: String,
    pub code: String,
}

impl std::fmt::Display for LinkDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.msg)
    }
}

fn diag(code: &'static str, msg: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::err(code, msg.into(), Span::point("", 0, 0))]
}

/// Populate `layout.comdat_groups` from the bundle's retained COMDAT groups,
/// converting FlatSection indices to output section indices. Also sets
/// `SHF_GROUP` on each member output section.
fn populate_output_comdat_groups(
    layout: &mut layout::Layout,
    bundle: &InputBundle,
    comdat_discarded: &std::collections::HashSet<u32>,
) {
    let retained = resolve::retained_comdat_groups(bundle);
    if retained.is_empty() {
        return;
    }
    // Build flat_idx -> output_idx mapping from each output section's
    // input_sections list.
    let mut flat_to_output: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();
    for (out_idx, sec) in layout.sections.iter().enumerate() {
        for &flat_idx in &sec.input_sections {
            flat_to_output.insert(flat_idx, out_idx as u32);
        }
    }
    for grp in &retained {
        let grp: &resolve::RetainedComdatGroup = grp;
        let mut member_sec_indices: Vec<u32> = Vec::new();
        for &flat_idx in &grp.member_flat_indices {
            if comdat_discarded.contains(&flat_idx) {
                continue;
            }
            if let Some(&out_idx) = flat_to_output.get(&flat_idx) {
                member_sec_indices.push(out_idx);
            }
        }
        if member_sec_indices.is_empty() {
            continue;
        }
        // Mark member sections with SHF_GROUP.
        for &out_idx in &member_sec_indices {
            layout.sections[out_idx as usize].flags |= crate::codegen::shared::elf::SHF_GROUP;
        }
        layout.comdat_groups.push(layout::OutputComdatGroup {
            signature: grp.signature.clone(),
            flags: grp.flags,
            member_sec_indices,
        });
    }
}

/// 主入口：链接多个 .o 文件
pub fn link_multi_tu(
    inputs: &[PathBuf],
    output: &Path,
    cfg: &LinkConfig,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    // --whole-archive: 提取静态库所有成员并加入输入列表
    let mut all_inputs: Vec<PathBuf> = inputs.to_vec();
    let extracted_members = if !cfg.whole_archive_libs.is_empty() {
        match ar_archive::extract_whole_archive_libs(
            &cfg.whole_archive_libs,
            &cfg.lib_search_paths,
            None,
            cfg.verbose,
        ) {
            Ok(members) => {
                all_inputs.extend(members.clone());
                members
            },
            Err(e) => {
                return Err(diag("E0320", format!("--whole-archive: {}", e)));
            },
        }
    } else {
        Vec::new()
    };

    let result = {
        let bundle =
            InputBundle::from_files(&all_inputs).map_err(|e| diag("E0301", e.to_string()))?;
        link_from_bundle(&bundle, output, cfg)
    };

    // 清理临时提取的归档成员
    if !extracted_members.is_empty() {
        ar_archive::cleanup_extracted_members(&extracted_members);
    }

    result
}

pub fn link_from_bundle(
    bundle: &InputBundle,
    output: &Path,
    cfg: &LinkConfig,
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    if cfg.verbose {
        eprintln!("dcc-link: {} object(s), output = {}", bundle.objects.len(), output.display());
        eprintln!("dcc-link: opts: {}", link_opts::opts_summary(&cfg.opts));
    }
    // 0. 收集 input bundle 中的 .symver / target_clones / destructor 信息
    let mut cfg_owned = cfg.clone();
    collect_link_directives(bundle, &mut cfg_owned);
    // 0.5 预扫描链接脚本，提取脚本定义的符号名加入允许未定义列表
    // 同时从 VERSION 块导入版本定义到 VersionTable
    let linker_script_symbols: Vec<String> = if let Some(ref script_path) = cfg_owned.linker_script
    {
        match std::fs::read_to_string(script_path) {
            Ok(text) => match linker_script::LinkerScript::parse(&text) {
                Ok(script) => {
                    // 从 VERSION 块导入版本定义到 VersionTable
                    for (ver_id, globals, locals) in script.extract_version_info() {
                        cfg_owned
                            .version_table
                            .add_version_defs(globals, ver_id, false);
                        cfg_owned
                            .version_table
                            .add_version_defs(locals, ver_id, true);
                    }
                    script.extract_defined_symbols()
                },
                Err(e) => {
                    return Err(diag("E0310", format!("linker script parse error: {}", e)));
                },
            },
            Err(e) => {
                return Err(diag("E0311", format!("failed to read linker script: {}", e)));
            },
        }
    } else {
        Vec::new()
    };
    // 0.8 DSO 缓存: 解析 -lxxx 库并提取动态符号加入允许未定义列表
    let mut dso_symbols: Vec<String> = Vec::new();
    for lib_name in &cfg_owned.libs {
        match dso_cache::resolve_and_load(
            &mut cfg_owned.dso_cache,
            lib_name,
            &cfg_owned.lib_search_paths,
            None,
        ) {
            Ok(info) => {
                if cfg_owned.verbose {
                    eprintln!(
                        "dcc-link: DSO -l{} -> {} ({} dyn symbols)",
                        lib_name,
                        info.path.display(),
                        info.dyn_symbols.len()
                    );
                }
                for sym_name in info.dyn_symbols.keys() {
                    dso_symbols.push(sym_name.clone());
                }
            },
            Err(e) => {
                if cfg_owned.verbose {
                    eprintln!("dcc-link: warning: cannot resolve -l{}: {}", lib_name, e);
                }
            },
        }
    }
    // DSO 名字的放行前提与 `resolve::resolve_with_config` 里的 `loader_can_supply`
    // 同一条：没有 PT_INTERP（也不是 `-r`）时，把 `-lxxx` 的动态符号塞进允许未定义
    // 列表只是把「未定义」洗成「白名单」，产物里那些调用点永远没人接 —— 链「成功」
    // 等于交付一个进不了 main 的二进制。
    if cfg_owned.dynamic_linker.is_some()
        || matches!(cfg_owned.output_kind, OutputKind::Relocatable)
    {
        cfg_owned.allowed_undef.extend(dso_symbols);
    }
    let cfg = &cfg_owned;
    // 0.9 COMDAT 组去重 (在符号解析之前, 丢弃重复 COMDAT 组的节)
    let comdat_discarded = resolve::resolve_comdat_groups(bundle);
    if cfg.verbose && !comdat_discarded.is_empty() {
        eprintln!("dcc-link: COMDAT dedup: {} section(s) discarded", comdat_discarded.len());
    }
    // 1. 符号解析
    let mut undef: Vec<&str> = cfg.allowed_undef.iter().map(|s| s.as_str()).collect();
    let linker_script_undef: Vec<&str> = linker_script_symbols.iter().map(|s| s.as_str()).collect();
    undef.extend(linker_script_undef);
    let (resolved, resolve_errors) =
        resolve::resolve_with_config(bundle, &undef, cfg, &comdat_discarded);
    if !resolve_errors.is_empty() {
        let errs: Vec<Diagnostic> = resolve_errors
            .iter()
            .map(|e| Diagnostic::err("E0302", e.to_string(), Span::point("", 0, 0)))
            .collect();
        return Err(errs);
    }
    // 2. 布局
    let mut builder = LayoutBuilder::new();
    builder.is_pie = cfg.output_kind == OutputKind::PIE;
    builder.is_shared = cfg.output_kind == OutputKind::Shared;
    builder.arch = cfg.arch;
    builder.is_relocatable = cfg.output_kind == OutputKind::Relocatable;
    builder.base_addr = if cfg.output_kind == OutputKind::Executable {
        cfg.base_addr
    } else {
        0
    };
    builder.entry_name = cfg.entry.clone();
    builder.gc_sections = cfg.gc_sections;
    builder.emit_dynamic = matches!(cfg.output_kind, OutputKind::PIE | OutputKind::Shared);
    builder.keep_debug = !cfg.strip_debug;
    builder.gc_sections_root = cfg.gc_sections_root.clone();
    builder.dynamic_linker = cfg.dynamic_linker.clone();
    builder.needed = cfg.needed.clone();
    builder.linker_script = cfg.linker_script.clone();
    builder.comdat_discarded = comdat_discarded.clone();
    let mut layout = builder
        .build(bundle, &resolved)
        .map_err(|e| diag("E0303", e))?;
    // 2.4 COMDAT 组: 保留组提升到 layout, 成员节打 SHF_GROUP 标志
    populate_output_comdat_groups(&mut layout, bundle, &comdat_discarded);
    // 2.5 SHF_GNU_RETAIN 标记 (链接器补洞)
    link_opts::apply_retain_flags(&mut layout);
    // 2.5.1 压缩调试节 (--compress-debug-sections)
    if let Some(ref method) = cfg.opts.compress_debug {
        link_opts::compress_debug_sections(&mut layout, method);
    }
    // 2.5.2 .interp 节由 LayoutBuilder::build 内部创建 (需参与 vaddr 分配,
    // 且必须位于首个 PT_LOAD 段内), 见 layout.rs 的 build 流程。
    // 2.6 fini_array / __dso_handle 调度
    //
    // ET_REL 不做: 宿主 `ld -r` 也不注入 `__dso_handle`（它由最终链接的
    // crtbegin 提供）。合成出来的 `__dso_handle` 在 `Layout` 里是
    // `section: 0` + 绝对 `vaddr`（`.data` 起始），而 ET_REL 写入器把
    // `section` 当 0-based 索引（`st_shndx = section + 1`）——这个符号会
    // 变成「`.text` 中偏移 0x2000 的 OBJECT」，比 `.text` 本身还大，后续
    // 任何消费者（含内置链接器）都会沿用它。
    if cfg.output_kind != OutputKind::Relocatable {
        fini_dispatch::ensure_fini_runtime_symbols(&mut layout);
    }
    // 2.7 -z pack-relative-relocs -> .gnu.pack.relocs
    if cfg.opts.pack_relative_relocs {
        link_opts::add_pack_relocs_section(&mut layout);
    }
    // 2.8 --gdb-index
    if cfg.opts.gdb_index {
        link_opts::add_gdb_index_section(&mut layout);
    }
    // 2.9 target_clones IFUNC resolver + IRELATIVE 重定位
    if !cfg.target_clones.funcs.is_empty() {
        // 生成 CPUID-based resolver 代码并嵌入 .text.ifunc 节
        let (resolver_blob, resolver_entries) =
            target_clones::generate_resolver_blob(&cfg.target_clones);

        if !resolver_blob.is_empty() {
            use crate::codegen::shared::elf::{SHF_ALLOC, SHF_EXECINSTR, SHT_PROGBITS};
            use crate::link::layout::{OutputSection, OutputSectionKind};

            let ifunc_section_name = ".text.ifunc".to_string();
            let new_idx = layout.sections.len() as u32;

            let ifunc_section = OutputSection {
                kind: OutputSectionKind::Named(ifunc_section_name.clone()),
                name: ifunc_section_name,
                sh_name_off: 0,
                ty: SHT_PROGBITS,
                flags: SHF_ALLOC | SHF_EXECINSTR,
                align: 16,
                data: resolver_blob.clone(),
                size: resolver_blob.len() as u64,
                entsize: 0,
                output_index: new_idx,
                load_segment: 0, // 段 0: R+X
                vaddr: 0,        // 稍后由 recompute_section_vaddrs 分配
                file_off: 0,
                input_offsets: Vec::new(),
                input_sections: Vec::new(),
            };

            layout.sections.push(ifunc_section);

            // 重算 section 和 symbol vaddrs (使 .text.ifunc 获得真实 vaddr)
            recompute_section_vaddrs(&mut layout);

            // 获取 .text.ifunc 的真实 vaddr
            let ifunc_section_idx = layout.sections.len() - 1;
            let ifunc_vaddr_base = layout.sections[ifunc_section_idx].vaddr;

            // 回填 resolver 代码中的变体 vaddr
            target_clones::patch_all_resolvers(
                &mut layout.sections[ifunc_section_idx].data,
                &cfg.target_clones,
                ifunc_vaddr_base,
                &resolver_entries,
            );

            // 计算每个 resolver 的真实 vaddr
            let mut resolver_vaddrs = HashMap::new();
            for (name, offset, _size) in &resolver_entries {
                resolver_vaddrs.insert(name.clone(), ifunc_vaddr_base + *offset as u64);
            }

            // 生成 IRELATIVE 重定位 (使用 resolver 真实地址)
            let (new_syms, irel_relas) = cfg
                .target_clones
                .gen_irelative_relas(&layout, &resolver_vaddrs);
            for s in new_syms {
                layout.symbols.push(s);
            }
            for r in irel_relas {
                layout.output_relas.push(r);
            }
        } else {
            // 无 resolver 代码 (仅 default 变体), 使用 default 地址
            let empty_vaddrs = HashMap::new();
            let (new_syms, irel_relas) = cfg
                .target_clones
                .gen_irelative_relas(&layout, &empty_vaddrs);
            for s in new_syms {
                layout.symbols.push(s);
            }
            for r in irel_relas {
                layout.output_relas.push(r);
            }
        }
    }
    // 2.9b attribute((ifunc("resolver"))) 从 .dcc.ifunc 节收集 IFUNC 映射
    // 并生成 R_X86_64_IRELATIVE 重定位
    {
        let (ifunc_table, ifunc_relas) = ifunc::collect_from_bundle(bundle, &layout);
        for (name, &vaddr) in &ifunc_table.resolvers {
            if cfg.verbose {
                eprintln!("dcc-link: ifunc '{}' -> resolver @0x{:x}", name, vaddr);
            }
        }
        for r in ifunc_relas {
            layout.output_relas.push(r);
        }
    }
    // 2.9c 静态 ET_EXEC：IFUNC 必须在链接期定到一个具体实现体（无 ld.so 可调用 resolver）。
    //
    // codegen 现在把真 resolver 体发在 `.o` 里（IFUNC 的 `st_value` 指向它，与 gcc 同形）。
    // 宿主 `ld` 的动态路径会把它变成一条 `R_X86_64_IRELATIVE`，ld.so 在加载期调用 resolver
    // 并把**选中变体的地址**写进 GOT。内置链接器的静态 ET_EXEC 没有这套：`emit_dynamic ==
    // false` → 不生成 .got/.rela.dyn，`apply_relocations` 里 IRELATIVE 是空操作分支，而引用方
    // 是**提前固化**的直接 `call rel32`（没有 GOT 间接层可改写）。放任 IFUNC 指向 resolver 的
    // 后果实测是 SIGSEGV：`call compute` 跳进 resolver、`ret` 回一个函数指针当返回值。
    // 所以这里把 IFUNC 绑到 `<base>.default`（对任何 CPU 都合法的那个变体），并**无条件**
    // 播报这条语义退化 —— 静态路径放弃了 CPUID 运行时派发，不能靠用户自己发现。
    // 为什么不能做成「静态也运行时派发」：需要 GOT 间接 + 启动期重定位应用者（glibc 靠
    // `.rela.iplt` + crt）+ ET_EXEC 里真写出重定位节，三件都在本文件不拥有的
    // `layout.rs`/`plt_got.rs`/`elf_exec.rs` 里；逐项缺口的说明写在 `src/link/ifunc.rs` 模块头。
    if !builder.emit_dynamic && matches!(cfg.output_kind, OutputKind::Executable) {
        match ifunc::bind_static_exec_ifuncs(&mut layout) {
            Ok(bound) => {
                for (ifunc_name, variant_name) in &bound {
                    eprintln!(
                        "dcc-link: static ET_EXEC: IFUNC '{}' bound to variant '{}' (no runtime \
                         resolver applier in this path -> CPUID dispatch is DISABLED; drop \
                         -fbuiltin-linker to get a dynamically linked binary that dispatches at \
                         load time)",
                        ifunc_name, variant_name
                    );
                }
            },
            Err(names) => {
                return Err(diag(
                    "E0302",
                    format!(
                        "built-in linker (static ET_EXEC) cannot resolve IFUNC(s): {} — their \
                         resolver is a user C function that cannot be evaluated at link time, and \
                         this path has no runtime relocation applier to call it. Bind target: \
                         `target_clones(...,\"default\")` provides a statically bindable variant; \
                         for `__attribute__((ifunc(\"...\")))` drop -fbuiltin-linker so the host \
                         ld/ld.so can run the resolver",
                        names.join(", ")
                    ),
                ));
            },
        }
    }
    // 2.10 为静态链接可执行文件合成 _start 桩 (如果没有 _start)
    //
    // 仅可执行/PIE: `-r` 产物是 ET_REL，入口由最终链接决定。桩里的
    // `call main` 是**已填死的 rel32**（没有对应重定位），它按 `-r` 当时的
    // 临时节序算出位移；一旦合并对象再被链接、`.text*` 的相对距离变化，
    // 这条 call 就跳飞（实测入口 SIGSEGV）。宿主 `ld -r` 同样不合成
    // `_start`，这里保持一致。
    if cfg.output_kind != OutputKind::Relocatable {
        ensure_start_stub(&mut layout);
    }
    // 2.10.1 vDSO 集成: 嵌入 .text.vdso + .note.GNU-vdso + 符号
    if let Some(ref vdso_path) = cfg.vdso {
        embed_vdso(&mut layout, vdso_path, cfg.verbose)?;
    }
    // 2.11 PIE/Shared: 数据段绝对重定位 (R_X86_64_64) 转 R_X86_64_RELATIVE
    // 动态重定位 (必须在 fill_plt_got 之前收集, 使 .rela.dyn 的 size 分配
    // 计入这些条目; ld.so 加载时写入 load_bias + addend)。
    let pie_relas = collect_pie_dynamic_relas(&mut layout);
    // 3. 生成 PLT/GOT（仅动态）
    if builder.emit_dynamic {
        // 第一遍: 填充动态节 size (vaddr 引用此时是 size=0 时的旧值)
        plt_got::fill_plt_got_with_opts(&mut layout, &cfg.opts, &pie_relas);
        // 动态节 size 已确定: 重算 vaddr, 否则文件偏移与 vaddr 错位
        // (LOAD 段 filesz > memsz, 运行段错误)。
        recompute_section_vaddrs(&mut layout);
        // 第二遍: vaddr 已更新, 重新生成内容 (PLT 位移 / .dynamic 的
        // DT_STRTAB/DT_SYMTAB/DT_PLTGOT 等 vaddr 引用)。
        plt_got::fill_plt_got_with_opts(&mut layout, &cfg.opts, &pie_relas);
    }
    // 4. 应用重定位
    //
    // ET_REL (`-r`) 例外：重定位必须原样留在产物里，由最终链接应用。
    // 在这里 `apply_relocations` 会把 `main -> g1` 这类跨节调用按 `-r`
    // 当时的临时节序写成 rel32，合并对象再被链接时 `.text*` 的相对距离
    // 变化，调用点就跳到错误地址（实测二次链接产物入口 SIGSEGV）。
    // `layout.output_relas` 保持未消费，到 4.10 写成 `.rela.*` 节。
    // `.rela` 是 ELF 概念；PE 的 `-r` 仍走原来的就地应用。
    let elf_et_rel =
        cfg.output_kind == OutputKind::Relocatable && cfg.output_format != OutputFormat::Pe;
    if !elf_et_rel {
        let _dyn = apply_relocations(&mut layout).map_err(|e| diag("E0304", e.to_string()))?;
    }
    // 4.5 -r + LTO: 合并输入 .dcc.lto 节并嵌入输出
    if cfg.output_kind == OutputKind::Relocatable && cfg.lto {
        inject_lto_section_from_bundle(&mut layout, bundle, cfg.verbose);
    }
    // 4.6 LTO DCE 死函数符号剥离 (非 -r 路径)
    // -r 路径在 inject_lto_section_from_bundle 中已处理。
    if !cfg.dead_symbols.is_empty() {
        strip_dead_functions(&mut layout, &cfg.dead_symbols);
        if cfg.verbose {
            eprintln!(
                "dcc-link: LTO DCE: {} dead function(s) stripped from symbol table",
                cfg.dead_symbols.len()
            );
        }
    }
    // 4.9 写产物前重算 `n_locals`（.symtab 的 sh_info = 第一个非 LOCAL 的下标）。
    // build_symbols 已把 LOCAL 连续排在前面，但 2.x/4.5/4.6 之后仍可能有符号
    // 增删（_start 桩、LTO 剥死函数、target_clones 变体、__dso_handle…），
    // 用旧计数会让 sh_info 越过 LOCAL 区，readelf 报
    // "local symbol N found at index >= sh_info"，ld 把局部符号当全局处理。
    layout.n_locals = layout
        .symbols
        .iter()
        .filter(|s| s.bind == crate::codegen::shared::elf::STB_LOCAL)
        .count() as u32;
    // ET_REL 的 e_entry 无意义（宿主 ld -r 也写 0）。LayoutBuilder 回退到
    // `main`/首节，会让 `.o` 带一个看似入口的地址。
    if elf_et_rel {
        layout.entry = 0;
        // 4.10 ET_REL: 把尚未应用的重定位写成 `.rela.<目标节>`。
        // 放在死符号/节剥离之后：retain 压缩下标，`strip_dead_functions`
        // 已同步重映射 `output_relas` 的 section/sym。
        emit_rela_sections(&mut layout);
    }

    // 5. 输出 (按格式和架构分发)
    let bytes = if cfg.output_format == OutputFormat::Pe {
        // PE output (Windows)
        write_pe_exec_x86_64(&layout)
    } else {
        // ELF output (按架构分发)
        match (cfg.output_kind, cfg.arch) {
            (OutputKind::Executable, ArchKind::X86_64) => write_elf_exec_x86_64(&layout),
            (OutputKind::Executable, ArchKind::AArch64) => write_elf_exec_aarch64(&layout),
            (OutputKind::Executable, ArchKind::RiscV64) => write_elf_exec_riscv64(&layout),
            (OutputKind::Executable, ArchKind::RiscV32) => write_elf_exec_riscv32(&layout),
            (OutputKind::Executable, ArchKind::Mips64) => write_elf_exec_mips64(&layout),
            (OutputKind::Executable, ArchKind::Mips) => write_elf_exec_mips64(&layout),
            (OutputKind::Executable, ArchKind::Arm) => write_elf_exec_arm(&layout),
            (OutputKind::PIE, ArchKind::X86_64) => write_elf_pie_x86_64(&layout),
            (OutputKind::PIE, ArchKind::AArch64) => write_elf_pie_aarch64(&layout),
            (OutputKind::PIE, ArchKind::RiscV64) => write_elf_pie_riscv64(&layout),
            (OutputKind::PIE, ArchKind::RiscV32) => write_elf_pie_riscv32(&layout),
            (OutputKind::PIE, ArchKind::Mips64) => write_elf_pie_mips64(&layout),
            (OutputKind::PIE, ArchKind::Mips) => write_elf_pie_mips64(&layout),
            (OutputKind::PIE, ArchKind::Arm) => write_elf_pie_arm(&layout),
            (OutputKind::Shared, ArchKind::X86_64) => write_elf_shared_x86_64(&layout),
            (OutputKind::Shared, ArchKind::AArch64) => write_elf_shared_aarch64(&layout),
            (OutputKind::Shared, ArchKind::RiscV64) => write_elf_shared_riscv64(&layout),
            (OutputKind::Shared, ArchKind::RiscV32) => write_elf_shared_riscv32(&layout),
            (OutputKind::Shared, ArchKind::Mips64) => write_elf_shared_mips64(&layout),
            (OutputKind::Shared, ArchKind::Mips) => write_elf_shared_mips64(&layout),
            (OutputKind::Shared, ArchKind::Arm) => write_elf_shared_arm(&layout),
            (OutputKind::Relocatable, ArchKind::X86_64) => write_elf_relocatable_x86_64(&layout),
            (OutputKind::Relocatable, ArchKind::AArch64) => write_elf_relocatable_aarch64(&layout),
            (OutputKind::Relocatable, ArchKind::RiscV64) => write_elf_relocatable_riscv64(&layout),
            (OutputKind::Relocatable, ArchKind::RiscV32) => write_elf_relocatable_riscv32(&layout),
            (OutputKind::Relocatable, ArchKind::Mips64) => write_elf_relocatable_mips64(&layout),
            (OutputKind::Relocatable, ArchKind::Mips) => write_elf_relocatable_mips64(&layout),
            (OutputKind::Relocatable, ArchKind::Arm) => write_elf_relocatable_arm(&layout),
        }
    };
    if cfg.verbose {
        eprintln!("dcc-link: wrote {} ({} bytes)", output.display(), bytes.len());
        // DSO 缓存统计
        let (hits, misses) = cfg.dso_cache.stats();
        if hits + misses > 0 {
            eprintln!(
                "dcc-link: DSO cache: {} hits, {} misses ({:.1}% hit rate)",
                hits,
                misses,
                if hits + misses > 0 {
                    (hits as f64 / (hits + misses) as f64) * 100.0
                } else {
                    0.0
                }
            );
        }
    }
    Ok(bytes)
}

/// 判断一个 IFUNC 符号是否**自带 resolver 体**（新形状）。
///
/// 判据两条，缺一不可：
///   1. 存在名为 `<name>.resolver` 的 `STT_FUNC` 符号（名字由
///      `codegen::x86_64::ifunc::resolver_sym` 给出 —— 命名规则全项目**只定义在那
///      一处**，链接器调它，不再自己拼一份后缀表）；
///   2. 它的 `st_value` 与 IFUNC 符号的 `st_value` 相同且非零 —— 即 IFUNC 真的指向
///      resolver 体，而不是旧形状里「与实现体同址」那个假 IFUNC。
///
/// 旧形状的 `.o`（无 resolver 体）仍走 `target_clones::generate_resolver_blob` 那条
/// 既有路径：它服务的是**外部提供的、或者只写了变体别名而没有 resolver** 的对象，
/// 以及 `-fbuiltin-linker` 下不得不在链接期拼判定的场景。理由与位表同源说明写在
/// `src/link/target_clones.rs` 模块头。
fn ifunc_carries_own_resolver_body(
    syms: &[crate::link::object::InputSymbol],
    ifunc_name: &str,
    ifunc_value: u64,
) -> bool {
    if ifunc_value == 0 {
        return false;
    }
    let resolver_name = crate::codegen::x86_64::ifunc::resolver_sym(ifunc_name);
    syms.iter().any(|s| {
        s.name == resolver_name
            && s.ty == crate::codegen::shared::elf::STT_FUNC
            && s.value == ifunc_value
    })
}

/// 收集 input bundle 中的 .symver / target_clones / destructor 信息
fn collect_link_directives(bundle: &InputBundle, cfg: &mut LinkConfig) {
    for obj in &bundle.objects {
        // 扫描 .symver 指令
        for sec in &obj.sections {
            if sec.name == ".symver" || sec.name == ".gnu.symver" {
                // 每行 8 字节指针
                for chunk in sec.data.chunks(8) {
                    if chunk.len() == 8 {
                        let ptr = u64::from_le_bytes(chunk.try_into().unwrap()) as usize;
                        if ptr < bundle.symbols.len() {
                            let sym = &bundle.symbols[ptr];
                            if !sym.name.is_empty() {
                                // 这是 .symver NAME,NAME@VER 的第二个符号 (target)
                                // 真实 name 在 .rodata (简化: 跳过解析)
                            }
                        }
                    }
                }
            }
        }
        // 扫描 .note.GNU.target_clones (target_clones 通常以 .note 段记录)
        // 或从 IFUNC 符号自动检测
        for sym in &obj.symbols {
            if sym.name.starts_with("__target_clones__") {
                // 简化: 跳过; 让 driver 层显式注册
            }
            // 自动检测 IFUNC 符号并构建 target_clones 表
            if sym.ty == 10 {
                // STT_GNU_IFUNC = 10
                let func_name = &sym.name;
                // 新形状（codegen 侧已有真 resolver 体）：不进这张表
                //
                // `codegen::x86_64::ifunc` 产出的 `.o` 里，IFUNC 符号的 `st_value` 就是
                // `<name>.resolver` 函数的地址（与 gcc 同形）。那种对象**自带**判定机器码：
                // 普通重定位流程会把它变成一条 `R_X86_64_IRELATIVE`（addend = resolver）。
                // 如果再进一次 target_clones 表，`generate_resolver_blob` 会在 `.text.ifunc`
                // 里现拼**第二份** CPUID 判定，并把基名再登记一份同名 IFUNC 符号 —— 两份
                // resolver 同时存活，被选中的取决于符号序，那正是要消除的「看起来修了」。
                if ifunc_carries_own_resolver_body(&obj.symbols, func_name, sym.value) {
                    if cfg.verbose {
                        eprintln!(
                            "dcc-link: ifunc '{}' has its own resolver body at 0x{:x} (from \
                             codegen); skipping built-in resolver generation",
                            func_name, sym.value
                        );
                    }
                    continue;
                }
                // 查找变体符号 (func_name.variant_arch)
                let mut variants = Vec::new();
                for vsym in &obj.symbols {
                    if vsym.name.starts_with(&format!("{}.", func_name)) {
                        let arch = vsym.name[func_name.len() + 1..].to_string();
                        // `.resolver` 不是变体（旧形状里它不存在；新形状已在上面 return）。
                        // 万一命中的是「只有 resolver 体、没有变体」的奇怪输入，把它当变体
                        // 会拼出一个名为 `resolver` 的 ISA 检测（永远选不中）。
                        if arch == "resolver" || arch.is_empty() {
                            continue;
                        }
                        variants.push((vsym.name.clone(), arch, vsym.value));
                    }
                }
                if !variants.is_empty() {
                    // 构建 target_clones 条目
                    let attr = variants
                        .iter()
                        .map(|(_, arch, _)| arch.as_str())
                        .collect::<Vec<_>>()
                        .join(",");
                    cfg.target_clones.parse(func_name, &attr);
                    // 设置变体 vaddr (稍后在 layout 中更新)
                    if let Some(tcf) = cfg.target_clones.funcs.get_mut(func_name) {
                        for (sym_name, _arch, vaddr) in &variants {
                            if let Some(variant) =
                                tcf.variants.iter_mut().find(|v| &v.name == sym_name)
                            {
                                variant.vaddr = *vaddr;
                            }
                        }
                    }
                }
            }
        }
    }
    // 收集 .fini_array 已注册的 destructor
    // dcc 在 codegen 阶段把 destructor 写入 .fini_array, 此处只统计大小
    for obj in &bundle.objects {
        for sec in &obj.sections {
            if sec.name == ".fini_array" {
                let n_dtor = (sec.size / 8) as usize;
                for i in 0..n_dtor {
                    let off = i * 8;
                    if off + 8 <= sec.data.len() {
                        let vaddr = u64::from_le_bytes(sec.data[off..off + 8].try_into().unwrap());
                        // 找对应符号
                        for s in &obj.symbols {
                            if s.section == 1
                                && s.value as usize + (obj.sections[1].data.as_ptr() as usize)
                                    == vaddr as usize
                            {
                                cfg.fini_builder.add(&s.name, 0);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 链接并启用 LTO：先读 .dcc.lto 节，做跨 TU 优化后写回新 .o
pub fn link_with_lto(
    inputs: &[PathBuf],
    output: &Path,
    cfg: &LinkConfig,
    bitcodes: &[(String, crate::ir::Module)],
) -> Result<Vec<u8>, Vec<Diagnostic>> {
    // 1. 序列化每个 TU 的位码并合并
    let mut modules: Vec<BitcodeModule> = bitcodes
        .iter()
        .map(|(path, m)| {
            let payload = serialize_module(m, path);
            let mut bc = deserialize_module(&payload).expect("self roundtrip");
            bc.source_path = path.clone();
            bc
        })
        .collect();
    // 2. 跨 TU 优化
    let dead_fns = run_cross_tu_lto(&mut modules);
    // 3. 链接，将死函数符号通过 cfg 传递给链接器剥离
    let mut link_cfg = cfg.clone();
    link_cfg.dead_symbols = dead_fns.clone();
    let bytes = link_multi_tu(inputs, output, &link_cfg)?;
    // 4. 报告被 LTO DCE 删除的函数
    if cfg.verbose && !dead_fns.is_empty() {
        eprintln!("dcc-link: LTO DCE: {} function(s) dead, stripped from output", dead_fns.len());
    }
    Ok(bytes)
}

/// 节 size/data 变化 (如动态节填充、入口桩追加) 后重算 vaddr,
/// 并同步重算符号 vaddr (vaddr = section.vaddr + value)。
fn recompute_section_vaddrs(layout: &mut crate::link::layout::Layout) {
    crate::link::layout::assign_section_addrs(
        &mut layout.sections,
        layout.base_addr,
        layout.file_base,
    );
    for sym in &mut layout.symbols {
        let si = sym.section as usize;
        if sym.section != 0 && si < layout.sections.len() {
            sym.vaddr = layout.sections[si].vaddr + sym.value;
        }
    }
}

/// 从 layout 删除 LTO 判死的函数符号与 `.text.<fn>` 节。
///
/// `retain` 会压缩节/符号下标，而 `output_relas`、`OutputSymbol.section`、
/// `OutputSection.output_index` 保存的都是压缩前的下标。三者都必须同步
/// 重映射：`-r -flto` 会在剥离后把重定位与符号表写出去，下标错位等于把
/// 重定位写到别的节、或让符号指向别的节（产物链接后跳到错误地址）。
fn strip_dead_functions(layout: &mut crate::link::layout::Layout, dead_fns: &[String]) {
    use crate::codegen::shared::elf::STT_SECTION;
    if dead_fns.is_empty() {
        return;
    }
    let dead_set: std::collections::HashSet<&str> = dead_fns.iter().map(|s| s.as_str()).collect();
    let dead_section_names: std::collections::HashSet<String> = dead_fns
        .iter()
        .map(|name| format!(".text.{}", name))
        .collect();

    // 旧下标 -> 新下标；u32::MAX 表示该条目被删。
    let mut sec_map = vec![u32::MAX; layout.sections.len()];
    let mut next = 0u32;
    for (i, sec) in layout.sections.iter().enumerate() {
        if !dead_section_names.contains(sec.name.as_str()) {
            sec_map[i] = next;
            next += 1;
        }
    }
    // 死符号：名字在 dead 集合里、SECTION 符号所在节被删，或符号落在被删节里。
    let sym_dead: Vec<bool> = layout
        .symbols
        .iter()
        .map(|sym| {
            if dead_set.contains(sym.name.as_str())
                || (sym.ty == STT_SECTION && dead_section_names.contains(sym.name.as_str()))
            {
                return true;
            }
            if sym.section != 0 && sym.section != u16::MAX {
                return matches!(sec_map.get(sym.section as usize), None | Some(&u32::MAX));
            }
            false
        })
        .collect();
    let mut sym_map = vec![u32::MAX; layout.symbols.len()];
    next = 0;
    for (i, dead) in sym_dead.iter().enumerate() {
        if !dead {
            sym_map[i] = next;
            next += 1;
        }
    }

    // `retain` 会压缩节下标，而每个 `OutputSymbol.section` / `OutputSection.output_index`
    // 仍是压缩前的值。必须同步重映射：`-r` 产物把 `section` 当 st_shndx 写进
    // `.symtab`，错位后符号会指向别的节（例如 `.rela.text.f113`），宿主链接
    // 报 "relocation against absolute symbol"，dcc 自己链出来则跳到错误地址。
    let old_symbols = std::mem::take(&mut layout.symbols);
    layout.symbols = old_symbols
        .into_iter()
        .zip(sym_dead.iter())
        .filter_map(|(mut sym, &dead)| {
            if dead {
                return None;
            }
            if sym.section != 0 && sym.section != u16::MAX {
                let n = sec_map[sym.section as usize];
                sym.section = n as u16;
                if sym.ty == STT_SECTION {
                    sym.shndx_if_section = n as u16;
                }
            }
            Some(sym)
        })
        .collect();
    layout
        .sections
        .retain(|sec| !dead_section_names.contains(sec.name.as_str()));
    for (i, sec) in layout.sections.iter_mut().enumerate() {
        sec.output_index = i as u32;
    }

    layout.output_relas.retain_mut(|r| {
        let new_sec = sec_map.get(r.section as usize).copied().unwrap_or(u32::MAX);
        let new_sym = sym_map.get(r.sym as usize).copied().unwrap_or(u32::MAX);
        if new_sec == u32::MAX || new_sym == u32::MAX {
            return false;
        }
        r.section = new_sec;
        r.sym = new_sym;
        true
    });
}

/// ET_REL 输出：把 `layout.output_relas` 落成 `.rela.<目标节>`。
///
/// 每条 `Elf64_Rela` 24 字节（offset / info / addend）；`sh_link` 指向
/// `.symtab`、`sh_info` 指向目标节，两者由 `elf_exec::write_elf_internal`
/// 的特殊分支填写。节数据接在最后一个普通节之后，`file_off` 显式给值 ——
/// 新节不参与段分配（`load_segment = u8::MAX`），`assign_section_addrs`
/// 不会为它分配地址。
fn emit_rela_sections(layout: &mut crate::link::layout::Layout) {
    use crate::codegen::shared::elf::{SHT_NOBITS, SHT_RELA};
    use crate::link::layout::{OutputSection, OutputSectionKind};
    if layout.output_relas.is_empty() {
        return;
    }
    let mut by_section: std::collections::BTreeMap<u32, Vec<layout::OutputRela>> =
        std::collections::BTreeMap::new();
    for r in std::mem::take(&mut layout.output_relas) {
        by_section.entry(r.section).or_default().push(r);
    }
    // 与 `write_elf_internal` 的 `cur` 起点一致：最后一个节数据的末尾
    // （NOBITS 不占文件空间），再对齐到 8。
    let mut cursor = layout
        .sections
        .iter()
        .map(|s| {
            if s.ty == SHT_NOBITS {
                s.file_off
            } else {
                s.file_off + s.size
            }
        })
        .max()
        .unwrap_or(0);
    cursor = (cursor + 7) & !7;

    for (sec_idx, mut relas) in by_section {
        let target_name = match layout.sections.get(sec_idx as usize) {
            Some(s) => s.name.clone(),
            None => continue,
        };
        let name = format!(".rela{}", target_name);
        if layout.sections.iter().any(|s| s.name == name) {
            continue;
        }
        // 同节内按 offset 排序，保证产物字节确定。
        relas.sort_by_key(|r| (r.offset, r.sym));
        let mut data = Vec::with_capacity(relas.len() * 24);
        for r in &relas {
            data.extend_from_slice(&r.offset.to_le_bytes());
            let info = ((r.sym as u64) << 32) | (r.rel_type as u64);
            data.extend_from_slice(&info.to_le_bytes());
            data.extend_from_slice(&r.addend.to_le_bytes());
        }
        let size = data.len() as u64;
        let output_index = layout.sections.len() as u32;
        layout.sections.push(OutputSection {
            kind: OutputSectionKind::Named(name.clone()),
            name,
            sh_name_off: 0,
            ty: SHT_RELA,
            flags: 0,
            align: 8,
            data,
            size,
            entsize: 24,
            output_index,
            load_segment: u8::MAX,
            vaddr: 0,
            file_off: cursor,
            input_offsets: Vec::new(),
            input_sections: Vec::new(),
        });
        cursor = (cursor + size + 7) & !7;
    }
}

/// 为可执行文件合成 _start 桩 (仅当 _start 不存在且 entry=_start 时).
/// _start 调用 main(argc=0, argv=NULL, envp=NULL) 然后 exit(return).
/// 支持 x86_64, aarch64, riscv64, arm, mips/mips64 架构.
fn ensure_start_stub(layout: &mut crate::link::layout::Layout) {
    use crate::codegen::shared::elf::{STB_GLOBAL, STT_FUNC};
    use crate::link::layout::{OutputSectionKind, OutputSymbol};
    // 如果已存在 _start 或不是可执行文件, 跳过
    // PIE 同样需要入口桩: _start 桩全部由 PC-relative 指令构成, 位置无关。
    if layout.symbols.iter().any(|s| s.name == "_start") {
        return;
    }
    if layout.is_shared {
        return;
    }
    // 没有 main 就没有可挂的入口桩
    if !layout.symbols.iter().any(|s| s.name == "main") {
        return;
    }
    // 找 .text 输出节
    let text_idx = match layout
        .sections
        .iter()
        .position(|s| s.kind == OutputSectionKind::Text)
    {
        Some(i) => i,
        None => return,
    };
    let text_old_size = layout.sections[text_idx].size;

    let code: Vec<u8> = match layout.arch {
        ArchKind::X86_64 => vec![
            0x48, 0x31, 0xff, // xor rdi,rdi
            0x48, 0x31, 0xf6, // xor rsi,rsi
            0x48, 0x31, 0xd2, // xor rdx,rdx
            0xe8, 0, 0, 0, 0, // call rel32 (随后 patch)
            0x48, 0x89, 0xc7, // mov rdi,rax
            0xb8, 0x3c, 0, 0, 0, // mov eax,60
            0x0f, 0x05, // syscall
        ],
        ArchKind::AArch64 => vec![
            0xe0, 0x03, 0x00, 0xaa, // mov x0, xzr
            0xe1, 0x03, 0x00, 0xaa, // mov x1, xzr
            0xe2, 0x03, 0x00, 0xaa, // mov x2, xzr
            0, 0, 0, 0, // bl main (随后 patch)
            0xa8, 0x0b, 0x80, 0xd2, // mov x8, #93
            0x01, 0x00, 0x00, 0xd4, // svc #0
        ],
        ArchKind::RiscV64 | ArchKind::RiscV32 => vec![
            0x13, 0x05, 0x00, 0x00, // addi a0, x0, 0
            0x93, 0x05, 0x00, 0x00, // addi a1, x0, 0
            0x13, 0x06, 0x00, 0x00, // addi a2, x0, 0
            0, 0, 0, 0, // jal ra, main (随后 patch)
            0x93, 0x08, 0xd0, 0x05, // addi a7, x0, 93
            0x73, 0x00, 0x00, 0x00, // ecall
        ],
        ArchKind::Mips | ArchKind::Mips64 => vec![
            0x24, 0x04, 0x00, 0x00, // addiu $a0, $zero, 0
            0x24, 0x05, 0x00, 0x00, // addiu $a1, $zero, 0
            0x24, 0x06, 0x00, 0x00, // addiu $a2, $zero, 0
            0x0c, 0x00, 0x00, 0x00, // jal main (随后 patch, 大端)
            0x00, 0x00, 0x00, 0x00, // nop (delay slot)
            0x00, 0x40, 0x20, 0x25, // move $a0, $v0
            0x24, 0x02, 0x0f, 0xa1, // addiu $v0, $zero, 4001
            0x00, 0x00, 0x00, 0x0c, // syscall
        ],
        ArchKind::Arm => vec![
            0x00, 0x00, 0xa0, 0xe3, // mov r0, #0
            0x01, 0x00, 0xa0, 0xe3, // mov r1, #0
            0x02, 0x00, 0xa0, 0xe3, // mov r2, #0
            0, 0, 0, 0, // bl main (随后 patch)
            0x01, 0x70, 0xa0, 0xe3, // mov r7, #1
            0x00, 0x00, 0x00, 0xef, // svc #0
        ],
    };

    // 追加到 .text 节
    let stub_off = layout.sections[text_idx].data.len();
    let stub_len = code.len() as u64;
    {
        let text = &mut layout.sections[text_idx];
        text.data.extend_from_slice(&code);
        text.size += stub_len;
    }
    // stub 追加改变了 .text 大小: 重算 vaddr, 否则与文件偏移错位
    recompute_section_vaddrs(layout);

    // `.text` 变长会把**位于后面的**符号整体后移（`.text.*` 函数节尤其常见），
    // 所以跳转位移必须在重算之后按新地址打补丁 —— 用追加前捕获的 main 地址
    // 会让 `_start` 跳到 `main - stub_len`（静态链产物一跑就 SIGSEGV）。
    let start_vaddr = layout.sections[text_idx].vaddr + text_old_size;
    let main_vaddr = match layout.symbols.iter().find(|s| s.name == "main") {
        Some(s) => s.vaddr,
        None => return,
    };
    let text = &mut layout.sections[text_idx];
    patch_start_stub_call(&mut text.data[stub_off..], layout.arch, start_vaddr, main_vaddr);

    // 添加 _start 输出符号
    layout.symbols.push(OutputSymbol {
        name: "_start".into(),
        value: text_old_size,
        vaddr: start_vaddr,
        size: stub_len,
        bind: STB_GLOBAL,
        ty: STT_FUNC,
        kind: STT_FUNC,
        visibility: 0,
        section: text_idx as u16,
        shndx_if_section: 0,
    });
    layout.entry = start_vaddr;
}

/// 给 `_start` 桩里的 `call main` 填位移。
///
/// 必须在 `.text` 追加桩、`recompute_section_vaddrs` 之后再调用：桩自身把
/// `.text` 撑长了 `stub_len`，任何排在它后面的代码节都会前移，用旧地址算出的
/// 位移会指到 `main` 前面若干字节（静态可执行文件入口即跳飞）。
fn patch_start_stub_call(data: &mut [u8], arch: ArchKind, start_vaddr: u64, main_vaddr: u64) {
    match arch {
        ArchKind::X86_64 => {
            // call rel32：指令在 +9，rel32 在 [10..14]，下一条指令 = +14
            let call_next = start_vaddr + 14;
            let rel32 = (main_vaddr.wrapping_sub(call_next)) as i32 as u32;
            data[10..14].copy_from_slice(&rel32.to_le_bytes());
        },
        ArchKind::AArch64 => {
            // BL：指令在 +12，PC = 指令地址（A64 无 +8 偏移）
            let call_next = start_vaddr + 12;
            let off = ((main_vaddr.wrapping_sub(call_next)) as i64 / 4) as i32;
            let insn = 0x9400_0000u32 | ((off as u32) & 0x03ff_ffff);
            data[12..16].copy_from_slice(&insn.to_le_bytes());
        },
        ArchKind::RiscV64 | ArchKind::RiscV32 => {
            // JAL：立即数按 imm[20|10:1|11|19:12] 打散
            let call_next = start_vaddr + 12;
            let imm = ((main_vaddr.wrapping_sub(call_next)) as i64 / 4) as i32 as u32;
            let mut insn = 0x6fu32 | (1 << 7); // jal ra
            insn |= ((imm >> 20) & 1) << 31;
            insn |= ((imm >> 1) & 0x3ff) << 21;
            insn |= ((imm >> 11) & 1) << 20;
            insn |= ((imm >> 12) & 0xff) << 12;
            data[12..16].copy_from_slice(&insn.to_le_bytes());
        },
        ArchKind::Mips | ArchKind::Mips64 => {
            // JAL 目标按绝对地址 (PC+4)/4 的低 26 位编码，不依赖桩位置
            let target = (main_vaddr / 4) as u32;
            let insn = 0x0c00_0000u32 | (target & 0x03ff_ffff);
            data[12..16].copy_from_slice(&insn.to_be_bytes());
        },
        ArchKind::Arm => {
            // BL：指令在 +12，ARM 流水线 PC = 指令地址 + 8
            let call_next = start_vaddr + 12 + 8;
            let off = ((main_vaddr.wrapping_sub(call_next)) as i64 / 4) as i32;
            let insn = 0x0b00_0000u32 | ((off as u32) & 0x00ff_ffff);
            data[12..16].copy_from_slice(&insn.to_le_bytes());
        },
    }
}

/// vDSO 集成: 解析 vDSO ELF 并嵌入输出布局.
///
/// 生成:
///   - `.text.vdso` 节: 包含 vDSO .text 载荷 (可执行, 只读)
///   - `.note.GNU-vdso` 节: 包含 vDSO 元信息 (namesz/descsz/type + 符号表摘要)
///   - vDSO 符号: 每个 FUNC 符号加入输出符号表 (STB_GLOBAL, STT_FUNC)
///
/// 布局位置:
///   - `.text.vdso` 放在 .text 之后, 同属段 0 (R+X)
///   - `.note.GNU-vdso` 作为 note 节, 不加载 (flags=0)
fn embed_vdso(
    layout: &mut crate::link::layout::Layout,
    vdso_path: &Path,
    verbose: bool,
) -> Result<(), Vec<Diagnostic>> {
    use crate::codegen::shared::elf::{
        SHF_ALLOC, SHF_EXECINSTR, SHT_NOTE, SHT_PROGBITS, STB_GLOBAL, STT_FUNC,
    };
    use crate::link::layout::{OutputSection, OutputSectionKind, OutputSymbol};

    // 1. 解析 vDSO ELF
    let info = vdso::parse_vdso(vdso_path).map_err(|e| {
        diag("E0305", format!("failed to parse vDSO '{}': {}", vdso_path.display(), e))
    })?;

    if verbose {
        eprintln!(
            "dcc-link: embedding vDSO '{}' ({} bytes text, {} symbols)",
            info.source_path,
            info.text_size,
            info.symbols.len()
        );
    }

    // 2. 找 .text 节的位置, 在其后插入 .text.vdso
    let text_idx = layout
        .sections
        .iter()
        .position(|s| s.kind == OutputSectionKind::Text);

    // 3. 创建 .text.vdso 节
    let vdso_text_name = ".text.vdso".to_string();
    let vdso_text_size = info.text.len() as u64;
    let new_idx = layout.sections.len() as u32;

    let vdso_text_section = OutputSection {
        kind: OutputSectionKind::Named(vdso_text_name.clone()),
        name: vdso_text_name,
        sh_name_off: 0,
        ty: SHT_PROGBITS,
        flags: SHF_ALLOC | SHF_EXECINSTR,
        align: 16,
        data: info.text.clone(),
        size: vdso_text_size,
        entsize: 0,
        output_index: new_idx,
        load_segment: 0, // 段 0: R+X
        vaddr: 0,        // 稍后由 recompute_section_vaddrs 分配
        file_off: 0,
        input_offsets: Vec::new(),
        input_sections: Vec::new(),
    };

    // 插入到 .text 之后 (如果有), 否则追加到末尾
    if let Some(idx) = text_idx {
        layout.sections.insert(idx + 1, vdso_text_section);
        // 更新后续节的 output_index
        for i in (idx + 2)..layout.sections.len() {
            layout.sections[i].output_index = i as u32;
        }
    } else {
        layout.sections.push(vdso_text_section);
    }

    let vdso_text_section_idx = text_idx.map(|i| i + 1).unwrap_or(new_idx as usize);
    // vaddr 此时尚未分配 (recompute_section_vaddrs 在步骤 6 调用),
    // 先用 0 占位; 符号 vaddr 在步骤 7 重算.
    let vdso_text_vaddr_base = 0u64;

    // 4. 添加 vDSO 符号到输出符号表
    let mut vdso_syms: Vec<OutputSymbol> = Vec::new();
    for (name, sym) in &info.symbols {
        let sym_vaddr = vdso_text_vaddr_base + sym.text_offset;
        vdso_syms.push(OutputSymbol {
            name: name.clone(),
            value: sym.text_offset,
            vaddr: sym_vaddr,
            size: sym.size,
            bind: STB_GLOBAL,
            ty: STT_FUNC,
            kind: STT_FUNC,
            visibility: 0,
            section: vdso_text_section_idx as u16,
            shndx_if_section: 0,
        });
    }
    layout.symbols.extend(vdso_syms);

    // 5. 创建 .note.GNU-vdso 节 (元信息)
    // 格式: namesz(4) + descsz(4) + type(4) + name + desc
    // name = "GNU\0", type = 0x100 (NT_GNU_VDSO, 自定义)
    // desc = vDSO 符号数量(8) + text_size(8)
    let note_name = b"GNU\0";
    let namesz = note_name.len() as u32;
    let desc_data: Vec<u8> = {
        let mut d = Vec::new();
        d.extend_from_slice(&(info.symbols.len() as u64).to_le_bytes());
        d.extend_from_slice(&info.text_size.to_le_bytes());
        d
    };
    let descsz = desc_data.len() as u32;
    let name_pad = (4 - (namesz % 4)) % 4;
    let desc_pad = (4 - (descsz % 4)) % 4;

    let mut note_data = Vec::new();
    note_data.extend_from_slice(&namesz.to_le_bytes());
    note_data.extend_from_slice(&descsz.to_le_bytes());
    note_data.extend_from_slice(&0x100u32.to_le_bytes()); // NT_GNU_VDSO (自定义)
    note_data.extend_from_slice(note_name);
    note_data.resize(note_data.len() + name_pad as usize, 0);
    note_data.extend_from_slice(&desc_data);
    note_data.resize(note_data.len() + desc_pad as usize, 0);

    let note_name_str = ".note.GNU-vdso".to_string();
    let note_idx = layout.sections.len() as u32;
    let note_size = note_data.len() as u64;
    let note_section = OutputSection {
        kind: OutputSectionKind::Note,
        name: note_name_str,
        sh_name_off: 0,
        ty: SHT_NOTE,
        flags: 0, // 不加载, 仅调试
        align: 4,
        data: note_data,
        size: note_size,
        entsize: 0,
        output_index: note_idx,
        load_segment: 0,
        vaddr: 0,
        file_off: 0,
        input_offsets: Vec::new(),
        input_sections: Vec::new(),
    };
    layout.sections.push(note_section);

    // 6. 重算 vaddr (vDSO 节已加入)
    recompute_section_vaddrs(layout);

    // 7. 更新符号 vaddr (因为 .text.vdso 的 vaddr 可能变了)
    let vdso_text_vaddr = layout.sections[vdso_text_section_idx].vaddr;
    for sym in &mut layout.symbols {
        if sym.section == vdso_text_section_idx as u16 {
            sym.vaddr = vdso_text_vaddr + sym.value;
        }
    }

    Ok(())
}

/// -r + LTO 模式: 从输入对象中提取 .dcc.lto 节, 运行跨 TU 优化,
/// 将合并后的位码作为 .dcc.lto 节嵌入输出 (替代 host objcopy).
/// 同时剥离被 LTO DCE 判定为 dead 的 LOCAL 符号.
/// 重定位引用到的 FUNC 符号名（LTO 存活的「地址被取用」来源，剥离前也用它
/// 做兜底保护）。
///
/// `.eh_frame` / `.debug_*` 里的重定位对**每个已编译函数**都存在：FDE 的
/// initial location 必须指向函数自身，调试点同理。它们是 unwind / 调试元数据，
/// 不是「函数地址被数据槽取用」。若把它们也当成引用，`-ffunction-sections`
/// 下任何独立成节的 static 函数都会永久存活，跨 TU DCE 失效（实测回归：
/// `lto_link_strips_unreferenced_static` 的 `dead_fn` 只剩 FDE 重定位却被判活）。
fn reloc_referenced_funcs(layout: &layout::Layout) -> std::collections::HashSet<String> {
    fn is_metadata(name: &str) -> bool {
        name == ".eh_frame" || name == ".eh_frame_hdr" || name.starts_with(".debug")
    }
    layout
        .output_relas
        .iter()
        .filter(|r| {
            layout
                .sections
                .get(r.section as usize)
                .map(|s| !is_metadata(&s.name))
                .unwrap_or(true)
        })
        .filter_map(|r| layout.symbols.get(r.sym as usize))
        .filter(|s| s.ty == crate::codegen::shared::elf::STT_FUNC && !s.name.is_empty())
        .map(|s| s.name.clone())
        .collect()
}

fn inject_lto_section_from_bundle(
    layout: &mut layout::Layout,
    bundle: &InputBundle,
    verbose: bool,
) {
    use crate::codegen::shared::elf::SHT_PROGBITS;
    use crate::link::layout::{OutputSection, OutputSectionKind};

    // 0. 收集输入 ELF 中的 LOCAL 函数名 (static 函数)
    let mut local_fn_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for obj in &bundle.objects {
        for sym in &obj.symbols {
            if sym.bind == crate::codegen::shared::elf::STB_LOCAL
                && sym.ty == crate::codegen::shared::elf::STT_FUNC
            {
                local_fn_names.insert(sym.name.clone());
            }
        }
    }

    // 1. WPA：只读 .dcc.lto 的**摘要表**，不反序列化任何函数体。
    //    调用图 / jump function / 虚拟 clone 全部在这一步算完。
    let mut summaries: Vec<crate::lto::LtoUnit> = Vec::new();
    for obj in &bundle.objects {
        for sec in &obj.sections {
            if sec.name == ".dcc.lto" && !sec.data.is_empty() {
                if let Ok(u) = lto_bitcode::deserialize_summaries(&sec.data) {
                    summaries.push(u);
                }
            }
        }
    }
    // 根 = 全局可见函数符号 + 标准入口。LOCAL 函数只能经调用图传递可达。
    let mut roots: Vec<String> = vec!["main", "_start", "_init", "_fini", "call_init", "call_fini"]
        .into_iter()
        .map(str::to_string)
        .collect();
    for obj in &bundle.objects {
        for sym in &obj.symbols {
            if sym.ty == crate::codegen::shared::elf::STT_FUNC
                && sym.bind != crate::codegen::shared::elf::STB_LOCAL
                && !sym.name.is_empty()
            {
                roots.push(sym.name.clone());
            }
        }
    }
    // 地址被取出、但从不被**直接 call** 的函数（函数指针表：Lua 的 `luaL_Reg`
    // 注册表、`.init_array`、数据槽里的回调）在调用图里没有入边。只看 call 边
    // 会把它们判成 dead，`strip_dead_functions` 随即删掉 `.text.<name>` 与符号，
    // 数据槽里的指针就指向已删除的节（实测 `-r -flto` 的 Lua 里 `type`/`print`/
    // `string.format` 全变成非函数值）。任何重定位引用到的 FUNC 符号都并入根
    // （unwind / 调试元数据除外，见 `reloc_referenced_funcs`）。
    let reloc_refs = reloc_referenced_funcs(layout);
    roots.extend(reloc_refs.iter().cloned());
    let wpa = crate::lto::build_wpa(summaries);
    let wpa_plan = crate::lto::plan(&wpa, &roots);
    if verbose || std::env::var_os("DCC_LTO_WPA_DUMP").is_some() {
        eprintln!(
            "dcc-link: -r LTO WPA: live={} dead={} clones={}",
            wpa_plan.live.len(),
            wpa_plan.dead.len(),
            wpa_plan.clones.len()
        );
    }

    // 2. LTRANS：此时才反序列化函数体，且 pass 只处理 WPA 判活的那些函数。
    //    各模块的 pass 只共享只读的 `plan` / 全局常量表，互不依赖，因此按模块
    //    切块并行；拼接顺序固定为输入模块序，产物字节与串行路径一致。
    let payloads: Vec<&[u8]> = bundle
        .objects
        .iter()
        .flat_map(|obj| obj.sections.iter())
        .filter(|sec| sec.name == ".dcc.lto" && !sec.data.is_empty())
        .map(|sec| sec.data.as_slice())
        .collect();
    let total_bytes: usize = payloads.iter().map(|p| p.len()).sum();
    let workers = lto_bitcode::lto_worker_count(payloads.len(), total_bytes);
    if payloads.is_empty() {
        // `-c -flto` 不再发位码（只有 `-r` 合并消费它）。到这里说明输入
        // 目标文件里没有 `.dcc.lto`，跨 TU 优化不会发生 —— 明说，不要让
        // 用户以为 `-flto` 生效了。
        eprintln!(
            "dcc-link: warning: -r -flto: inputs carry no .dcc.lto bitcode, so no cross-TU \
             LTO ran (bitcode is only emitted by `-r` itself; pass .c sources to -r)"
        );
        return;
    }

    // 2a. 首选函数级按需读取（v3 载荷）：摘要里已带每个函数记录的偏移与
    //     体内引用名摘要，因此「只反序列化 live 且可能被 const 传播改写的
    //     函数」，其余函数在输出时按原字节切片 —— 不再整模块 decode+encode。
    //     v1/v2 旧对象或 `DCC_LTO_LAZY=0` 时回退到下面的全量路径。
    let lazy_disabled = matches!(std::env::var("DCC_LTO_LAZY").as_deref(), Ok("0"));
    let all_v3 = payloads
        .iter()
        .all(|p| lto_bitcode::payload_version(p) == Some(3));
    let mut dead_fns: Vec<String> = Vec::new();
    let mut merged_payload = Vec::with_capacity(total_bytes);
    let mut lazy_stats: Option<(usize, usize, usize)> = None;
    let mut done = false;
    if all_v3 && !lazy_disabled {
        match lto_bitcode::run_ltrans_lazy(
            &payloads,
            &wpa_plan,
            &lto_bitcode::LtoConfig::default_opt(),
            Some(&local_fn_names),
            workers,
        ) {
            Ok(out) => {
                dead_fns = out.dead;
                dead_fns.extend(out.local_dead);
                for p in &out.payloads {
                    merged_payload.extend_from_slice(p);
                }
                lazy_stats = Some((out.modules, out.functions, out.decoded));
                done = true;
            },
            Err(e) => {
                if verbose {
                    eprintln!(
                        "dcc-link: -r LTO lazy path unavailable ({}), falling back to full decode",
                        e
                    );
                }
            },
        }
    }

    if !done {
        // 全量路径：反序列化所有函数体 → LTRANS → 重新序列化整个模块。
        let mut bc_modules = lto_bitcode::deserialize_modules(&payloads, workers);
        if bc_modules.is_empty() {
            if verbose {
                eprintln!("dcc-link: -r LTO: no valid .dcc.lto payloads in inputs");
            }
            return;
        }
        if verbose {
            eprintln!(
                "dcc-link: -r LTO LTRANS: {} module(s), {} bytes, {} worker(s)",
                bc_modules.len(),
                total_bytes,
                workers
            );
        }
        // `dead` 只驱动 LTRANS 的 body 级 pass；`local_dead` 是被剥离的 static
        // 函数。两者都不直接当符号集合删活代码：摘要调用图看不到间接调用。
        let (mut dead, local_dead) = lto_bitcode::run_ltrans(
            &mut bc_modules,
            &lto_bitcode::LtoConfig::default_opt(),
            &wpa_plan,
            Some(&local_fn_names),
            workers,
        );
        dead.extend(local_dead);
        dead_fns = dead;
        for payload in lto_bitcode::serialize_modules(&bc_modules, workers) {
            merged_payload.extend_from_slice(&payload);
        }
    }

    if let Some((modules, functions, decoded)) = lazy_stats {
        if verbose {
            eprintln!(
                "dcc-link: -r LTO lazy: {} module(s), {}/{} function body(ies) decoded, \
                 the rest copied verbatim",
                modules, decoded, functions
            );
        }
    }

    if verbose && !dead_fns.is_empty() {
        eprintln!("dcc-link: -r LTO: {} dead function(s) stripped", dead_fns.len());
    }

    // 4. 把合并后的位码写回 `.dcc.lto`。
    //    输入各 TU 的 `.dcc.lto` 已经被 layout 合并成**一个**同名输出节，
    //    并且它的 file_off/vaddr 已参与地址分配。这里必须就地替换载荷：
    //    早先的实现 `push` 一个新节，而新节的 file_off 仍是 0，写入器按
    //    `file_off` 定位 → 几 MB 位码直接盖在 `.text`（0x120 起）上，
    //    `-r -flto` 产物里的机器码被毁，节表里还会出现两个 `.dcc.lto`。
    let payload_len = merged_payload.len();
    if let Some(existing) = layout.sections.iter_mut().find(|s| s.name == ".dcc.lto") {
        existing.data = std::mem::take(&mut merged_payload);
        existing.size = payload_len as u64;
        existing.input_offsets.clear();
        existing.input_sections.clear();
    } else {
        let sec_idx = layout.sections.len() as u32;
        layout.sections.push(OutputSection {
            kind: OutputSectionKind::Named(".dcc.lto".to_string()),
            name: ".dcc.lto".to_string(),
            sh_name_off: 0,
            ty: SHT_PROGBITS,
            flags: 0, // 不加载, 仅 LTO 元数据
            align: 1,
            data: std::mem::take(&mut merged_payload),
            size: payload_len as u64,
            entsize: 0,
            output_index: sec_idx,
            load_segment: 0,
            vaddr: 0,
            file_off: 0,
            input_offsets: Vec::new(),
            input_sections: Vec::new(),
        });
    }

    // 5. 从 layout 符号表中剥离 dead 函数符号, 并移除对应节。
    //    双保险：仍被任何（非 unwind / 调试）重定位引用的函数名不得剥离 ——
    //    WPA 的根集已经并入地址被取出的函数，这里再挡一次，避免将来改根集时
    //    静默删掉数据槽目标。
    {
        let referenced = reloc_referenced_funcs(layout);
        dead_fns.retain(|n| !referenced.contains(n));
    }
    strip_dead_functions(layout, &dead_fns);

    // 6. 载荷长度与 dead 节移除都改变了节大小；`file_off` 是布局期按旧尺寸
    //    算出来的，不重算就会让后续节写在自己偏移之外（互相覆盖）。
    recompute_section_vaddrs(layout);

    if verbose {
        eprintln!("dcc-link: -r LTO: embedded .dcc.lto section ({} bytes)", payload_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::shared::elf::{self, ElfRela, ElfSym, STB_GLOBAL, STT_FUNC, STV_DEFAULT};

    fn build_minimal_obj(_name: &str, syms: &[ElfSym], text: &[u8]) -> Vec<u8> {
        elf::build_elf_rel_x86_64(
            text,
            &[],
            &[],
            0,
            &[],
            0,
            16,
            16,
            16,
            16,
            16,
            syms,
            &[],
            &[],
            &[],
            &[],
            &[], // comdat_groups
        )
    }

    #[test]
    fn link_two_object_executable() {
        let dir = std::env::temp_dir();
        let p1 = dir.join("dcc-link-1.o");
        let p2 = dir.join("dcc-link-2.o");
        // a.c: 导出 helper
        let a_sym = ElfSym {
            name: "helper".into(),
            section: 1,
            value: 0,
            size: 4,
            bind: STB_GLOBAL,
            ty: STT_FUNC,
            visibility: STV_DEFAULT,
        };
        let a = build_minimal_obj("a", &[a_sym], &[0xb8, 0x2a, 0, 0, 0, 0xc3]);
        // b.c: 导出 main，引用 helper
        let b_sym = ElfSym {
            name: "main".into(),
            section: 1,
            value: 0,
            size: 10,
            bind: STB_GLOBAL,
            ty: STT_FUNC,
            visibility: STV_DEFAULT,
        };
        // call helper; mov $0,%eax; ret
        // e8 <rel32> ; b8 00 00 00 00 ; c3
        let b_text = vec![0xe8, 0, 0, 0, 0, 0xb8, 0, 0, 0, 0, 0xc3];
        let mut b_syms = vec![b_sym];
        // 添加对 helper 的 undefined 引用
        b_syms.push(ElfSym {
            name: "helper".into(),
            section: 0,
            value: 0,
            size: 0,
            bind: STB_GLOBAL,
            ty: STT_FUNC,
            visibility: STV_DEFAULT,
        });
        let b_relocs = vec![ElfRela {
            offset: 1,
            sym_index: 1,
            rel_type: 4,
            addend: -4,
        }];
        let b = elf::build_elf_rel_x86_64(
            &b_text,
            &[],
            &[],
            0,
            &[],
            0,
            16,
            16,
            16,
            16,
            16,
            &b_syms,
            &b_relocs,
            &[],
            &[],
            &[],
            &[], // comdat_groups
        );
        std::fs::write(&p1, &a).unwrap();
        std::fs::write(&p2, &b).unwrap();
        let cfg = LinkConfig {
            entry: "main".into(),
            ..LinkConfig::default()
        };
        let bytes =
            link_multi_tu(&[p1.clone(), p2.clone()], Path::new("test.out"), &cfg).expect("link ok");
        // 头 4 字节是 ELF magic
        assert_eq!(&bytes[0..4], b"\x7fELF");
        let _ = std::fs::remove_file(p1);
        let _ = std::fs::remove_file(p2);
    }

    #[test]
    fn embed_vdso_adds_text_and_note_sections() {
        // 构造一个最小 vDSO ELF
        let shstrtab = b"\0.text\0.symtab\0.strtab\0.shstrtab\0";
        let text = b"\x90\x90\x90\x90\xc3"; // nop*4 ; ret
        let mut strtab = vec![0u8];
        strtab.extend_from_slice(b"__vdso_clock_gettime");
        strtab.push(0);
        let strtab_clock_off = 1usize;

        let mut out = vec![0u8; 64];
        let text_off = out.len();
        out.extend_from_slice(text);
        let symtab_off = out.len();
        out.resize(out.len() + 24, 0); // null sym
        out.extend_from_slice(&(strtab_clock_off as u32).to_le_bytes());
        out.push((1 << 4) | 2); // GLOBAL FUNC
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&5u64.to_le_bytes());

        let strtab_off = out.len();
        out.extend_from_slice(&strtab);
        let shstrtab_off = out.len();
        out.extend_from_slice(shstrtab);
        while !out.len().is_multiple_of(8) {
            out.push(0);
        }
        let sh_off = out.len();
        out.resize(out.len() + 5 * 64, 0);

        out[0..4].copy_from_slice(&elf::ELFMAG);
        out[4] = elf::ELFCLASS64;
        out[5] = elf::ELFDATA2LSB;
        out[6] = elf::EV_CURRENT;
        out[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        out[18..20].copy_from_slice(&elf::EM_X86_64.to_le_bytes());
        out[20..24].copy_from_slice(&1u32.to_le_bytes());
        out[40..48].copy_from_slice(&(sh_off as u64).to_le_bytes());
        out[58..60].copy_from_slice(&64u16.to_le_bytes());
        out[60..62].copy_from_slice(&5u16.to_le_bytes());
        out[62..64].copy_from_slice(&4u16.to_le_bytes());

        let write_sh = |buf: &mut Vec<u8>,
                        idx: usize,
                        name_off: u32,
                        sh_type: u32,
                        flags: u64,
                        addr: u64,
                        offset: u64,
                        size: u64,
                        link: u32,
                        info: u32,
                        addralign: u64,
                        entsize: u64| {
            let base = sh_off + idx * 64;
            buf[base..base + 4].copy_from_slice(&name_off.to_le_bytes());
            buf[base + 4..base + 8].copy_from_slice(&sh_type.to_le_bytes());
            buf[base + 8..base + 16].copy_from_slice(&flags.to_le_bytes());
            buf[base + 16..base + 24].copy_from_slice(&addr.to_le_bytes());
            buf[base + 24..base + 32].copy_from_slice(&offset.to_le_bytes());
            buf[base + 32..base + 40].copy_from_slice(&size.to_le_bytes());
            buf[base + 40..base + 44].copy_from_slice(&link.to_le_bytes());
            buf[base + 44..base + 48].copy_from_slice(&info.to_le_bytes());
            buf[base + 48..base + 56].copy_from_slice(&addralign.to_le_bytes());
            buf[base + 56..base + 64].copy_from_slice(&entsize.to_le_bytes());
        };
        write_sh(&mut out, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        write_sh(
            &mut out,
            1,
            1,
            elf::SHT_PROGBITS,
            0x6,
            0,
            text_off as u64,
            text.len() as u64,
            0,
            0,
            1,
            0,
        );
        write_sh(&mut out, 2, 7, elf::SHT_SYMTAB, 0, 0, symtab_off as u64, 48, 3, 1, 8, 24);
        write_sh(
            &mut out,
            3,
            15,
            elf::SHT_STRTAB,
            0,
            0,
            strtab_off as u64,
            strtab.len() as u64,
            0,
            0,
            1,
            0,
        );
        write_sh(
            &mut out,
            4,
            23,
            elf::SHT_STRTAB,
            0,
            0,
            shstrtab_off as u64,
            shstrtab.len() as u64,
            0,
            0,
            1,
            0,
        );

        // 写 vDSO 到临时文件
        let dir = std::env::temp_dir();
        let vdso_path = dir.join("dcc-test-vdso.so");
        std::fs::write(&vdso_path, &out).unwrap();

        // 构造一个最小 layout
        let mut layout = crate::link::layout::Layout {
            is_pie: false,
            is_shared: false,
            arch: crate::debug::ArchKind::X86_64,
            base_addr: 0x400000,
            file_base: 0x1000,
            sections: vec![crate::link::layout::OutputSection {
                kind: crate::link::layout::OutputSectionKind::Text,
                name: ".text".into(),
                sh_name_off: 0,
                ty: elf::SHT_PROGBITS,
                flags: elf::SHF_ALLOC | elf::SHF_EXECINSTR,
                align: 16,
                data: vec![0xc3], // ret
                size: 1,
                entsize: 0,
                output_index: 0,
                load_segment: 0,
                vaddr: 0x401000,
                file_off: 0x1000,
                input_offsets: Vec::new(),
                input_sections: Vec::new(),
            }],
            segments: Vec::new(),
            symbols: Vec::new(),
            entry: 0x401000,
            has_symtab: true,
            has_dynamic: false,
            n_locals: 0,
            output_relas: Vec::new(),
            needed: Vec::new(),
            dynamic_linker: None,
            comdat_groups: Vec::new(),
        };

        // 调用 embed_vdso
        embed_vdso(&mut layout, &vdso_path, false).expect("embed_vdso ok");

        // 验证: .text.vdso 节存在
        let vdso_text = layout.sections.iter().find(|s| s.name == ".text.vdso");
        assert!(vdso_text.is_some(), ".text.vdso section should exist");
        let vdso_text = vdso_text.unwrap();
        assert_eq!(vdso_text.data, text);
        assert_eq!(vdso_text.size, 5);

        // 验证: .note.GNU-vdso 节存在
        let vdso_note = layout.sections.iter().find(|s| s.name == ".note.GNU-vdso");
        assert!(vdso_note.is_some(), ".note.GNU-vdso section should exist");
        let vdso_note = vdso_note.unwrap();
        assert_eq!(vdso_note.ty, elf::SHT_NOTE);
        assert!(vdso_note.size > 0);

        // 验证: vDSO 符号存在
        let vdso_sym = layout
            .symbols
            .iter()
            .find(|s| s.name == "__vdso_clock_gettime");
        assert!(vdso_sym.is_some(), "__vdso_clock_gettime symbol should exist");
        let vdso_sym = vdso_sym.unwrap();
        assert_eq!(vdso_sym.bind, elf::STB_GLOBAL);
        assert_eq!(vdso_sym.ty, elf::STT_FUNC);

        let _ = std::fs::remove_file(vdso_path);
    }
}
