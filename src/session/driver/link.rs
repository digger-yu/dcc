/// 委托 host `cc` 做最终链接：dcc 先以 -c 产生临时 .o，再调 cc 链接。
///
/// 与 GCC 默认行为一致：dcc 只负责 .c → .o，host 链接器负责 .o + libc
/// → 可执行。这使 dcc 能在不动 ET_EXEC codegen 的前提下，调过
/// “unresolved label: libc 符号” 的 panic，同时让 host cc 自动加上
/// crt0 / libc / crtend 运行时起步代码。
fn run_with_host_link(mut cfg: Config) -> Result<(), Vec<Diagnostic>> {
    let final_output = cfg.output.clone();
    let link_libs = cfg.link_libs.clone();
    let whole_archive_libs = cfg.whole_archive_libs.clone();
    let sysroot = cfg.sysroot.clone();
    let verbose = cfg.verbose;
    // host ld 直驱所需的附加输入：单文件分支会把 cfg move 进 run()，必须提前取。
    let search_paths = cfg.lib_search_paths.clone();
    let dynamic_linker = parse_dynamic_linker(&cfg.raw_args);
    // `-static` 同理：host cc 退路在 `run(cfg)` 之后才用。
    let link_static = cfg.link_static;
    let host_ld_ok = host_ld_target_supported(&cfg);

    // 纯链接模式: 所有输入都是 .o/.a, 无需编译, 直接委托宿主链接器
    if all_inputs_are_objects(&cfg.inputs) {
        let input_strs: Vec<String> = cfg.inputs.iter().map(|p| p.display().to_string()).collect();
        if verbose {
            eprintln!(
                "dcc: host-link (pure): {} -> {}",
                input_strs.join(", "),
                final_output.display()
            );
        }
        if host_ld_ok {
            if let Some(r) = try_host_ld_link(
                &cfg.inputs,
                &final_output,
                &link_libs,
                &whole_archive_libs,
                &cfg.whole_archive_inputs,
                sysroot.as_deref(),
                verbose,
                &cfg.host_link_args,
                &search_paths,
                dynamic_linker.as_deref(),
                &host_sanitizer_flags(&cfg),
                false,
                None,
                cfg.link_static,
                cfg.static_libstdcxx || cfg.input_lang == InputLang::Cpp,
            ) {
                r?;
                eprintln!("dcc: {} (via host ld)", final_output.display());
                return Ok(());
            }
        }
        let link_result = link_objects_with_host_cc(
            &cfg.inputs,
            &final_output,
            &link_libs,
            &whole_archive_libs,
            &cfg.whole_archive_inputs,
            sysroot.as_deref(),
            verbose,
            &cfg.host_link_args,
            &host_sanitizer_flags(&cfg),
            false,
            None,
            cfg.link_static,
        );
        if link_result.is_ok() {
            eprintln!("dcc: {}", final_output.display());
        }
        return link_result;
    }

    // 临时 .o 的**文件名**会被宿主 ld 登记成 .symtab 里的 STT_FILE 符号，于是
    // 拼在名字里的任何易变量都会泄进最终可执行文件。实测确证（修复前）：
    //   dcc --target x86_64-linux-gnu -O0 stmt_expr.c -o e1
    //   readelf -sW e1 | awk '$4=="FILE"'
    //   ...  FILE LOCAL DEFAULT ABS dcc-hostlink-3787882-stmt_expr.c.o   <-- PID
    //   strings -a e1 | grep hostlink   -> 只有 basename, **不带目录**
    // 所以本方案把易变量（PID）只放在**目录**部分：
    //   (a) 产物确定 —— basename 只由输入文件名（稳定量）决定；
    //   (b) `make -j` 并发不碰撞 —— 每个 dcc 进程一个 PID 私有目录，
    //       不同进程编译同名源文件（monorepo 里很常见）也不会互踩；
    //   (c) 不把随机/易变量写进产物 —— 依据上面实测的「ld 只取 basename」。
    // 备选方案「按 output+input 绝对路径做稳定散列当 basename」被否决：那会让
    // 产物字节随**构建目录**变化（同一工程换个路径重编就不一致），等于把可复现
    // 性降级成「同一路径下可复现」，而且散列本身也没比 PID 更稳定。
    // 另一个备选「让 STT_FILE 固定成输出名」也不选：输出名同样可能是易变的路径。
    let input_name = cfg
        .inputs
        .first()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("input");
    let job_dir = std::env::temp_dir().join(format!("dcc-hostlink-{}", std::process::id()));
    // 建目录失败（只读的 /tmp、沙箱等）时退回 temp 根目录：此时 basename 依旧
    // 确定，产物照样可复现，只是失去跨进程的同名隔离——比直接让链接失败好。
    let dir_created = std::fs::create_dir_all(&job_dir).is_ok();
    let tmp_o = if dir_created {
        job_dir.join(format!("dcc-hostlink-{}.o", input_name))
    } else {
        std::env::temp_dir().join(format!("dcc-hostlink-{}.o", input_name))
    };
    let _tmp_cleanup = HostLinkTmpCleanup {
        obj: tmp_o.clone(),
        dir: job_dir,
        dir_owned: dir_created,
    };
    if verbose {
        eprintln!(
            "dcc: host-link: {} -> {} -> {}",
            cfg.inputs[0].display(),
            tmp_o.display(),
            final_output.display()
        );
    }
    // 1) 临时 .o：设 relocatable=true 后递归 run()
    cfg.output = tmp_o.clone();
    cfg.relocatable = true;
    let sanitizer_flags = host_sanitizer_flags(&cfg);
    // cfg 随后被 move 进 run()，链接透传参数先取出来。
    let host_link_args = cfg.host_link_args.clone();
    // 强制走内置链接器 ≠ 1 路径是上面"递归后"需走的；现在 cfg.built_link
    // 仍是 false，所以 .o 由 run() 末端 codegen 直接输出。
    // 临时 .o / 目录由 _tmp_cleanup 在离开作用域时回收, 因此错误直接上抛即可.
    // 保存 cfg 副本, 以便后续 IFUNC 检测后可能走内置链接器
    let cfg_saved = cfg.clone();
    run(cfg)?;
    // 2) 直接调宿主 cc 链接。
    //
    // 旧版在这里读 `.o` 的 symtab，一旦发现 `STT_GNU_IFUNC` 就改道内置链接器 ——
    // 因为当时 `.o` 里的 IFUNC 符号与实现体**同址**、根本没有 resolver 体，
    // 宿主 `ld` 只能把调用绑到实现体地址上（或者报 unresolvable relocation）。
    // 现在 resolver 由 codegen 发在 `.text` 里（`codegen::x86_64::ifunc`），
    // `st_value` 指向真 resolver 体，`ld` 原生就能为它生成 PLT 条目 +
    // `R_X86_64_IRELATIVE`（实测与 gcc 产物逐形一致），那条改道分支因此不再需要。
    // 内置链接器仍只在 `-fbuiltin-linker` / 无宿主 cc 时启用，且继续明说链接方式。
    //
    // 链接驱动顺序：先把 .o 交给宿主 `ld` 直驱（crt + -lc + -dynamic-linker，见
    // `link::host_ld`），环境不满足时才退回 host cc —— 两条路都会自报。
    if host_ld_ok {
        if let Some(r) = try_host_ld_link(
            std::slice::from_ref(&tmp_o),
            &final_output,
            &link_libs,
            &whole_archive_libs,
            &[],
            sysroot.as_deref(),
            verbose,
            &host_link_args,
            &search_paths,
            dynamic_linker.as_deref(),
            &sanitizer_flags,
            false,
            None,
            link_static,
            cfg_saved.static_libstdcxx || cfg_saved.input_lang == InputLang::Cpp,
        ) {
            r?;
            eprintln!("dcc: {} (via host ld)", final_output.display());
            return Ok(());
        }
    }
    let link_result = link_with_host_cc(
        &tmp_o,
        &final_output,
        &link_libs,
        &whole_archive_libs,
        sysroot.as_deref(),
        verbose,
        &sanitizer_flags,
        cfg_saved.target.arch,
        cfg_saved.float_abi,
        &host_link_args,
        link_static,
    );
    if link_result.is_ok() {
        // D13: 交叉目标必须由**该目标的** gcc 链接, 把它说成 host cc 是假话;
        // 宿主那一侧沿上游口径串 `via host cc` —— tests/integration 的两处判据
        // 就按这个子串断言「链接方式必须被说出来, 不允许静默」。
        if crate::driver::cross_linker_prefix(cfg_saved.target.arch).is_some() {
            eprintln!(
                "dcc: {} (via {})",
                final_output.display(),
                link_driver(cfg_saved.target.arch, cfg_saved.float_abi)
            );
        } else {
            eprintln!("dcc: {} (via host cc)", final_output.display());
        }
    }
    link_result
}

