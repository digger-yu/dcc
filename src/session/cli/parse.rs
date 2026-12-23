pub fn parse(args: &[String]) -> Result<Config, CliError> {
    // 响应文件展开: @file -> 文件内容分词后的参数列表
    let expanded = expand_response_files(args)?;
    let args = &expanded;
    let mut inputs: Vec<PathBuf> = vec![];
    let mut output = PathBuf::from("a.out");
    let mut output_explicit = false;
    let mut opt: u8 = 0;
    let mut size_opt = false;
    // `D813`：默认档跟着 gcc 15 走 —— gcc 15.3.0 裸档即 `-std=gnu23`（实测 `__STDC_VERSION__` 交 `202311L`），
    // 本站从前裸档是 gnu11 ⇒ C23 的拼法（`thread_local`／两参 `static_assert`／推导位 `auto`）在默认档被拒 = 过拒真程序。
    // 内核那一路不受影响：它自己带 `-std=gnu11`（explicit 那一支照旧走 `StdMode::Gnu11`）。
    let mut std = StdMode::Gnu23;
    let mut target = TargetTriple::host();
    let mut freestanding = false;
    let mut link_static = false;
    let mut static_libstdcxx = false;
    let mut permissive = false;
    let mut gnu89_inline = false;
    let mut cxx_native_mode = crate::cpp::feature_matrix::CxxNativeMode::default();
    let mut include_paths: Vec<PathBuf> = vec![];
    let mut system_paths: Vec<PathBuf> = vec![];
    let mut quote_paths: Vec<PathBuf> = vec![];
    let mut after_paths: Vec<PathBuf> = vec![];
    let mut defines: Vec<(String, Option<String>)> = vec![];
    let mut dump_ast = false;
    let mut verbose = false;
    let mut relocatable = false;
    let mut emit_asm = false;
    let mut asm_fallback = AsmFallback::default();
    let mut preprocess_only = false;
    let mut dump_macros = false;
    let mut no_linemarkers = false;
    let mut preprocessed_input = false;
    let mut force_includes: Vec<String> = vec![];
    let mut pch_opts = crate::preproc::PchOptions::default();
    let mut syntax_only = false;
    let mut emit_module_file: Option<PathBuf> = None;
    let mut dep_file: Option<PathBuf> = None;
    let mut dep_target: Option<String> = None;
    let mut gen_dep = false;
    let mut dep_mmd_only = false;
    let mut dep_phony = false;
    let mut dep_no_compile = false;
    let mut dep_quote_target = false;
    let mut red_zone = true;
    let mut frame_pointer = false;
    let mut sse = true;
    let mut kernel_code_model = false;
    let mut auto_var_init_zero = false;
    // 三态：None = 跟语言标准走（C23 起 F.10.6.1 要求精确），Some 为显式开关。
    let mut fp_int_builtin_inexact: Option<bool> = None;
    let mut stack_protector = false;
    let mut stack_protector_strong = false;
    let mut unwind_tables = true;
    let mut function_return_thunk_extern = false;
    let mut indirect_branch_thunk_extern = false;
    let mut patchable_function_entry = None;
    let mut cf_protection = false;
    let mut debug_level: u8 = 0;
    let mut debug_line_tables_only = false;
    let mut dwarf_version: u8 = 4;
    let mut lto_enabled = false;
    let mut function_sections = false;
    let mut no_function_sections = false;
    let mut data_sections = false;
    let mut align_loops: u32 = 0;
    let mut align_jumps: u32 = 0;
    let mut align_functions: u32 = 0;
    let mut gc_sections = false;
    let mut specs: Option<String> = None;
    let mut output_format = crate::output_format::OutputFormat::default();
    let mut input_lang = InputLang::C;
    let mut as_options: Vec<String> = vec![];
    let mut m32 = false;
    let mut m16 = false;
    let mut mregparm: Option<u8> = None;
    let mut jobs: Option<usize> = None; // -j<N>: 多文件并行编译线程数
    let mut relocatable_link = false; // 仅 -r 置位；-c 只产出 .o 不进入 link.rs
    let mut output_kind = LinkerOutputKind::Executable;
    let mut built_link = false;
    let mut soname: Option<String> = None;
    let mut linker_entry: Option<String> = None;
    // 最终链接不消费 `.dcc.lto` 位码：跨 TU LTO 只在 `-r` 合并
    // (`link::inject_lto_section_from_bundle`) 里跑。没有任何 flag 置位
    // 这个开关，保留字段是为了不破坏 `Config` 的既有形状。
    let linker_lto = false;
    let mut exclude_libs: Vec<String> = Vec::new();
    let mut build_id = BuildIdStyle::None;
    let mut no_undefined_version = false;
    // 链接器扩展选项
    let mut link_opts_z: Vec<String> = Vec::new();
    let mut link_rpath: Vec<String> = Vec::new();
    let mut link_runpath: Vec<String> = Vec::new();
    let mut link_rpath_link: Vec<String> = Vec::new();
    let mut fuse_ld: Option<String> = None;
    let mut no_semantic_interposition = false;
    let mut semantic_interposition = false;
    let mut gdb_index = false;
    let mut compress_debug: Option<String> = None;
    let mut lto_partitions: Option<u32> = None;
    let mut gc_sections_root: Vec<String> = Vec::new();
    let mut link_libs: Vec<String> = Vec::new();
    let mut whole_archive_libs: Vec<String> = Vec::new();
    let mut whole_archive_inputs: Vec<PathBuf> = Vec::new();
    let mut in_whole_archive = false;
    let mut lib_search_paths: Vec<PathBuf> = Vec::new();
    // 未被建模的 -Wl,... 原样保留，host-cc 链接时透传（-Wl,-E 等）。
    let mut host_link_args: Vec<String> = Vec::new();
    let mut trapv = false;
    let mut bounds_check = false;
    let mut warn_int_conversion = false;
    // GCC 14+ 把指针↔指针的类别转换升成 permerror；默认仍发射，`-Wno-incompatible-pointer-types` 关掉。
    let mut warn_incompatible_ptr_types = true;
    let mut warn_int_truncation = false;
    let mut warn_implicit_decl = true;
    let mut warn_implicit_int = true;
    let mut warn_implicit_fallthrough = true;
    let mut warn_return_mismatch = true; // -Wreturn-mismatch 默认开启
    let mut warn_undef = false; // -Wundef 默认关闭
    let mut undef_builtins = false; // -undef 默认关闭
    let mut warn_ignored_option = true; // -Wno-ignored-option 可关闭
    let mut profile = crate::profile::ProfileConfig::default();
    let mut ipa_sra = crate::ipa_sra::IpaSraConfig::default();
    let mut offload = crate::profile::offload::OffloadConfig::default();
    let mut diag_color = crate::diagnostics::ColorPolicy::Auto;
    let mut diag_format = crate::diagnostics::FormatStyle::Github;
    let mut diag_show_template_tree = false;
    let mut bootstrap_compare: Option<PathBuf> = None;
    let mut sysroot: Option<PathBuf> = None;
    let mut vdso: Option<PathBuf> = None;
    let mut linker_script: Option<PathBuf> = None;
    let mut ftrace_mode = FtraceMode::None;
    // gcc 的 `-mfentry` 只有和 `-pg` 同时出现才真正插桩（"only useful with -pg"）；
    // 单独一条 `-mfentry` 是空操作。内核 kbuild 正靠这条语义表达「这个文件不插桩」：
    // `arch/x86/kernel/Makefile` 的 `CFLAGS_REMOVE_ftrace.o = -pg` 只摘掉 `-pg`，
    // 命令行里仍留着 `-pg` 之后的 `-mrecord-mcount -mfentry`。实测（allmodconfig）：
    // `ftrace.o` 的 .cmd 是 `-mfentry -mrecord-mcount`（无 `-pg`），普通 TU 是
    // `-pg -mfentry -mrecord-mcount`。dcc 以前见了 `-mfentry` 就插桩，于是
    // `ftrace_graph_func()` 自己也带 `call __fentry__`；一开 function_graph，
    // 入口钩子调自己 ⇒ 无界递归 ⇒ 栈溢出 + double fault（启动期 `init_trace_selftests`
    // 停在 `Testing tracer function_graph:`，两 CPU 在 int3/invalid_op/find_bug 里打转）。
    let mut ftrace_pg = false;
    let mut ftrace_mfentry = false;
    let mut record_mcount = false;
    let mut instrument_functions = false;
    let mut stack_protector_guard_reg = StackGuardReg::Fs;
    let mut stack_protector_guard_symbol: Option<String> = None;
    let mut stack_clash_protection = false;
    let mut strict_aliasing = true;
    let mut strict_overflow = true;
    // -fpic/-fPIC/-fpie/-fPIE: 见 `Config::pic` 的注释（跳表降级的唯一消费者）
    let mut pic = false;
    let mut short_wchar = false;
    let mut no_common = false;
    let mut incremental = false;
    let mut cpu_feature_overrides = crate::cpuid::CpuFeatureOverrides::default();
    let mut cli_warnings: Vec<String> = Vec::new();
    let mut file_prefix_maps: Vec<(String, String)> = Vec::new();
    let mut macro_prefix_maps: Vec<(String, String)> = Vec::new();
    let mut macro_backtrace_limit: usize = 128;
    let mut trigraphs = false;
    let mut march: Option<String> = None;
    let mut mtune: Option<String> = None;
    let mut mcpu: Option<String> = None;
    let mut arm_instruction_mode = ArmInstructionMode::default();
    let mut float_abi = FloatAbi::default();
    // 用户是否显式给了 -mfloat-abi=; 未给时据 --target triple 派生 (gnueabihf → hard)。
    let mut float_abi_explicit = false;
    // 记录 --target 原始文本: TargetTriple.abi 把 gnueabihf/gnueabi 都归入 Gnu,
    // 丢失 hf 信息, 故在此单独保留原始串以便派生硬浮点。
    let mut target_raw: Option<String> = None;
    let mut fast_math = false;
    let mut fp_contract_mode = FpContractMode::Default;
    let mut profile_parse = false;

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-O0" => opt = 0,
            "-O" => opt = 1, // 裸 -O 等价 -O1 (与 GCC 一致)
            "-O1" => opt = 1,
            "-O2" => opt = 2,
            "-O3" => opt = 3,
            // -Og：GCC 的「调试友好」级别（O1 的一个子集，不做跨过程/激进变换）。
            // dcc 没有单独的调试优化管道，接受 -Og 并映射到 O1 —— 与 GCC 的
            // 实际强度一致；拒绝这个 flag 会让只写了 `{ dg-options "-Og" }` 的
            // 用例整份编不过（tree-ssa/ssa-copyprop-2.c）。
            "-Og" => opt = 1,
            "-Ofast" => {
                opt = 3;
                fast_math = true;
            }
            "-Os" => {
                opt = 2; // -Os 基于 O2
                size_opt = true; // 启用尺寸优化模式
            }
            "-o" => {
                i += 1;
                output = PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -o"))?,
                );
                output_explicit = true;
            }
            "-c" => {
                relocatable = true;
            }
            "-S" => {
                emit_asm = true;
            }
            // --asm-fallback=gas|error: 内联汇编编不出时的策略。
            // 未知取值直接报错, 不静默回退到默认值 —— 否则用户以为自己在用透传。
            opt if opt.starts_with("--asm-fallback=") => {
                asm_fallback =
                    AsmFallback::parse(&opt["--asm-fallback=".len()..]).map_err(|m| CliError::new(&m))?;
            }
            "-E" => {
                preprocess_only = true;
            }
            "-dM" => {
                dump_macros = true;
            }
            "-pipe" => {} // GCC -pipe: 使用管道代替临时文件，DCC 忽略
            // -j<N> / -j <N> / --jobs=<N> / --jobs <N>
            s if s.starts_with("-j") && s.len() > 2 && s[2..].parse::<usize>().is_ok() => {
                jobs = Some(s[2..].parse().unwrap());
            }
            "-j" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::new("missing arg after -j"))?;
                jobs = Some(v.parse().map_err(|_| CliError::new("invalid -j value"))?);
                i += 1;
            }
            s if s.starts_with("--jobs=") => {
                let v = &s[7..];
                jobs = Some(
                    v.parse()
                        .map_err(|_| CliError::new("invalid --jobs value"))?,
                );
            }
            "--jobs" => {
                let v = args
                    .get(i + 1)
                    .ok_or_else(|| CliError::new("missing arg after --jobs"))?;
                jobs = Some(
                    v.parse()
                        .map_err(|_| CliError::new("invalid --jobs value"))?,
                );
                i += 1;
            }
            "-r" => {
                relocatable = true;
                relocatable_link = true;
            } // -r: 可重定位 .o 合并
            // 内置链接器开关
            "-pie" | "-fpie" | "-fPIE" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            // `-shared` 只决定**产物形态**（ET_DYN 共享库），不决定用哪个链接器。
            //
            // 旧实现把它和 `-fbuiltin-linker` 绑在一起（`built_link = true`），于是
            // `dcc -fPIC -shared -o lib.so lib.c` 只能走内置链接器 —— 而内置链接器的
            // `.so` 输出没有 `.dynsym` 导出（符号名 st_name=0、无 hash 表），`dlopen`
            // 成功但 `dlsym` 一个符号也找不到，正是「链上 ⇒ 产物必须能跑」所禁的静默
            // 坏产物。现在与 gcc 同口径：`-shared` 走正常链接（宿主 ld 直驱，见
            // `driver::run_shared_link`），内置链接器仍只由 `-fbuiltin-linker` 显式选中。
            "-shared" => {
                output_kind = LinkerOutputKind::Shared;
            }
            // PIC: 只影响稠密 switch 跳表（表项是绝对地址）能不能用，见 `Config::pic`
            "-fpic" | "-fPIC" => pic = true,
            "--pie" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            "-flinker-output=exe" => {
                output_kind = LinkerOutputKind::Executable;
                built_link = true;
            }
            "-flinker-output=pie" => {
                output_kind = LinkerOutputKind::PIE;
                built_link = true;
            }
            "-flinker-output=so" => {
                output_kind = LinkerOutputKind::Shared;
            }
            "-fbuiltin-linker" => {
                built_link = true;
            }
            "-fno-builtin-linker" => {
                built_link = false;
            }
            "-Wl,-soname," => {
                i += 1;
                soname = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing -soname arg"))?
                        .to_string(),
                );
            }
            a if a.starts_with("-Wl,-soname,") => {
                soname = Some(a["-Wl,-soname,".len()..].to_string());
            }
            "-e" => {
                i += 1;
                linker_entry = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -e"))?
                        .to_string(),
                );
            }
            "-Wl,--exclude-libs," => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing --exclude-libs arg"))?
                    .to_string();
                exclude_libs.extend(v.split(',').map(String::from));
            }
            a if a.starts_with("-Wl,--exclude-libs,") => {
                let v = &a["-Wl,--exclude-libs,".len()..];
                exclude_libs.extend(v.split(',').map(String::from));
            }
            "-Wl,--build-id=sha1" => {
                build_id = BuildIdStyle::Sha1;
            }
            "-Wl,--build-id=uuid" => {
                build_id = BuildIdStyle::Uuid;
            }
            "-Wl,--build-id=md5" => {
                build_id = BuildIdStyle::Md5;
            }
            "-Wl,--build-id=none" => {
                build_id = BuildIdStyle::None;
            }
            "-Wl,--no-undefined-version" => {
                no_undefined_version = true;
            }
            // -z options: -z relro, -z now, -z max-page-size=N, etc.
            "-z" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -z"))?
                    .clone();
                link_opts_z.push(v);
            }
            // -Wl,-z,* form
            a if a.starts_with("-Wl,-z,") => {
                let v = &a[7..];
                link_opts_z.push(v.to_string());
            }
            // -rpath: 内置链接器要写进 dynamic 段，宿主 ld/cc 直驱只看
            // `host_link_args`，不同步就会出现「解析了但静默不写 DT_RUNPATH」。
            "-rpath" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -rpath"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath,{p}"));
                link_rpath.push(p);
            }
            a if a.starts_with("-Wl,-rpath,") => {
                host_link_args.push(a.to_string());
                link_rpath.push(a[11..].to_string());
            }
            // -rpath-link
            "-rpath-link" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -rpath-link"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath-link,{p}"));
                link_rpath_link.push(p);
            }
            a if a.starts_with("-Wl,-rpath-link,") => {
                host_link_args.push(a.to_string());
                link_rpath_link.push(a[16..].to_string());
            }
            // -runpath: GNU ld 没有独立开关，`-rpath` 在默认 new-dtags 下
            // 写的就是 DT_RUNPATH，宿主路径按它转发。
            "-runpath" => {
                i += 1;
                let p = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -runpath"))?
                    .clone();
                host_link_args.push(format!("-Wl,-rpath,{p}"));
                link_runpath.push(p);
            }
            a if a.starts_with("-Wl,-runpath,") => {
                host_link_args.push(format!("-Wl,-rpath,{}", &a[13..]));
                link_runpath.push(a[13..].to_string());
            }
            // -fuse-ld=
            a if a.starts_with("-fuse-ld=") => {
                fuse_ld = Some(a[9..].to_string());
            }
            a if a.starts_with("-Wl,-fuse-ld,") => {
                fuse_ld = Some(a[13..].to_string());
            }
            // -fno-semantic-interposition / -fsemantic-interposition
            "-fno-semantic-interposition" => {
                no_semantic_interposition = true;
            }
            "-fsemantic-interposition" => {
                semantic_interposition = true;
            }
            // --gdb-index
            "-Wl,--gdb-index" => {
                gdb_index = true;
            }
            "--gdb-index" => {
                gdb_index = true;
            }
            "--whole-archive" => {
                in_whole_archive = true;
            }
            "--no-whole-archive" => {
                in_whole_archive = false;
            }
            // --compress-debug-sections
            a if a.starts_with("-Wa,--compress-debug-sections=") => {
                compress_debug = Some(a[31..].to_string());
            }
            a if a.starts_with("-Wl,--compress-debug-sections=") => {
                compress_debug = Some(a[32..].to_string());
            }
            // -flto-partition=N / -Wl,-lto-partition=N
            a if a.starts_with("-flto-partition=") => {
                if let Ok(n) = a[16..].parse::<u32>() {
                    lto_partitions = Some(n);
                }
            }
            // -u <sym>  显式 unresolved 根符号
            "-u" => {
                i += 1;
                gc_sections_root.push(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -u"))?
                        .clone(),
                );
            }
            a if a.starts_with("-Wl,-u,") => {
                gc_sections_root.push(a[8..].to_string());
            }
            // -lxxx 转 so 名 (从 .a 库解析, 此处简化为收集库名)
            "-l" => {
                i += 1;
                let lib = args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -l"))?
                        .clone();
                if in_whole_archive {
                    whole_archive_libs.push(lib.clone());
                }
                link_libs.push(lib);
            }
            a if a.starts_with("-l") && a.len() > 2 => {
                let lib = a[2..].to_string();
                if in_whole_archive {
                    whole_archive_libs.push(lib.clone());
                }
                link_libs.push(lib);
            }
            // -L, -l, -T 等链接器选项
            "-L" => {
                i += 1;
                if let Some(p) = args.get(i) {
                    lib_search_paths.push(PathBuf::from(p));
                }
            }
            "-l" => {
                i += 1;
            } // skip -l arg (already handled above)
            "-T" => {
                i += 1;
                if let Some(path) = args.get(i) {
                    linker_script = Some(PathBuf::from(path));
                }
            }
            a if a.starts_with("-L") => {
                lib_search_paths.push(PathBuf::from(&a[2..]));
            }
            a if a.starts_with("-l") => {} // inline -l form (already handled)
            a if a.starts_with("-T") => {
                linker_script = Some(PathBuf::from(&a[2..]));
            }
            // -Wl,* : 传递给链接器的选项
            "-Wl,--whole-archive" => { in_whole_archive = true; }
            "-Wl,--no-whole-archive" => { in_whole_archive = false; }
            "-Wl,--gc-sections" => { gc_sections = true; }
            "-Wl,--no-gc-sections" => { gc_sections = false; }
            // 其余 -Wl,... 内置链接器尚未建模：原样留存，host-cc 链接路径透传，
            // 避免 `-Wl,-E`（导出动态符号）这类参数被静默吞掉。
            a if a.starts_with("-Wl,") => host_link_args.push(a.to_string()),
            // -Wp,* : 仅白名单预处理器子选项；未知项报错，避免静默丢参
            "-Wp" => return Err(CliError::new("empty -Wp option")),
            a if a.starts_with("-Wp,") => {
                let opts: Vec<&str> = a[4..].split(',').collect();
                if opts.is_empty() || opts.iter().any(|option| option.is_empty()) {
                    return Err(CliError::new("empty -Wp option"));
                }
                let mut j = 0;
                while j < opts.len() {
                    let option = opts[j];
                    match option {
                        "-M" => {
                            gen_dep = true;
                            dep_mmd_only = false;
                            dep_no_compile = true;
                        }
                        "-MM" => {
                            gen_dep = true;
                            dep_mmd_only = true;
                            dep_no_compile = true;
                        }
                        "-MD" => {
                            gen_dep = true;
                            dep_mmd_only = false;
                            if j + 1 < opts.len() && !opts[j + 1].starts_with('-') {
                                j += 1;
                                dep_file = Some(PathBuf::from(opts[j]));
                            }
                        }
                        "-MMD" => {
                            gen_dep = true;
                            dep_mmd_only = true;
                            if j + 1 < opts.len() && !opts[j + 1].starts_with('-') {
                                j += 1;
                                dep_file = Some(PathBuf::from(opts[j]));
                            }
                        }
                        "-MF" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MF"))?;
                            dep_file = Some(PathBuf::from(value));
                        }
                        "-MT" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MT"))?;
                            dep_target = Some((*value).to_string());
                            dep_quote_target = false;
                        }
                        "-MQ" => {
                            j += 1;
                            let value = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-MQ"))?;
                            dep_target = Some((*value).to_string());
                            dep_quote_target = true;
                        }
                        "-MP" => {
                            dep_phony = true;
                        }
                        "-D" => {
                            j += 1;
                            let def = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-D"))?;
                            if let Some(eq) = def.find('=') {
                                defines
                                    .push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                            } else {
                                defines.push(((*def).to_string(), Some("1".to_string())));
                            }
                        }
                        option if option.starts_with("-D") && option.len() > 2 => {
                            let def = &option[2..];
                            if let Some(eq) = def.find('=') {
                                defines
                                    .push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                            } else {
                                defines.push((def.to_string(), Some("1".to_string())));
                            }
                        }
                        "-I" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-I"))?;
                            include_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-I") && option.len() > 2 => {
                            include_paths.push(PathBuf::from(&option[2..]));
                        }
                        "-include" => {
                            j += 1;
                            let file = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-include"))?;
                            force_includes.push((*file).to_string());
                        }
                        option if option.starts_with("-include") && option.len() > 8 => {
                            force_includes.push(option[8..].to_string());
                        }
                        "-isystem" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-isystem"))?;
                            system_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-isystem") && option.len() > 8 => {
                            system_paths.push(PathBuf::from(&option[8..]));
                        }
                        "-iquote" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-iquote"))?;
                            quote_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-iquote") && option.len() > 7 => {
                            quote_paths.push(PathBuf::from(&option[7..]));
                        }
                        "-idirafter" => {
                            j += 1;
                            let path = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-idirafter"))?;
                            after_paths.push(PathBuf::from(path));
                        }
                        option if option.starts_with("-idirafter") && option.len() > 10 => {
                            after_paths.push(PathBuf::from(&option[10..]));
                        }
                        "-U" => {
                            j += 1;
                            let name = opts
                                .get(j)
                                .ok_or_else(|| CliError::new("missing arg after -Wp,-U"))?;
                            defines.push((
                                (*name).to_string(),
                                Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                            ));
                        }
                        option if option.starts_with("-U") && option.len() > 2 => {
                            defines.push((
                                option[2..].to_string(),
                                Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                            ));
                        }
                        "-P" => no_linemarkers = true,
                        "-C" | "-nostdinc" => {}
                        option => {
                            return Err(CliError::new(&format!(
                                "unsupported preprocessor option in -Wp: {}",
                                option
                            )));
                        }
                    }
                    j += 1;
                }
            }
            "-g" => debug_level = 2,
            "-g0" => debug_level = 0,
            "-g1" => debug_level = 1,
            "-g2" => debug_level = 2,
            "-g3" => debug_level = 3,
            // `-gmlt` (clang): 只发最小行号表。
            //
            // **不能**等同 `-g`：内核 `scripts/Makefile.autofdo` 在
            // `CONFIG_AUTOFDO_CLANG` 下递这条，语义是「line-tables-only」。按全量
            // DWARF 接的话，kernel TU 里几千个结构体全部递归展开成类型 DIE，
            // `init/main.c` 实测峰值 15.5 GB（被 OOM 杀），而它只是被 `-gmlt` 一句话
            // 引进来的。同时保留 `debug_level = 2`：行号表与 CFI 都要照发。
            "-gmlt" | "-gline-tables-only" => {
                debug_level = 2;
                debug_line_tables_only = true;
            }
            // `-ggdbN`：gcc 的语义是「调试级别 N，另加 gdb 扩展」，级别是有效信息，
            // 扩展部分对本后端无意义。内核宿主工具那套（tools/build 与 objtool 的
            // HOSTCFLAGS）写的是 `-ggdb3`，以前只列了 `-g`/`-g0..3`/`-gdwarf-[45]`，
            // 于是 `-ggdb3` 直接报 unknown flag，宿主工具一步都编不动。
            "-ggdb" => debug_level = 2,
            "-ggdb0" => debug_level = 0,
            "-ggdb1" => debug_level = 1,
            "-ggdb2" => debug_level = 2,
            "-ggdb3" => debug_level = 3,
            "-gdwarf-4" => {
                debug_level = 2;
                dwarf_version = 4;
            }
            "-gdwarf-5" => {
                debug_level = 2;
                dwarf_version = 5;
            }
            "-flto" => lto_enabled = true,
            a if a.starts_with("-flto=") => lto_enabled = true,
            "-ffunction-sections" => function_sections = true,
            "-fno-function-sections" => no_function_sections = true,
            // Data sections for gc-sections
            "-fdata-sections" => data_sections = true,
            "-fno-data-sections" => data_sections = false,
            // Specs file for Newlib-nano
            a if a.starts_with("-specs=") => {
                specs = Some(a["-specs=".len()..].to_string());
            }
            // Output format for bare-metal targets
            a if a.starts_with("--output-format=") => {
                let fmt = &a["--output-format=".len()..];
                output_format = match fmt {
                    "elf" => crate::output_format::OutputFormat::Elf,
                    "binary" | "bin" => crate::output_format::OutputFormat::Binary,
                    "ihex" | "hex" => crate::output_format::OutputFormat::IntelHex,
                    _ => {
                        return Err(CliError::new(&format!(
                            "unknown output format '{}': expected elf, binary, or ihex",
                            fmt
                        )));
                    }
                };
            }
            a if a.starts_with("-fsanitize") => {}
            // clang 后端的私有开关：`-mllvm <arg>` / `--mllvm=<arg>`。
            //
            // 本编译器没有 LLVM 后端，但把这两形当未知旗标硬错会让调用方**无法**表达
            // “这个参数对你无意义” —— 内核 `scripts/Makefile.kasan` 的 `cc-param`
            // （`cc-option` 包着 `-mllvm -$(1)`）就在 `CONFIG_CC_IS_CLANG` 下走这条，
            // 探针拿到的回答决定了后面整条 KASAN 参数链的形态。分开写的形必须吃掉
            // 下一个 argv，否则那个值会掉进 inputs、被当源文件。
            "-mllvm" => {
                i += 1;
            }
            a if a.starts_with("--mllvm=") => {}
            // gcc 的调优旋钮 `--param name=value`（两参数形）/ `--param=name=value`（单参数形）。
            //
            // dcc 没有与之对应的实现，但这族参数**不能**当未知旗标硬错：内核有两处
            // `cc-option` 探针靠它取答案——`Makefile` 的
            // `--param=allow-store-data-races=0`，以及 `scripts/Makefile.kcsan` 的
            // `cc-param = --param $(1)`。硬错等于让探针替 dcc 回答「不支持」，参数被
            // 静默丢掉且无从察觉；两参数形更糟：`name=value` 会掉进 inputs 被当源文件。
            // 收下并忽略（值的语义是优化强度，不影响代码正确性）。
            "--param" => {
                i += 1;
            }
            a if a.starts_with("--param=") => {}
            // clang cc1 风格的 KASAN 参数（不带 `-f`/`-mllvm` 前缀）。
            //
            // `scripts/Makefile.kasan` 的 `cc-param` 在 `CONFIG_CC_IS_CLANG` 下递过来
            // 就是这一族裸旗标（`-asan-stack=0`、`-asan-globals=1`、
            // `-asan-instrumentation-with-call-threshold=10000` …）。dcc 预定义
            // `__clang__`，内核据此走 clang 分支，所以这一族**必然**出现；以前它们
            // 落到 `unknown flag` 硬错，任何一个开 KASAN 的 TU 都编不动。
            //
            // 只登记对本后端有实际含义的两条，其余（`-asan-stack`/`-asan-globals`/
            // `-asan-instrument-allocas`）在 dcc 里没有对应实现，收下即可。
            "-fasan-shadow-offset=0xdffffc0000000000" => {}
            a if a.starts_with("-fasan-shadow-offset=") => {}
            a if a.starts_with("-asan-") => {}
            "-ftrapv" => trapv = true,
            "-fno-trapv" => trapv = false,
            "-fbounds-check" => bounds_check = true,
            "-fbounds-safety" => bounds_check = true,
            "-fno-bounds-check" => bounds_check = false,
            "-Wint-conversion" => warn_int_conversion = true,
            "-Wno-int-conversion" => warn_int_conversion = false,
            "-Wincompatible-pointer-types" => warn_incompatible_ptr_types = true,
            "-Wno-incompatible-pointer-types" => warn_incompatible_ptr_types = false,
            "-Wint-truncation" => warn_int_truncation = true,
            "-Wno-int-truncation" => warn_int_truncation = false,
            "-Wimplicit-declaration" | "-Wimplicit-function-declaration" => {
                warn_implicit_decl = true
            }
            "-Wno-implicit-declaration" | "-Wno-implicit-function-declaration" => {
                warn_implicit_decl = false
            }
            // 🔴 implicit-int 那一族的开关：GCC 在 C99+ 默认把它交成 error（14+），
            // 但 `-Wno-implicit-int` 能关成**零句**（实测宿主 gcc 13.3.0：
            // `-std=gnu11`/`-std=c11` 两档加 `-Wno-implicit-int` 都无输出、`rc=0`）。
            "-Wimplicit-int" => warn_implicit_int = true,
            "-Wno-implicit-int" => warn_implicit_int = false,
            "-Wimplicit-fallthrough" => warn_implicit_fallthrough = true,
            "-Wno-implicit-fallthrough" => warn_implicit_fallthrough = false,
            // -Wreturn-mismatch: return 值与返回类型不匹配（gcc.dg/pr55976-2.c
            // 用 -Wno-return-mismatch 验证可关闭）。
            "-Wreturn-mismatch" => warn_return_mismatch = true,
            "-Wno-return-mismatch" => warn_return_mismatch = false,
            // -Wundef: #if 中未定义标识符警告
            "-Wundef" => warn_undef = true,
            "-Wno-undef" => warn_undef = false,
            // -undef: 关掉全部预定义宏（标准 __STDC* 除外）。内核 dtc 的
            // `dtc_cpp_flags` 固定带它，用来避免 dts 预处理看见编译器的
            // 系统宏。
            "-undef" => undef_builtins = true,
            // -Wignored-option: 控制未知 -f*/-m* 选项的警告
            "-Wno-ignored-option" => warn_ignored_option = false,
            // PGO / GCOV / AutoFDO / LBR / MemProf
            "-fprofile-generate" => {
                profile.pgo_generate = Some(std::path::PathBuf::from("."));
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') && next != &args[i] {
                        profile.pgo_generate = Some(std::path::PathBuf::from(next));
                        i += 1;
                    }
                }
            }
            "-fprofile-instr-generate" => {
                profile.pgo_generate = Some(std::path::PathBuf::from("."));
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        profile.pgo_generate = Some(std::path::PathBuf::from(next));
                        i += 1;
                    }
                }
            }
            "-fprofile-use" | "-fprofile-instr-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.pgo_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new(&format!("{a}: missing profile data path")));
                }
            }
            "-fauto-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.auto_profile = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fauto-profile: missing file"));
                }
            }
            "-fprofile-sample-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.sample_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fprofile-sample-use: missing file"));
                }
            }
            "-flbr-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.lbr_profile = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-flbr-profile: missing file"));
                }
            }
            "-ftest-coverage" => {
                profile.gcov = true;
                profile.profile_arcs = true;
            }
            "-fno-test-coverage" => {
                profile.gcov = false;
            }
            "-fprofile-arcs" => {
                profile.profile_arcs = true;
            }
            "-fno-profile-arcs" => {
                profile.profile_arcs = false;
            }
            "-fbranch-probabilities" => { /* 兼容 GCC: 默认与 -fprofile-use 配对使用 */ }
            "-fprofile-values" => {
                profile.value_sampling = true;
            }
            "-fno-profile-values" => {
                profile.value_sampling = false;
            }
            "-fprofile-list" => {
                if let Some(next) = args.get(i + 1) {
                    if !next.starts_with('-') {
                        profile.profile_list = Some(std::path::PathBuf::from(next));
                        i += 1;
                    } else {
                        profile.profile_list =
                            Some(std::path::PathBuf::from("dcc.profile-list.txt"));
                    }
                } else {
                    profile.profile_list = Some(std::path::PathBuf::from("dcc.profile-list.txt"));
                }
            }
            "-ftopdownmetrics" => {
                profile.topdown_metrics = true;
            }
            "-fno-topdownmetrics" => {
                profile.topdown_metrics = false;
            }
            "-frecord-profile" => {
                if let Some(next) = args.get(i + 1) {
                    profile.perf_record = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-frecord-profile: missing dir"));
                }
            }
            // MemProf
            "-fmemory-profile" | "-fmemprof" => {
                profile.memprof = true;
            }
            "-fno-memory-profile" | "-fno-memprof" => {
                profile.memprof = false;
            }
            "-fmemory-profile-use" => {
                if let Some(next) = args.get(i + 1) {
                    profile.memprof_use = Some(std::path::PathBuf::from(next));
                    i += 1;
                } else {
                    return Err(CliError::new("-fmemory-profile-use: missing file"));
                }
            }
            // PGO 集成
            "-fprofile-pgo-inline" => profile.pgo_inline = true,
            "-fno-profile-pgo-inline" => profile.pgo_inline = false,
            "-fprofile-pgo-ipa-sra" => profile.pgo_ipa_sra = true,
            "-fno-profile-pgo-ipa-sra" => profile.pgo_ipa_sra = false,
            // Offloading
            "-fopenmp" => {
                offload.openmp = true;
                offload.enabled = true;
            }
            a if a.starts_with("-fopenmp=") => {
                // -fopenmp=simd | libomp | libgomp | llvm
                let v = &a["-fopenmp=".len()..];
                if v == "simd" {
                    offload.openmp_simd = true;
                } else if matches!(v, "libomp" | "libgomp" | "llvm") {
                    offload.openmp_library = Some(v.to_string());
                } else {
                    return Err(CliError::new(&format!(
                        "unknown -fopenmp= value '{}' (expected simd/libomp/libgomp/llvm)",
                        v
                    )));
                }
                offload.openmp = true;
                offload.enabled = true;
            }
            "-fno-openmp" => {
                offload.openmp = false;
                offload.openmp_simd = false;
                offload.openmp_library = None;
                offload.enabled = offload.any();
            }
            "-fcuda" => {
                offload.cuda = true;
                offload.enabled = true;
            }
            "-fno-cuda" => {
                offload.cuda = false;
                offload.enabled = offload.any();
            }
            "-fhip" | "-fcuda-hip" => {
                offload.hip = true;
                offload.enabled = true;
            }
            "-fno-hip" => {
                offload.hip = false;
                offload.enabled = offload.any();
            }
            a if a.starts_with("-fopenmp-targets=") => {
                // -fopenmp-targets=triple1,triple2 (GCC 风格)
                let list = &a["-fopenmp-targets=".len()..];
                offload.target_triples = split_offload_list(list);
                offload.enabled = true;
            }
            "-fopenmp-targets" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_triples = split_offload_list(next);
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("-fopenmp-targets: missing triple list"));
                }
            }
            a if a.starts_with("--offload-arch=") => {
                // --offload-arch=sm_80 (LLVM 风格, 可重复)
                offload
                    .target_archs
                    .push(a["--offload-arch=".len()..].to_string());
                offload.enabled = true;
            }
            "--offload-arch" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_archs.push(next.clone());
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("--offload-arch: missing arch"));
                }
            }
            a if a.starts_with("-foffload-arch=") => {
                // -foffload-arch=sm_80 (GCC 风格)
                offload
                    .target_archs
                    .push(a["-foffload-arch=".len()..].to_string());
                offload.enabled = true;
            }
            "-foffload-arch" => {
                if let Some(next) = args.get(i + 1) {
                    offload.target_archs.push(next.clone());
                    offload.enabled = true;
                    i += 1;
                } else {
                    return Err(CliError::new("-foffload-arch: missing arch"));
                }
            }
            // 诊断格式 (-fdiagnostics-*)
            // (具体解析见下方 `a if a.starts_with("-fdiagnostics-color=")` 块)
            a if a.starts_with("-fdiagnostics-color=") => {
                let v = &a["-fdiagnostics-color=".len()..];
                diag_color =
                    crate::diagnostics::ColorPolicy::from_arg(v).map_err(|e| CliError::new(&e))?;
            }
            a if a.starts_with("-fdiagnostics-format=") => {
                let v = &a["-fdiagnostics-format=".len()..];
                diag_format =
                    crate::diagnostics::FormatStyle::from_arg(v).map_err(|e| CliError::new(&e))?;
            }
            "-fdiagnostics-show-template-tree" => diag_show_template_tree = true,
            "-fno-diagnostics-show-template-tree" => diag_show_template_tree = false,
            a if a.starts_with("--bootstrap-compare=") => {
                bootstrap_compare = Some(PathBuf::from(&a["--bootstrap-compare=".len()..]));
            }
            a if a.starts_with("--sysroot=") => {
                sysroot = Some(PathBuf::from(&a["--sysroot=".len()..]));
            }
            a if a.starts_with("-Wl,--sysroot=") => {
                sysroot = Some(PathBuf::from(&a["-Wl,--sysroot=".len()..]));
            }
            // --vdso=<path>: vDSO ELF 文件路径
            a if a.starts_with("--vdso=") => {
                vdso = Some(PathBuf::from(&a["--vdso=".len()..]));
            }
            a if a.starts_with("-Wl,--vdso=") => {
                vdso = Some(PathBuf::from(&a["-Wl,--vdso=".len()..]));
            }
            "-x" => {
                i += 1;
                let lang = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -x"))?;
                input_lang = input_lang_from_name(lang)?;
            },
            // GCC 允许 `-x` 与语言名紧贴：`-xc` / `-xc++` / `-xassembler`。
            // tools/objtool 的 xxhash 探针就是 `-xc -`（把 stdin 当 C 编译），旧实现
            // 只认分开写，探针报「unknown flag: -xc」后被 `2>/dev/null` 吃掉，能力
            // 被静默答成「不支持」（BUILD_KLP 因此丢掉）。
            a if a.starts_with("-x") && a.len() > 2 => {
                input_lang = input_lang_from_name(&a[2..])?;
            },
            "--target" => {
                i += 1;
                let raw = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after --target"))?;
                target = TargetTriple::parse(raw).map_err(|e| CliError::new(&e))?;
                target_raw = Some(raw.clone());
            }
            a if a.starts_with("--target=") => {
                let raw = &a["--target=".len()..];
                target = TargetTriple::parse(raw).map_err(|e| CliError::new(&e))?;
                target_raw = Some(raw.to_string());
            }
            "-std=c89" => std = StdMode::C89,
            "-std=c90" => std = StdMode::C89, // c90 = c89 别名
            "-std=iso9899:1990" => std = StdMode::C89,
            "-std=c99" => std = StdMode::C99,
            "-std=c9x" => std = StdMode::C99, // c9x = c99 别名
            "-std=iso9899:1999" => std = StdMode::C99,
            "-std=c11" => std = StdMode::C11,
            "-std=c1x" => std = StdMode::C11, // c1x = c11 别名
            "-std=iso9899:2011" => std = StdMode::C11,
            "-std=c17" => std = StdMode::C17,
            "-std=c18" => std = StdMode::C17, // c18 = c17 别名
            "-std=iso9899:2017" => std = StdMode::C17,
            "-std=c23" => std = StdMode::C23,
            "-std=c2x" => std = StdMode::C23, // c2x = c23 别名
            // GCC 14 起用 c2y 称呼下一个标准（草案，C23 超集）。独立成档：
            // 语法基线同 C23，`__STDC_VERSION__`/`as_str()` 单独取值，将来
            // 草案专属语法有地方挂。语义面暂时与 C23 相同。
            "-std=c2y" => std = StdMode::C2Y,
            "-std=iso9899:2024" => std = StdMode::C23,
            "-std=gnu89" => std = StdMode::Gnu89,
            "-std=gnu90" => std = StdMode::Gnu89, // gnu90 = gnu89 别名
            "-std=gnu99" => std = StdMode::Gnu99,
            "-std=gnu11" => std = StdMode::Gnu11,
            "-std=gnu17" => std = StdMode::Gnu17,
            "-std=gnu18" => std = StdMode::Gnu17, // gnu18 = gnu17 别名
            "-std=gnu23" => std = StdMode::Gnu23,
            "-std=gnu2x" => std = StdMode::Gnu23, // gnu2x = gnu23 别名
            "-std=gnu2y" => std = StdMode::GnuC2Y, // GNU 变体，语义同 C2Y
            // C++ 标准模式
            // `-std=c++98`（内核 `usr/include/Makefile` 的 UAPI 头 C++ 兼容性
            // 自检）没有更老的 C++ 模式可用，按 C++11 解析：C++98 语料在
            // C++11 下仍然成立，反过来不成立，但对头文件自检而言是安全的超集。
            "-std=c++98" | "-std=c++03" => std = StdMode::Cpp11,
            "-std=c++11" | "-std=c++0x" => std = StdMode::Cpp11,
            "-std=c++14" | "-std=c++1y" => std = StdMode::Cpp14,
            "-std=c++17" | "-std=c++1z" => std = StdMode::Cpp17,
            "-std=c++20" | "-std=c++2a" => std = StdMode::Cpp20,
            "-std=c++23" | "-std=c++2b" => std = StdMode::Cpp23,
            "-std=gnu++11" | "-std=gnu++0x" => std = StdMode::GnuCpp11,
            "-std=gnu++14" | "-std=gnu++1y" => std = StdMode::GnuCpp14,
            "-std=gnu++17" | "-std=gnu++1z" => std = StdMode::GnuCpp17,
            "-std=gnu++20" | "-std=gnu++2a" => std = StdMode::GnuCpp20,
            "-std=gnu++23" | "-std=gnu++2b" => std = StdMode::GnuCpp23,
            "-ffreestanding" => freestanding = true,
            "-fpermissive" => permissive = true,
            "-fgnu89-inline" => gnu89_inline = true,
            "--cxx-native" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing value after --cxx-native"))?;
                cxx_native_mode = value.parse().map_err(|e: String| CliError::new(&e))?;
            }
            a if a.starts_with("--cxx-native=") => {
                let value = &a["--cxx-native=".len()..];
                cxx_native_mode = value.parse().map_err(|e: String| CliError::new(&e))?;
            }
            "-I" => {
                i += 1;
                include_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -I"))?,
                ));
            }
            a if a.starts_with("-I") => {
                include_paths.push(PathBuf::from(&a[2..]));
            }
            "-D" => {
                i += 1;
                let def = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -D"))?;
                if let Some(eq) = def.find('=') {
                    defines.push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                } else {
                    defines.push((def.clone(), Some("1".to_string())));
                }
            }
            a if a.starts_with("-D") => {
                let def = &a[2..];
                if let Some(eq) = def.find('=') {
                    defines.push((def[..eq].to_string(), Some(def[eq + 1..].to_string())));
                } else {
                    defines.push((def.to_string(), Some("1".to_string())));
                }
            }
            "-fno-builtin" => {}
            "-fsyntax-only" => {
                syntax_only = true;
            }
            "--profile-parse" | "-fprofile-parse" => {
                profile_parse = true;
            }
            // -Wa,* : 传递给汇编器的选项
            a if a.starts_with("-Wa,") => {
                let as_opts = &a[4..];
                as_options.push(as_opts.to_string());
                // 特殊处理 -Wa,--version : 调用系统汇编器并输出版本信息
                if as_opts.contains("--version") {
                    if let Ok(out) = std::process::Command::new("as").arg("--version").output() {
                        let stdout = String::from_utf8_lossy(&out.stdout);
                        print!("{}", stdout);
                    } else {
                        // 回退: 假装是 GNU as
                        println!("GNU assembler 2.38");
                    }
                    std::process::exit(0);
                }
                // 其他 -Wa, 选项暂时忽略
            }
            "-mno-red-zone" => red_zone = false,
            "-mred-zone" => red_zone = true,
            "-fno-omit-frame-pointer" => frame_pointer = true,
            "-fomit-frame-pointer" => frame_pointer = false,
            "-mno-sse" | "-mno-sse2" => sse = false,
            "-msse" | "-msse2" => sse = true,
            // CPU 指令集特性显式控制
            "-mavx" => cpu_feature_overrides.avx = Some(true),
            "-mno-avx" => cpu_feature_overrides.avx = Some(false),
            "-mavx2" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx2 = Some(true);
            }
            "-mno-avx2" => cpu_feature_overrides.avx2 = Some(false),
            "-mavx512f" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
            }
            "-mno-avx512f" => cpu_feature_overrides.avx512f = Some(false),
            "-mavx512bw" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512bw = Some(true);
            }
            "-mno-avx512bw" => cpu_feature_overrides.avx512bw = Some(false),
            "-mavx512vl" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512vl = Some(true);
            }
            "-mno-avx512vl" => cpu_feature_overrides.avx512vl = Some(false),
            "-mavx512dq" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx512dq = Some(true);
            }
            "-mno-avx512dq" => cpu_feature_overrides.avx512dq = Some(false),
            "-mfma" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.fma = Some(true);
            }
            "-mno-fma" => cpu_feature_overrides.fma = Some(false),
            "-mbmi" => cpu_feature_overrides.bmi1 = Some(true),
            "-mno-bmi" => cpu_feature_overrides.bmi1 = Some(false),
            "-mbmi2" => cpu_feature_overrides.bmi2 = Some(true),
            "-mno-bmi2" => cpu_feature_overrides.bmi2 = Some(false),
            "-mcet" | "-mcet-ss" => cpu_feature_overrides.cet_ss = Some(true),
            "-mno-cet" | "-mno-cet-ss" => cpu_feature_overrides.cet_ss = Some(false),
            "-mcet-ibt" => cpu_feature_overrides.cet_ibt = Some(true),
            "-mno-cet-ibt" => cpu_feature_overrides.cet_ibt = Some(false),
            "-mavxvnni" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx_vnni = Some(true);
            }
            "-mno-avxvnni" => cpu_feature_overrides.avx_vnni = Some(false),
            "-mavx10.1-256" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx2 = Some(true);
                cpu_feature_overrides.avx10_1 = Some(true);
            }
            "-mno-avx10.1-256" => {
                cpu_feature_overrides.avx10_1 = Some(false);
                cpu_feature_overrides.avx10_512 = Some(false);
            }
            "-mavx10.1-512" => {
                cpu_feature_overrides.avx = Some(true);
                cpu_feature_overrides.avx512f = Some(true);
                cpu_feature_overrides.avx10_1 = Some(true);
                cpu_feature_overrides.avx10_512 = Some(true);
            }
            "-mno-avx10.1-512" => {
                cpu_feature_overrides.avx10_512 = Some(false);
            }
            "-mapx" => cpu_feature_overrides.apx_f = Some(true),
            "-mno-apx" => cpu_feature_overrides.apx_f = Some(false),
            "-mcmodel=kernel" => kernel_code_model = true,
            "-ftrivial-auto-var-init=zero" => auto_var_init_zero = true,
            "-fno-fp-int-builtin-inexact" => fp_int_builtin_inexact = Some(false),
            "-ffp-int-builtin-inexact" => fp_int_builtin_inexact = Some(true),
            "-fstack-protector" | "-fstack-protector-all" => {
                stack_protector = true;
                stack_protector_strong = false;
            }
            // strong 不是「更强的 all」：GCC 对它的定义是
            // 「basic 的判据 + 数组局部 + 取局部地址」，没有脆弱对象的函数
            // （例如 `native_write_cr4()` 这种只有标量的早启动代码）根本不插桩。
            "-fstack-protector-strong" => {
                stack_protector = true;
                stack_protector_strong = true;
            }
            "-fno-stack-protector" => {
                stack_protector = false;
                stack_protector_strong = false;
            }
            a if a.starts_with("-ffile-prefix-map=") => {
                let mapping = &a["-ffile-prefix-map=".len()..];
                if let Some(eq_pos) = mapping.find('=') {
                    let old = mapping[..eq_pos].to_string();
                    let new = mapping[eq_pos + 1..].to_string();
                    file_prefix_maps.push((old, new));
                }
            }
            a if a.starts_with("-fmacro-prefix-map=") => {
                let mapping = &a["-fmacro-prefix-map=".len()..];
                if let Some(eq_pos) = mapping.find('=') {
                    let old = mapping[..eq_pos].to_string();
                    let new = mapping[eq_pos + 1..].to_string();
                    macro_prefix_maps.push((old, new));
                }
            }
            a if a.starts_with("-fmacro-backtrace-limit=") => {
                let val = &a["-fmacro-backtrace-limit=".len()..];
                if let Ok(n) = val.parse::<usize>() {
                    macro_backtrace_limit = n;
                }
            }
            // Linux 内核编译常用的 GCC flags - 忽略但接受
            // `-fno-pic` 不在此列：它的语义是「不要用绝对地址表」，归 `pic` 管。
            "-fno-pic" | "-fno-PIC" | "-fno-pie" | "-fno-PIE" => pic = false,
            "-fno-delete-null-pointer-checks"
            | "-fno-merge-all-constants"
            | "-fno-omit-frame-pointer"
            | "-fno-reorder-blocks"
            | "-fno-reorder-blocks-and-partition"
            | "-fno-stack-clash-protection"
            | "-fno-ssa-backprop"
            | "-fno-var-tracking"
            | "-fno-var-tracking-assignments"
            | "-fno-sched-interblock"
            | "-fno-sched-spec"
            | "-fno-schedule-insns"
            | "-fno-schedule-insns2"
            | "-fno-store-merging"
            | "-fno-thread-jumps"
            | "-fno-tree-loop-vectorize"
            | "-fno-tree-slp-vectorize"
            | "-fno-unroll-loops"
            | "-fno-peel-loops"
            | "-fno-gcse"
            | "-fno-crossjumping"
            | "-fno-aggressive-loop-optimizations"
            | "-fno-ipa-cp"
            | "-fno-ipa-icf"
            | "-fno-lto"
            | "-fno-eliminate-unused-debug-types"
            | "-fno-eliminate-unused-debug-symbols"
            | "-fno-builtin-wcslen"
            // GCC 内核扩展选项 - 接受但忽略 (Linux 内核 Makefile 常用)
            | "-funsigned-char"
            | "-fsigned-char"
            | "-fno-PIE"
            | "-fms-anonymous-structs"
            | "-fno-jump-tables"
            | "-fno-allow-store-data-races"
            | "-fno-stack-check"
            | "-fno-data-sections"
            | "-fno-function-sections"
            | "-foptimize-sibling-calls"
            | "-fconserve-stack"
            | "-fverbose-asm"
            | "-fno-plt"
            | "-ftrampolines"
            | "-fno-trampolines"
            | "-mno-mmx"
            | "-mno-80387"
            | "-mno-fp-ret-in-387"
            | "-mno-3dnow"
            | "-mno-3dnowa"
            | "-nostdinc"
            | "-nostdlib"
            | "-nodefaultlibs"
            => {}
            // `-static` is not a no-op: `host_ld` uses it to drop the dynamic
            // linker and select `libc.a`.
            "-static" => link_static = true,
            // D318: accept the GCC build system's runtime-library switches so
            // autoconf link probes can run while dcc ships no libstdc++/libgcc.
            "-shared"
            | "-pie"
            | "-no-pie"
            | "-pthread"
            | "-static-libgcc"
            | "-shared-libgcc"
            | "-rdynamic" => {}
            // `-static-libstdc++` 不是 no-op: 纯 `.o` 链接没有扩展名可判语言,
            // 它是「这次链接需要 C++ 运行时」的唯一信号 (GCC 的 builder 一律带它)。
            "-static-libstdc++" => static_libstdcxx = true,
            // `-save-temps[=obj|cwd]` has no dcc effect but appears in gcc.dg
            // `dg-options`; accept it instead of failing the compile stage.
            "-save-temps" | "-save-temps=obj" | "-save-temps=cwd" => {}
            // The kernel userprogs build passes `--ld-path=ld`; dcc already
            // drives the host linker from `DCC_LD`.
            a if a.starts_with("--ld-path=") => {}
            // ftrace instrumentation flags
            //
            // gcc 语义：`-mfentry` 只在 `-pg` 同时给出时才插桩；单独 `-mfentry` 既不发
            // `call __fentry__`、也不影响模式。见上面 `ftrace_pg` / `ftrace_mfentry`
            // 注释（内核 `CFLAGS_REMOVE_<file>.o = -pg` 依赖这一条）。
            "-pg" => {
                ftrace_pg = true;
                ftrace_mode = if ftrace_mfentry {
                    FtraceMode::FEntry
                } else {
                    FtraceMode::MCount
                };
            },
            "-mfentry" => {
                ftrace_mfentry = true;
                if ftrace_pg {
                    ftrace_mode = FtraceMode::FEntry;
                }
            },
            // 只开记录，不改插桩模式：见 `TargetOptions::record_mcount` 的注释。
            "-mrecord-mcount" => record_mcount = true,
            "-finstrument-functions" => instrument_functions = true,
            "-fno-instrument-functions" => instrument_functions = false,
            // Stack protector guard register
            "-mstack-protector-guard-reg=gs" => {
                stack_protector_guard_reg = StackGuardReg::Gs;
            }
            "-mstack-protector-guard-reg=fs" => {
                stack_protector_guard_reg = StackGuardReg::Fs;
            }
            a if a.starts_with("-mstack-protector-guard-symbol=") => {
                let sym = &a["-mstack-protector-guard-symbol=".len()..];
                if !sym.is_empty() {
                    stack_protector_guard_symbol = Some(sym.to_string());
                }
            }
            // Stack clash protection
            "-fstack-clash-protection" => stack_clash_protection = true,
            // Optimizer semantics flags
            "-fno-strict-aliasing" => strict_aliasing = false,
            "-fstrict-aliasing" => strict_aliasing = true,
            "-fno-strict-overflow" => strict_overflow = false,
            // Fast math
            "-ffast-math" => {
                fast_math = true;
                strict_aliasing = false;
                strict_overflow = false;
            }
            "-fno-fast-math" => fast_math = false,
            // FP contraction mode
            "-ffp-contract=fast" => fp_contract_mode = FpContractMode::Fast,
            "-ffp-contract=on" => fp_contract_mode = FpContractMode::On,
            "-ffp-contract=off" => fp_contract_mode = FpContractMode::Off,
            "-ffp-contract=default" => fp_contract_mode = FpContractMode::Default,
            // wchar_t size
            "-fshort-wchar" => short_wchar = true,
            // Common symbol handling
            "-fno-common" => no_common = true,
            // Incremental compilation (source hash cache)
            "-fcached" | "--incremental" => incremental = true,
            "-fno-cached" | "--no-incremental" => incremental = false,
            "-fno-asynchronous-unwind-tables" | "-fno-unwind-tables" => {
                unwind_tables = false;
            }
            "-mfunction-return=thunk-extern" => {
                function_return_thunk_extern = true;
            }
            "-mfunction-return=keep" => {
                function_return_thunk_extern = false;
            }
            a if a.starts_with("-fpatchable-function-entry=") => {
                let spec = a
                    .strip_prefix("-fpatchable-function-entry=")
                    .unwrap_or_default();
                let parts: Vec<&str> = spec.split(',').collect();
                if parts.is_empty() || parts.len() > 2 || parts.iter().any(|p| p.is_empty()) {
                    return Err(CliError::new("invalid -fpatchable-function-entry value"));
                }
                let n = parts[0]
                    .parse::<usize>()
                    .map_err(|_| CliError::new("invalid -fpatchable-function-entry N"))?;
                let m = if parts.len() == 2 {
                    parts[1]
                        .parse::<usize>()
                        .map_err(|_| CliError::new("invalid -fpatchable-function-entry M"))?
                } else {
                    0
                };
                if m > n {
                    return Err(CliError::new("-fpatchable-function-entry M must be <= N"));
                }
                patchable_function_entry = Some((n, m));
            }
            "-mindirect-branch=thunk-extern" => {
                indirect_branch_thunk_extern = true;
            }
            // clang 的外联蹦床形（内核 `arch/x86/Makefile:20` 的 RETPOLINE_CFLAGS）：C 层面
            // 每一条间接调用/跳转都必须发成 `call/jmp __x86_indirect_thunk_<reg>`，由内核的
            // `patch_retpoline()` 在启动时按站点改回 `call *%reg`。
            "-mretpoline-external-thunk" => {
                indirect_branch_thunk_extern = true;
            }
            "-mindirect-branch=keep" => {
                indirect_branch_thunk_extern = false;
            }
            "-trigraphs" => {
                trigraphs = true;
            }
            // -march=<name> / -mtune=<name> / -mcpu=<name>
            a if a.starts_with("-march=") => {
                march = Some(a["-march=".len()..].to_string());
            }
            a if a.starts_with("-mtune=") => {
                mtune = Some(a["-mtune=".len()..].to_string());
            }
            a if a.starts_with("-mcpu=") => {
                mcpu = Some(a["-mcpu=".len()..].to_string());
            }
            // ARM instruction mode selection
            "-mthumb" => {
                arm_instruction_mode = ArmInstructionMode::Thumb;
            }
            "-marm" => {
                arm_instruction_mode = ArmInstructionMode::Arm;
            }
            // Float ABI selection
            a if a.starts_with("-mfloat-abi=") => {
                let abi_str = &a["-mfloat-abi=".len()..];
                float_abi = match abi_str {
                    "soft" => FloatAbi::Soft,
                    "softfp" => FloatAbi::SoftFp,
                    "hard" => FloatAbi::Hard,
                    _ => {
                        return Err(CliError::new(&format!(
                            "unknown float ABI '{}': expected soft, softfp, or hard",
                            abi_str
                        )));
                    }
                };
                float_abi_explicit = true;
            }
            // GCC 警告/诊断类选项 - 接受但忽略
            "-pedantic"
            | "-pedantic-errors"
            | "-ansi"
            | "-traditional"
            | "-Wmissing-prototypes"
            | "-Wstrict-prototypes"
            | "-Wold-style-definition"
            | "-Wmissing-format-attribute"
            | "-Wno-long-long"
            | "-Wc++-compat"
            | "-Wcast-qual" => {}
            // -w: 抑制所有警告 (GCC 语义). dcc 默认不因警告而失败, 故接受为无操作.
            "-w" => {}
            // GCC -U 取消宏定义。此前这一格「接受但忽略」，于是连内置宏都删不掉：
            // dcc 预置的 likely/unlikely 函数宏会把 GCC 源码里的同名成员函数吞成
            // 空名（详见 preproc.rs::DCC_UNDEF_SENTINEL 注释）。这里按命令行顺序
            // 编码进 defines，由预处理阶段统一按序应用。
            "-U" => {
                i += 1;
                let name = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -U"))?;
                defines.push((
                    name.clone(),
                    Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                ));
            }
            a if a.starts_with("-U") && a.len() > 2 => {
                defines.push((
                    a[2..].to_string(),
                    Some(crate::preproc::DCC_UNDEF_SENTINEL.to_string()),
                ));
            }
            // -fcf-protection: 控制流保护。`branch`/`full` 要在函数入口发 endbr64；
            // `none`/`return` 不发（return 那档是 shadow stack，x86_64 上是别的指令）。
            "-fcf-protection" | "-fcf-protection=full" | "-fcf-protection=branch" => {
                cf_protection = true;
            },
            "-fcf-protection=none" | "-fcf-protection=return" => {
                cf_protection = false;
            }
            // -Wshadow=*: 接受但忽略
            a if a.starts_with("-Wshadow") => {}
            // `-P`: 抑制 `# N "file"` 行标记（GCC 同义）。ccache 一类工具靠这些
            // 标记把 `-E` 输出映射回源文件；不要标记的调用方用 `-P` 关掉。
            "-P" => no_linemarkers = true,
            "-C" => {} // GCC -C: 预处理保留注释 (内核 linker script 使用)
            // -W* 警告选项 - 忽略
            a if a.starts_with("-W") => {}
            // -m* 机器选项
            "-m32" => m32 = true,
            // -m16: 16 位实模式。汇编输入走 `as --32`（GAS 无 `-m16`，代码宽度由
            // 源里的 `.code16` 决定）；C 输入由 x86-16 后端发射 ELF32/EM_386 对象。
            "-m16" => m16 = true,
            // -mregparm=N: i386 前 N 个整数参数走 eax/edx/ecx（GCC 只接受 0..=3）。
            // 真实 ABI 由 x86-16 后端实现；这里解析并存储，非法值立即报错。
            a if a.starts_with("-mregparm=") => {
                let val = &a["-mregparm=".len()..];
                match val.parse::<u8>() {
                    Ok(n) if n <= 3 => mregparm = Some(n),
                    _ => {
                        return Err(CliError::new(&format!(
                            "invalid -mregparm value '{}': expected 0..=3",
                            val
                        )))
                    },
                }
            }
            // -mpreferred-stack-boundary=N: 接受任意值, =2 (4 字节) 为
            // 内核默认, 其他值 DCC 不调整栈对齐, 发警告
            a if a.starts_with("-mpreferred-stack-boundary=") => {
                let val = &a["-mpreferred-stack-boundary=".len()..];
                if val != "2" {
                    cli_warnings.push(format!(
                        "ignoring '{}': DCC does not adjust stack alignment",
                        a
                    ));
                }
            }
            // 其余 -m* 机器选项: 已知 GCC/Clang 选项安全忽略，未知选项警告
            a if a.starts_with("-m") => {
                if warn_ignored_option && !is_known_m_option(a) {
                    cli_warnings.push(format!(
                        "unknown -m option ignored: '{}'", a
                    ));
                }
            }
            // -fipa-sra: 启用/禁用跨过程标量替换
            "-fipa-sra" => ipa_sra.enabled = true,
            "-fno-ipa-sra" => ipa_sra.enabled = false,
            // PCH (预编译头): -fpch-include=path / -fpch-create=path / -include-pch=path
            // 这是 GCC/Clang 的 PCH 简化接口: 把一组共享头的预处理结果缓存为
            // .pch 文件, 后续 TU 通过 -fpch-include 直接加载, 跳过对共享头的
            // 重复 lex+展开+条件求值.
            // 注意: 这几条规则必须在 "-f*" 通用 catch-all 之前, 否则被忽略.
            a if a.starts_with("-fpch-include=") => {
                pch_opts.include = Some(a[14..].to_string());
            }
            a if a.starts_with("-fpch-create=") => {
                pch_opts.create = Some(a[13..].to_string());
            }
            a if a.starts_with("-fpch-include-only=") => {
                pch_opts.include_only = Some(a[19..].to_string());
            }
            // --emit-module-file=foo.bmf - 编译 export module 时输出模块接口
            a if a.starts_with("--emit-module-file=") => {
                emit_module_file =
                    Some(PathBuf::from(a["--emit-module-file=".len()..].to_string()));
            }
            // -fno-plt: 内核不使用 PLT, 接受但无操作
            "-fno-plt" => {}
            // 5.4: -ftrampolines / -fno-trampolines: 嵌套函数 trampoline 控制.
            // 当前 dcc 不生成栈上 trampoline (需要可执行栈), 接受选项但无操作.
            // 嵌套函数直接调用通过 __builtin_call_with_static_chain 支持;
            // 取地址场景需用户确保不使用函数指针间接调用嵌套函数.
            "-ftrampolines" | "-fno-trampolines" => {}
            // -falign-jumps=N / -falign-loops=N: 存储实际值用于代码生成
            a if a.starts_with("-falign-jumps=") => {
                let val = &a["-falign-jumps=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    // 限制为 2 的幂, 最大 32
                    align_jumps = if n <= 1 { 0 } else { n.min(32).next_power_of_two() };
                }
            }
            a if a.starts_with("-falign-loops=") => {
                let val = &a["-falign-loops=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_loops = if n <= 1 { 0 } else { n.min(32).next_power_of_two() };
                }
            }
            // -falign-functions=N: 函数入口对齐 (内核靠它得到 16 字节函数对齐)
            a if a.starts_with("-falign-functions=") => {
                let val = &a["-falign-functions=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_functions = if n <= 1 { 0 } else { n.min(4096).next_power_of_two() };
                }
            }
            // -fmin-function-alignment=N: GCC 14+ 为内核 `CONFIG_FUNCTION_ALIGNMENT` 引入的
            // 写法，与 `-falign-functions=N` 同义。内核 `Makefile` 先用 `cc-option` 探这个
            // 选项，探到了就只传它、不再传 `-falign-functions`；这里不认它的话，探测会把
            // 内核引到一条「看起来支持、实际被吐掉」的路子上，函数就完全不对齐了。
            a if a.starts_with("-fmin-function-alignment=") => {
                let val = &a["-fmin-function-alignment=".len()..];
                if let Ok(n) = val.parse::<u32>() {
                    align_functions = if n <= 1 { 0 } else { n.min(4096).next_power_of_two() };
                }
            }
            // `-fpreprocessed`: 输入已经过一次预处理（ccache/distcc 直传 `.i`）。
            // 预处理阶段据此停止宏展开，也不再处理 #define/#include/#if 一族，
            // 只保留行标记与 #pragma —— 与 GCC 口径一致。`-fno-preprocessed`
            // 允许命令行后置覆盖。
            "-fpreprocessed" => preprocessed_input = true,
            "-fno-preprocessed" => preprocessed_input = false,
            // -f* 其他选项 - 已知 GCC/Clang 选项安全忽略，未知选项警告
            a if a.starts_with("-f") => {
                if warn_ignored_option && !is_known_f_option(a) {
                    cli_warnings.push(format!(
                        "unknown -f option ignored: '{}'", a
                    ));
                }
            }
            // -std=* 已经处理过了
            // -include, -isystem 等
            "-include" => {
                i += 1;
                let f = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -include"))?;
                force_includes.push(f.clone());
            }
            "-isystem" => {
                i += 1;
                system_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -isystem"))?,
                ));
            }
            a if a.starts_with("-include") => {
                force_includes.push(a[8..].to_string());
            }
            a if a.starts_with("-isystem") => {
                system_paths.push(PathBuf::from(&a[8..]));
            }
            "-iquote" => {
                i += 1;
                quote_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -iquote"))?,
                ));
            }
            a if a.starts_with("-iquote") => {
                quote_paths.push(PathBuf::from(&a[7..]));
            }
            "-idirafter" => {
                i += 1;
                after_paths.push(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -idirafter"))?,
                ));
            }
            a if a.starts_with("-idirafter") => {
                after_paths.push(PathBuf::from(&a[10..]));
            }
            // -M/-MM: 仅生成依赖文件, 不编译 (输出到 stdout 或 -MF 指定文件)
            "-M" => {
                gen_dep = true;
                dep_mmd_only = false;
                dep_no_compile = true;
            }
            "-MM" => {
                gen_dep = true;
                dep_mmd_only = true;
                dep_no_compile = true;
            }
            // -MD/-MMD: 编译同时生成依赖文件
            "-MD" => {
                gen_dep = true;
                dep_mmd_only = false;
            }
            "-MMD" => {
                gen_dep = true;
                dep_mmd_only = true;
            }
            // -MF <file>: 依赖文件路径
            "-MF" => {
                i += 1;
                let f = args
                    .get(i)
                    .ok_or_else(|| CliError::new("missing arg after -MF"))?;
                dep_file = Some(PathBuf::from(f));
            }
            // -MT <target>: 依赖中的目标名 (字面值)
            "-MT" => {
                i += 1;
                dep_target = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -MT"))?
                        .clone(),
                );
                dep_quote_target = false;
            }
            // -MQ <target>: 依赖中的目标名 (转义 $ 等特殊字符)
            "-MQ" => {
                i += 1;
                dep_target = Some(
                    args.get(i)
                        .ok_or_else(|| CliError::new("missing arg after -MQ"))?
                        .clone(),
                );
                dep_quote_target = true;
            }
            // -MP: 为头文件生成空依赖目标 (防止删除头文件后 make 报错)
            "-MP" => {
                dep_phony = true;
            }
            "-dump-ast" => dump_ast = true,
            "-v" | "--verbose" => verbose = true,
            // -print-file-name=<file>: GCC 用于查找库/插件/头文件路径。
            //
            // `include` 不再拉 gcc 去问：那会让 dcc 的探针变成 gcc 的探针（gcc 被
            // PATH 陷阱时静默答错），也与「全链不起 gcc」相抵。直接用与预处理阶段
            // 同一份发现逻辑（`preproc::host_gcc_include_dirs`）。
            a if a.starts_with("-print-file-name=") => {
                let filename = &a[17..];
                if filename == "include" {
                    match crate::preproc::host_gcc_include_dirs().first() {
                        Some(p) => println!("{}", p.display()),
                        // 与 gcc 同口径：找不到时原样回显 "include"
                        None => println!("include"),
                    }
                } else {
                    // 其他文件: 返回文件名本身 (表示找不到)
                    println!("{}", filename);
                }
                std::process::exit(0);
            },
            // -print-search-dirs: 输出搜索目录
            "-print-search-dirs" => {
                println!();
                std::process::exit(0);
            }
            "-dumpversion" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-dumpfullversion" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-dumpmachine" => {
                println!("{}", target.as_str());
                std::process::exit(0);
            }
            // GCC 兼容: -V / -qversion 输出版本信息
            "-V" | "-qversion" => {
                println!("dcc (GCC) {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            // GCC 兼容: --print-prog-name=<name> / -print-prog-name=<name>
            // 输出程序路径。**单横线连写**那一形是 GCC 的 `configure` 用来找
            // `ld` 的 (`$CC -print-prog-name=ld`, 见 gcc/configure 的
            // `gcc_cv_prog_ld`), 旧实现只认双横线 ⇒ 子配置报 unknown flag。
            a if a.starts_with("--print-prog-name=") || a.starts_with("-print-prog-name=") => {
                let prog = a.split_once('=').map(|(_, p)| p).unwrap_or("");
                // 在 PATH 中查找程序, 找到则输出完整路径, 否则输出名字
                if let Ok(path) = which(prog) {
                    println!("{}", path);
                } else {
                    println!("{}", prog);
                }
                std::process::exit(0);
            }
            // --print-prog-name (无参数, configure 探测用)
            "--print-prog-name" => {
                std::process::exit(0);
            }
            "-print-prog-name" => {
                // -print-prog-name <name> (两参数形式)
                i += 1;
                let prog = args.get(i).map(|s| s.as_str()).unwrap_or("");
                if let Ok(path) = which(prog) {
                    println!("{}", path);
                } else {
                    println!("{}", prog);
                }
                std::process::exit(0);
            }
            "--version" => {
                // 逐行写并**忽略写失败**：kbuild 的 `CC_VERSION_TEXT` 是
                // `$(CC) --version | head -n 1`，head 读完第一行就把管道关掉，
                // 后面几行的写入必然 EPIPE。`println!` 遇写错误会 panic，而 release
                // 是 `panic = "abort"`，于是每次 make 解析 Makefile 都能看到一条
                // `Aborted (core dumped)`（且 `CC_VERSION_TEXT` 被记成空串）。
                // gcc 在这种情况下是被 SIGPIPE 杀掉的，行为等价，但这里更干净：
                // 写不出去就算了，版本该说的第一行已经说出去了。
                let mut out = std::io::stdout();
                let _ = writeln!(out, "dcc {}", env!("CARGO_PKG_VERSION"));
                let _ = writeln!(out, "Digger C compiler. A suckless C compiler.");
                let _ = writeln!(out, "Target: {}", target.as_str());
                let _ = writeln!(out, "Default std: {}", std.as_str());
                let _ = out.flush();
                std::process::exit(0);
            }
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            "-" => {
                inputs.push(PathBuf::from("-"));
            }
            a if a.starts_with('-') => return Err(CliError::new(&format!("unknown flag: {}", a))),
            _ => {
                let p = PathBuf::from(a);
                if in_whole_archive {
                    whole_archive_inputs.push(p.clone());
                }
                inputs.push(p);
            }
        }
        i += 1;
    }

    // 据 --target triple 派生硬浮点: gnueabihf / *-eabihf 隐含 -mfloat-abi=hard,
    // 与 GCC 行为一致 (用户未显式给 -mfloat-abi= 时)。TargetTriple.abi 不区分
    // gnueabi/gnueabihf (都归 Gnu), 故用原始 triple 文本判定。
    if !float_abi_explicit {
        if let Some(ref raw) = target_raw {
            let tail = raw.rsplit('-').next().unwrap_or("");
            if tail == "gnueabihf" || tail == "eabihf" {
                float_abi = FloatAbi::Hard;
            }
        }
    }

    if lto_enabled && !no_function_sections {
        function_sections = true;
    }

    // Auto-enable gc-sections when both function-sections and data-sections are set
    // This is common for bare-metal embedded targets to minimize code size
    if function_sections && data_sections && !gc_sections {
        gc_sections = true;
    }

    // `-r` 是「合并成一个 ET_REL」：输入可以是 `.o`/`.a`，也可以是 `.c`
    // （driver 先编成临时对象再合并）。位码只服务这一次合并，所以只有
    // `-r` 才让 codegen 发 `.dcc.lto`。
    let link_mode = relocatable_link && !inputs.is_empty();

    if link_mode && (emit_asm || preprocess_only || syntax_only || dump_ast) {
        return Err(CliError::new("link mode (-r) cannot combine with -S/-E/-fsyntax-only"));
    }

    if !link_mode && inputs.len() > 1 {
        let is_source = |p: &PathBuf| -> bool {
            matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("c")
                    | Some("C")
                    | Some("S")
                    | Some("s")
                    | Some("cpp")
                    | Some("cc")
                    | Some("cxx")
                    | Some("CPP")
                    | Some("CXX")
            )
        };
        let all_sources = inputs.iter().all(is_source);
        let all_objects = inputs.iter().all(|p| {
            matches!(p.extension().and_then(|e| e.to_str()), Some("o") | Some("a") | Some("obj"))
        });
        if all_sources && (relocatable || emit_asm || preprocess_only || syntax_only) {
            // Multi-file -c/-S/-E/-fsyntax-only: allowed, each file
            // compiled independently. -o is forbidden with multiple inputs.
            if output_explicit {
                return Err(CliError::new("cannot specify -o with multiple input files"));
            }
        } else if all_sources {
            // 多个源文件 → 编译+链接成单个可执行文件 (gcc 行为)。
            // driver 的 compile_and_link_multiple 会把每个 .c 编成临时 .o 再
            // 统一链接; -o 作为最终可执行名 (此处允许, 与 -c/-S 分支不同)。
        } else if all_objects {
            // 所有输入是 .o/.a 文件: 不设置 built_link,
            // 让 driver 的 needs_host_cc_link 决定是否委托 host cc
            // (包含 .a 文件时必须走 host cc)
        } else {
            // 混合 .c 与 .o/.a (gcc 允许): driver 的 compile_and_link_multiple
            // 把 .c 编成临时 .o 后与给定的 .o/.a 一起链接成可执行文件。
        }
    } else if !link_mode && inputs.len() == 1 {
        // 单个 .o 文件输入: 不设置 built_link, 让 driver 的
        // needs_host_cc_link 委托 host cc 做最终链接 (内置链接器
        // 无法解析 libc 符号, GCC 构建等场景需要 host cc 链接).
    }

    // -j0 无意义，报错
    if jobs == Some(0) {
        return Err(CliError::new("-j must be >= 1"));
    }

    // `-m16`/`-m32` 落成 triple 上的 x86 宽度：预定义宏、指针宽度全按 32 位口径，
    // 与 gcc `-m32` 对齐（`__x86_64__` 一族必须消失，否则 `#ifndef __x86_64__`
    // 圈住的 32 位专用汇编会被裁掉）。`-m16` 记 16：ABI 同为 ILP32，但代码生成
    // 路由到 code16 后端（默认操作数 16 / 32 位操作 0x66）。
    if matches!(target.arch, Arch::X86_64) {
        if m32 {
            target.x86_bits = 32;
        } else if m16 {
            target.x86_bits = 16;
        }
    }

    // -E 模式允许没有输入文件 (从 stdin 读取)
    if !preprocess_only {
        if inputs.is_empty() && !link_mode {
            return Err(CliError::new("no input file"));
        }
        let first = inputs
            .first()
            .cloned()
            .unwrap_or_else(|| PathBuf::from("-"));
        // -c / -S 模式默认输出扩展名（单 TU 编译）
        // Multi-file: output stays "a.out"; driver computes per-file names.
        if !link_mode && output == *"a.out" && inputs.len() == 1 {
            // GCC: `dcc -c -` -> `a.o`; `dcc -S -` -> `a.s`
            let stem = if first.as_os_str() == "-" {
                "a".to_string()
            } else {
                first
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            };
            if emit_asm {
                output = PathBuf::from(format!("{}.s", stem));
            } else if relocatable {
                output = PathBuf::from(format!("{}.o", stem));
            }
        }
        // 如果未指定 dep_file 但启用了 dep, 用输出文件名替换扩展名为 .o 后加 .d
        // Multi-file: dep_file left for driver to compute per-file.
        let dep_file = dep_file.or_else(|| {
            if gen_dep && !link_mode && (relocatable || emit_asm) && inputs.len() == 1 {
                let stem = if first.as_os_str() == "-" {
                    "a".to_string()
                } else {
                    first
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string()
                };
                Some(PathBuf::from(format!("{}.d", stem)))
            } else {
                None
            }
        });
        let dep_target = dep_target.or_else(|| {
            // -M/-MM: 默认目标由 driver 从输入文件名推导 (stem.o)
            // -MD/-MMD: 默认目标为输出文件名
            if gen_dep && !dep_no_compile {
                Some(output.display().to_string())
            } else {
                None
            }
        });
        let parallel_codegen = opt >= 2 && parallel_codegen_requested();
        let mut all_link_opts = crate::link::link_opts::LinkOpts::from_env();
        for z in &link_opts_z {
            all_link_opts.parse_z(z).map_err(|e| CliError::new(&e))?;
        }
        if no_semantic_interposition {
            all_link_opts.no_semantic_interposition = true;
        }
        if semantic_interposition {
            all_link_opts.semantic_interposition = true;
        }
        if gdb_index {
            all_link_opts.gdb_index = true;
        }
        if let Some(ref c) = compress_debug {
            all_link_opts.compress_debug = Some(c.clone());
        }
        if let Some(n) = lto_partitions {
            all_link_opts.lto_partitions = Some(n);
        }
        if let Some(ref fl) = fuse_ld {
            all_link_opts.fuse_ld = Some(fl.clone());
        }
        if !link_rpath.is_empty() {
            all_link_opts.rpath = Some(link_rpath.join(":"));
        }
        if !link_runpath.is_empty() {
            all_link_opts.runpath = Some(link_runpath.join(":"));
        }
        all_link_opts.rpath_link = link_rpath_link.clone();
        // 解析完成后校验 offload 参数值 (非法 triple / arch 带具体值报错)
        if let Err(e) = offload.validate() {
            return Err(CliError::new(&e));
        }
        Ok(Config {
            inputs,
            output,
            output_explicit,
            opt,
            size_opt,
            std,
            target,
            freestanding,
            link_static,
            static_libstdcxx,
            include_paths,
            system_paths,
            quote_paths,
            after_paths,
            defines,
            dump_ast,
            verbose,
            relocatable,
            link_mode,
            emit_asm,
            asm_fallback,
            preprocess_only,
            dump_macros,
            no_linemarkers,
            preprocessed_input,
            force_includes,
            pch_opts,
            syntax_only,
            emit_module_file,
            dep_file,
            dep_target,
            gen_dep,
            dep_mmd_only,
            dep_phony,
            dep_no_compile,
            dep_quote_target,
            red_zone,
            frame_pointer,
            sse,
            kernel_code_model,
            auto_var_init_zero,
            fp_int_builtin_inexact: fp_int_builtin_inexact.unwrap_or(!matches!(
                std,
                StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y
            )),
            stack_protector,
            stack_protector_strong,
            unwind_tables,
            function_return_thunk_extern,
            indirect_branch_thunk_extern,
            patchable_function_entry,
            cf_protection,
            debug_level,
            debug_line_tables_only,
            dwarf_version,
            lto_enabled,
            emit_lto_bitcode: lto_enabled && relocatable_link,
            function_sections,
            data_sections,
            gc_sections,
            specs,
            output_format,
            sanitizers: SanitizerFlags::from_args(args)?,
            input_lang,
            as_options,
            m32,
            m16,
            mregparm,
            parallel_codegen,
            jobs,
            permissive,
            gnu89_inline,
            cxx_native_mode,
            raw_args: args.to_vec(),
            built_link,
            output_kind,
            soname: soname.clone(),
            linker_entry: linker_entry.clone(),
            linker_lto,
            exclude_libs: exclude_libs.clone(),
            build_id,
            no_undefined_version,
            link_opts: all_link_opts,
            link_libs: link_libs.clone(),
            whole_archive_libs: whole_archive_libs.clone(),
            whole_archive_inputs: whole_archive_inputs.clone(),
            lib_search_paths: lib_search_paths.clone(),
            host_link_args: host_link_args.clone(),
            gc_sections_root: gc_sections_root.clone(),
            no_semantic_interposition,
            semantic_interposition,
            fuse_ld: fuse_ld.clone(),
            gdb_index,
            compress_debug: compress_debug.clone(),
            lto_partitions,
            trapv,
            bounds_check,
            warn_int_conversion,
            warn_incompatible_ptr_types,
            warn_int_truncation,
            warn_implicit_decl,
            warn_implicit_int,
            warn_implicit_fallthrough,
            warn_return_mismatch,
            warn_undef,
            undef_builtins,
            diag_color,
            diag_format,
            diag_show_template_tree,
            bootstrap_compare: bootstrap_compare.clone(),
            sysroot: sysroot.clone(),
            vdso: vdso.clone(),
            linker_script: linker_script.clone(),
            ftrace_mode,
            record_mcount,
            instrument_functions,
            stack_protector_guard_reg,
            stack_protector_guard_symbol,
            stack_clash_protection,
            strict_aliasing,
            strict_overflow,
            pic,
            short_wchar,
            no_common,
            incremental,
            cpu_feature_overrides,
            cli_warnings,
            file_prefix_maps: file_prefix_maps.clone(),
            macro_prefix_maps: macro_prefix_maps.clone(),
            macro_backtrace_limit,
            trigraphs,
            march: march.clone(),
            mtune: mtune.clone(),
            mcpu: mcpu.clone(),
            arm_instruction_mode,
            float_abi,
            fast_math,
            fp_contract_mode,
            align_loops,
            align_jumps,
            align_functions,
            profile_parse,
            ipa_sra: {
                let mut c = ipa_sra;
                c.opt_level = opt;
                c
            },
            profile: merge_profile_config(profile, offload),
        })
    } else {
        if inputs.is_empty() {
            inputs.push(PathBuf::from("-"));
        }
        let parallel_codegen = opt >= 2 && parallel_codegen_requested();
        Ok(Config {
            inputs,
            output,
            output_explicit,
            opt,
            size_opt,
            std,
            target,
            freestanding,
            link_static,
            static_libstdcxx,
            include_paths,
            system_paths,
            quote_paths,
            after_paths,
            defines,
            dump_ast,
            verbose,
            relocatable,
            link_mode: false,
            emit_asm,
            asm_fallback,
            preprocess_only,
            dump_macros,
            no_linemarkers,
            preprocessed_input,
            force_includes,
            pch_opts,
            syntax_only,
            emit_module_file: None,
            dep_file,
            dep_target,
            gen_dep,
            dep_mmd_only,
            dep_phony,
            dep_no_compile,
            dep_quote_target,
            red_zone,
            frame_pointer,
            sse,
            kernel_code_model,
            auto_var_init_zero,
            fp_int_builtin_inexact: fp_int_builtin_inexact.unwrap_or(!matches!(
                std,
                StdMode::C23 | StdMode::Gnu23 | StdMode::C2Y | StdMode::GnuC2Y
            )),
            stack_protector,
            stack_protector_strong,
            unwind_tables,
            function_return_thunk_extern,
            indirect_branch_thunk_extern,
            patchable_function_entry,
            cf_protection,
            debug_level,
            debug_line_tables_only,
            dwarf_version,
            lto_enabled,
            emit_lto_bitcode: lto_enabled && relocatable_link,
            function_sections,
            data_sections,
            gc_sections,
            specs,
            output_format,
            sanitizers: SanitizerFlags::from_args(args)?,
            input_lang,
            as_options,
            m32,
            m16,
            mregparm,
            parallel_codegen,
            jobs,
            permissive,
            gnu89_inline,
            cxx_native_mode,
            raw_args: args.to_vec(),
            built_link: false,
            output_kind: LinkerOutputKind::Executable,
            soname: None,
            linker_entry: None,
            linker_lto: false,
            exclude_libs: Vec::new(),
            build_id: BuildIdStyle::None,
            no_undefined_version: false,
            link_opts: crate::link::link_opts::LinkOpts::from_env(),
            link_libs: Vec::new(),
            host_link_args: Vec::new(),
            whole_archive_libs: Vec::new(),
            whole_archive_inputs: Vec::new(),
            lib_search_paths: Vec::new(),
            gc_sections_root: Vec::new(),
            no_semantic_interposition: false,
            semantic_interposition: false,
            fuse_ld: None,
            gdb_index: false,
            compress_debug: None,
            lto_partitions: None,
            trapv,
            bounds_check,
            warn_int_conversion,
            warn_incompatible_ptr_types,
            warn_int_truncation,
            warn_implicit_decl,
            warn_implicit_int,
            warn_implicit_fallthrough,
            warn_return_mismatch,
            warn_undef,
            undef_builtins,
            diag_color,
            diag_format,
            diag_show_template_tree,
            bootstrap_compare,
            sysroot,
            vdso,
            linker_script,
            ftrace_mode,
            record_mcount,
            instrument_functions,
            stack_protector_guard_reg,
            stack_protector_guard_symbol,
            stack_clash_protection,
            strict_aliasing,
            strict_overflow,
            pic,
            short_wchar,
            no_common,
            incremental,
            cpu_feature_overrides,
            cli_warnings,
            file_prefix_maps: file_prefix_maps.clone(),
            macro_prefix_maps: macro_prefix_maps.clone(),
            macro_backtrace_limit,
            trigraphs,
            march: march.clone(),
            mtune: mtune.clone(),
            mcpu: mcpu.clone(),
            arm_instruction_mode,
            float_abi,
            fast_math,
            fp_contract_mode,
            align_loops,
            align_jumps,
            align_functions,
            profile_parse,
            ipa_sra: {
                let mut c = ipa_sra;
                c.opt_level = opt;
                c
            },
            profile: merge_profile_config(profile, offload),
        })
    }
}
