/// 独立汇编驱动: 预处理 .S 后调用系统 `as`。
fn run_assembler_driver(cfg: &Config, input: &std::path::Path) -> Result<(), Vec<Diagnostic>> {
    let file_name = input.display().to_string();
    let src = fs::read(input).map_err(|e| {
        vec![Diagnostic::err(
            "E0100",
            format!("cannot read {}: {}", file_name, e),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]
    })?;

    let (preprocessed, include_deps, mut pp_diags, asm_line_map) =
        if matches!(cfg.input_lang, InputLang::Assembler)
            || input.extension().and_then(|e| e.to_str()) == Some("s")
        {
            (String::from_utf8_lossy(&src).into_owned(), Vec::new(), Vec::new(), Vec::new())
        } else {
            // GCC 兼容: 处理 .S 文件时自动定义 __ASSEMBLER__
            // 内核头文件用 #ifndef __ASSEMBLER__ 保护 C 代码
            let mut asm_defines = cfg.defines.clone();
            if !asm_defines.iter().any(|(k, _)| k == "__ASSEMBLER__") {
                asm_defines.push(("__ASSEMBLER__".to_string(), Some("1".to_string())));
            }

            let pp_out = preproc::preprocess_with(
                &src,
                &file_name,
                &cfg.include_paths,
                &cfg.system_paths,
                &cfg.quote_paths,
                &cfg.after_paths,
                &asm_defines,
                cfg.std,
                &cfg.force_includes,
                cfg.freestanding,
                &cfg.pch_opts,
                cfg.kernel_code_model,
                cfg.short_wchar,
                &cfg.target,
                &cfg.macro_prefix_maps,
                cfg.macro_backtrace_limit,
                cfg.trigraphs,
                cfg.warn_undef,
                cfg.undef_builtins,
                cfg.opt,
                cfg.preprocessed_input,
            );
            (pp_out.text, pp_out.deps, pp_out.diags, pp_out.line_map)
        };
    enrich_diags(&mut pp_diags, &src, &file_name, input.parent());
    if pp_diags.iter().any(|d| matches!(d.sev, Severity::Error)) {
        return Err(pp_diags);
    }
    emit_preproc_warnings(&pp_diags);

    if cfg.preprocess_only {
        // -E 模式: 写到 -o 指定的文件 (或 stdout)
        let mut pp_out: Box<dyn Write> = if cfg.output_explicit && cfg.output.to_str() != Some("-")
        {
            let path = &cfg.output;
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            Box::new(fs::File::create(path).map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", path.display(), e),
                    crate::diagnostics::Span::point(&path.display().to_string(), 0, 0),
                )]
            })?)
        } else {
            Box::new(io::stdout())
        };
        // `.S` 的 `-E` 同样按 GCC 口径发 `# <line> "<file>"`（-P 抑制）；
        // 这里必须用汇编侧的行映射 `asm_line_map`，宏展开后的行号才对得上。
        let pp_text: std::borrow::Cow<'_, str> = if cfg.no_linemarkers {
            std::borrow::Cow::Borrowed(preprocessed.as_str())
        } else {
            std::borrow::Cow::Owned(insert_linemarkers(&preprocessed, &asm_line_map))
        };
        write!(pp_out, "{}", pp_text).map_err(|e| {
            vec![Diagnostic::err(
                "E0101",
                format!("write error: {}", e),
                crate::diagnostics::Span::point("", 0, 0),
            )]
        })?;
        // 生成依赖文件 (如 kernel 的 module.lds.S 预处理)
        if cfg.gen_dep {
            let dep_path = cfg.dep_file.as_ref().unwrap_or(&cfg.output);
            let target = cfg
                .dep_target
                .as_deref()
                .unwrap_or_else(|| cfg.output.to_str().unwrap_or("unknown"));
            let target_owned;
            let target_ref = if cfg.dep_quote_target {
                target_owned = quote_make_target(target);
                &target_owned
            } else {
                target
            };
            let deps: Vec<String> = if cfg.dep_mmd_only {
                filter_user_deps(include_deps, &cfg.system_paths)
            } else {
                include_deps
            };
            if dep_path.to_str() != Some("-") {
                if let Some(parent) = dep_path.parent() {
                    if !parent.as_os_str().is_empty() {
                        let _ = fs::create_dir_all(parent);
                    }
                }
                let mut dep_out = fs::File::create(dep_path).map_err(|e| {
                    vec![Diagnostic::err(
                        "E0101",
                        format!("cannot write {}: {}", dep_path.display(), e),
                        crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
                    )]
                })?;
                write_dep_file(
                    &mut dep_out,
                    target_ref,
                    &input.display().to_string(),
                    &deps,
                    cfg.dep_phony,
                )
                .map_err(|e| {
                    vec![Diagnostic::err(
                        "E0101",
                        format!("cannot write dep file: {}", e),
                        crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
                    )]
                })?;
            }
        }
        return Ok(());
    }

    let tmp_dir = std::env::temp_dir();
    // dcc 的预处理流把 `-include`/`#include` 内容顺次展开成单一文本，物理行号与
    // 源文件行号不对应；不补行标记时 `as --gdwarf-5` 会把 `.S` 的调试行号整体记偏，
    // 并把临时文件名写进 `.debug_str`。补上 cpp 风格的 `# <line> "<file>"` 后，
    // 内核 `.S` 的产物与 `gcc -m16 -c` 逐字节相同（见 insert_linemarkers 注释）。
    let preprocessed = if cfg.no_linemarkers {
        preprocessed
    } else {
        insert_linemarkers(&preprocessed, &asm_line_map)
    };
    let asm_path = tmp_dir.join(format!("dcc-asm-{}.s", std::process::id()));
    fs::write(&asm_path, preprocessed.as_bytes()).map_err(|e| {
        vec![Diagnostic::err(
            "E0101",
            format!("cannot write temp asm: {}", e),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]
    })?;

    let mut cmd = Command::new("as");
    // -m32 / -m16 都需要传 --32 给系统汇编器 (如 vdso32 构建、内核 realmode 的
    // header/trampoline/stack/reboot)。GAS 没有 `-m16`：实模式的代码宽度由源文件里的
    // `.code16`/`.code16gcc` 指令决定，`-m16` 在这条路上改变的只是**对象的 ELF 类**
    // （必须是 ELF32，与后面 `ld -m elf_i386` 同一条链）。实测四个 realmode `.S`：
    // dcc 预处理 + `as --32` 与 gcc `-m16 -c` 逐字节相同。
    if cfg.m32 || cfg.m16 {
        cmd.arg("--32");
    }
    // gcc 把 `-g` 翻译成给 as 的 `--gdwarf-5`（GCC 13 起的默认）；不补这一条，
    // 同一份 `.S` 会少 `.debug_info/.debug_line/...` 整族节（实测内核 realmode
    // reboot/bioscall/copy 三个对象因此比 gcc 产物小一半）。显式 `-gdwarf-4`
    // 照抄；dcc 自己 C 后端的默认是 4，这里按 gcc 口径兜到底 5。
    if cfg.debug_level > 0 {
        let dw = if cfg.raw_args.iter().any(|a| a == "-gdwarf-4") {
            4
        } else {
            cfg.dwarf_version.max(5)
        };
        cmd.arg(format!("--gdwarf-{dw}"));
    }
    for opt in &cfg.as_options {
        for part in opt.split(',') {
            if !part.is_empty() {
                cmd.arg(part);
            }
        }
    }
    cmd.arg("-o").arg(&cfg.output).arg(&asm_path);
    // -o -: as 原生支持 -o - 输出到 stdout, 需要捕获 stdout 并转发
    let is_stdout = cfg.output.to_str() == Some("-");
    let output = cmd.output().map_err(|e| {
        vec![Diagnostic::err(
            "E0102",
            format!("cannot invoke assembler: {}", e),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]
    })?;
    let _ = fs::remove_file(&asm_path);
    if !output.status.success() {
        // 把汇编器自身 stderr / stdout 折叠进 message, 避免与 snapshot 漂移
        let mut msg = String::from("assembler failed");
        let stderr_s = String::from_utf8_lossy(&output.stderr);
        let stdout_s = String::from_utf8_lossy(&output.stdout);
        for chunk in [stderr_s.trim_end(), stdout_s.trim_end()] {
            if !chunk.is_empty() {
                msg.push_str(": ");
                msg.push_str(chunk);
            }
        }
        return Err(vec![Diagnostic::err(
            "E0102",
            msg,
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]);
    }
    // -o -: 把 as 的 stdout 转发到 dcc 的 stdout
    if is_stdout {
        io::stdout().write_all(&output.stdout).map_err(|e| {
            vec![Diagnostic::err(
                "E0101",
                format!("write error (stdout): {}", e),
                crate::diagnostics::Span::point("", 0, 0),
            )]
        })?;
    } else {
        eprintln!("dcc: wrote {}", cfg.output.display());
    }

    // .S 文件也需要生成依赖文件 (-MMD / -MD)
    if cfg.gen_dep {
        let dep_path = cfg.dep_file.as_ref().unwrap_or(&cfg.output);
        let target = cfg
            .dep_target
            .as_deref()
            .unwrap_or_else(|| cfg.output.to_str().unwrap_or("unknown"));
        let target_owned;
        let target_ref = if cfg.dep_quote_target {
            target_owned = quote_make_target(target);
            &target_owned
        } else {
            target
        };
        let deps: Vec<String> = if cfg.dep_mmd_only {
            filter_user_deps(include_deps, &cfg.system_paths)
        } else {
            include_deps
        };
        if dep_path.to_str() != Some("-") {
            if let Some(parent) = dep_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let mut dep_out = fs::File::create(dep_path).map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", dep_path.display(), e),
                    crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
                )]
            })?;
            write_dep_file(
                &mut dep_out,
                target_ref,
                &input.display().to_string(),
                &deps,
                cfg.dep_phony,
            )
            .map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write dep file: {}", e),
                    crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
                )]
            })?;
        }
    }

    Ok(())
}