// `elf_has_ifunc_symbols` 已随「含 IFUNC 就改道内置链接器」那条分支一起删除：
// 现在 `.o` 里的 IFUNC 符号带真 resolver 体（`codegen::x86_64::ifunc`），宿主 `ld`
// 能原生处理，不需要再靠扫 symtab 来决定链接路径。扫 symtab 那个机制本身也是个
// 坑：它对「有 IFUNC 符号」和「有真 resolver」不加区分，前者恰好是旧缺陷的形状。

fn add_unique_string(v: &mut Vec<String>, value: impl Into<String>) {
    let value = value.into();
    if !v.iter().any(|s| s == &value) {
        v.push(value);
    }
}

/// 用户态 sanitizer 插桩依赖宿主 sanitizer runtime。
///
/// - host cc 路径通过 `-fsanitize=*` 让 cc 选择 crt/runtime。
/// - 内置动态链接器路径通过 DT_NEEDED + allowed undef 暴露给 ld.so。
/// - `-c` / `-S` 不触发链接, 保留 relocatable undefined runtime 符号。
/// - kernel-* sanitizer 由内核运行时提供, 不链接宿主 asan/hwasan。
fn sanitizer_link_deps(cfg: &Config) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut cc_flags = Vec::new();
    let mut libs = Vec::new();
    let mut undefs = Vec::new();

    fn add_runtime_dep(
        libs: &mut Vec<String>,
        cc_flags: &mut Vec<String>,
        undefs: &mut Vec<String>,
        lib: Option<&str>,
        syms: &[&str],
        flag: Option<&str>,
    ) {
        if let Some(lib) = lib {
            add_unique_string(libs, lib);
        }
        if let Some(flag) = flag {
            add_unique_string(cc_flags, flag);
        }
        for sym in syms {
            add_unique_string(undefs, *sym);
        }
    }

    macro_rules! add_lib {
        ($lib:expr, $syms:expr, $flag:expr $(,)?) => {
            add_runtime_dep(&mut libs, &mut cc_flags, &mut undefs, Some($lib), $syms, $flag)
        };
    }

    if cfg.bounds_check || cfg.sanitizers.ubsan {
        add_lib!(
            "ubsan",
            &[
                "__ubsan_handle_divrem_overflow",
                "__ubsan_handle_shift_out_of_bounds",
                "__ubsan_handle_add_overflow",
                "__ubsan_handle_sub_overflow",
                "__ubsan_handle_mul_overflow",
                "__ubsan_handle_negate_overflow",
                "__ubsan_handle_vla_bound_not_positive",
                "__ubsan_handle_type_mismatch_v1",
                "__ubsan_handle_float_cast_overflow",
            ],
            Some("-fsanitize=undefined"),
        );
    }
    if cfg.sanitizers.kasan && !cfg.sanitizers.kernel_mode {
        add_lib!(
            "asan",
            &[
                "__asan_init",
                "__asan_load1",
                "__asan_load2",
                "__asan_load4",
                "__asan_load8",
                "__asan_load16",
                "__asan_loadN",
                "__asan_store1",
                "__asan_store2",
                "__asan_store4",
                "__asan_store8",
                "__asan_store16",
                "__asan_storeN",
                "__asan_poison_memory_region",
                "__asan_unpoison_memory_region",
            ],
            Some("-fsanitize=address"),
        );
    }
    if cfg.sanitizers.hwasan && !cfg.sanitizers.kernel_mode {
        add_lib!(
            "hwasan",
            &[
                "__hwasan_init",
                "__hwasan_load1",
                "__hwasan_load2",
                "__hwasan_load4",
                "__hwasan_load8",
                "__hwasan_load16",
                "__hwasan_loadN",
                "__hwasan_store1",
                "__hwasan_store2",
                "__hwasan_store4",
                "__hwasan_store8",
                "__hwasan_store16",
                "__hwasan_storeN",
            ],
            Some("-fsanitize=hwaddress"),
        );
    }
    if cfg.sanitizers.kcsan && !cfg.sanitizers.kernel_mode {
        add_lib!(
            "tsan",
            &[
                "__tsan_init",
                "__tsan_func_entry",
                "__tsan_read1",
                "__tsan_read2",
                "__tsan_read4",
                "__tsan_read8",
                "__tsan_read16",
                "__tsan_read_range",
                "__tsan_write1",
                "__tsan_write2",
                "__tsan_write4",
                "__tsan_write8",
                "__tsan_write16",
                "__tsan_write_range",
            ],
            Some("-fsanitize=thread"),
        );
    }
    if cfg.sanitizers.kcsan && cfg.sanitizers.kernel_mode {
        add_runtime_dep(
            &mut libs,
            &mut cc_flags,
            &mut undefs,
            None,
            &["__kcsan_init", "__kcsan_func_entry", "__kcsan_check_access"],
            None,
        );
    }
    if cfg.sanitizers.fuzzer || cfg.sanitizers.kcov {
        add_lib!(
            "asan",
            &[
                "__sanitizer_cov_trace_pc",
                "__sanitizer_cov_trace_pc_guard",
                "__sanitizer_cov_trace_pc_guard_init",
                "__sanitizer_cov_trace_cmp1",
                "__sanitizer_cov_trace_cmp2",
                "__sanitizer_cov_trace_cmp4",
                "__sanitizer_cov_trace_cmp8",
                "__sanitizer_cov_trace_switch",
                "__sanitizer_cov_8bit_counters_init",
                "__sanitizer_cov_pcs_init",
            ],
            None,
        );
    }
    if cfg.sanitizers.fuzzer {
        add_unique_string(&mut cc_flags, "-fsanitize=fuzzer");
    }
    if cfg.sanitizers.msan {
        // MSan 没有可链接的系统库：gcc 不实现它，clang 的 `libclang_rt.msan` 用的是
        // 「IR 层直接访 shadow + `__msan_warning`」，而 dcc 发射的是
        // `__msan_check_load_N` / `__msan_poison` 这一套自有 ABI。所以符号
        // 只能由自带 runtime（`src/runtime/dcc_msan_runtime.c`）提供，这里
        // 只登记允许未定义集，目标文件由 `host_sanitizer_flags` 追加到命令行。
        add_runtime_dep(
            &mut libs,
            &mut cc_flags,
            &mut undefs,
            None,
            &[
                "__msan_init",
                "__msan_func_entry",
                "__msan_poison",
                "__msan_unpoison",
                "__msan_check_load_1",
                "__msan_check_load_2",
                "__msan_check_load_4",
                "__msan_check_load_8",
                "__msan_check_load_16",
                "__msan_check_store_1",
                "__msan_check_store_2",
                "__msan_check_store_4",
                "__msan_check_store_8",
                "__msan_check_store_16",
            ],
            None,
        );
    }

    (cc_flags, libs, undefs)
}

/// 定位 dcc 自带的 MSan runtime 目标文件（`dcc_msan_runtime.o`）。
///
/// 查找顺序：`$DCC_MSAN_RUNTIME` → 与 dcc 可执行文件同级的 `lib/` →
/// 其上级目录的 `lib/` → 源码树 `$CARGO_MANIFEST_DIR/lib/`。
/// 用目标文件而不是静态库，是因为它必须和 `-l` 的顺序无关地进链接
/// （宿主 cc 也会把 `.o` 当输入），且不需要 `-L`。
fn msan_runtime_object() -> Option<std::path::PathBuf> {
    const NAME: &str = "dcc_msan_runtime.o";
    if let Some(v) = std::env::var_os("DCC_MSAN_RUNTIME") {
        let p = std::path::PathBuf::from(v);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut cands: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("lib").join(NAME));
            if let Some(up) = dir.parent() {
                cands.push(up.join("lib").join(NAME));
            }
        }
    }
    cands.push(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("lib")
            .join(NAME),
    );
    cands.into_iter().find(|p| p.is_file())
}

fn push_sanitizer_link_deps(
    cfg: &Config,
    needed_libs: &mut Vec<String>,
    allowed_undef: &mut Vec<String>,
) {
    let (_, libs, undefs) = sanitizer_link_deps(cfg);
    for lib in libs {
        add_unique_string(needed_libs, format!("lib{lib}.so"));
    }
    for sym in undefs {
        add_unique_string(allowed_undef, sym);
    }
}

/// sanitizer 插桩产生的 __asan_* / __ubsan_* 调用符号由宿主运行时库提供:
/// 把对应的 `-fsanitize=*` 透传给 host cc, 否则链接报 undefined reference
/// (此前这些符号不写入 .o, 链接“成功”但 call 落到地址 0, 运行即段错误)。
/// kernel-* sanitizer 不透传宿主 asan/hwasan 运行时。
fn host_sanitizer_flags(cfg: &Config) -> Vec<String> {
    let mut flags = sanitizer_link_deps(cfg).0;
    // 宿主 cc 自己那套 sanitizer runtime 可能没装（本机 gcc 15.3 的
    // `-print-file-name=libasan_preinit.o` 只回名字、不回路径）⇒ `-fsanitize=`
    // 一次也没法链接。发行版 gcc 的 runtime 目录里有这些文件，同主版本 ABI
    // 兼容 ⇒ 用 `-B` 把它挂进 start-file/runtime 搜索路径。
    if flags.iter().any(|f| f.starts_with("-fsanitize=")) {
        if let Some(b) = sanitizer_runtime_b_dir() {
            add_unique_string(&mut flags, b);
        }
    }
    // MSan 的 runtime 不是 `-l<lib>`，而是自带目标文件：直接作为链接输入。
    // 找不到时仍继续链接（让 E0202 把具体缺失符号报出来），但要先说明原因，
    // 否则用户会以为是 dcc 的插桩坏了。
    if cfg.sanitizers.msan {
        match msan_runtime_object() {
            Some(p) => add_unique_string(&mut flags, p.display().to_string()),
            None => eprintln!(
                "dcc: warning: -fsanitize=memory 需要自带 runtime \
                 （lib/dcc_msan_runtime.o），未找到会报 undefined reference；\
                 先跑 scripts/build/msan_runtime.sh 或设 DCC_MSAN_RUNTIME"
            ),
        }
    }
    flags
}

/// 找一台带 sanitizer runtime 的 gcc 库目录（`libasan_preinit.o` / `libubsan_preinit.o`）。
/// 宿主 cc 自己能解析这些文件时返回 `None`（保持原样）。
fn sanitizer_runtime_b_dir() -> Option<String> {
    let out = std::process::Command::new("gcc")
        .args(["-print-file-name=libasan_preinit.o"])
        .output()
        .ok()?;
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if std::path::Path::new(&p).is_absolute() && std::path::Path::new(&p).exists() {
        return None;
    }
    let base = std::path::Path::new("/usr/lib/gcc/x86_64-linux-gnu");
    let mut vers: Vec<String> = std::fs::read_dir(base)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|v| {
            let d = base.join(v);
            d.join("libasan_preinit.o").exists() || d.join("libubsan_preinit.o").exists()
        })
        .collect();
    vers.sort();
    let v = vers.last()?;
    Some(format!("-B{}/", base.join(v).display()))
}