/// C++ 编译驱动: 接入点
///
/// 流程:
///   1. 预处理 C++ 源 (复用 C 预处理器)
///   2. C++ 前端 lex/parse → native lower → 进程内走 C 主流水线
///
///
/// 设计: C++ 不另起 IR, 而是通过 native lower 降级到 C AST
/// 后复用整条 C 链路 (IR / 优化 / codegen)。
/// D12: C++ 输入的语言模式校正。
///
/// `cfg.std` 的默认值是 **C** 档位 (`gnu23`), 而 C++ 的预处理必须让
/// `__cplusplus` 有定义、`__STDC_VERSION__` 没有 —— 否则 glibc 的
/// `sys/cdefs.h` 会按 C 分支打开 `__HAVE_GENERIC_SELECTION`, 于是 `stdlib.h`
/// 把 `bsearch` 定义成 5 参泛型宏, 任何用它的 TU 直接报
/// `E0211 macro "bsearch" requires 5 arguments, but only 2 given`
/// (GCC generator 组 34 个 TU 里 24 个卡在这条, 是 L1 的最大单一阻塞)。
///
/// 用户显式给了 C++ 档位 (`-std=c++17` 等) 时原样保留; 只有落在 C 档位时才替换,
/// 替换值取 g++ 的默认档位等价物 (`__cplusplus` = 201703L)。
fn cpp_std_mode(std: crate::cli::StdMode) -> crate::cli::StdMode {
    if std.cplusplus_value().is_some() {
        return std;
    }
    crate::cli::StdMode::GnuCpp17
}