/// 解析 host cc 驱动程序: 返回 (program, extra_args)。
///
/// `$CC` 在 make 语境里常是「程序 + 参数」的整串 (如 `CC="dcc -std=gnu99"`、
/// `CC="gcc -m32"`)。Rust 的 `Command::new` 不做 shell 切词, 把整串当单个可执行
/// 路径会 ENOENT (见 docs/reports/dcc-sqlite-build-verify-report.md :
/// `make CC="dcc -std=gnu99"` → cannot invoke "dcc -std=gnu99": No such file)。
/// 这里按空白切分成 program + 参数; 若整串本身是一个真实存在的文件路径 (例如
/// `/opt/my tools/cc`), 按单个程序处理。无 `$CC` / 空串 → ("cc", [])。
fn host_cc_driver() -> (String, Vec<String>) {
    let raw = match std::env::var("CC") {
        Ok(v) => v,
        Err(_) => return ("cc".to_string(), Vec::new()),
    };
    let t = raw.trim();
    if t.is_empty() {
        return ("cc".to_string(), Vec::new());
    }
    if t.chars().any(char::is_whitespace) && std::path::Path::new(t).is_file() {
        return (t.to_string(), Vec::new());
    }
    let mut it = t.split_whitespace();
    let prog = it.next().unwrap_or("cc").to_string();
    (prog, it.map(str::to_string).collect())
}

/// program 是否指向本进程 (自身 dcc)? 用 canonicalize 兜住 symlink / 相对 /
/// 绝对路径; 再用 **basename** 兜底 —— `std::fs::canonicalize` 不做 PATH 搜索,
/// `CC=dcc` / `CC="dcc -std=gnu99"` 切词后的裸名 `dcc` 在 PATH 里, 只能靠
/// basename 判自身。旧实现拿 `current_exe()` 的绝对路径与 `$CC` 原值做字符串
/// 比较, 对 `CC=dcc` / `CC=./dcc` / `CC="dcc -std=gnu99"` 一律失配, 防递归
/// 守卫被绕过 (dcc 递归链接 → 把 .o 当 C 源预处理 → E0208)。
fn cc_is_self(prog: &str) -> bool {
    let me = match std::env::current_exe().ok() {
        Some(p) => p,
        None => return false,
    };
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(prog), std::fs::canonicalize(&me)) {
        if a == b {
            return true;
        }
    }
    match (std::path::Path::new(prog).file_name(), me.file_name()) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 选取 host cc 驱动: 综合 `host_cc_driver` 的切词与 `cc_is_self` 的防递归。
/// 返回 (program, extra_args); program 保证不是自身 dcc (否则回退 "cc"),
/// 保留旧实现的防递归语义。
fn host_cc_command() -> (String, Vec<String>) {
    let (prog, args) = host_cc_driver();
    if cc_is_self(&prog) {
        ("cc".to_string(), Vec::new())
    } else {
        (prog, args)
    }
}

/// 多个源文件 (+ 可能的 .o/.a) 编译并链接成单个可执行文件
/// (gcc `dcc a.c b.c -o prog` 行为)。
///
/// 每个源文件编成临时 .o (复用 `run()` 单文件 + `relocatable=true`), 再与直接
/// 给定的 .o/.a 一起委托 host cc 链接 —— 与手动 workaround (`dcc -c` 逐个 +
/// `dcc *.o -o`) 完全等价。临时 .o 由 `TmpObjCleanup` RAII 清理 (编译失败也删净)。
fn compile_and_link_multiple(cfg: &Config) -> Result<(), Vec<Diagnostic>> {
    let (objs, _tmp_guard) = compile_inputs_to_objects(cfg, "multilink")?;
    if host_ld_target_supported(cfg) {
        if let Some(r) = try_host_ld_link(
            &objs,
            &cfg.output,
            &cfg.link_libs,
            &cfg.whole_archive_libs,
            &cfg.whole_archive_inputs,
            cfg.sysroot.as_deref(),
            cfg.verbose,
            &cfg.host_link_args,
            &cfg.lib_search_paths,
            parse_dynamic_linker(&cfg.raw_args).as_deref(),
            &host_sanitizer_flags(cfg),
            false,
            None,
            cfg.link_static,
            cfg.static_libstdcxx || cfg.input_lang == InputLang::Cpp,
        ) {
            r?;
            if cfg.verbose {
                eprintln!("dcc: {} (via host ld)", cfg.output.display());
            }
            return Ok(());
        }
    }
    link_objects_with_host_cc(
        &objs,
        &cfg.output,
        &cfg.link_libs,
        &cfg.whole_archive_libs,
        &cfg.whole_archive_inputs,
        cfg.sysroot.as_deref(),
        cfg.verbose,
        &cfg.host_link_args,
        &host_sanitizer_flags(cfg),
        false,
        None,
        cfg.link_static,
    )?;
    if cfg.verbose {
        eprintln!("dcc: {} (via host cc)", cfg.output.display());
    }
    Ok(())
}

/// 把 `cfg.inputs` 里的每个源文件编成临时 `.o`（`-c` 语义，复用单文件 `run()`），
/// `.o`/`.a`/`.obj` 原样透传。返回（目标文件列表，临时文件清理守卫）。
///
/// 可执行文件的多文件链接与 `-shared`（共享库）两条路共用这一段"逐 TU 出 .o"：
/// 两条路只在**链接那一步**不同（`-shared` 与否），编译段没有理由各写一遍。
fn compile_inputs_to_objects(
    cfg: &Config,
    tag: &str,
) -> Result<(Vec<std::path::PathBuf>, TmpObjCleanup), Vec<Diagnostic>> {
    let mut tmp_guard = TmpObjCleanup(Vec::new());
    let mut objs: Vec<std::path::PathBuf> = Vec::with_capacity(cfg.inputs.len());
    for inp in &cfg.inputs {
        let is_obj =
            matches!(inp.extension().and_then(|e| e.to_str()), Some("o") | Some("a") | Some("obj"));
        if is_obj {
            objs.push(inp.clone());
            continue;
        }
        let tmp_o = std::env::temp_dir().join(format!(
            "dcc-{}-{}-{}.o",
            tag,
            std::process::id(),
            objs.len()
        ));
        let mut c = cfg.clone();
        c.inputs = vec![inp.clone()];
        c.output = tmp_o.clone();
        c.relocatable = true;
        c.built_link = false;
        // 关键：清掉 `link_mode`，否则 `run(c)` 会再次进入 `-r` 合并分支
        // （无限递归）。`emit_lto_bitcode` 保留自 cfg，由 cli 按 `-r` 置位。
        c.link_mode = false;
        c.output_explicit = true;
        tmp_guard.0.push(tmp_o.clone());
        run(c)?;
        objs.push(tmp_o);
    }
    Ok((objs, tmp_guard))
}

/// `-shared`：把输入编成 `.o` 后链成共享库（ET_DYN）。
///
/// 与可执行路径同构（`compile_inputs_to_objects` + 宿主链接），差别全在链接一条：
/// 产物无 crt1、无 PT_INTERP，且**允许未定义符号**（`ld -shared` 语义）——
/// 动态模块的 `lua_*` 就是靠这条在加载时从主程序已导出的符号里解析。
/// 链接器优先宿主 `ld` 直驱（不起 gcc/cc），环境不满足时才退回 host cc。
fn run_shared_link(cfg: &Config) -> Result<(), Vec<Diagnostic>> {
    let (objs, _tmp_guard) = compile_inputs_to_objects(cfg, "shared")?;
    let soname = cfg.soname.as_deref();
    if host_ld_target_supported(cfg) {
        if let Some(r) = try_host_ld_link(
            &objs,
            &cfg.output,
            &cfg.link_libs,
            &cfg.whole_archive_libs,
            &cfg.whole_archive_inputs,
            cfg.sysroot.as_deref(),
            cfg.verbose,
            &cfg.host_link_args,
            &cfg.lib_search_paths,
            None,
            &host_sanitizer_flags(cfg),
            true,
            soname,
            cfg.link_static,
            cfg.static_libstdcxx || cfg.input_lang == InputLang::Cpp,
        ) {
            r?;
            eprintln!("dcc: {} (shared, via host ld)", cfg.output.display());
            return Ok(());
        }
    }
    link_objects_with_host_cc(
        &objs,
        &cfg.output,
        &cfg.link_libs,
        &cfg.whole_archive_libs,
        &cfg.whole_archive_inputs,
        cfg.sysroot.as_deref(),
        cfg.verbose,
        &cfg.host_link_args,
        &host_sanitizer_flags(cfg),
        true,
        soname,
        cfg.link_static,
    )?;
    eprintln!("dcc: {} (shared, via host cc)", cfg.output.display());
    Ok(())
}

/// host `ld` 直驱只建模了「本机 x86_64 Linux / glibc」这一种目标。其它三元组
/// （交叉目标、musl、非 ELF）交回 host cc，免得拿错 crt 链出构型不对的产物。
fn host_ld_target_supported(cfg: &Config) -> bool {
    cfg.target.arch == crate::cli::Arch::X86_64
        && cfg.target.os == crate::cli::Os::Linux
        && cfg.target.abi == crate::cli::Abi::Gnu
}

/// 用宿主 `ld` 直驱链接一次。
///
/// 返回 `None` = 这条路不适用（缺 ld/crt/解释器、sanitizer 运行库、`DCC_LINK_VIA=cc`），
/// 调用方退回 host cc 并继续留痕；`Some(Err)` = 确实试过且失败 —— 原样上抛，
/// 不改道也不掩盖。
#[allow(clippy::too_many_arguments)]
fn try_host_ld_link(
    objects: &[PathBuf],
    output: &Path,
    link_libs: &[String],
    whole_archive_libs: &[String],
    whole_archive_inputs: &[PathBuf],
    sysroot: Option<&Path>,
    verbose: bool,
    host_link_args: &[String],
    search_paths: &[PathBuf],
    dynamic_linker: Option<&str>,
    sanitizer_flags: &[String],
    shared: bool,
    soname: Option<&str>,
    static_link: bool,
    link_cpp_runtime: bool,
) -> Option<Result<(), Vec<Diagnostic>>> {
    // ASan/UBSan 运行时是 cc 驱动替我们补的（-lasan + crt 钩子）；直驱未建模，
    // 不去猜库名，直接交回 cc。
    if !sanitizer_flags.is_empty() {
        if verbose {
            eprintln!("dcc: host ld skipped: sanitizer runtime");
        }
        return None;
    }
    let req = link::host_ld::LinkRequest {
        objects,
        output,
        link_libs,
        whole_archive_libs,
        whole_archive_inputs,
        search_paths,
        host_link_args,
        dynamic_linker,
        sysroot,
        verbose,
        shared,
        soname,
        static_link,
        link_cpp_runtime,
    };
    match link::host_ld::link(&req) {
        Ok(link::host_ld::Outcome::Linked) => Some(Ok(())),
        Ok(link::host_ld::Outcome::Unavailable(why)) => {
            if verbose {
                eprintln!("dcc: host ld skipped: {why}");
            }
            None
        },
        Err(msg) => Some(Err(vec![Diagnostic::err(
            "E0202",
            msg,
            crate::diagnostics::Span::point(&output.display().to_string(), 0, 0),
        )])),
    }
}

/// 调 host `cc` 把单 .o 链成可执行（`ld` 直驱不可用时的退路）。传递 --sysroot= 与 -l 列表。
/// 失败时返回包含 cc 自身 stdout/stderr 的诊断 E0202。
///
/// 启动选项 (与 dcc 旧内部链接器输出对齐):
///   - -no-pie : dcc 现有 codegen 采用 RIP-相对 / 静态地址访问 TLS / 全局;
///     PIE 下需要重写为 -fpie. 在 -no-pie 下生成 ET_EXEC, 所有地址
///     运行时固定, 与 dcc codegen 期望一致.
///   - -z norelro : 避免 GNU_RELRO 覆盖 .tdata, 造成 TLS 写入段错误 (因为
///     dcc 的 .tdata 位于 .data LOAD 段首, 与 RELRO 重叠).
///   - `.note.GNU-stack` 已由 codegen 的三个 ET_REL 写者发出（见
///     `codegen::shared::elf` 与 `gas_text_with_gnu_stack_note`）；历史上这里硬塞过一条
///     `-Wl,-z,noexecstack` 来绕开「缺该节 ⇒ ld 警告 implied executable stack」，那是在
///     掩盖产物缺口而不是描述需求。节补齐后绕行不再需要，也不再替用户压制一条
///     他未请求的链接期安全默认。
/// 交叉目标的链接器前缀 (D13)。宿主 cc 不能链接别的架构的 `.o`。
/// 返回 None 表示目标即宿主架构, 走默认 `cc`。
/// 目标 arch -> 交叉链接器 (即该 arch 的 gcc 驱动) 前缀。
/// 唯一真源: 测试侧的环境不具备判据也读这里, 不在别处复制这张表。
pub fn cross_linker_prefix(arch: crate::cli::Arch) -> Option<&'static str> {
    match arch {
        crate::cli::Arch::AArch64 => Some("aarch64-linux-gnu-"),
        crate::cli::Arch::RiscV64 => Some("riscv64-linux-gnu-"),
        crate::cli::Arch::Arm => Some("arm-linux-gnueabi-"),
        crate::cli::Arch::Mips => Some("mips-linux-gnu-"),
        crate::cli::Arch::Mips64 => Some("mips64-linux-gnuabi64-"),
        crate::cli::Arch::RiscV32 => Some("riscv32-linux-gnu-"),
        crate::cli::Arch::X86_64 => None,
    }
}