fn run_cpp_driver(cfg: &Config, input: &std::path::Path) -> Result<(), Vec<Diagnostic>> {
    use crate::cpp::parser::CppParser;

    let phase_t0 = Instant::now();
    let phase = |tag: &str| crate::debug::dbg_phase(tag, phase_t0);
    phase("cpp:start");

    // 可执行输出与 C 路径同一真源: dcc 只出 .o, 最终链接委托宿主。C++ 分支在
    // `run()` 里早于那处回退, 于是 `dcc foo.cpp -o foo` 一直走内置链接器 ——
    // 任何 libc 调用 (printf / fopen) 都报 `ET_EXEC mode cannot resolve external
    // symbols`, autoconf 的 C++ link+run 探针因此判「cannot run C++ compiled
    // programs」 (GCC configure 的子配置 libcody)。回退谓词自身已排除
    // `-c/-S/-E/-M/-pie/-fbuiltin-linker` 与多输入, 显式内置链接器路径不变。
    if needs_host_cc_link(cfg) {
        return run_with_host_link(cfg.clone());
    }

    let file_name = input.display().to_string();

    // -E 模式: 复用 C 预处理器 (C++ 注释 + 基本宏支持, 不解析 #include <iostream> 等)
    if cfg.preprocess_only {
        let src = fs::read(input).map_err(|e| {
            vec![Diagnostic::err(
                "E0100",
                format!("cannot read {}: {}", file_name, e),
                crate::diagnostics::Span::point(&file_name, 0, 0),
            )]
        })?;
        let pp_out = preproc::preprocess_with(
            &src,
            &file_name,
            &cfg.include_paths,
            &cfg.system_paths,
            &cfg.quote_paths,
            &cfg.after_paths,
            &cfg.defines,
            cpp_std_mode(cfg.std),
            &cfg.force_includes,
            cfg.freestanding,
            &cfg.pch_opts,
            cfg.kernel_code_model,
            cfg.short_wchar,
            &cfg.target,
            &cfg.macro_prefix_maps,
            cfg.macro_backtrace_limit,
            cfg.trigraphs,
            cfg.warn_undef,
            cfg.undef_builtins,
            cfg.opt,
            cfg.preprocessed_input,
        );
        let mut pp_diags = pp_out.diags;
        enrich_diags(&mut pp_diags, &src, &file_name, input.parent());
        if pp_diags.iter().any(|d| matches!(d.sev, Severity::Error)) {
            return Err(pp_diags);
        }
        emit_preproc_warnings(&pp_diags);
        // -o 显式指定时写文件, 否则写 stdout (-o - 走 stdout)
        if cfg.output_explicit && cfg.output.to_str() != Some("-") {
            let path = &cfg.output;
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let mut f = fs::File::create(path).map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", path.display(), e),
                    crate::diagnostics::Span::point(&path.display().to_string(), 0, 0),
                )]
            })?;
            f.write_all(pp_out.text.as_bytes()).map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("write error: {}", e),
                    crate::diagnostics::Span::point("", 0, 0),
                )]
            })?;
        } else {
            print!("{}", pp_out.text);
        }
        return Ok(());
    }

    if cfg.verbose {
        eprintln!("dcc: cpp     = {}", input.display());
        eprintln!("dcc: target  = {}", cfg.target.as_str());
        eprintln!("dcc: std     = {}", cfg.std.as_str());
        eprintln!("dcc: -O{}", cfg.opt);
    }

    // 1. 预处理 (复用 C 预处理器, 默认追加 stdlib headers 路径)
    let src = fs::read(input).map_err(|e| {
        vec![Diagnostic::err(
            "E0100",
            format!("cannot read {}: {}", file_name, e),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]
    })?;
    let mut cpp_includes: Vec<PathBuf> = cfg.include_paths.iter().map(PathBuf::from).collect();
    if let Some(stdlib_inc) = crate::cpp::driver::default_stdlib_include() {
        cpp_includes.push(stdlib_inc);
    }
    phase("cpp:preprocess:start");
    let pp_out = preproc::preprocess_with(
        &src,
        &file_name,
        &cpp_includes,
        &cfg.system_paths,
        &cfg.quote_paths,
        &cfg.after_paths,
        &cfg.defines,
        cpp_std_mode(cfg.std),
        &cfg.force_includes,
        cfg.freestanding,
        &cfg.pch_opts,
        cfg.kernel_code_model,
        cfg.short_wchar,
        &cfg.target,
        &cfg.macro_prefix_maps,
        cfg.macro_backtrace_limit,
        cfg.trigraphs,
        cfg.warn_undef,
        cfg.undef_builtins,
        cfg.opt,
        cfg.preprocessed_input,
    );
    let mut pp_diags = pp_out.diags;
    enrich_diags(&mut pp_diags, &src, &file_name, input.parent());
    if pp_diags.iter().any(|d| matches!(d.sev, Severity::Error)) {
        return Err(pp_diags);
    }
    emit_preproc_warnings(&pp_diags);
    phase("cpp:preprocess:done");

    // Generate dependency file for C++ source using original file path
    let include_deps = pp_out.deps.clone();
    if cfg.gen_dep && !cfg.dep_no_compile {
        let dep_path = cfg.dep_file.as_ref().unwrap_or(&cfg.output);
        let target = cfg
            .dep_target
            .as_deref()
            .unwrap_or_else(|| cfg.output.to_str().unwrap_or("unknown"));
        let target_owned;
        let target_ref = if cfg.dep_quote_target {
            target_owned = quote_make_target(target);
            &target_owned
        } else {
            target
        };
        let deps: Vec<String> = if cfg.dep_mmd_only {
            filter_user_deps(include_deps.clone(), &cfg.system_paths)
        } else {
            include_deps.clone()
        };
        if let Some(parent) = dep_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let mut dep_out = fs::File::create(dep_path).map_err(|e| {
            vec![Diagnostic::err(
                "E0101",
                format!("cannot write {}: {}", dep_path.display(), e),
                crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
            )]
        })?;
        write_dep_file(
            &mut dep_out,
            target_ref,
            &input.display().to_string(),
            &deps,
            cfg.dep_phony,
        )
        .map_err(|e| {
            vec![Diagnostic::err(
                "E0101",
                format!("cannot write dep file: {}", e),
                crate::diagnostics::Span::point("", 0, 0),
            )]
        })?;
    }

    // 2. C++ 解析 + native lower
    phase("cpp:parse:start");
    let mut parser = CppParser::new(pp_out.text.as_bytes(), &file_name);
    parser.warn_implicit_fallthrough = cfg.warn_implicit_fallthrough;
    let decls = match parser.parse_top_level() {
        Ok(d) => {
            // 解析成功时也要输出警告（如 -Wimplicit-fallthrough）
            let mut diags = parser.diags.clone();
            enrich_diags(&mut diags, &src, &file_name, input.parent());
            let dcfg = diag_cfg(cfg);
            for d in &diags {
                if matches!(d.sev, Severity::Warning) {
                    d.print_with(&dcfg);
                }
            }
            d
        },
        Err(_) => {
            let mut diags = parser.diags.clone();
            enrich_diags(&mut diags, &src, &file_name, input.parent());
            return Err(diags);
        },
    };
    phase("cpp:parse:done");

    // C++20 modules 接口管道
    // 1. 收集本 TU 的模块接口 (`export module name;` 之后的导出实体);
    //    传入预处理后的源码文本, 使导出的模板原文随 `E T` 一起带走.
    // 2. 按 `import m;` / `import :part;` 在搜索目录定位 .bmf 并加载;
    //    定位不到 -> error[E0104] (不再静默当普通外部符号放行).
    // 3. 跨模块 ODR 一致性检查 (同 mangled 签名实体的签名/布局不一致 -> E0103);
    // 4. 把导入接口还原成纯声明 splice 进 AST, 供 sema 名字查找与
    //    lower_ir 调用点降级 (定义在导出 TU 的 .o 里, 本 TU 只引用符号).
    // 5. 模块 TU 的发射符号统一走 mangled linkage name,
    //    `module :private;` 片段实体降为内部链接 (STB_LOCAL).
    let own_interface = crate::cpp::modules::collect_interface_src(&decls, Some(&pp_out.text));
    let imports =
        crate::cpp::modules::resolve_imports(&decls, &bmf_search_dirs(cfg, input), &pp_out.text);
    if !imports.missing.is_empty() {
        return Err(imports
            .missing
            .iter()
            .map(|m| {
                let tried = if m.tried.is_empty() {
                    "<无搜索目录>".to_string()
                } else {
                    m.tried
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                Diagnostic::err(
                    "E0104",
                    format!(
                        "import of module '{}' failed: no module interface file '{}' found (searched: {})",
                        m.name, m.file, tried
                    ),
                    crate::diagnostics::Span::point(&file_name, m.line as u32, 1),
                )
            })
            .collect());
    }
    let imported_modules = imports.loaded;
    if let Some(msg) = crate::cpp::modules::odr_conflicts(own_interface.as_ref(), &imported_modules)
    {
        return Err(vec![Diagnostic::err(
            "E0103",
            format!("C++20 modules: {}", msg),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]);
    }
    // 计划必须在 splice **之前**从用户原始声明推导: 导入的纯声明
    // 会被 append 到同一棵树, 之后再判断 `module :private;` 区域会误伤导入实体.
    let linkage_plan =
        crate::cpp::modules::module_linkage_plan(&decls, own_interface.as_ref(), &imported_modules);
    let decls = crate::cpp::modules::merge_imported_decls(&decls, &imported_modules);

    // -dump-ast: 打印 C++ AST 后退出
    if cfg.dump_ast {
        println!("{:#?}", decls);
        return Ok(());
    }

    // -fsyntax-only 不再停在 parser 之后：D322 的实测失效面正是「只跑 parser」
    // 使所有语义诊断都变成恒绿。保留完整 lowering，只在产物发射前短路。

    // Feature detection verbose output (用于诊断)
    let features = crate::cpp::native::detect_features(&decls);
    if cfg.verbose {
        let mut sorted: Vec<&crate::cpp::feature_matrix::CppFeature> = features.iter().collect();
        sorted.sort_by_key(|f| f.name());
        eprintln!("dcc: C++ feature detection: {} features found", sorted.len());
        for f in &sorted {
            let status = if f.end_to_end_supported() {
                format!("[native@{}]", f.level().name())
            } else {
                format!("[legacy@{}]", f.level().name())
            };
            eprintln!("dcc:   {} {}", status, f.name());
        }
    }

    // 三态路径决策 + capability tracing
    //
    // Off  → 请求 legacy 后端 —— **Step 2 (D1) 已删除借宿主 cc 编译的路径**, 因此
    //        这里只能硬报 E0505; 不得静默改用 native (那会把"用户显式要求的后端
    //        不存在"伪装成编译成功)。
    // On   → 强制 native; native 接不住就是 E0500 硬错误
    // Auto → 同样只有 native 一条路。能力矩阵在这里降级为**诊断信息**:
    //        它只描述"矩阵认为到哪一档", 真正的判据是 native lowering 自己接不接得住,
    //        所以不再用矩阵把 TU 提前判死 (留着只会掩盖 native 的真实覆盖率)。
    //
    // path_control 的 PathDecision 是单一决策源, driver 严格按其结果分派.
    let decision = crate::cpp::path_control::decide(
        cfg.cxx_native_mode,
        &features.iter().copied().collect::<Vec<_>>(),
    );
    let legacy_requested =
        matches!(decision, crate::cpp::path_control::PathDecision::LegacyRequested { .. });
    if cfg.verbose {
        eprintln!(
            "dcc: c++ backend decision: path={} reason={}",
            decision.path_name(),
            decision
                .fallback_reason()
                .unwrap_or_else(|| "<none>".to_string())
        );
    }
    // 进程级路径统计 (Stage 0 capability tracing): 按**实际走的**路径计数。
    // native 计数推迟到真实 lowering 之后 —— native 拒绝该 TU 时要让 summary 里的
    // native 计数与 E0500 诊断同时可见 (Stage 10 的验收读的就是这里)。
    let stats = crate::cpp::path_control::global_stats();
    if legacy_requested {
        stats.record_legacy();
        if let Some(reason) = decision.fallback_reason() {
            stats.record_fallback(&reason);
        }
        if cfg.verbose {
            eprintln!("dcc: c++ legacy backend requested but removed (Step 2 / D1)");
        }
        log_cpp_path_summary(cfg, stats);
        return Err(cpp_legacy_backend_removed(input, &decision));
    }
    if cfg.verbose && cfg.cxx_native_mode == crate::cpp::feature_matrix::CxxNativeMode::On {
        eprintln!("dcc: using C++ native backend path (forced)");
    }
    // Auto 下能力矩阵的缺口只作为诊断输出, 不再触发回退 (没有别的后端可回)。
    if cfg.verbose {
        if let Some(gaps) = decision.fallback_reason() {
            eprintln!("dcc: c++ feature matrix gaps (native still attempted): {gaps}");
        }
    }

    // Native lower → 进程内直接走 C 主流水线
    phase("cpp:native-lower:start");
    let native_out = match crate::cpp::native::lower_decls_native(&decls) {
        Ok(out) => out,
        Err(e) if cfg.cxx_native_mode == crate::cpp::feature_matrix::CxxNativeMode::On => {
            // `On` 不得静默 fallback（判据由 tests/integration/cpp_runtime.rs 的
            // cpp_cxx_native_on_forces_native 钉住）: native 覆盖率要能被测试
            // 直接量化, 静默回落会把「没接住」伪装成「接住了」。
            stats.record_native();
            log_cpp_path_summary(cfg, stats);
            return Err(vec![Diagnostic::err(
                "E0500",
                format!("C++ native backend: {}", e),
                crate::diagnostics::Span::point(&file_name, 0, 0),
            )]);
        },
        // Auto: Step 2 (债务 D1/D6) 删掉 legacy C++ 后端之后，Auto 与 On 的实际行为
        // 已经同一 —— 没有别的后端可回落，只能把 native 那条语义级诊断如实上抛。
        // 保留独立分支只为保留语义差别 (Auto 允许矩阵未建模的写法继续尝试 native)。
        // 判据: tests/integration/cpp_runtime.rs::auto_has_no_backend_to_fall_back_to
        Err(e) => {
            stats.record_native();
            log_cpp_path_summary(cfg, stats);
            return Err(vec![Diagnostic::err(
                "E0500",
                format!("C++ native backend: {}", e),
                crate::diagnostics::Span::point(&file_name, 0, 0),
            )]);
        },
    };
    phase("cpp:native-lower:done");
    stats.record_native();

    if cfg.verbose {
        eprintln!("dcc: using C++ native backend path");
    }

    // D322: native lowering 已完成 parser + sema + IR 分析。`-fsyntax-only`
    // 在此后只跳过目标文件/汇编/BMF 产出；不得在产物已写出后再返回。
    if cfg.syntax_only {
        log_cpp_path_summary(cfg, stats);
        return Ok(());
    }

    phase("cpp:emit:start");
    let emitted = {
        let mut prog = native_out.prog;
        // 模块实体发射名切 mangled + 私有片段降内部链接
        linkage_plan.apply(&mut prog);
        emit_native_program(cfg, prog, &file_name, pp_out.line_map.clone())
    };
    phase("cpp:emit:done");

    // 目标文件成功产出后才写出模块接口 (BMF); 编译失败不留下
    // 过时接口, 避免下游 TU 误用.
    if emitted.is_ok() {
        if let (Some(path), Some(bmf)) = (cfg.emit_module_file.as_ref(), own_interface.as_ref()) {
            write_module_interface(path, bmf, &file_name)?;
        }
    }
    log_cpp_path_summary(cfg, stats);
    emitted
}

/// verbose 下的 C++ 路径审计摘要。
///
/// verbose 输出必须包含 path / fallback reason / unsupported feature（这一条由
/// tests/integration/cpp_runtime.rs 的 help / native 用例钉住）,
/// 验收判据「fallback 数量在 verbose summary 中为 0」读的就是这一行。
/// 计数是**进程级**的 (一次调用编多个 TU 时累加), 因此这里印的是累计值。
fn log_cpp_path_summary(cfg: &Config, stats: &crate::cpp::path_control::PathStats) {
    if cfg.verbose {
        eprintln!("dcc: c++ path summary: {}", stats.summary());
    }
}

/// BMF (模块接口) 搜索目录.
///
/// 优先级: `--emit-module-file` 所在目录 → 源文件同目录 → 工作目录 →
/// `-I` 目录. 导入端不要求额外参数: 约定接口文件与源文件同目录.
fn bmf_search_dirs(cfg: &Config, input: &std::path::Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = cfg.emit_module_file.as_ref().and_then(|p| p.parent()) {
        if !p.as_os_str().is_empty() {
            dirs.push(p.to_path_buf());
        }
    }
    if let Some(d) = input.parent() {
        if !d.as_os_str().is_empty() {
            dirs.push(d.to_path_buf());
        }
    }
    dirs.push(PathBuf::from("."));
    for i in &cfg.include_paths {
        dirs.push(PathBuf::from(i));
    }
    dirs
}

/// Step 2 (债务 D1): C++ legacy 后端**不再是产物路径**.
///
/// 历史形状: 把 `cpp::legacy::lower_to_c_with_runtime` 降级出的 C 文本写到临时
/// `.c`, 再 `Command::new($CC 或 "cc")` 交**宿主编译器**编成 `.o` (宿主 cc 非 0
/// 退出时报 E0504 `C++ legacy backend host-cc failed`)。那等于"用 gcc 编译 dcc 的
/// C++ 产物", 因此此前所有"legacy 编过"的证据都不构成后端能力
/// (D1、Step 2；结论见 `docs/reference/cpp_native_gcc_ledger_local.md` 的 D1)。
///
/// 现在的分工:
/// - 宿主 cc 调用、临时 `.c` 落地、`E0504`/`E0503`/`E0202` 那套代码整体删除,
///   仓库里不再存在"C++ 产物由宿主 cc 生成"的代码路径;
/// - `cpp::legacy` 保留**纯文本**入口 `lower_to_c`, 只服务
///   `tests/harness/cpp_frontend.rs` 的 native/legacy 实体对照测试 ——
///   它不产出 `.o`, 与 D1 无关 (物理删除 legacy 子模块属后续清理项);
/// - `--cxx-native=off` → `E0505` (请求的后端已删除);
///   Auto 下 native 拒绝 → `E0500` (native 自己的缺口), 不再回落。
///
/// WHY 硬报错而不是静默改用 native: `off` 是用户对**特定后端**的显式请求,
/// 静默换路会让脚本把"该后端已不存在"读成"编译成功"。
fn cpp_legacy_backend_removed(
    input: &std::path::Path,
    decision: &crate::cpp::path_control::PathDecision,
) -> Vec<Diagnostic> {
    let file_name = input.display().to_string();
    let reason = decision
        .fallback_reason()
        .unwrap_or_else(|| "--cxx-native=off".to_string());
    vec![Diagnostic::err(
        "E0505",
        format!(
            "C++ legacy backend removed: {} \u{2014} that path compiled the lowered C text with a \
             third-party host compiler, so its products were never dcc's own; dcc's native backend \
             is the only C++ backend now (use --cxx-native=auto or --cxx-native=on)",
            reason
        ),
        crate::diagnostics::Span::point(&file_name, 0, 0),
    )]
}

/// 把模块接口序列化写入 `path` (创建父目录, 失败报 E0101)
fn write_module_interface(
    path: &std::path::Path,
    bmf: &crate::cpp::bmf::BmfModule,
    file_name: &str,
) -> Result<(), Vec<Diagnostic>> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let mut f = fs::File::create(path).map_err(|e| {
        vec![Diagnostic::err(
            "E0101",
            format!("cannot write module interface {}: {}", path.display(), e),
            crate::diagnostics::Span::point(&path.display().to_string(), 0, 0),
        )]
    })?;
    f.write_all(bmf.serialize().as_bytes()).map_err(|e| {
        vec![Diagnostic::err(
            "E0101",
            format!("cannot write module interface {}: {}", path.display(), e),
            crate::diagnostics::Span::point(file_name, 0, 0),
        )]
    })?;
    Ok(())
}

/// 把 codegen 产物落盘 —— 二进制与文本两种形态在此一处处理。
///
/// 必须在类型层区分而不能像旧代码那样只看 CLI 标志, 因为两个真实缺陷:
///   1. 降级产出的 GAS 文本若写进 `.o`, 后续 host `ld`/`cc` 会把它当 ELF 读并
///      报 bad ELF magic —— 所以输出名按**实际产物形态**改为同名 `.s`;
///   2. 0755 只适用于真正产出可执行文件 —— 旧判据用 CLI 标志, 一降级就会给
///      文本文件加执行位。
///
/// 当请求 `-c` (relocatable) 且后端能产可汇编的 GAS 文本 (`Emitted::Text`
/// 且后端有 `GasTextOutput`) 时, 把文本喂给目标对应的 `<triple>-as` 汇出 `.o`,
/// 而不是退化为写 `.s`。`cfg.target` 决定用哪个交叉汇编器; `-S` 路径不受影响
/// (用户就要文本)。
/// 返回最终写入路径 (调用方的 bootstrap 对比需要它)。
fn write_emit_output(
    requested: &std::path::Path,
    emitted: &crate::codegen::shared::asm_source::Emitted,
    emit_asm: bool,
    cfg: &Config,
) -> Result<std::path::PathBuf, Vec<Diagnostic>> {
    use std::io::Write;
    // -c 且降级到文本: 尝试用目标 as 汇出 .o, 否则退化为写 .s (旧行为)。
    if let (false, crate::codegen::shared::asm_source::Emitted::Text(text)) = (emit_asm, emitted) {
        let wants_object = requested
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e == "o" || e == "obj")
            .unwrap_or(false);
        if wants_object {
            // 不允许"静默跳过" —— as 缺失/失败必须作为诊断上抛。
            // 后端若没声明 GasTextOutput, codegen 侧已 E0312; 走到这里说明
            // 能力声明与本机工具链不一致 (如交叉 as 被卸), 直接报错。
            let path = assemble_gas_text(&gas_text_with_gnu_stack_note(text, cfg), requested, cfg)?;
            eprintln!("dcc: wrote {}", path.display());
            return Ok(path);
        }
    }
    // 名字修正只针对"请求的是目标文件、实际发的是文本"这一组合;
    // -S 本身就要文本, 不改名。
    let out = if emitted.is_text() && !emit_asm {
        requested.with_extension("s")
    } else {
        requested.to_path_buf()
    };
    let bytes = match emitted {
        crate::codegen::shared::asm_source::Emitted::Text(t) => {
            gas_text_with_gnu_stack_note(t, cfg).into_bytes()
        },
        other => other.as_bytes(),
    };
    if out.to_str() == Some("-") {
        std::io::stdout()
            .write_all(&bytes)
            .map_err(|e| io_diag("write error (stdout)", &e.to_string()))?;
        return Ok(out);
    }
    let mut f = fs::File::create(&out)
        .map_err(|e| io_diag(&format!("cannot write {}", out.display()), &e.to_string()))?;
    f.write_all(&bytes)
        .map_err(|e| io_diag(&format!("cannot write {}", out.display()), &e.to_string()))?;
    // 权限位按实际形态定: 文本永远不拿执行位。
    //
    // 只对**普通文件**设 0755：输出可能被指定成 /dev/null（`$(HOSTCC) -xc - -o /dev/null`
    // 这类能力探针），而 /dev/null 是字符设备 —— 早先无条件 `set_mode(0o755)` 把它的
    // 权限从 666 改成了 755，那是在改宿主系统而不是描写产物（实测现场：/dev/null 一度
    // 是 `crwxr-xr-x`）。
    if !emitted.is_text() && !emit_asm {
        #[cfg(unix)]
        if let Ok(md) = f.metadata() {
            if md.file_type().is_file() {
                use std::os::unix::fs::PermissionsExt;
                let mut p = md.permissions();
                p.set_mode(0o755);
                let _ = f.set_permissions(p);
            }
        }
    }
    eprintln!("dcc: wrote {}", out.display());
    Ok(out)
}