/// 链接期实际使用的驱动名: $CC 优先, 否则交叉架构用该目标自己的 gcc。
/// 单独成函数是为了让**产物日志**和**真正 spawn 的进程**读同一个判断,
/// 避免出现 "打了 host cc 但其实跑的是 aarch64-linux-gnu-gcc" 这种假事实。
pub fn link_driver(target_arch: crate::cli::Arch, float_abi: crate::cli::FloatAbi) -> String {
    // CC 环境变量优先, 与 GNU make 一致; 缺省为 cc.
    // 防递归: GCC 构建中 `CC=dcc` 是常见写法, 如果这里读 CC=dcc,
    // 会导致 dcc 递归调用 dcc, 最终试图把 .o 当 C 源预处,
    // 触发 E0208 ("source is not valid UTF-8"). 遇 CC 指向自己时回退
    // 到默认 "cc" (host 系统上 99% 是 gcc), 与 gcc 手工调用 dcc 时
    // 设 `CC=gcc` 一致.
    match std::env::var("CC") {
        Ok(v)
            if v != std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(String::from))
                .unwrap_or_default() =>
        {
            v
        },
        // D13: 没设 $CC 且目标是交叉架构时, 必须用**该目标的** gcc 链接。
        // 用宿主 cc 链接交叉 .o 会得到
        // `Relocations in generic ELF (EM: 183)`（183 = AArch64）—— 之前这条
        // 从不暴露, 因为测试机上没装交叉工具链, 相关用例一律 SKIP。
        _ => match cross_linker_prefix(target_arch) {
            Some(prefix) => {
                // arm 硬浮点必须用 gnueabihf- 前缀: 软浮点 gnueabi- 链出的 binary
                // interp=/lib/ld-linux.so.3, 与 hf sysroot (/usr/arm-linux-gnueabihf
                // 只有 ld-linux-armhf.so.3) 不匹配 → qemu 报 loader not found。
                let prefix = if target_arch == crate::cli::Arch::Arm
                    && matches!(float_abi, crate::cli::FloatAbi::Hard)
                {
                    "arm-linux-gnueabihf-"
                } else {
                    prefix
                };
                format!("{prefix}gcc")
            },
            None => "cc".to_string(),
        },
    }
}

fn link_with_host_cc(
    obj_path: &Path,
    output: &Path,
    link_libs: &[String],
    whole_archive_libs: &[String],
    sysroot: Option<&Path>,
    verbose: bool,
    sanitizer_flags: &[String],
    target_arch: crate::cli::Arch,
    float_abi: crate::cli::FloatAbi,
    host_link_args: &[String],
    static_link: bool,
) -> Result<(), Vec<Diagnostic>> {
    // 驱动名与产物日志读同一个判断（D13：上面 cross_linker_prefix 分支打印的就是
    // link_driver）：$CC 优先、防递归、交叉架构用该目标自己的 gcc。
    // $CC 可能带参数（`CC="gcc -m64"`），按 shell 语义拆成 program + 参数，
    // 否则 `Command::new("gcc -m64")` 会 ENOENT（见 host_cc_driver 头注）。
    let driver = link_driver(target_arch, float_abi);
    let mut parts = driver.split_whitespace();
    let cc = parts.next().unwrap_or("cc").to_string();
    let cc_args: Vec<String> = parts.map(str::to_string).collect();
    // link_driver 只拿 $CC 整串比过 current_exe()；切词后的裸名 `dcc`
    // （CC="dcc -std=gnu99"）要按 basename 再兜一次防递归。
    let (cc, cc_args) = if cc_is_self(&cc) {
        ("cc".to_string(), Vec::new())
    } else {
        (cc, cc_args)
    };
    let mut cmd = Command::new(&cc);
    for a in &cc_args {
        cmd.arg(a);
    }
    cmd.arg(obj_path).arg("-o").arg(output);
    cmd.arg("-no-pie");
    if static_link {
        // 静态产物：不写 PT_INTERP、`-lc` 解 `libc.a`。
        cmd.arg("-static");
    }
    cmd.arg("-z").arg("norelro");
    // 未被内置链接器建模的 -Wl,... 选项原样交给 host cc。`-Wl,-E`
    // (--export-dynamic) 必须在：Lua 的 ltests 套件要靠主程序导出
    // lua_* 符号，动态模块 ./libs/*.so 才能解析。
    for a in host_link_args {
        cmd.arg(a);
    }
    if let Some(sr) = sysroot {
        cmd.arg(format!("--sysroot={}", sr.display()));
    }
    for lib in link_libs {
        // --whole-archive 库: 包裹 -Wl,--whole-archive / --no-whole-archive
        if whole_archive_libs.contains(lib) {
            cmd.arg("-Wl,--whole-archive");
        }
        cmd.arg(format!("-l{}", lib));
        if whole_archive_libs.contains(lib) {
            cmd.arg("-Wl,--no-whole-archive");
        }
    }
    for sf in sanitizer_flags {
        cmd.arg(sf);
    }
    if verbose {
        eprintln!("dcc: invoking {}: {:?}", cc, cmd);
    }
    let out = cmd.output().map_err(|e| {
        vec![Diagnostic::err(
            "E0202",
            format!("cannot invoke {}: {} (set CC= or install gcc)", cc, e),
            crate::diagnostics::Span::point("", 0, 0),
        )]
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut msg = format!("{} link failed (exit {:?})", cc, out.status.code());
        for chunk in [stderr.trim_end(), stdout.trim_end()] {
            if !chunk.is_empty() {
                msg.push_str(": ");
                msg.push_str(chunk);
            }
        }
        return Err(vec![Diagnostic::err(
            "E0202",
            msg,
            crate::diagnostics::Span::point(&output.display().to_string(), 0, 0),
        )]);
    }
    Ok(())
}

/// 多个 .o/.a 文件纯链接: 委托 host cc 完成链接.
/// 与 link_with_host_cc 相同逻辑, 但接受多个输入文件.
///
/// `sanitizer_flags` 不能省：这一条路径以前没有这个参数（与单 .o 那条各写一遍
/// 时漂了），于是 `dcc -fsanitize=address a.o b.o -o exe` 不给 host cc 透传
/// `-fsanitize=address` ⇒ 直接 `undefined reference to __asan_load8/__asan_store4`
/// （插桩产生的运行时调用根本没有库可解析）。多文件链接是本仓常态（逐 TU 编译
/// 后一次链接），这个缺口会让「用 dcc 自己链一个 ASan 产物」这件事做不成。
fn link_objects_with_host_cc(
    objects: &[std::path::PathBuf],
    output: &Path,
    link_libs: &[String],
    whole_archive_libs: &[String],
    whole_archive_inputs: &[std::path::PathBuf],
    sysroot: Option<&Path>,
    verbose: bool,
    host_link_args: &[String],
    sanitizer_flags: &[String],
    shared: bool,
    soname: Option<&str>,
    static_link: bool,
) -> Result<(), Vec<Diagnostic>> {
    let (cc, cc_args) = host_cc_command();
    let mut cmd = Command::new(&cc);
    for a in &cc_args {
        cmd.arg(a);
    }
    for obj in objects {
        // `--whole-archive` 是**位置相关**的：必须紧挨着归档，不能像库那样
        // 统一堆到对象列表之后。
        let wa = whole_archive_inputs.iter().any(|w| w == obj);
        if wa {
            cmd.arg("-Wl,--whole-archive");
        }
        cmd.arg(obj);
        if wa {
            cmd.arg("-Wl,--no-whole-archive");
        }
    }
    // 自动包含 dcc C++ 运行时库 (如果存在)
    let dcc_runtime = std::path::PathBuf::from("/root/dcc/src/cpp/stdlib/runtime/dccpp_runtime.c");
    if dcc_runtime.exists() {
        cmd.arg(&dcc_runtime);
        // dccpp_runtime.c 使用 __cxa_allocate_exception / __cxa_throw
        // 等 C++ 异常运行时函数, 需要链接 libstdc++.
        cmd.arg("-lstdc++");
    }
    cmd.arg("-o").arg(output);
    if shared {
        // `-shared`：不夹 `-no-pie`/`-z norelro`（那是给可执行文件写的），
        // 并透传 DT_SONAME。
        cmd.arg("-shared");
        if let Some(name) = soname {
            cmd.arg(format!("-Wl,-soname,{}", name));
        }
    } else {
        cmd.arg("-no-pie");
        if static_link {
            // 静态产物：不写 PT_INTERP、`-lc` 解 `libc.a`。
            cmd.arg("-static");
        }
        cmd.arg("-z").arg("norelro");
    }
    if let Some(sr) = sysroot {
        cmd.arg(format!("--sysroot={}", sr.display()));
    }
    for a in host_link_args {
        cmd.arg(a);
    }
    for lib in link_libs {
        if whole_archive_libs.contains(lib) {
            cmd.arg("-Wl,--whole-archive");
        }
        cmd.arg(format!("-l{}", lib));
        if whole_archive_libs.contains(lib) {
            cmd.arg("-Wl,--no-whole-archive");
        }
    }
    // 与单 .o 那条同口径：插桩产生的 __asan_*/__tsan_*/__ubsan_* 引用必须有 runtime。
    for sf in sanitizer_flags {
        cmd.arg(sf);
    }
    if verbose {
        eprintln!("dcc: invoking {}: {:?}", cc, cmd);
    }
    let out = cmd.output().map_err(|e| {
        vec![Diagnostic::err(
            "E0202",
            format!("cannot invoke {}: {}", cc, e),
            crate::diagnostics::Span::point("", 0, 0),
        )]
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut msg = format!("{} link failed (exit {:?})", cc, out.status.code());
        for chunk in [stderr.trim_end(), stdout.trim_end()] {
            if !chunk.is_empty() {
                msg.push_str(": ");
                msg.push_str(chunk);
            }
        }
        return Err(vec![Diagnostic::err(
            "E0202",
            msg,
            crate::diagnostics::Span::point(&output.display().to_string(), 0, 0),
        )]);
    }
    Ok(())
}

/// IR/优化阶段产生的诊断: span 是预处理输出行号, 需要与 parse 阶段
/// 相同的 remap + enrich 处理, 否则内核等大 TU 会把 60 万行的物理
/// 行号直接打到 stderr (如 E1009 unknown aggregate member).
fn remap_enrich(
    mut diags: Vec<Diagnostic>,
    line_map: &[LineSpan],
    src: &[u8],
    file_name: &str,
    base_dir: Option<&std::path::Path>,
) -> Vec<Diagnostic> {
    remap_diags(&mut diags, line_map);
    enrich_diags(&mut diags, src, file_name, base_dir);
    diags
}

/// 把诊断的 span 从预处理输出行号映射回源文件 (file, line).
/// 使用预处理阶段记录的 LineSpan 区间进行转换。
fn remap_diags(diags: &mut [Diagnostic], line_map: &[LineSpan]) {
    for d in diags.iter_mut() {
        if d.span.line > 0 {
            remap_span(&mut d.span, line_map);
        }
    }
}

/// 将单个 span 从预处理文本行号映射回源文件位置
pub(crate) fn remap_span(span: &mut crate::diagnostics::Span, line_map: &[LineSpan]) {
    let line = span.line;
    if line_map.is_empty() {
        return;
    }
    // 二分查找最后一个 out_start <= line 的区间
    let idx = line_map.partition_point(|s| s.out_start <= line);
    if let Some(ls) = idx.checked_sub(1).and_then(|i| line_map.get(i)) {
        // 严格命中: line 落在 [out_start, out_start + count) 内
        if line < ls.out_start + ls.count {
            span.file_id = crate::diagnostics::intern_file(ls.file.as_str());
            span.line = ls.src_start + (line - ls.out_start);
            return;
        }
        // 未严格命中 (parser EOF 行号刚好超出 / 宏展开 / 缓存回放):
        // 回填文件归属, 并把越界的输出行号**钳制到本段最后一个有效源行**, 使
        // (file, line) 始终自洽, 不再外泄预处理输出行号 (如 spellcheck.cc 仅 538
        // 行却报 26680). 钳到 `src_start + count - 1` = 该文件段 EOF 行, 不会把
        // EOF 诊断回退到更早的行 (避免 e0002 回归). 下游 enrich_diags 的 clamp 仍
        // 作为第二道防线 (磁盘行数口径); 此处钳制还能兜底「磁盘文件不可得
        // (total==0, 不 clamp)」的情形, 否则 d.span.line 会残留输出行号.
        span.file_id = crate::diagnostics::intern_file(ls.file.as_str());
        let over = line.saturating_sub(ls.out_start);
        span.line = ls.src_start + over.min(ls.count.saturating_sub(1));
        return;
    }
    // line 小于 line_map[0].out_start: 预处理输出起始的预写入行,
    // 尝试用第一个区间的文件 (通常是首个 -include 头).
    if let Some(first) = line_map.first() {
        span.file_id = crate::diagnostics::intern_file(first.file.as_str());
        span.line = first.src_start.max(1);
    }
}

/// 把 GCOV 单元内所有块的行号从预处理输出坐标映射回源文件坐标,
/// 使 `.gcno` / 覆盖率报告指向真实源码行。
fn remap_gcov_lines(unit: &mut crate::profile::gcov::GcovUnit, line_map: &[LineSpan]) {
    for f in &mut unit.functions {
        for b in &mut f.blocks {
            for l in &mut b.lines {
                let mut sp = crate::diagnostics::Span::point(&f.file, *l, 1);
                remap_span(&mut sp, line_map);
                *l = sp.line;
            }
        }
    }
}

/// 收集 offload entries 并构造 `.dcc.offload` 节内容。
///
/// 输入:
///   * OpenMP: `#pragma omp target [simd]` / `#pragma omp simd` 指令
///     (preproc 已记录精确源文件 + 源行号); 无 `-fopenmp-targets=` 时
///     device_triple 为空串 (host fallback), 有则每个 triple 展开一条。
///   * CUDA/HIP: `__global__` / `__device__` / `__host__` 限定符函数
///     (仅 -fcuda / -fhip 时 parser 接受). `--offload-arch=` 指定时每个
///     arch 映射为 device triple 展开。
///
/// 诊断位置约定: 所有返回的诊断 span 均为源文件坐标 (已在函数内
/// 完成 remap), 调用方只需 enrich_diags 填充 source_line。entry
/// 内的 file/line/col 同样为源坐标, 直接进入元数据。
fn collect_offload_section(
    prog: &crate::ast::Program,
    offload: &crate::profile::offload::OffloadConfig,
    omp_pragmas: &[(String, u32, String)],
    line_map: &[LineSpan],
) -> (Option<crate::profile::offload::OffloadSection>, Vec<Diagnostic>) {
    use crate::ast::Decl;
    use crate::profile::offload::{arch_to_triple, OffloadEntry, OffloadKind, OffloadSection};

    let mut section = OffloadSection::new();
    let mut diags = Vec::new();
    if !offload.any() {
        return (None, diags);
    }

    // CUDA / HIP: __global__ / __device__ / __host__ 限定符函数
    if offload.cuda || offload.hip {
        let kind = if offload.hip {
            OffloadKind::Hip
        } else {
            OffloadKind::Cuda
        };
        let default_triple = if offload.hip {
            "amdgcn-amd-amdhsa"
        } else {
            "nvptx64-nvidia-cuda"
        };
        // --offload-arch 展开: arch -> (triple, arch 名)
        let archs: Vec<(String, Option<String>)> = if offload.target_archs.is_empty() {
            vec![(default_triple.to_string(), None)]
        } else {
            offload
                .target_archs
                .iter()
                .filter_map(|a| arch_to_triple(a).map(|t| (t.to_string(), Some(a.clone()))))
                .collect()
        };
        for decl in &prog.decls {
            let f = match decl {
                Decl::Func(f) => f,
                _ => continue,
            };
            if !(f.is_global || f.is_device || f.is_host) {
                continue;
            }
            // 语义校验: __global__ 不能与 __host__/__device__ 混用
            if f.is_global && (f.is_host || f.is_device) {
                let mut err_sp = f.span.clone();
                remap_span(&mut err_sp, line_map);
                diags.push(Diagnostic::err(
                    "E0310",
                    format!(
                        "a __global__ function '{}' cannot also be __host__ or __device__",
                        f.name.name
                    ),
                    err_sp,
                ));
                continue;
            }
            // 纯 __host__ 函数不是 offload entry (仅 host 侧可见)
            if !(f.is_global || f.is_device) {
                continue;
            }
            let mut sp = f.span.clone();
            remap_span(&mut sp, line_map);
            for (triple, arch) in &archs {
                section.add_entry(OffloadEntry {
                    kind,
                    func: f.name.name.to_string(),
                    file: sp.file().to_string(),
                    line: sp.line,
                    col: sp.col,
                    device_triple: triple.clone(),
                    arch: arch.clone(),
                });
            }
        }
    }

    // OpenMP: #pragma omp target [simd] / simd
    if offload.openmp || offload.openmp_simd {
        // 有 body 的函数区间表: (函数名, 源文件, 起始行, 结束行)
        let funcs: Vec<(String, String, u32, u32)> = prog
            .decls
            .iter()
            .filter_map(|d| {
                let f = match d {
                    Decl::Func(f) => f,
                    _ => return None,
                };
                let body = f.body.as_ref()?;
                let mut sp = f.span.clone();
                remap_span(&mut sp, line_map);
                let mut end_sp = body.span.clone();
                remap_span(&mut end_sp, line_map);
                Some((f.name.name.to_string(), sp.file().to_string(), sp.line, end_sp.line))
            })
            .collect();
        let triples: Vec<String> = if offload.target_triples.is_empty() {
            // 未指定 -fopenmp-targets: host fallback (device_triple 为空串)
            vec![String::new()]
        } else {
            offload.target_triples.clone()
        };
        for (pfile, pline, ptext) in omp_pragmas {
            let words: Vec<&str> = ptext.split_whitespace().collect();
            // 已知 offload 构造: target / target simd / simd;
            // 其它 OpenMP 构造 (parallel/atomic/task/...) 无 device
            // codegen, 警告后按 no-op 处理 (位置精确到 pragma 行)
            let kind = match words.as_slice() {
                ["target", "simd", ..] => Some(OffloadKind::OmpTargetSimd),
                ["target", ..] => Some(OffloadKind::OmpTarget),
                ["simd", ..] => Some(OffloadKind::OmpTargetSimd),
                _ => None,
            };
            let owner = funcs
                .iter()
                .find(|(_, file, start, end)| file == pfile && *start <= *pline && *end >= *pline);
            match (kind, owner) {
                (Some(k), Some((name, _, _, _))) => {
                    for t in &triples {
                        section.add_entry(OffloadEntry {
                            kind: k,
                            func: name.clone(),
                            // 位置指向 pragma 本身 (而非函数头)
                            file: pfile.clone(),
                            line: *pline,
                            col: 1,
                            device_triple: t.clone(),
                            arch: None,
                        });
                    }
                },
                (Some(_), None) => {
                    diags.push(Diagnostic::warn(
                        "W0311",
                        format!(
                            "-fopenmp: '#pragma omp {}' outside any function body; ignored",
                            words.join(" ")
                        ),
                        crate::diagnostics::Span::point(pfile, *pline, 1),
                    ));
                },
                (None, Some((name, _, _, _))) => {
                    diags.push(Diagnostic::warn(
                        "W0312",
                        format!(
                            "-fopenmp: unsupported OpenMP construct '#pragma omp {}' in \
                             function '{}'; treated as no-op (no device codegen)",
                            words.join(" "),
                            name
                        ),
                        // 位置指向 pragma 本身 (而非函数头)
                        crate::diagnostics::Span::point(pfile, *pline, 1),
                    ));
                },
                (None, None) => {
                    diags.push(Diagnostic::warn(
                        "W0313",
                        format!(
                            "-fopenmp: unsupported OpenMP construct '#pragma omp {}'; ignored",
                            words.join(" ")
                        ),
                        crate::diagnostics::Span::point(pfile, *pline, 1),
                    ));
                },
            }
        }
    }

    let out = if section.is_empty() { None } else { Some(section) };
    (out, diags)
}