/// GAS 文本出口补 `.note.GNU-stack` 的**唯一**位置。
///
/// GCC 在每个 C 文件的 `.s` 尾部固定写一条 `.section .note.GNU-stack,"",@progbits`，GAS
/// 因此在对象里发一条零标志的同名节，`ld` 据此认定栈不可执行；缺该节的对象会被报
/// `warning: missing .note.GNU-stack section implies executable stack`。`-c` 直出字节的
/// 路径已在三个 ET_REL 写者（x86_64 / 通用 64 位 / 通用 32 位）里补齐，文本路径若不
/// 一并补，同一个后端的两条出口就会产出节表不一致的对象（`-S` 与
/// `--asm-fallback=gas` 都从这里走）。
///
/// COFF（Windows）没有这一节，原样返回；文本里已经有这条指令时不重复补。
fn gas_text_with_gnu_stack_note(text: &str, cfg: &Config) -> String {
    if cfg.target.os == crate::cli::Os::Windows || text.contains(".note.GNU-stack") {
        return text.to_string();
    }
    let mut out = text.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("\t.section .note.GNU-stack,\"\",@progbits\n");
    out
}

/// 把降级得到的 GAS 文本交给目标对应 `<triple>-as` 汇编成 `.o`。
///
/// 复用 `run_assembler_driver` 的 as 调用骨架, 但按 `cfg.target` 选择前缀:
///   * host x86_64: 直接 `as` (本机 `as` 就是 x86_64)
///   * aarch64-linux-gnu: `aarch64-linux-gnu-as`
///   * riscv64-linux-gnu: `riscv64-linux-gnu-as`
///   * arm-linux-gnueabi: `arm-linux-gnueabi-as`
///   * mips-linux-gnu: `mips-linux-gnu-as` (o32 大端)
///   * mips64-linux-gnu: 不可用 (本机无 mips64-as) —— 调用方必须已用
///     `Feature::GasTextOutput` 闸门挡住, 走到这里就是诊断级错误。
fn assemble_gas_text(
    text: &str,
    out: &std::path::Path,
    cfg: &Config,
) -> Result<std::path::PathBuf, Vec<Diagnostic>> {
    let cmd_name = assembler_cmd_name(&cfg.target);
    // 写临时 .s
    let tmp = std::env::temp_dir().join(format!(
        "dcc-as-{}-{}.s",
        std::process::id(),
        out.file_name().unwrap_or_default().to_string_lossy()
    ));
    fs::write(&tmp, text.as_bytes()).map_err(|e| {
        vec![Diagnostic::err(
            "E0101",
            format!("cannot write temp asm {}: {}", tmp.display(), e),
            crate::diagnostics::Span::point("", 0, 0),
        )]
    })?;
    let status = Command::new(&cmd_name)
        .arg("-o")
        .arg(out)
        .arg(&tmp)
        .output()
        .map_err(|e| {
            vec![Diagnostic::err(
                "E0312",
                format!(
                    "--asm-fallback=gas requires '{cmd_name}', but it could not be \
                     invoked: {e}. Install the binutils package for target '{}' \
                     or use --asm-fallback=error",
                    cfg.target.as_str()
                ),
                crate::diagnostics::Span::point("", 0, 0),
            )]
        })?;
    let _ = fs::remove_file(&tmp);
    if !status.status.success() {
        let stderr = String::from_utf8_lossy(&status.stderr);
        let stdout = String::from_utf8_lossy(&status.stdout);
        let mut msg = format!("{cmd_name} failed");
        for chunk in [stderr.trim_end(), stdout.trim_end()] {
            if !chunk.is_empty() {
                msg.push_str(": ");
                msg.push_str(chunk);
            }
        }
        return Err(vec![Diagnostic::err(
            "E0102",
            msg,
            crate::diagnostics::Span::point("", 0, 0),
        )]);
    }
    Ok(out.to_path_buf())
}

/// 把 `cfg.target` 翻译成本机可执行的 `<triple>-as` 命令名。
/// 找不到对应交叉工具链的后端应已在 codegen 侧被 `GasTextOutput` 闸门挡住;
/// 若漏过, 这里给出与 host `as` 一致的名字, 让调用以"找不到命令"的形式失败。
fn assembler_cmd_name(t: &crate::cli::TargetTriple) -> String {
    use crate::cli::{Arch, Os};
    // host: 直接 as (run_assembler_driver 的旧行为)
    let host = crate::cli::TargetTriple::host();
    if t.arch == host.arch && t.os == host.os {
        return "as".to_string();
    }
    match (t.arch, t.os) {
        (Arch::AArch64, Os::Linux) => "aarch64-linux-gnu-as".to_string(),
        (Arch::RiscV64, Os::Linux) => "riscv64-linux-gnu-as".to_string(),
        (Arch::Arm, Os::Linux) => "arm-linux-gnueabi-as".to_string(),
        (Arch::Mips, Os::Linux) => "mips-linux-gnu-as".to_string(),
        (Arch::Mips64, Os::Linux) => "mips64-linux-gnu-as".to_string(),
        // 未覆盖组合: 退回 as, 让系统报错而不是静默成功
        _ => "as".to_string(),
    }
}

fn io_diag(what: &str, detail: &str) -> Vec<Diagnostic> {
    vec![Diagnostic::err(
        "E0101",
        format!("{what}: {detail}"),
        crate::diagnostics::Span::point("", 0, 0),
    )]
}

/// C++ native 后端的 IR 校验口径。
///
/// native 后端「直接走 C 主流水线」，因此连 C 的表达式类型规则也一并跑到它头上 —— 除了
/// 下标那条：它为链接期地址初值**合成** `&base[N]` 形态的 `Expr::Index`，而那个 base 的
/// `ty` 记的是**元素类型**（`cpp::native::static_addr_from_base`），按 C11 6.5.2.1/1
/// 会被读成「标量做下标」。实测：C++ 里 `int garr[4]; int *qmid = garr + 2;` 单独一枚
/// 全局初值就发 `E1003`，而源里没有任何下标表达式。判据的定义与理由见
/// `ir::ValidateOptions::c_subscript_typing`；那份地址材料的类型口径理顺之后，
/// 这里应当改回 `default()`。
const CPP_NATIVE_VALIDATE_OPTS: ir::ValidateOptions = ir::ValidateOptions {
    c_subscript_typing: false,
    // 🔴 `D851` 的同一位口径：C++ native 给外部符号与合成调用建的 callee 不是 `Function` 类型
    // （libc、`__cxa_guard_*`、协程/生成器那一族），按 C 规则会全被问成「非可调用对象」。
    // 判据的定义与理由见 `ir::ValidateOptions::c_call_typing`。
    c_call_typing: false,
};

/// C++ 原生后端: 把 ast::Program 直接走 C 主流水线 (ir::lower → 优化 →
/// codegen::emit → 写输出). 完整复用 run() 中的 target 构造、优化、
/// codegen、输出写入、bootstrap compare、增量编译更新等逻辑, 使 C++ 与 C 的
/// 产物形态一致 (Step 2 之后 native 是唯一 C++ 后端, legacy 不再产出目标文件).
fn emit_native_program(
    cfg: &Config,
    prog: crate::ast::Program,
    file_name: &str,
    line_map: Vec<LineSpan>,
) -> Result<(), Vec<Diagnostic>> {
    use crate::diagnostics::Severity;

    let dcfg = diag_cfg(cfg);

    // ir::lower (native 路径产出的 AST 已经是展平后的, 直接进 IR)
    let (mut module, ir_warnings) = ir::lower(prog).map_err(|d| {
        let mut d = d;
        remap_diags(&mut d, &line_map);
        d
    })?;
    for w in &ir_warnings {
        w.print_with(&dcfg);
    }
    ir::validate_with(&module, CPP_NATIVE_VALIDATE_OPTS).map_err(|d| {
        let mut d = d;
        remap_diags(&mut d, &line_map);
        d
    })?;

    // 优化器 target 信息 (VNNI / 向量位宽)
    let opt_has_vnni = cfg.cpu_feature_overrides.avx_vnni == Some(true)
        || cfg.march.as_deref().is_some_and(|m| {
            matches!(
                m,
                "x86-64-v4"
                    | "sapphirerapids"
                    | "granite-rapids"
                    | "icelake-server"
                    | "icelake-client"
            )
        });
    let opt_vec_bits: u32 = if cfg.cpu_feature_overrides.avx512f == Some(true)
        || (cfg.march.as_deref() == Some("x86-64-v4"))
    {
        512
    } else if cfg.cpu_feature_overrides.avx2 == Some(true)
        || cfg.march.as_deref().is_some_and(|m| {
            matches!(m, "x86-64-v3" | "x86-64-v4" | "haswell" | "skylake" | "skylake-avx512")
        })
    {
        256
    } else {
        0
    };
    crate::opt::optimize_with_full_target(
        &mut module,
        cfg.opt,
        opt_has_vnni,
        opt_vec_bits,
        cfg.strict_aliasing,
        cfg.debug_level > 0,
        cfg.strict_overflow,
        cfg.pic,
        cfg.m16,
        // 同 C 路径：只有认寄存器家的后端才跑分配（理由见那条调用点的注释）。
        matches!(
            crate::codegen::shared::homes::home_support(cfg.target.arch),
            crate::codegen::shared::homes::HomeSupport::StackAndRegister
        ),
        cfg.target.arch == crate::cli::Arch::X86_64,
        false,
    );
    // C++ native 专有：vague（weak）定义在 C 里被 `drop_unused_static_inline_defs`
    // 一律放行，C++ 的 inline/模板副本因此全量发射。此 pass 只在这条路径调用，
    // 不动 `optimize()` 的 C 语义；`-O0` 也生效（codegen 直接读 AST）。
    //
    // 模块导出 TU 例外：`export module` 的导出实体（`answer`、`Widget::get` 等）
    // 在本 TU 里无人引用，但 import TU 会按链接名调用它们 —— 按可达性裁剪会把
    // 导出面整段删掉。模块单元不是「单 TU 内自给自足」的翻译单元，故不裁剪。
    if cfg.emit_module_file.is_none() {
        crate::opt::drop_unused_cxx_vague_defs(&mut module);
    }
    if cfg.opt > 0 {
        ir::resync(&mut module).map_err(|d| {
            let mut d = d;
            remap_diags(&mut d, &line_map);
            d
        })?;
        ir::validate_with(&module, CPP_NATIVE_VALIDATE_OPTS).map_err(|d| {
            let mut d = d;
            remap_diags(&mut d, &line_map);
            d
        })?;
    }

    // 内联汇编约束校验
    let mut asm_diags = codegen::validate_inline_asm_constraints(&module);
    if !asm_diags.is_empty() {
        remap_diags(&mut asm_diags, &line_map);
        let asm_has_err = asm_diags.iter().any(|d| matches!(d.sev, Severity::Error));
        if asm_has_err {
            return Err(asm_diags);
        }
        for d in &asm_diags {
            if matches!(d.sev, Severity::Warning) {
                d.print_with(&dcfg);
            }
        }
    }

    if cfg.syntax_only {
        return Ok(());
    }

    // target 构造 (与 run() 完全一致, 确保 C++ native 与 C 主路径产出一致)
    let mut target = crate::target::Target::resolve(&cfg.target);
    target.apply_codegen_options(cfg.red_zone, cfg.frame_pointer, cfg.sse);
    target.apply_cpu_feature_overrides(&cfg.cpu_feature_overrides);
    if let Some(ref arch_name) = cfg.march {
        target.apply_march(arch_name);
    }
    if let Some(ref cpu_name) = cfg.mcpu {
        target.apply_march(cpu_name);
    }
    if let Some(ref tune_name) = cfg.mtune {
        target.mtune = Some(tune_name.clone());
    }
    target.arm_instruction_mode = cfg.arm_instruction_mode;
    target.float_abi = cfg.float_abi;
    if cfg.verbose && cfg.target.arch == crate::cli::Arch::X86_64 {
        let feats = target.cpu_features.to_feature_strings();
        if !feats.is_empty() {
            eprintln!("dcc: cpu features: {}", feats.join(", "));
        }
    }
    target.kernel_code_model = cfg.kernel_code_model;
    target.pic = cfg.pic;
    target.auto_var_init_zero = cfg.auto_var_init_zero;
    target.fp_int_builtin_inexact = cfg.fp_int_builtin_inexact;
    target.set_stack_protector(cfg.stack_protector);
    target.stack_protector_strong = cfg.stack_protector_strong;
    target.unwind_tables = cfg.unwind_tables;
    target.function_return_thunk_extern = cfg.function_return_thunk_extern;
    target.indirect_branch_thunk_extern = cfg.indirect_branch_thunk_extern;
    target.patchable_function_entry = cfg.patchable_function_entry;
    target.cf_protection = cfg.cf_protection;
    target.ftrace_mode = cfg.ftrace_mode;
    target.record_mcount = cfg.record_mcount;
    target.instrument_functions = cfg.instrument_functions;
    target.stack_protector_guard_reg = cfg.stack_protector_guard_reg;
    target.stack_protector_guard_symbol = cfg.stack_protector_guard_symbol.clone();
    target.stack_clash_protection = cfg.stack_clash_protection;
    target.strict_aliasing = cfg.strict_aliasing;
    target.strict_overflow = cfg.strict_overflow;
    target.fast_math = cfg.fast_math;
    target.fp_contract_mode = cfg.fp_contract_mode;
    target.align_loops = cfg.align_loops;
    target.align_jumps = cfg.align_jumps;
    target.align_functions = cfg.align_functions;
    target.short_wchar = cfg.short_wchar;
    target.no_common = cfg.no_common;

    // -mno-sse 浮点使用检测 (与 run() 一致, 降级为警告)
    if !target.sse {
        let sse_span = module
            .functions
            .iter()
            .find(|f| {
                ir_type_uses_float(&f.return_type)
                    || f.params.iter().any(ir_type_uses_float)
                    || f.body.iter().any(ir_stmt_uses_float)
            })
            .map(|f| f.span.clone())
            .or_else(|| {
                module
                    .globals
                    .iter()
                    .find(|g| {
                        ir_type_uses_float(&g.ty)
                            || g.initializer.as_ref().is_some_and(ir_expr_uses_float)
                    })
                    .map(|g| g.span.clone())
            });
        if let Some(mut span) = sse_span {
            remap_span(&mut span, &line_map);
            let w = vec![Diagnostic::warn(
                "W0300",
                "floating-point code with -mno-sse; x87 may be used for FP operations",
                span,
            )];
            for d in &w {
                d.print_with(&dcfg);
            }
        }
    }

    let lto_enabled = cfg.lto_enabled;
    let function_sections = cfg.function_sections || lto_enabled;

    // Create EmitOptions bundle for unified backend API
    let opts = codegen::EmitOptions {
        relocatable: cfg.relocatable,
        emit_asm: cfg.emit_asm,
        asm_fallback: cfg.asm_fallback,
        source_name: file_name.to_string(),
        debug_level: cfg.debug_level,
        debug_line_tables_only: cfg.debug_line_tables_only,
        opt_level: cfg.opt,
        dwarf_version: cfg.dwarf_version,
        sanitizers: cfg.sanitizers,
        lto_enabled,
        emit_lto_bitcode: cfg.emit_lto_bitcode,
        function_sections,
        parallel_codegen: cfg.parallel_codegen,
        bounds_check: cfg.bounds_check,
        trapv: cfg.trapv,
        offload: None,
        line_map: &line_map,
        verbose: cfg.verbose,
    };

    let (emitted, codegen_notes) = codegen::emit(&module, &target, opts)?;
    // codegen 阶段的非致命诊断（家能力面警告是它的第一个使用者）：
    // 与 parse 阶段同一策略 —— 无错误时立即输出，否则 warning-only 场景会整个
    // 丢失（旧形状是后端的警告只参与「是否致命」的判定就被丢掉）。
    if !codegen_notes.is_empty() {
        let dcfg = diag_cfg(cfg);
        for d in &codegen_notes {
            if matches!(d.sev, Severity::Warning) {
                d.print_with(&dcfg);
            }
        }
    }
    let out = write_emit_output(&cfg.output, &emitted, cfg.emit_asm, cfg)?;

    // 自举回归对比 (与 run() 一致)
    if let Some(ref_path) = cfg.bootstrap_compare.as_ref() {
        match crate::bootstrap::compare_files(ref_path, &out) {
            Ok(report) => {
                eprintln!("dcc: bootstrap compare vs {}:", ref_path.display());
                eprint!("{}", report.format());
            },
            Err(e) => {
                eprintln!("dcc: bootstrap compare error: {e}");
            },
        }
    }

    Ok(())
}

/// 内置全链接器产生的临时 .o 清理 guard: 无论编译子任务、链接还是写输出
/// 哪条路径提前返回, 栈展开时都会删除这些临时文件 (RAII, 等价 finally)。
#[derive(Default)]
struct TmpObjCleanup(Vec<PathBuf>);

impl Drop for TmpObjCleanup {
    fn drop(&mut self) {
        for t in &self.0 {
            let _ = std::fs::remove_file(t);
        }
    }
}

/// host-link 用的临时 .o + 它的私有目录，离开作用域时一并清掉。
///
/// 为什么要连带目录一起删：目录名里带 PID（见 `run_with_host_link` 里的说明，
/// PID 只能待在目录里、不能进 basename），若不清就会每次编译往 /tmp 里
/// 留一个空目录。用 Drop 而不是散在三个 return 前手工删，是为了让
/// 「编译失败 / IFUNC 改道 / 正常链接」三条出口都不漏清理。
struct HostLinkTmpCleanup {
    obj: PathBuf,
    dir: PathBuf,
    /// 目录是否是本次调用创建的（回退到 /tmp 根时不能删别人的目录）
    dir_owned: bool,
}

impl Drop for HostLinkTmpCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.obj);
        if self.dir_owned {
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

/// 将 cli::Arch 映射到 debug::ArchKind
fn arch_from_target(t: &crate::cli::TargetTriple) -> crate::debug::ArchKind {
    use crate::debug::ArchKind;
    match t.arch {
        crate::cli::Arch::X86_64 => ArchKind::X86_64,
        crate::cli::Arch::AArch64 => ArchKind::AArch64,
        crate::cli::Arch::RiscV64 => ArchKind::RiscV64,
        crate::cli::Arch::RiscV32 => ArchKind::RiscV32,
        crate::cli::Arch::Mips64 => ArchKind::Mips64,
        crate::cli::Arch::Mips => ArchKind::Mips,
        crate::cli::Arch::Arm => ArchKind::Arm,
    }
}

/// 从 raw_args 解析 -Wl,--dynamic-linker= 或 -Wl,-dynamic-linker, 选项。
/// 支持格式:
///   -Wl,--dynamic-linker=/path
///   -Wl,--dynamic-linker,/path
///   -Wl,-dynamic-linker,/path
fn parse_dynamic_linker(raw_args: &[String]) -> Option<String> {
    for arg in raw_args {
        if let Some(path) = arg.strip_prefix("-Wl,--dynamic-linker=") {
            return Some(path.to_string());
        }
        if let Some(rest) = arg.strip_prefix("-Wl,--dynamic-linker,") {
            return Some(rest.to_string());
        }
        if let Some(rest) = arg.strip_prefix("-Wl,-dynamic-linker,") {
            return Some(rest.to_string());
        }
    }
    None
}

/// 返回架构对应的动态链接器路径
fn dynamic_linker_path(arch: crate::debug::ArchKind) -> String {
    match arch {
        crate::debug::ArchKind::X86_64 => "/lib64/ld-linux-x86-64.so.2",
        crate::debug::ArchKind::AArch64 => "/lib/ld-linux-aarch64.so.1",
        crate::debug::ArchKind::RiscV64 => "/lib/ld-linux-riscv64-lp64d.so.1",
        crate::debug::ArchKind::RiscV32 => "", // bare-metal, no dynamic linker
        crate::debug::ArchKind::Mips64 => "/lib/ld-linux-mipsn8.so.1",
        crate::debug::ArchKind::Mips => "/lib/ld-linux-mipsel.so.1",
        crate::debug::ArchKind::Arm => "/lib/ld-linux-armhf.so.3",
    }
    .to_string()
}

/// 内置全链接器：合并多个 .o → 写 ET_EXEC / ET_DYN（PIE）
///
/// `.so` 不在支持范围：`-shared` 现在走正常链接（宿主 ld 直驱，`run_shared_link`）。
/// 内置链接器的 `.so` 输出缺 `.dynsym` 导出这一整块（导入符号的 `st_name` 全为 0、
/// `.dynamic` 里也没有 DT_HASH/DT_GNU_HASH），产物能 `dlopen` 但 `dlsym` 一个符号也
/// 找不到 —— 那是「链上 ⇒ 产物必须能跑」所禁的静默坏产物，所以这里硬错而不是降级。
fn run_builtin_linker(cfg: &Config) -> Result<(), Vec<Diagnostic>> {
    if cfg.inputs.is_empty() {
        return Err(vec![Diagnostic::err(
            "E0300",
            "no input files for built-in linker",
            crate::diagnostics::Span::point("", 0, 0),
        )]);
    }
    if cfg.output_kind == LinkerOutputKind::Shared {
        return Err(vec![Diagnostic::err(
            "E0320",
            "built-in linker cannot emit a loadable shared object (-shared): its .so writer \
             has no dynamic symbol exports (imported .dynsym entries are written with st_name=0 \
             and .dynamic carries no DT_HASH/DT_GNU_HASH), so dlopen() succeeds while dlsym() \
             finds nothing. Drop -fbuiltin-linker to link the .so through the host ld (dcc still \
             compiles every translation unit itself).",
            crate::diagnostics::Span::point(&cfg.output.display().to_string(), 0, 0),
        )]);
    }
    // 源文件输入 (.c/.i/.S 等): 先编译为临时 .o 再交给内置链接器,
    // 否则链接器会把 C 源码当 ELF 解析 (bad ELF magic)。
    // Multiple source files are compiled in parallel when jobs != Some(1).
    let mut tmp_guard = TmpObjCleanup(Vec::new());
    let mut inputs: Vec<std::path::PathBuf> = Vec::new();

    // Collect source files needing compilation with their original indices
    let source_tasks: Vec<(usize, &std::path::PathBuf)> = cfg
        .inputs
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.extension().map(|e| e == "o").unwrap_or(false))
        .collect();
    let n_sources = source_tasks.len();
    let force_single = cfg.jobs == Some(1);
    let parallel_sources = n_sources >= 2 && !force_single;

    if parallel_sources {
        // Pre-allocate temp .o paths and cleanup guard
        let tmp_objs: Vec<PathBuf> = source_tasks
            .iter()
            .map(|(i, _)| {
                std::env::temp_dir().join(format!("dcc-builtlink-{}-{}.o", std::process::id(), i))
            })
            .collect();
        for tmp_o in &tmp_objs {
            tmp_guard.0.push(tmp_o.clone());
        }

        // Parallel source compilation using std::thread::scope with explicit
        // 64 MiB worker stacks (full per-file compile incl. codegen/emit; the
        // default 2 MiB spawn stack overflows on deep debug emit frames).
        let degree = parallel_degree(cfg.jobs, n_sources);
        if cfg.verbose {
            eprintln!(
                "dcc: built-in linker: compiling {} sources with {} worker(s)",
                n_sources, degree
            );
        }
        let next_job = std::sync::atomic::AtomicUsize::new(0);
        let results = std::sync::Mutex::new(vec![None; n_sources]);
        std::thread::scope(|scope| {
            for _ in 0..degree {
                std::thread::Builder::new()
                    .stack_size(64 * 1024 * 1024)
                    .spawn_scoped(scope, || loop {
                        let j = next_job.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if j >= n_sources {
                            break;
                        }
                        let (_, _inp) = source_tasks[j];
                        let mut c = cfg.clone();
                        c.output = tmp_objs[j].clone();
                        c.relocatable = true;
                        c.built_link = false;
                        results.lock().unwrap()[j] = Some(run(c));
                    })
                    .expect("failed to spawn built-link compilation worker thread");
            }
        });
        // Process results in order; first error aborts (matches prior
        // sequential `run(c)?` behavior)
        for result in results
            .into_inner()
            .expect("built-link parallel compile mutex poisoned")
        {
            result.expect("built-link parallel compile dropped a file")?;
        }
        // Merge .o inputs and temp .o paths in original order
        let mut src_idx = 0;
        for inp in cfg.inputs.iter() {
            let is_obj = inp.extension().map(|e| e == "o").unwrap_or(false);
            if is_obj {
                inputs.push(inp.clone());
            } else {
                inputs.push(tmp_objs[src_idx].clone());
                src_idx += 1;
            }
        }
    } else {
        // Sequential fallback: single source or -j1
        for (i, inp) in cfg.inputs.iter().enumerate() {
            let is_obj = inp.extension().map(|e| e == "o").unwrap_or(false);
            if is_obj {
                inputs.push(inp.clone());
            } else {
                let tmp_o = std::env::temp_dir().join(format!(
                    "dcc-builtlink-{}-{}.o",
                    std::process::id(),
                    i
                ));
                let mut c = cfg.clone();
                c.output = tmp_o.clone();
                c.relocatable = true;
                c.built_link = false;
                tmp_guard.0.push(tmp_o.clone());
                run(c)?;
                inputs.push(tmp_o);
            }
        }
    }
    let output_kind = match cfg.output_kind {
        LinkerOutputKind::Executable => link::OutputKind::Executable,
        LinkerOutputKind::PIE => link::OutputKind::PIE,
        LinkerOutputKind::Shared => link::OutputKind::Shared,
    };
    let mut needed_libs: Vec<String> = cfg
        .link_libs
        .iter()
        .map(|s| format!("lib{}.so", s))
        .collect();
    // PIE/.so 需要 PT_INTERP 让动态链接器处理 GOT/重定位;
    // 支持 -Wl,--dynamic-linker= 覆盖默认路径
    let dynamic_linker = parse_dynamic_linker(&cfg.raw_args).or_else(|| {
        matches!(output_kind, link::OutputKind::PIE | link::OutputKind::Shared)
            .then(|| dynamic_linker_path(arch_from_target(&cfg.target)))
    });
    // 「libc 入口可以先留成未定义」这一前提只在**有动态加载器接手**时成立:
    // 内置链接器的静态 ET_EXEC 没有 PT_INTERP, 被真重定位引用的 printf/memcpy 在
    // 运行时无人供给 —— 链「成功」等于交付一个进不了 main 的产物 (实测
    // `-fbuiltin-linker` + printf 的 ELF 跑出来 rc=139)。`-r` 是另一回事:
    // 可重定位产物本来就该带着未定义符号出门。
    let mut allowed_undef: Vec<String> =
        if dynamic_linker.is_some() || matches!(output_kind, link::OutputKind::Relocatable) {
            vec![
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
            ]
        } else {
            Vec::new()
        };
    push_sanitizer_link_deps(cfg, &mut needed_libs, &mut allowed_undef);
    // 静态 ET_EXEC 不接受任何「运行时由 libc 提供」的未定义名单。
    //
    // 上面这张硬编码表（`printf`/`malloc`/`memcpy`/…）与下面那段「从宿主 libc 扫出来的
    // 名单」是同一个洞的两个入口：`link/mod.rs:428` 里 `emit_dynamic = matches!(output_kind,
    // PIE | Shared)` ⇒ `Executable` 在内置链接器里**永远是静态 ET_EXEC**（无 PT_INTERP、无
    // DT_NEEDED），这些名字运行时没人给，允许它们未定义就是「静默绑到地址 0」。实测一个
    // `target_clones` + `printf` 的夹具用 `-fbuiltin-linker` 「链成功」而产物一发就 SIGSEGV
    // (rc=139)。底线：链上 ⇒ 产出必须能跑，宁可硬错告知去掉该选项可得动态产物。
    // 动态输出（PIE/Shared）仍用这张表；内置链接器的静态路径本来也只服务于显式选项，
    // 内核链接走宿主 `ld`（包装器的 `link-step` 委托），不受本条影响。
    if matches!(output_kind, link::OutputKind::Executable) {
        allowed_undef.clear();
    }
    let mut link_cfg = link::LinkConfig {
        output_kind,
        lto: cfg.linker_lto,
        entry: cfg.linker_entry.clone().unwrap_or_else(|| {
            if matches!(output_kind, link::OutputKind::PIE) {
                "_start".into()
            } else if matches!(output_kind, link::OutputKind::Shared) {
                String::new()
            } else {
                "main".into()
            }
        }),
        base_addr: 0x400000,
        soname: cfg.soname.clone(),
        needed: needed_libs,
        strip_debug: false,
        gc_sections: true,
        allowed_undef,
        exclude_libs: cfg.exclude_libs.clone(),
        build_id: cfg.build_id,
        no_undefined_version: cfg.no_undefined_version,
        verbose: cfg.verbose,
        opts: cfg.link_opts.clone(),
        libs: cfg.link_libs.clone(),
        gc_sections_root: cfg.gc_sections_root.clone(),
        no_semantic_interposition: cfg.no_semantic_interposition,
        fuse_ld: cfg.fuse_ld.clone(),
        version_table: link::symver::VersionTable::new(),
        // target_clones: 内置链接器从目标文件的 IFUNC 符号自动检测，无需从 AST 显式注册。
        //
        // 本项先前还要「`.o` 含 IFUNC 就改道内置链接器」（因为那时 codegen 只发一个
        // `st_value` 指向实现体的假 IFUNC，宿主 ld 拿不到可跑的 resolver）。现在
        // `src/codegen/x86_64/ifunc.rs` 在 `.o` 里发真 resolver 体（IFUNC 的 `st_value`
        // 指向它，与 gcc 同形），宿主 `cc`/`ld` 能原生处理该 `.o` 并产出动态可执行文件，
        // 那条改道分支已经删掉（见下面 `via host cc` 处的注释）。下面这张表只服务
        // `-fbuiltin-linker` 那条既有路径（链接期现拼 resolver）；它的保留理由与
        // 特性位表同源说明写在 `src/link/target_clones.rs` 模块头。
        target_clones: link::target_clones::TargetClonesTable::new(),
        fini_builder: link::fini_dispatch::FiniArrayBuilder::new(),
        arch: arch_from_target(&cfg.target),
        dynamic_linker,
        vdso: cfg.vdso.clone().or_else(|| {
            // 自动检测系统 vDSO (仅 Executable/PIE 需要)
            if matches!(output_kind, link::OutputKind::Executable | link::OutputKind::PIE) {
                link::vdso::detect_system_vdso(arch_from_target(&cfg.target))
            } else {
                None
            }
        }),
        dso_cache: link::dso_cache::DsoCache::new(),
        lib_search_paths: cfg.lib_search_paths.clone(),
        linker_script: cfg.linker_script.clone(),
        output_format: if cfg.target.os == crate::cli::Os::Windows {
            link::OutputFormat::Pe
        } else {
            link::OutputFormat::Elf
        },
        whole_archive_libs: cfg.whole_archive_libs.clone(),
        dead_symbols: vec![],
    };
    // 解析 .symver 指令: 从 raw_args 提取 __asm__(".symver ...") 模式
    // 实际项目中由 codegen 阶段把 .symver 写入 .symver 节, 此处给个兜底:
    for arg in &cfg.raw_args {
        if let Some(rest) = arg.strip_prefix(".symver=") {
            link_cfg
                .version_table
                .add_symver(&format!(".symver {}", rest));
        }
    }
    if cfg.linker_entry.is_some() {
        link_cfg.entry = cfg.linker_entry.clone().unwrap();
    }
    // 自动检测系统 libc 并将其导出符号加入 allowed_undef,
    // 减少内置链接器对 host cc 的依赖。
    //
    // 2026-10-30：**`OutputKind::Executable` 必须从这条名单里剔除**。`mod.rs:428` 写着
    // `emit_dynamic = matches!(output_kind, PIE | Shared)` ⇒ `Executable` 在内置链接器里
    // **永远是静态 ET_EXEC**（没有 PT_INTERP、没有 DT_NEEDED），libc 符号运行时没人提供；
    // 把它们全部「允许未定义」就是「静默绑到地址 0」。实测后果：一个 `target_clones` +
    // `printf` 的夹具用 `-fbuiltin-linker` 「链成功」，产物一发就是 SIGSEGV(rc=139)。
    // 这与 在 `resolve.rs` 里收紧 `implicit_undef_ok` 是同一个错误的另一个入口：
    // 那次只堵了内置的隐式名单，没堵这条「从宿主 libc 扫出来的名单」。
    // 底线：链上 ⇒ 产出必须能跑；宁可硬错告知「去掉 -fbuiltin-linker 可得动态产物」。
    if matches!(output_kind, link::OutputKind::PIE) {
        if let Ok(libc_info) = link::dso_cache::resolve_and_load(
            &mut link_cfg.dso_cache,
            "c",
            &link_cfg.lib_search_paths,
            None,
        ) {
            let extra: Vec<String> = libc_info
                .dyn_symbols
                .keys()
                .filter(|s| !link_cfg.allowed_undef.contains(s))
                .cloned()
                .collect();
            if cfg.verbose && !extra.is_empty() {
                eprintln!(
                    "dcc-link: auto-resolved {} libc symbols from {}",
                    extra.len(),
                    libc_info.path.display()
                );
            }
            link_cfg.allowed_undef.extend(extra);
        }
    }
    // `-flto` 产出的 `.dcc.lto` 位码只在 `-r` 合并路径里被消费（见
    // `link::inject_lto_section_from_bundle`）。最终链接不做 IR 级跨 TU 优化，
    // 对象按 `-flto` 的 function-sections 布局原样链入。这里不隐瞒差异：
    // `-v` 时明说，避免用户以为最终链接也跑了 LTO。
    if cfg.lto_enabled && cfg.verbose {
        eprintln!(
            "dcc: note: -flto bitcode (.dcc.lto) is not consumed by this final link; \
             cross-TU LTO runs only in `-r` merges"
        );
    }
    let link_result = if cfg.linker_lto {
        // LTO path: read .dcc.lto sections from input .o files,
        // deserialize bitcode, run cross-TU optimization, then link
        if cfg.verbose {
            eprintln!("dcc: LTO enabled, extracting bitcode from {} inputs", inputs.len());
        }
        let object_bytes: Vec<Vec<u8>> = inputs
            .iter()
            .filter_map(|p| std::fs::read(p).ok())
            .collect();

        let mut bc_modules: Vec<link::lto_bitcode::BitcodeModule> = object_bytes
            .iter()
            .filter_map(|obj| {
                if obj.is_empty() {
                    return None;
                }
                link::lto_bitcode::deserialize_module(
                    &crate::codegen::shared::elf::read_section_data(obj, ".dcc.lto")
                        .unwrap_or_default(),
                )
                .ok()
            })
            .collect();

        if cfg.verbose {
            eprintln!("dcc: extracted {} bitcode modules", bc_modules.len());
        }

        if !bc_modules.is_empty() {
            // Run cross-TU optimization passes
            let dead_fns = link::lto_bitcode::run_cross_tu_lto(&mut bc_modules);
            if cfg.verbose && !dead_fns.is_empty() {
                eprintln!(
                    "dcc: cross-TU LTO optimization complete, {} dead function(s)",
                    dead_fns.len()
                );
            }
            // 将死函数符号传递给链接器，在最终 ELF 中剥离
            link_cfg.dead_symbols = dead_fns;
        }

        // 跨 TU pass 只改位码（DCE / 常量传播 / 内联），机器码是各 TU 编译期
        // 就定死的，所以这里只把死函数符号交给链接器剥离；要让内联结果落到
        // 机器码，必须在链接期重新 codegen（尚未实现，见 docs/reference/roadmap.md）。
        link::link_multi_tu(&inputs, &cfg.output, &link_cfg)
    } else {
        link::link_multi_tu(&inputs, &cfg.output, &link_cfg)
    };
    // 失败时也要把「这条路径怎么链」说明白：内置链接器写的是静态 ET_EXEC（无
    // PT_INTERP/DT_NEEDED），那一串 E0302 里大部分名字本来由动态链接器/libc 提供，
    // 不说清就会被误读成「宿主 cc 也链不上」。不退回到静默失败。
    let bytes = link_result.inspect_err(|errs| {
        if errs.iter().any(|d| d.code == "E0302") {
            eprintln!(
                "dcc: the above unresolved symbol(s) came from the BUILT-IN linker path \
                 (-fbuiltin-linker), which writes a static ET_EXEC with no PT_INTERP and no \
                 DT_NEEDED; those symbols are normally satisfied by libc.so.6 through the \
                 dynamic loader. Drop -fbuiltin-linker to link via the host cc (dynamically \
                 linked)"
            );
        }
    })?;
    // tmp_guard drop 时统一清理临时 .o (链接/写输出失败路径也不例外)
    std::fs::write(&cfg.output, &bytes).map_err(|e| {
        vec![Diagnostic::err(
            "E0301",
            format!("cannot write {}: {}", cfg.output.display(), e),
            crate::diagnostics::Span::point(&cfg.output.display().to_string(), 0, 0),
        )]
    })?;
    if !matches!(output_kind, link::OutputKind::Shared) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(&cfg.output) {
                let mut p = meta.permissions();
                p.set_mode(0o755);
                let _ = std::fs::set_permissions(&cfg.output, p);
            }
        }
    }
    // 无论走哪条内置链接路径，都显式报告最终链接方式（静态/动态），让
    // “产物怎么链的”从输出里直接可读，不允许用户要动态、拿到静态却一声不响。
    let link_mode = if link_cfg.dynamic_linker.is_some() {
        "dynamic (PT_INTERP + DT_NEEDED)"
    } else {
        "static (no PT_INTERP / DT_NEEDED)"
    };
    eprintln!(
        "dcc: built-in linker wrote {} ({}, {} bytes, {:?})",
        cfg.output.display(),
        link_mode,
        bytes.len(),
        output_kind
    );
    Ok(())
}

/// 判别是否走 “dcc → host cc” 双阶段路径。
///
/// 默认的可执行输出 (`dcc foo.c`) 走 dcc 内置链接器；后者生成 ET_EXEC，
/// 在 dcc 的 x86_64 后端中遇到 libc 调用（如 `fopen` / `printf`）会因
/// 符号未定义而 panic "unresolved label: <name>"。本谓词判断是否满足
/// “dcc 只出 .o，host cc 负责最终链接” 的前置条件：
///   1. 单一输入
///   2. 既不是 -c / -S / -E / -fsyntax-only / -r / -fbuiltin-linker
///   3. 输出文件是 “可执行”（不是 .o / .s / .a / .so）
///
/// 一旦命中，run() 会交递到 `run_with_host_link`。
fn needs_host_cc_link(cfg: &Config) -> bool {
    if cfg.link_mode {
        return false;
    } // -r
    if cfg.built_link {
        return false;
    } // -pie / -shared / -fbuiltin-linker
    if cfg.relocatable {
        return false;
    } // -c
    if cfg.emit_asm {
        return false;
    } // -S
    if cfg.preprocess_only {
        return false;
    } // -E
    if cfg.dep_no_compile {
        return false;
    } // -M/-MM
    if cfg.syntax_only {
        return false;
    } // -fsyntax-only
    if cfg.dump_ast {
        return false;
    } // -dump-ast
    let out = cfg.output.to_string_lossy();
    if out.ends_with(".o") || out.ends_with(".s") || out.ends_with(".a") || out.ends_with(".so") {
        return false;
    }
    // 多输入且全部是 .o/.a: 纯链接任务, 委托 host cc
    if cfg.inputs.len() != 1 && all_inputs_are_objects(&cfg.inputs) {
        return true;
    }
    if cfg.inputs.len() != 1 {
        return false;
    }
    true
}

/// 检查所有输入是否都是目标文件或归档 (.o / .obj / .a)
fn all_inputs_are_objects(inputs: &[std::path::PathBuf]) -> bool {
    inputs.iter().all(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e, "o" | "obj" | "a"))
            .unwrap_or(false)
    })
}
