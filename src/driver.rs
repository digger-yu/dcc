// src/driver.rs - 驱动: 读文件 -> 预处理 -> 解析 -> codegen -> 写文件
// 编译器是"输入/输出"的胶水;所有业务在 preproc/parse/codegen 内部完成。

use crate::cli::{Config, InputLang, LinkerOutputKind};
use crate::codegen;
use crate::diagnostics::{enrich_diags, Diagnostic, DiagnosticsConfig, Severity};
use crate::format_check;
use crate::incremental::{self, CacheResult, IncrementalCache};
use crate::ir;
use crate::link;
use crate::lto;
use crate::mmap_io::MappedInput;
use crate::parse_profile::ParseProfile;
use crate::parser;
use crate::preproc;
use crate::preproc::LineSpan;
use crate::profile;
use crate::sanitizer;
use crate::target::Target;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// 判断 IR 类型是否(递归)包含浮点成分, 供 -mno-sse 下的 E0300 检测使用
fn ir_type_uses_float(t: &ir::ValueType) -> bool {
    match t {
        ir::ValueType::Float { .. } => true,
        ir::ValueType::Pointer(i)
        | ir::ValueType::Array(i, _)
        | ir::ValueType::Vector(i, _)
        | ir::ValueType::Complex(i) => ir_type_uses_float(i),
        ir::ValueType::Function { ret, params } => {
            ir_type_uses_float(ret) || params.iter().any(ir_type_uses_float)
        },
        _ => false,
    }
}

fn ir_expr_uses_float(e: &ir::TypedExpr) -> bool {
    ir_type_uses_float(&e.ty)
        || matches!(e.literal, Some(ir::ExprLiteral::Float(_)))
        || e.children.iter().any(ir_expr_uses_float)
}

fn ir_stmt_uses_float(s: &ir::TypedStmt) -> bool {
    s.expressions.iter().any(ir_expr_uses_float) || s.nested.iter().any(ir_stmt_uses_float)
}

/// 把预处理器阶段产生的非致命诊断打印到 stderr。
/// PCH 不兼容 (W0400)、PCH 加载回退 (W0401)、缓存写失败
/// (W0402) 等场景会被转储; 错误会通过调用方已有的错误检查路径处理
/// (Err(pp_diags) → main.rs 输出)。
/// 设计: 与 parser/sanitizer 警告保持视觉一致, 但不重复 main.rs 的
/// 统一错误输出逻辑 (本函数只针对 warning 级别).
fn emit_preproc_warnings(diags: &[Diagnostic]) {
    for d in diags {
        if !matches!(d.sev, Severity::Error) {
            eprintln!("dcc: {}: {}", d.code, d.msg);
        }
    }
}

/// 根据 Config 构造 DiagnosticsConfig。-v / DCC_FORCE_COLOR 等不参与,
/// 直接由 ColorPolicy::Auto 走 IsTerminal 判定。
fn diag_cfg(cfg: &Config) -> DiagnosticsConfig {
    DiagnosticsConfig {
        color: cfg.diag_color,
        format: cfg.diag_format,
        show_template_tree: cfg.diag_show_template_tree,
    }
}

/// 根据 --sysroot= 重写 cfg 的 include / library 路径, 产出一个新 cfg.
/// 不修改原 cfg; 调用方负责在后续路径使用结果.
///
/// 规则: 若 cfg.sysroot == Some(p), 则:
///   - include_paths 前面加 <p>/include, <p>/usr/include
///   - link_libs 不动 (-L 由 host linker 自动处理)
///
/// 交叉编译时, 若未显式指定 --sysroot, 自动搜索常见 sysroot 路径:
///   - /usr/<target-triple>  (如 /usr/aarch64-linux-gnu)
///   - /usr/local/<target-triple>
fn apply_sysroot(mut cfg: Config) -> Config {
    // Auto-discover sysroot for cross-compilation when not explicitly set
    if cfg.sysroot.is_none() {
        let host = crate::cli::TargetTriple::host();
        let is_cross = cfg.target.arch != host.arch || cfg.target.os != host.os;
        if is_cross {
            let triple_str = cfg.target.as_str();
            let candidates = [
                format!("/usr/{}", triple_str),
                format!("/usr/local/{}", triple_str),
            ];
            for candidate in &candidates {
                let p = std::path::Path::new(candidate);
                if p.is_dir() {
                    if cfg.verbose {
                        eprintln!("dcc: auto sysroot = {}", p.display());
                    }
                    cfg.sysroot = Some(p.to_path_buf());
                    break;
                }
            }
        }
    }

    let Some(sr) = cfg.sysroot.clone() else {
        return cfg;
    };
    if cfg.verbose {
        eprintln!("dcc: sysroot = {}", sr.display());
    }
    // 前缀: <sysroot>/include, <sysroot>/usr/include
    let mut new_inc = Vec::with_capacity(cfg.include_paths.len() + 2);
    let p1 = sr.join("include");
    if p1.is_dir() || !cfg.include_paths.is_empty() {
        new_inc.push(p1);
    }
    let p2 = sr.join("usr").join("include");
    if p2.is_dir() || !cfg.include_paths.is_empty() {
        new_inc.push(p2);
    }
    new_inc.append(&mut cfg.include_paths);
    cfg.include_paths = new_inc;
    cfg
}

/// 跨数据源权重下发: 从 -fprofile-use / -fauto-profile / -flbr-profile /
/// -fmemory-profile-use 指定的文件读 4 个 profile 源, 聚合为
/// `ProfileWeights`, 写入每个 FuncDecl 的 `is_cold` / `is_hot` 字段.
///
/// 设计: 任意源文件读取失败都 silently 跳过 (回退到 "无权重" 状态),
/// 不阻塞编译, 与 GCC / Clang 的 "profile 不匹配时仍可编译" 行为一致.
fn apply_profile_weights(prog: &mut crate::ast::Program, prof: &profile::ProfileConfig) {
    use crate::ast::Decl;

    // 1) PGO: 读 .profraw 或 .profdata (GCC/Clang 风格合并后的 profile)
    //    先按 profraw ("PROF" magic) 尝试; 若失败则按 profdata ("PRFD" magic)
    //    尝试, 与 "compile → run → profraw → merge/profdata → profile-use"
    //    端到端流程对齐.
    let pgo_w = prof
        .pgo_use
        .as_ref()
        .and_then(|p| {
            profile::pgo::Profraw::read(p)
                .or_else(|_| profile::pgo::Profraw::read_profdata(p))
                .ok()
                .map(|p| profile::pgo::PgoWeights::from_profraw(&p))
        })
        .unwrap_or_default();

    // 2) AutoFDO
    let autofdo = prof
        .auto_profile
        .as_ref()
        .or(prof.sample_use.as_ref())
        .and_then(|p| profile::autofdo::AutoFdoProfile::read(p).ok())
        .unwrap_or_default();

    // 3) LBR
    let lbr = prof
        .lbr_profile
        .as_ref()
        .and_then(|p| profile::lbr::LbrProfile::read_perf_brstack(p).ok())
        .unwrap_or_default();

    // 4) MemProf
    let memprof = prof
        .memprof_use
        .as_ref()
        .and_then(|p| profile::memprof::MemProfData::read(p).ok())
        .unwrap_or_default();

    let weights = profile::weights::ProfileWeights::from_sources(&pgo_w, &autofdo, &lbr, &memprof);

    let hot = weights.hot_funcs();
    let cold = weights.cold_funcs();
    for d in &mut prog.decls {
        if let Decl::Func(f) = d {
            if f.body.is_none() {
                continue;
            }
            if hot.contains(f.name.name.as_str()) {
                f.is_hot = true;
            }
            if cold.contains(f.name.name.as_str()) {
                f.is_cold = true;
            }
        }
    }
}

pub fn run(cfg: Config) -> Result<(), Vec<Diagnostic>> {
    // `-m16` 选择 ILP32 数据模型（D5）：守卫覆盖预处理 → 解析 → 优化 → 代码生成
    // 整条链，因为 struct 布局、常量折叠与后端都会查 `Type::size()`。
    // 其他 target（含 x86_64 本体）不进入守卫，产物与行为保持原样。
    if cfg.m16 && matches!(cfg.target.arch, crate::cli::Arch::X86_64) {
        return crate::target::with_data_model(crate::target::DataModel::I386, || run_inner(cfg));
    }
    run_inner(cfg)
}

fn run_inner(cfg: Config) -> Result<(), Vec<Diagnostic>> {
    let phase_t0 = Instant::now();
    // `DCC_DBG_MEM=1` 下的阶段打点（内核 TU 的峰值内存/耗时定位用）。
    // RSS 预算检查**不**挂在 `dbg_phase` 上：后者被 `DCC_DBG_MEM` 门住，
    // 而预算门必须无条件生效（关闭态只是一次 `OnceLock` 读 + 分支）。
    // `DCC_PHASE_TIMES=1` 额外输出可机读的阶段计时；关闭时不增加任何工作。
    let phase_times = std::env::var_os("DCC_PHASE_TIMES").is_some();
    let mut phase_prev = phase_t0;
    let mut phase = |tag: &str| {
        crate::debug::dbg_phase(tag, phase_t0);
        crate::debug::rss_budget_check(tag);
        if phase_times {
            let now = Instant::now();
            eprintln!(
                "DCCPHASE {tag} total_us={} delta_us={}",
                now.duration_since(phase_t0).as_micros(),
                now.duration_since(phase_prev).as_micros()
            );
            phase_prev = now;
        }
    };
    // --sysroot= 重写 include / library 路径. 必须在最早期调用, 让后续
    // 预处理器 / 链接器都看到正确路径.
    let cfg = apply_sysroot(cfg);

    // 输出 CLI 解析期间收集的警告 (未知/忽略的标志)
    for w in &cfg.cli_warnings {
        eprintln!("dcc: warning: {}", w);
    }

    // -r 多 .o 可重定位链接（host ld -r 兼容路径）
    // 支持 -T script.lds + -r 组合 (内核模块构建需要)
    //
    // `-r` 的产物**必须**是 ET_REL：内置全链接器的 `link_from_bundle` 分支
    // 会按 Executable 写出 ET_EXEC（`-r -fbuiltin-linker` 旧行为），所以这里
    // 不再让 `built_link` 抢走 `-r`。`link_relocatable_with_script` 本身就是
    // 自研可重定位路径，不依赖宿主 `ld`。
    if cfg.link_mode {
        let lto_enabled = cfg.lto_enabled || lto::is_lto_enabled(&cfg.raw_args);
        // 输入允许混合 `.c` 与 `.o`：前者先编成临时对象（带 `.dcc.lto` 位码，
        // 因为这一次调用就是位码的唯一消费者 —— `-r` 合并），再整体交给
        // `ld -r`。`-c` 产物则不再携带位码。
        let needs_compile = cfg.inputs.iter().any(|p| {
            !matches!(p.extension().and_then(|e| e.to_str()), Some("o") | Some("a") | Some("obj"))
        });
        let (inputs, _guard) = if needs_compile {
            compile_inputs_to_objects(&cfg, "rlto")?
        } else {
            (cfg.inputs.clone(), TmpObjCleanup::default())
        };
        return crate::link::legacy::link_relocatable_with_script(
            &inputs,
            &cfg.output,
            lto_enabled,
            cfg.verbose,
            cfg.linker_script.as_deref(),
        );
    }

    // -pie / -fbuiltin-linker / .o 自动链接：走内置全链接器
    if cfg.built_link {
        return run_builtin_linker(&cfg);
    }

    // -shared（未显式要求 -fbuiltin-linker）：产出 ET_DYN 共享库。
    // 编译段仍是 dcc 自己的 codegen（逐个 TU 出 .o，`-fPIC` 由 codegen 读取），
    // 链接段交给宿主 `ld -shared` 直驱（不起 gcc/cc）。
    if cfg.output_kind == LinkerOutputKind::Shared
        && !cfg.relocatable
        && !cfg.emit_asm
        && !cfg.preprocess_only
        && !cfg.dep_no_compile
        && !cfg.syntax_only
    {
        return run_shared_link(&cfg);
    }

    // Multi-file parallel compilation: -c/-S/-E/-M/-MM/-fsyntax-only with
    // multiple inputs compiles each file independently in parallel.
    if cfg.inputs.len() > 1
        && (cfg.relocatable
            || cfg.emit_asm
            || cfg.preprocess_only
            || cfg.dep_no_compile
            || cfg.syntax_only)
    {
        return compile_multiple_files(&cfg);
    }

    // 多个输入 (至少一个源文件) 且要产出可执行文件 (无 -c/-S/-E/-M/-fsyntax-only):
    // 把每个 .c/.s 编成临时 .o, 与直接给定的 .o/.a 一起链接成可执行文件
    // (gcc `dcc a.c b.c -o prog` 行为)。必须放在 needs_host_cc_link 之前, 否则
    // 多源场景会被 needs_host_cc_link 的 inputs.len()!=1 分支漏成"只编第一个"。
    let is_object_like = |p: &std::path::PathBuf| {
        matches!(p.extension().and_then(|e| e.to_str()), Some("o") | Some("a") | Some("obj"))
    };
    if cfg.inputs.len() > 1
        && !cfg.relocatable
        && !cfg.emit_asm
        && !cfg.preprocess_only
        && !cfg.dep_no_compile
        && !cfg.syntax_only
        && cfg.inputs.iter().any(|p| !is_object_like(p))
    {
        return compile_and_link_multiple(&cfg);
    }

    let input = cfg.inputs.first().ok_or_else(|| {
        vec![Diagnostic::err(
            "E0100",
            "no input file",
            crate::diagnostics::Span::point("", 0, 0),
        )]
    })?;

    // -x assembler / assembler-with-cpp 以及 .s/.S 使用系统汇编器
    if matches!(cfg.input_lang, InputLang::Assembler | InputLang::AssemblerWithCpp)
        || input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e, "s" | "S"))
            .unwrap_or(false)
    {
        return run_assembler_driver(&cfg, input);
    }

    // `-m32` 的**代码生成路径**必须硬错，不能只发一行「不认识就丢了」的警告。
    //
    // `-m16` 不再在这里硬错：起它路由到 `codegen::x86_16`（i386 机器模型 +
    // `.code16gcc` 指令流 + ELF32/EM_386 对象层）。`-m32` 仍按保持 E0319。
    //
    // 而 C 源要的是「把 C 语义编成 32 位 x86 指令 + ELF32 重定位」的后端，dcc 现在
    // 没有通用 `-m32`。旧行为是把 `-m16` 当未知 `-m` 选项吐掉、把 `-m32` 当已知选项
    // 忽略 ⇒ 两者都静默产出 64 位代码（实测：`-m16` 编 realmode 的 `header.S` 得到
    // ELF64 对象，而同批 gcc 产物是 ELF32；`arch/x86/entry/vdso/vdso32/*.c` 也是同一
    // 形）。只挡真会产码的路径：`-E`/`-fsyntax-only`/纯依赖生成不产码，跟着 gcc 一样接受。
    if cfg.m32 && !cfg.preprocess_only && !cfg.syntax_only && !cfg.dep_no_compile {
        let file_name = input.display().to_string();
        return Err(vec![Diagnostic::err(
            "E0319",
            format!(
                "-m32 is not supported for C input {}: dcc has no 32-bit x86 code backend. \
                 Assembly input (.s/.S) is handled via the host assembler (`as --32`); a C \
                 source needs a real emitter plus ELF32 relocations. This is a dcc capability \
                 gap, not an ignorable flag.",
                file_name
            ),
            crate::diagnostics::Span::point(&file_name, 0, 0),
        )]);
    }

    // C++ 前端: -x c++ 以及 GCC 认定的全部 C++ 后缀。
    // 历史上本判形只认 cpp/cc/cxx/CPP/CXX, 漏了 GCC 实际会当 C++ 编译的
    // `.C`(大写 C, 非 C!)、`.cp`、`.c++`, 以及**已预处理的 `.ii`**。
    // 后果经真实语料对拍坐实 (用 libcpp 的 TU 预处理成 .ii 后与本表外后缀
    // 同内容互测): 后缀落在本集合外即被当 C 处理, 于是 `decltype(...)`
    // 之类 C++ 语法在声明处报 E0003「expected type」。补齐以与 GCC 对齐。
    let is_cpp = matches!(cfg.input_lang, InputLang::Cpp)
        || input
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| matches!(e, "cpp" | "cc" | "cxx" | "CPP" | "CXX" | "c++" | "C" | "cp" | "ii"))
            .unwrap_or(false);
    if is_cpp {
        return run_cpp_driver(&cfg, input);
    }

    // 默认可执行路径：委托 host `cc` 做最终链接。
    // dcc 的 x86_64 codegen 在 executable 模式下遇外部调用（如 `fopen`）会
    // panic "unresolved label: <name>"，因为 dcc 内置链接器不能跨进程
    // 访问 libc 符号表。与 GCC 一致：dcc 只出 .o，host cc 负责链接。
    if needs_host_cc_link(&cfg) {
        return run_with_host_link(cfg);
    }

    if cfg.verbose {
        eprintln!("dcc: input  = {}", input.display());
        let host = crate::cli::TargetTriple::host();
        let is_cross = cfg.target.arch != host.arch || cfg.target.os != host.os;
        if is_cross {
            eprintln!("dcc: target = {} (cross)", cfg.target.as_str());
        } else {
            eprintln!("dcc: target = {}", cfg.target.as_str());
        }
        eprintln!("dcc: std    = {}", cfg.std.as_str());
        eprintln!("dcc: -O{}", cfg.opt);
        if cfg.debug_level > 0 {
            eprintln!("dcc: -g{}", cfg.debug_level);
        }
        if cfg.lto_enabled {
            eprintln!("dcc: -flto");
        }
    }

    // 增量编译: 检查源文件是否未变更, 若缓存命中则跳过编译.
    // 在 -fcached 模式下, 基于 (源内容 + 编译标志) 的哈希判断是否需要重编译.
    let incr_cache = IncrementalCache::new(cfg.verbose);
    let incr_entry_path = if incremental::should_use_incremental(&cfg, input) {
        match incr_cache.check(&cfg, input) {
            CacheResult::Hit => {
                // 缓存命中: 输出已是最新, 直接返回
                return Ok(());
            },
            CacheResult::Miss { entry_path } => Some(entry_path),
        }
    } else {
        None
    };

    // 读源：mmap（ADR-006）或 stdin
    let (mapped, file_name) = if input.as_os_str() == "-" {
        let mapped = MappedInput::from_stdin(io::stdin()).map_err(|e| {
            vec![Diagnostic::err(
                "E0100",
                format!("cannot read stdin: {}", e),
                crate::diagnostics::Span::point("-", 0, 0),
            )]
        })?;
        (mapped, "-".to_string())
    } else {
        let mapped = MappedInput::open(input).map_err(|e| {
            vec![Diagnostic::err(
                "E0100",
                format!("cannot read {}: {}", input.display(), e),
                crate::diagnostics::Span::point(&input.display().to_string(), 0, 0),
            )]
        })?;
        (mapped, input.display().to_string())
    };
    let src = mapped.as_slice();

    // Parse profile data (collected always, only output when --profile-parse)
    let mut parse_profile = ParseProfile::default();

    // 预处理
    let pp_start = Instant::now();
    let pp_out = preproc::preprocess_with(
        src,
        &file_name,
        &cfg.include_paths,
        &cfg.system_paths,
        &cfg.quote_paths,
        &cfg.after_paths,
        &cfg.defines,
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
    parse_profile.preprocess_time_ns = pp_start.elapsed().as_nanos() as u64;
    phase("preprocess");
    parse_profile.include_count = pp_out.include_count;
    parse_profile.macro_expand_count = pp_out.macro_expand_count;
    let mut pp_diags = pp_out.diags;
    let preprocessed = pp_out.text;
    let line_map = pp_out.line_map;
    let pack_history = pp_out.pack_history;
    if std::env::var_os("DCC_DEBUG_PACK").is_some() {
        eprintln!("pack_history ({} entries): {:?}", pack_history.len(), pack_history);
    }
    let weak_symbols = pp_out.weak_symbols;
    let include_deps = pp_out.deps;
    let pp_macros = pp_out.macros;
    let fenv_access = pp_out.fenv_access;
    let fp_contract = pp_out.fp_contract;
    let cx_limited_range = pp_out.cx_limited_range;
    enrich_diags(&mut pp_diags, src, &file_name, input.parent());
    if pp_diags.iter().any(|d| matches!(d.sev, Severity::Error)) {
        return Err(pp_diags);
    }
    // 把预处理器阶段的非致命诊断 (PCH 不兼容 / 缓存跳过等) 打印到 stderr.
    // 这与 -E 模式共享同一路径, 即使 -E 也会显示 PCH 警告.
    emit_preproc_warnings(&pp_diags);

    // -E 模式：只做预处理，输出到 -o 指定文件或 stdout
    if cfg.preprocess_only {
        // 构建输出目标: -o 显式指定时写文件, 否则写 stdout.
        // -o - 与不指定 -o 一样走 stdout (与 GCC 行为一致).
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
        // GCC 默认在 `-E` 输出里发 `# <line> "<file>"` 行标记，`-P` 才抑制。
        // 依赖方是 ccache/distcc 的 direct mode（靠标记把展开后的行映射回源文件）
        // 与只吃预处理文本的工具；dcc 自己重读 `.i` 时也靠这些标记还原
        // `__LINE__` 与诊断的源文件归属（见 `preproc::handle_linemarker`）。
        let pp_text: std::borrow::Cow<'_, str> = if cfg.no_linemarkers {
            std::borrow::Cow::Borrowed(preprocessed.as_str())
        } else {
            std::borrow::Cow::Owned(insert_linemarkers(&preprocessed, &line_map))
        };
        write!(pp_out, "{}", pp_text).map_err(|e| {
            vec![Diagnostic::err(
                "E0101",
                format!("write error: {}", e),
                crate::diagnostics::Span::point("", 0, 0),
            )]
        })?;
        // -dM: 额外输出所有宏定义 (供 kernel 探测编译器用)
        if cfg.dump_macros {
            // 按宏名字典序输出，便于差异比较
            let mut sorted = pp_macros;
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, params, variadic, body) in &sorted {
                match params {
                    None => writeln!(pp_out, "#define {} {}", name, body).ok(),
                    Some(p) => {
                        let p_str = if *variadic {
                            let (last, rest) = p.split_last().unwrap();
                            if rest.is_empty() {
                                format!("{}, ...", last)
                            } else {
                                format!("{}, {}, ...", rest.join(", "), last)
                            }
                        } else {
                            p.join(", ")
                        };
                        writeln!(pp_out, "#define {}({}) {}", name, p_str, body).ok()
                    },
                };
            }
        }
        // -E 模式下也需要生成依赖文件 (如 kernel 的 module.lds.S 预处理)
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

    // -M/-MM 模式: 仅生成依赖文件, 不编译 (不进入 -E 预处理输出路径)
    if cfg.dep_no_compile {
        // -M/-MM 默认输出到 stdout, 除非 -MF 显式指定文件
        let mut dep_out: Box<dyn Write> = match cfg.dep_file.as_ref() {
            Some(path) => {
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
            },
            None => Box::new(io::stdout()),
        };
        let default_target = input
            .file_stem()
            .map(|s| format!("{}.o", s.to_string_lossy()))
            .unwrap_or_else(|| "unknown".to_string());
        let target = cfg.dep_target.as_deref().unwrap_or(&default_target);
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
        write_dep_file(
            dep_out.as_mut(),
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
        return Ok(());
    }

    // 解析
    // 🔴 `D805`：这道闸从前把 `Gnu99`/`Gnu11`（以及后面的 GNU 档）也算进来 ⇒ 「GNU 档一律放过」，
    // 实测 gcc 15.3.0 只在 **C89/GNU89** 那一档放过隐式函数声明且一句不交，`gnu99`/`gnu11`/`gnu17`/`gnu23`/裸档
    // 全部 `error: implicit declaration of function …`、`rc=1` 不落产物（`.work_tmp/st_d805/{ruler.py,g89.log}` 八组读数）。
    let allow_implicit_function_decl =
        cfg.permissive || matches!(cfg.std, crate::cli::StdMode::C89 | crate::cli::StdMode::Gnu89);
    // GNU 模式允许隐式 int 返回类型 (C89 遗留特性, GCC 始终保留)
    let allow_implicit_int = cfg.permissive
        || matches!(
            cfg.std,
            crate::cli::StdMode::Gnu89
                | crate::cli::StdMode::Gnu99
                | crate::cli::StdMode::Gnu11
                | crate::cli::StdMode::Gnu17
                | crate::cli::StdMode::Gnu23
        );
    let parse_start = Instant::now();
    let (mut prog, mut diags, token_count) = parser::parse_with_stats(
        preprocessed.as_bytes(),
        &file_name,
        parser::ParseOptions {
            permissive: cfg.permissive,
            gnu89_inline: cfg.gnu89_inline || matches!(cfg.std, crate::cli::StdMode::Gnu89),
            pack_history: pack_history.clone(),
            weak_symbols: weak_symbols.clone(),
            warn_int_truncation: cfg.warn_int_truncation,
            warn_int_conversion: cfg.warn_int_conversion,
            suppress_incompatible_ptr_types: !cfg.warn_incompatible_ptr_types,
            is_c23: matches!(
                cfg.std,
                crate::cli::StdMode::C23
                    | crate::cli::StdMode::Gnu23
                    | crate::cli::StdMode::C2Y
                    | crate::cli::StdMode::GnuC2Y
            ),
            // 🔴 `D864`：C99 才有的写法（`for` 的 init 声明）只在 `-std` 上分岔，`permissive` 不参与。
            c89_mode: matches!(cfg.std, crate::cli::StdMode::C89 | crate::cli::StdMode::Gnu89),
            allow_implicit_function_decl,
            allow_implicit_int,
            // `-Wno-implicit-function-declaration` / `-Wno-implicit-int` 是**关掉这一问**：
            // 交给解析器的两枚抑制旗（`E0017` 与 `E1152` 各自那一臂读它）。
            suppress_implicit_function_decl: !cfg.warn_implicit_decl,
            suppress_implicit_int: !cfg.warn_implicit_int,
            warn_implicit_fallthrough: cfg.warn_implicit_fallthrough,
            suppress_return_mismatch: !cfg.warn_return_mismatch,
            cuda: cfg.profile.offload.cuda,
            hip: cfg.profile.offload.hip,
            fenv_access,
            fp_contract,
            cx_limited_range,
            short_wchar: cfg.short_wchar,
            is_lp64: cfg.target.x86_bits != 16
                && matches!(
                    cfg.target.arch,
                    crate::cli::Arch::X86_64
                        | crate::cli::Arch::AArch64
                        | crate::cli::Arch::RiscV64
                        | crate::cli::Arch::Mips64
                ),
            // 🔴 `D980`：说明符的目标支持表要问目标本身。
            arch: cfg.target.arch,
            // 🔴 `D919`：函数返回那一格的顶层 qual 按 `-std` 折，档位线在 C99 与 C11 之间。
            ret_qual_fold: cfg.std.ret_qual_fold(),
        },
    );
    parse_profile.parse_time_ns = parse_start.elapsed().as_nanos() as u64;
    phase("parse");
    parse_profile.token_count = token_count;
    parse_profile.diagnostic_count = diags.len() as u64;
    drop(preprocessed);
    drop(pack_history);
    drop(weak_symbols);
    // 把诊断的 span 从预处理文本行号映射回源文件位置
    remap_diags(&mut diags, &line_map);
    let dcfg = diag_cfg(&cfg);
    enrich_diags(&mut diags, src, &file_name, input.parent());
    // 警告由 main.rs 统一输出 (print_all 含去重), 避免重复;
    // 但无错误时需立即输出, 否则 warning-only 场景会丢失
    let has_errors = diags.iter().any(|d| matches!(d.sev, Severity::Error));
    if !has_errors {
        // 🔴 `D863` 第二枚补丁：这一臂先前**只印 Warning** ⇒ 跟在 warning 后面的伴句（`note:`）整批丢失，
        // 「主句发了才发伴句」那一格在软档只兑现了一半（实测宿主 `gnu89` 档 `R1`/`R5`/`R16`/`R24` 都是
        // warning + `note: declared here` 两句）。改交同一枚 `print_all`：此处已无 Error ⇒ 印的就是
        // warning + note，并连带 🟢 `D758` 的去重与 50 枚警告上限，不留第二份印法。
        crate::diagnostics::print_all(&diags, &dcfg);
    }
    if has_errors {
        return Err(diags);
    }

    // --profile-parse: 输出解析阶段的 JSON 性能数据到 stderr
    if cfg.profile_parse {
        eprintln!("{}", parse_profile.to_json());
    }

    let mut wlist: Vec<Diagnostic> = format_check::check_program(&prog);
    // 把诊断 span 从预处理输出行号映射回源文件位置, 否则内核等
    // 包含大量头文件的 TU 会把 50 万行的预处理物理行号直接打到 stderr.
    remap_diags(&mut wlist, &line_map);
    // 填充 source_line (主文件或对应头文件), 使 caret 指向真实源码.
    enrich_diags(&mut wlist, src, &file_name, input.parent());
    for w in &wlist {
        w.print_with(&dcfg);
        diags.push(w.clone());
    }
    drop(wlist);

    // 隐式数学内建: 普通 libm 名 (sqrt/cbrt/atan/pow/...) 的直接调用改写成
    // `__builtin_*` 形式, 让 const_eval 的数学内建折叠链看得见; 顺带做 pow 恒等
    // (pow(x,±0)=1, pow(1,y)=1)。必须在 format_check 之后: 它按 callee 名查
    // format 属性, 改写后的名字不再是用户声明的那个。
    // -ffreestanding 不做: 该环境没有 libm, 数学名多半是本地实现 (有定义时
    // 本就在保护集里, 但保守起见整趟跳过)。
    if !cfg.freestanding {
        crate::implicit_builtins::rewrite(&mut prog, cfg.fast_math);
    }

    // Offloading: 收集 OpenMP target/simd + CUDA/HIP 限定符函数为
    // offload entries, 构造 `.dcc.offload` 节内容。校验错误/警告均带
    // 精确源位置 (经 line_map 映射回源文件)。
    let (offload_section, mut offload_diags) =
        collect_offload_section(&prog, &cfg.profile.offload, &pp_out.openmp_pragmas, &line_map);
    // NOTE: collect_offload_section 内部已完成所有 remap:
    //   - CUDA/HIP 诊断使用 AST span (预处理坐标), 在函数内 remap
    //   - OpenMP 诊断使用 openmp_pragmas 的源行号, 已是源坐标
    // 此处不再调用 remap_diags, 避免对已是源坐标的 OpenMP 诊断
    // 做二次映射导致行号偏移。
    enrich_diags(&mut offload_diags, src, &file_name, input.parent());
    let offload_has_err = offload_diags
        .iter()
        .any(|d| matches!(d.sev, Severity::Error));
    if offload_has_err {
        // 错误由 main.rs 统一打印, 此处只收集, 避免重复输出
        diags.extend(offload_diags);
        return Err(diags);
    }
    // 无错误: 打印 offload 收集阶段的警告 (带精确位置)
    for d in &offload_diags {
        if matches!(d.sev, Severity::Warning) {
            d.print_with(&dcfg);
        }
    }

    // Offloading: 设备代码生成 (PTX / AMDGCN)
    // 将 offload entry 编译为设备侧 kernel 汇编, 错误作为硬诊断
    // 加入 offload_diags (与 entry 收集阶段的错误统一处理)。
    if let Some(ref section) = offload_section {
        let dcg_result = profile::device_codegen::generate_device_code(section);
        for err in &dcg_result.errors {
            offload_diags.push(Diagnostic::err(
                "E0320",
                err.clone(),
                crate::diagnostics::Span::point("", 0, 0),
            ));
        }
        if cfg.verbose {
            for (triple, code) in &dcg_result.device_code {
                eprintln!("dcc: offload device codegen: {} -> {} bytes", triple, code.len());
            }
            for d in &dcg_result.diagnostics {
                eprintln!("dcc: offload device codegen: {}", d);
            }
        }
    }

    // x86_64 `target_clones` 展开（`codegen::x86_64::ifunc`）。
    //
    // **必须在 `ir::lower` 之前**：展开产出的是新的 AST 函数声明（每个变体一份独立
    // 函数体），基名只留**无体**声明作为「我是 IFUNC 基名」的标记；codegen 随后在
    // `.text` 尾部合成真 resolver（`<base>.resolver`）并把基名登成 `STT_GNU_IFUNC`。
    //
    // 不做这一步就只能回到旧形状：`.o` 里 IFUNC 与实现体**同址**、全 `.o` 无 CPUID，
    // 于是链接期只能由内置链接器现场拼 CPUID 字节流，产物静默从动态降级为静态
    // （docs/missing_features.md 的 IFUNC 行）。
    // 展开后宿主 `cc`/`ld` 能原生处理该 `.o`，`driver.rs` 里那条改道分支因此不再需要。
    if matches!(cfg.target.arch, crate::cli::Arch::X86_64) {
        let mut expand_diags: Vec<Diagnostic> = Vec::new();
        codegen::x86_64::ifunc::expand_target_clones(&mut prog, &mut expand_diags);
        remap_diags(&mut expand_diags, &line_map);
        enrich_diags(&mut expand_diags, src, &file_name, input.parent());
        let expand_has_err = expand_diags
            .iter()
            .any(|d| matches!(d.sev, Severity::Error));
        // 错误不在此处打印（由 main.rs 统一输出，避免重复）；警告必须可见。
        for d in &expand_diags {
            if matches!(d.sev, Severity::Warning) {
                d.print_with(&dcfg);
            }
        }
        diags.extend(expand_diags);
        if expand_has_err {
            return Err(diags);
        }
    }

    // 先把「条件位置读的 const 局部」代回常量。这一趟现在与插桩时机无关（插桩已挪到
    // 优化之后，见 `optimize_with_full_target` 调用点），保留它是为了在 IR 构造前就把
    // `if (0)`/`while (0)` 这一族交给后面的 `ir::lower` 看见。`-O0` 不跑，保持原契约。
    if cfg.opt > 0 {
        crate::opt::propagate_const_locals_in_program(&mut prog);
        phase("cprop-pre-sanitize");
    }
    // `-fsanitize=<check>` 中「GCC/Clang 标准拼写、dcc 尚无对应插桩」的那几项：收下是为了
    // 让按 CONFIG 无条件递旗标的构建（内核 `scripts/Makefile.ubsan` 的 `bool`/`enum`/
    // `array-bounds`）能继续走，但它们**没生效** —— 这笔账必须在日志里看得见，不能等到
    // 运行期才发现「要的边界检查没做」。
    if let Some(note) = cfg.sanitizers.accepted_only_note() {
        diags.push(Diagnostic::warn(
            "W1017",
            format!("-fsanitize={note} 已被接受但未插桩：dcc 还没有这几类 UBSan check 的实现"),
            crate::diagnostics::Span::point(&file_name, 1, 1),
        ));
    }

    // IPA-SRA: 跨过程标量替换 (仅 static 函数, 在 IR lower 之前)
    // -O2 及以上默认启用; -fipa-sra / -fno-ipa-sra 显式控制
    if cfg.ipa_sra.should_run() {
        crate::ipa_sra::run_ipa_sra(&mut prog, &cfg.ipa_sra);
    }

    // PGO 集成: 加载 profile 数据, 构建 PGO 集成上下文
    // 为 IPA-SRA / 内联 / 函数布局提供 profile 感知的决策
    let _pgo_ctx = if let Some(pgo_path) = cfg.profile.pgo_use.as_ref() {
        if !(cfg.profile.pgo_inline || cfg.profile.pgo_ipa_sra) {
            None
        } else {
            let pgo_weights = crate::profile::pgo::PgoWeights::from_profraw(
                &crate::profile::pgo::Profraw::read(pgo_path).unwrap_or_default(),
            );
            let profile_weights = crate::profile::weights::ProfileWeights::from_sources(
                &pgo_weights,
                &crate::profile::autofdo::AutoFdoProfile::default(),
                &crate::profile::lbr::LbrProfile::default(),
                &crate::profile::memprof::MemProfData::default(),
            );
            let pgo_cfg = crate::profile::pgo_integration::PgoIntegrationConfig {
                enabled: true,
                opt_level: cfg.opt,
                profile_path: cfg
                    .profile
                    .pgo_use
                    .as_ref()
                    .map(|p| p.display().to_string()),
                inline_hints: cfg.profile.pgo_inline,
                ipa_sra_hints: cfg.profile.pgo_ipa_sra,
                hot_threshold: cfg.profile.pgo_hot_threshold,
                cold_threshold: cfg.profile.pgo_cold_threshold,
            };
            let ctx = crate::profile::pgo_integration::PgoIntegrationContext::from_sources(
                &pgo_weights,
                &profile_weights,
                &pgo_cfg,
            );
            // 应用 hot/cold 标记到函数声明
            crate::profile::pgo_integration::apply_pgo_hotness(&mut prog, &ctx);
            Some(ctx)
        }
    } else {
        None
    };

    // PGO 插桩（AST 层）: -fprofile-generate / -fprofile-values
    // 在每个函数体顶部插入 counter/value sampling 调用。编译时同时
    // 落盘 `<stem>.pgort.c`, 运行后由内置 runtime 写 profraw v2。
    if cfg.profile.pgo_generate.is_some() || cfg.profile.value_sampling {
        let pgo_cfg = profile::pgo::PgoConfig {
            generate: cfg.profile.pgo_generate.is_some(),
            value_sampling: cfg.profile.value_sampling,
            use_file: cfg
                .profile
                .pgo_use
                .as_ref()
                .map(|p| p.display().to_string()),
            out_dir: cfg
                .profile
                .pgo_generate
                .as_ref()
                .map(|p| p.display().to_string()),
        };
        profile::pgo::instrument_program(&mut prog, &pgo_cfg);
        if !cfg.syntax_only {
            let pgo_stem = input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("a")
                .to_string();
            let profraw_dir = cfg
                .profile
                .pgo_generate
                .clone()
                .unwrap_or_else(|| PathBuf::from("."));
            let profraw = profraw_dir.join(format!("{pgo_stem}.profraw"));
            if let Some(parent) = profraw.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            let pgo_rt = crate::profile::pgo::PgoRuntime::generate_c(&prog, &file_name, &profraw);
            let rt_path = PathBuf::from(format!("{pgo_stem}.pgort.c"));
            if let Err(e) = fs::write(&rt_path, pgo_rt) {
                return Err(vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", rt_path.display(), e),
                    crate::diagnostics::Span::point(&rt_path.display().to_string(), 0, 0),
                )]);
            }
        }
    }

    // GCOV: -ftest-coverage (notes) / -fprofile-arcs (arc counters)。
    // 在每个函数的基本块入口插入 `__dcc_gcov_counter_inc(idx)` 调用,
    // 同时落盘 `.gcno` 与运行时 C (`<stem>.gcovrt.c`)。程序运行后由
    // 运行时在 atexit 阶段把真实 counter 写成 `.gcda`, 与 GCC libgcov
    // 行为一致。仅 `-fsyntax-only` 时不产出任何文件。
    if (cfg.profile.gcov || cfg.profile.profile_arcs) && !cfg.syntax_only {
        let gcov_cfg = crate::profile::gcov::GcovConfig {
            emit_notes: cfg.profile.gcov,
            emit_data: cfg.profile.profile_arcs,
            counter_bits: if cfg.profile.profile_arcs { 64 } else { 32 },
            // 内核构建：kbuild 不会把 `<stem>.gcovrt.c` 编进来，内核也不认
            // dcc 的 .gcda 布局。改为 TU 内静态 counter，避免全树链接期
            // 出现 `__dcc_gcov_counter_inc` 未定义引用。
            standalone: cfg.defines.iter().any(|(n, _)| n == "__KERNEL__"),
        };
        let mut gcov_unit =
            crate::profile::gcov::instrument_program(&mut prog, &file_name, &gcov_cfg);
        // 行号表从预处理输出坐标映射回源文件坐标
        remap_gcov_lines(&mut gcov_unit, &line_map);
        let gcov_stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("a")
            .to_string();
        if cfg.profile.gcov {
            let gcno = PathBuf::from(format!("{gcov_stem}.gcno"));
            if let Err(e) = gcov_unit.write_notes(&gcno) {
                return Err(vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", gcno.display(), e),
                    crate::diagnostics::Span::point(&gcno.display().to_string(), 0, 0),
                )]);
            }
        }
        // 运行时 C 始终生成: 没有它 counter 自增调用无法链接
        let gcov_rt = crate::profile::gcov::GcovRuntime::generate_c(&gcov_unit);
        let rt_path = PathBuf::from(format!("{gcov_stem}.gcovrt.c"));
        if let Err(e) = fs::write(&rt_path, gcov_rt) {
            return Err(vec![Diagnostic::err(
                "E0101",
                format!("cannot write {}: {}", rt_path.display(), e),
                crate::diagnostics::Span::point(&rt_path.display().to_string(), 0, 0),
            )]);
        }
    }

    // MemProf: -fmemory-profile 时落盘运行时 C (`<stem>.memprofc.c`)。
    // 运行时实现 callstack 采集 + lifetime 配对 + .memprofdata 写出,
    // 供链接到被测程序 (插桩改写 malloc/free 为 __dcc_memprof_*_record)。
    // 仅 -fsyntax-only 时不产出文件。
    if cfg.profile.memprof && !cfg.syntax_only {
        let memprof_stem = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("a")
            .to_string();
        let memprof_rt = crate::profile::memprof::MemProfRuntime::generate_runtime();
        let rt_path = PathBuf::from(format!("{memprof_stem}.memprofc.c"));
        if let Err(e) = fs::write(&rt_path, memprof_rt) {
            return Err(vec![Diagnostic::err(
                "E0101",
                format!("cannot write {}: {}", rt_path.display(), e),
                crate::diagnostics::Span::point(&rt_path.display().to_string(), 0, 0),
            )]);
        }
    }

    // 跨数据源权重下发: 加载 4 个 profile 源 (PGO/AutoFDO/LBR/MemProf),
    // 聚合为 ProfileWeights, 写入每个 FuncDecl 的 is_cold / is_hot 字段,
    // 让 codegen 把 hot 函数放到 .text.hot, cold 函数放到 .text.unlikely.
    // 任意 -fprofile-use / -fauto-profile / -flbr-profile / -fmemory-profile-use
    // 任一被设置才执行; 缺省保持 noop, 不影响默认编译.
    if cfg.profile.any_use() {
        apply_profile_weights(&mut prog, &cfg.profile);
    }

    // dump AST?
    if cfg.dump_ast {
        println!("{:#?}", prog);
        return Ok(());
    }

    // 生成依赖文件 (.d)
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
        let mut dep_out: Box<dyn Write> = if dep_path.to_str() == Some("-") {
            Box::new(io::stdout())
        } else {
            if let Some(parent) = dep_path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = fs::create_dir_all(parent);
                }
            }
            Box::new(fs::File::create(dep_path).map_err(|e| {
                vec![Diagnostic::err(
                    "E0101",
                    format!("cannot write {}: {}", dep_path.display(), e),
                    crate::diagnostics::Span::point(&dep_path.display().to_string(), 0, 0),
                )]
            })?)
        };
        write_dep_file(
            dep_out.as_mut(),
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

    // AST -> typed IR -> validation
    let (mut module, ir_warnings) =
        ir::lower(prog).map_err(|d| remap_enrich(d, &line_map, src, &file_name, input.parent()))?;
    phase("lower");
    // Print IR-lowering warnings (e.g. W1004/W1009/W1010 from implicit
    // function declarations) after remapping spans back to source.
    let ir_warnings = remap_enrich(ir_warnings, &line_map, src, &file_name, input.parent());
    for w in &ir_warnings {
        w.print_with(&dcfg);
    }
    diags.extend(ir_warnings);
    ir::validate(&module)
        .map_err(|d| remap_enrich(d, &line_map, src, &file_name, input.parent()))?;
    // Compute target info for optimizer (VNNI vectorization etc.)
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
        // 非 x86_64 后端只有栈变量模型：分配器给出 `Reg` 家会被
        // `check_program_homes` 判成 E1130（实测 `--target aarch64 -O2` 对任何
        // 拿到家的函数都编不过），所以这里按后端能力面传。
        matches!(
            crate::codegen::shared::homes::home_support(cfg.target.arch),
            crate::codegen::shared::homes::HomeSupport::StackAndRegister
        ),
        // 注释式 `#pragma omp simd` 只有 x86_64 的汇编器会当注释吞掉（见
        // `loop_opt::parallelize_block`）。
        cfg.target.arch == crate::cli::Arch::X86_64,
    );
    phase("opt-passes");
    // sanitizer 插桩（AST 层）：必须排在 AST/SSA 优化**之后**。
    //
    // 这是 GCC/Clang 的 sancov_pass 位置（LLVM 把它放在管线末尾）。理由不是「性能」而是
    // 正确性：插桩会往每个块入口/每个比较里塞 `__sanitizer_cov_trace_pc()` /
    // `__sanitizer_cov_trace_cmpN()` 调用，而 dcc 的常量求值器（`const_eval` 的语句表达式
    // 解释器、`fold_const_return_calls` 的桩识别）遇到调用即判「非常量」。插桩若排在优化
    // 之前，两个后果实测都会出现：
    //   * `include/linux/bitfield.h` 的 `field_mask()/field_multiplier()` 体里多出一条
    //     guard 调用 ⇒ `if (__builtin_constant_p(v) && (v & ~field_mask(f)))` 折不成常量
    //     ⇒ 死支里的 `__field_overflow()` 真发进 `.text`（gpio-ws16c48.o 等 6 个对象
    //     `U __field_overflow`）；
    //   * `static inline bool f(void) { return false; }` 的体变成「guard + return」⇒
    //     `fold_const_return_calls` 不再认它是常量桩 ⇒ `f() ? &a : &b` 两条臂都发引用
    //     （fs/erofs/inode.o 的 `U erofs_ishare_fops`）。
    // 挪到优化之后还有一项与 clang 一致的好处：被内联展开的代码此时已经在调用方体里，
    // 覆盖回调会按最终形态注入，而不是随内联复制/丢失。
    if cfg.sanitizers.any() {
        sanitizer::instrument_program(
            module.source_mut(),
            cfg.sanitizers,
            cfg.target.arch,
            &line_map,
        );
        phase("sanitize");
    }
    if cfg.opt > 0 || cfg.sanitizers.any() {
        ir::resync(&mut module)
            .map_err(|d| remap_enrich(d, &line_map, src, &file_name, input.parent()))?;
        phase("opt-resync");
        ir::validate(&module)
            .map_err(|d| remap_enrich(d, &line_map, src, &file_name, input.parent()))?;
        phase("opt-validate");
    }
    phase("optimize");

    let mut asm_diags = codegen::validate_inline_asm_constraints(&module);
    if !asm_diags.is_empty() {
        remap_diags(&mut asm_diags, &line_map);
        enrich_diags(&mut asm_diags, src, &file_name, input.parent());
        let asm_has_err = asm_diags.iter().any(|d| matches!(d.sev, Severity::Error));
        if asm_has_err {
            return Err(asm_diags);
        }
        for d in &asm_diags {
            if matches!(d.sev, Severity::Warning) {
                d.print_with(&dcfg);
            }
        }
        diags.extend(asm_diags);
    }

    if cfg.syntax_only {
        return Ok(());
    }

    // codegen
    let mut target = Target::resolve(&cfg.target);
    target.apply_codegen_options(cfg.red_zone, cfg.frame_pointer, cfg.sse);
    // `-mregparm=N`：显式值覆盖 target 默认（code16 默认 3，其余 0）。
    if let Some(n) = cfg.mregparm {
        target.regparm = n;
    }
    if target.code16 {
        // code16 没有 red zone，也不使用 SSE；CLI 的通用默认值不能覆盖这条。
        target.red_zone = false;
        target.sse = false;
    }
    // CPU 指令集特性: 应用 CLI 显式覆盖 (在 CPUID 动态检测基础上)
    target.apply_cpu_feature_overrides(&cfg.cpu_feature_overrides);
    // -march/-mcpu: 应用微架构特性组合
    if let Some(ref arch_name) = cfg.march {
        target.apply_march(arch_name);
    }
    if let Some(ref cpu_name) = cfg.mcpu {
        target.apply_march(cpu_name);
    }
    if let Some(ref tune_name) = cfg.mtune {
        target.mtune = Some(tune_name.clone());
    }
    // ARM instruction mode (-mthumb/-marm)
    target.arm_instruction_mode = cfg.arm_instruction_mode;
    // Float ABI mode (-mfloat-abi=)
    target.float_abi = cfg.float_abi;
    if cfg.verbose && cfg.target.arch == crate::cli::Arch::X86_64 {
        let feats = target.cpu_features.to_feature_strings();
        if !feats.is_empty() {
            eprintln!("dcc: cpu features: {}", feats.join(", "));
        }
    }
    target.kernel_code_model = cfg.kernel_code_model;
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
    // -fno-strict-aliasing: 关闭标量记录字段存储转发中的跨类型不别名推断。
    target.strict_aliasing = cfg.strict_aliasing;
    // -fno-strict-overflow: 优化器当前不假设有符号溢出为 UB, 常量折叠
    // 使用 wrapping 算术. 标志存储于 target 供未来优化 pass 参考.
    target.strict_overflow = cfg.strict_overflow;
    // -ffast-math: 激进浮点优化
    target.fast_math = cfg.fast_math;
    // -ffp-contract=: FP 收缩模式
    target.fp_contract_mode = cfg.fp_contract_mode;
    // -falign-loops/-falign-jumps: 代码段对齐
    target.align_loops = cfg.align_loops;
    target.align_jumps = cfg.align_jumps;
    target.align_functions = cfg.align_functions;
    target.short_wchar = cfg.short_wchar;
    // -fno-common: codegen 已将未初始化全局变量直接放入 .bss (而非
    // COMMON 段). 链接器 resolve.rs 处理跨 TU tentative definition 合并.
    target.no_common = cfg.no_common;
    if !target.sse {
        // 精确检测 IR 中是否真的使用浮点类型/字面量, 避免把含
        // double_xxx 标识符(如内核 double_rq_lock)的 Debug 串误判为浮点
        // 找到第一个使用浮点的函数或全局, 用其精确 span 报错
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
            // 将 span 从预处理文本行号映射回源文件
            remap_span(&mut span, &line_map);
            // 内核 FPU 子系统显式使用 float/double, 即使 -mno-sse 也应允许编译
            // 降级为警告而非硬错误, 让后端处理代码生成
            let mut w = vec![Diagnostic::warn(
                "W0300",
                "floating-point code with -mno-sse; x87 may be used for FP operations",
                span,
            )];
            enrich_diags(&mut w, src, &file_name, input.parent());
            for d in &w {
                d.print_with(&dcfg);
            }
            diags.extend(w);
            // 不阻断编译, 继续后续流程
        }
    }

    let lto_enabled = cfg.lto_enabled || lto::is_lto_enabled(&cfg.raw_args);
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
        offload: offload_section.as_ref(),
        line_map: &line_map,
        verbose: cfg.verbose,
    };

    let mut emit_lap = Instant::now();
    let (emitted, codegen_notes) = codegen::emit(&module, &target, opts)?;
    crate::debug::dbg_lap("driver-codegen-emit", &mut emit_lap);
    phase("codegen");
    // codegen 阶段的非致命诊断（家能力面警告是它的第一个使用者）：
    // 与 parse 阶段同一策略 —— 无错误时立即输出，否则 warning-only 场景会整个
    // 丢失（旧形状是后端的警告只参与「是否致命」的判定就被丢掉）。
    if !codegen_notes.is_empty() {
        let dcfg = diag_cfg(&cfg);
        for d in &codegen_notes {
            if matches!(d.sev, Severity::Warning) {
                d.print_with(&dcfg);
            }
        }
    }
    let out = write_emit_output(&cfg.output, &emitted, cfg.emit_asm, &cfg)?;

    // 自举回归对比: -c/--bootstrap-compare=<ref.o> 模式.
    // 编译结束后, 把当前 .o 与 ref.o 做三层对比 (byte / struct /
    // semantic). 仅做诊断打印, 不阻塞编译, 与 GCC -fcompare-debug 行为一致.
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

    // 增量编译: 编译成功后更新缓存条目
    if let Some(entry_path) = incr_entry_path {
        incr_cache.update(&cfg, input, &entry_path);
    }

    // 每 TU 一条 pass 迭代记账告警（`DCC_PASS_COUNT=1` 才打印）。
    crate::pass_metrics::report_tu();

    Ok(())
}

/// 当前 cgroup/系统可见的可用内存（kB），读不到时返回 `None`。
///
/// 优先级：
/// 1. `/proc/meminfo` 的 `MemAvailable`（Linux 的跨进程可用估算）；
/// 2. cgroup v2 `memory.max - memory.current`（容器里 `/proc/meminfo` 常报宿主
///    全量，必须再与配额取小）；
/// 3. cgroup v1 `memory.limit_in_bytes - memory.usage_in_bytes`。
///
/// 只用于并行度估算：读失败就退回 CPU 核数，不让调度逻辑改变编译结果。
fn available_memory_kb() -> Option<u64> {
    fn read_u64(path: &str) -> Option<u64> {
        let text = fs::read_to_string(path).ok()?;
        let t = text.trim();
        if t == "max" {
            return None;
        }
        t.parse::<u64>().ok()
    }

    let mut best: Option<u64> = None;

    if let Ok(info) = fs::read_to_string("/proc/meminfo") {
        for line in info.lines() {
            if let Some(rest) = line.strip_prefix("MemAvailable:") {
                if let Some(kb) = rest.split_whitespace().next().and_then(|v| v.parse().ok()) {
                    best = Some(kb);
                }
                break;
            }
        }
    }

    let cg_v2 =
        match (read_u64("/sys/fs/cgroup/memory.max"), read_u64("/sys/fs/cgroup/memory.current")) {
            (Some(max), Some(cur)) => Some(max.saturating_sub(cur) / 1024),
            _ => None,
        };
    let cg_v1 = match (
        read_u64("/sys/fs/cgroup/memory/memory.limit_in_bytes"),
        read_u64("/sys/fs/cgroup/memory/memory.usage_in_bytes"),
    ) {
        // v1 的「无限制」是一个巨大的哨兵值，交给调用方按普通大数处理即可。
        (Some(max), Some(cur)) => Some(max.saturating_sub(cur) / 1024),
        _ => None,
    };

    for extra in [cg_v2, cg_v1].into_iter().flatten() {
        best = Some(best.map_or(extra, |b| b.min(extra)));
    }
    best
}

/// 纯函数：把 CPU 核数按「可用内存 / 每 worker 估算 RSS」压到安全范围。
///
/// `per_job_mb == 0` 表示显式关闭内存限制（只受 CPU 与文件数约束）。
/// 至少保留 1 个 worker：内存不足时串行编译仍应继续，而不是退化成 0。
fn cap_degree_by_memory(
    cpu: usize,
    available_kb: Option<u64>,
    per_job_mb: u64,
    headroom_pct: u64,
) -> usize {
    let cpu = cpu.max(1);
    if per_job_mb == 0 {
        return cpu;
    }
    let Some(kb) = available_kb else {
        return cpu;
    };
    let usable_mb = (kb / 1024).saturating_mul(headroom_pct.min(100)) / 100;
    let by_mem = (usable_mb / per_job_mb) as usize;
    cpu.min(by_mem).max(1)
}

/// 多文件并行编译的有效 worker 数。
///
/// 默认取 CPU 核数，再按内存预算压：
/// * `DCC_JOBS_RSS_MB`：每个并发 TU 的峰值 RSS 估算（MB，默认 **512**；
///   `0` 关闭内存限制）。单个 `sqlite3.c -O0` 实测约 400 MB，内核 TU 可达 2 GB；
///   构建脚本应按最大 TU 调高。
/// * `DCC_JOBS_MEM_PCT`：可用内存的使用上限百分比（默认 **80**）。
/// * `DCC_JOBS_TRACE=1`：打印压后的 worker 数与依据。
///
/// 显式 `-jN` 仍会被内存上限压住——这正是「按 RSS 限制 -j」的含义；需要完全
/// 交给外层调度时设 `DCC_JOBS_RSS_MB=0`（例如 `make -j` 已经按机器内存排程）。
fn parallel_degree(requested: Option<usize>, n: usize) -> usize {
    let cpu = requested.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(4)
    });
    let per_job_mb = std::env::var("DCC_JOBS_RSS_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(512);
    let pct = std::env::var("DCC_JOBS_MEM_PCT")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(80);
    let avail = available_memory_kb();
    let degree = cap_degree_by_memory(cpu, avail, per_job_mb, pct)
        .min(n)
        .max(1);
    if std::env::var_os("DCC_JOBS_TRACE").is_some() {
        eprintln!(
            "dcc: jobs: requested={:?} cpu={} available={}MB per_job={}MB pct={}% -> {} worker(s) for {} file(s)",
            requested,
            cpu,
            avail.map(|kb| kb / 1024).unwrap_or(0),
            per_job_mb,
            pct,
            degree,
            n
        );
    }
    degree
}

/// Multi-file parallel compilation: compile each input file independently.
///
/// Uses `std::thread::scope` (consistent with existing function-level
/// parallel codegen in `codegen/x86_64.rs`). Worker count is controlled
/// by `-j`/`--jobs`; defaults to `available_parallelism()`, then capped by
/// the memory budget (see [`parallel_degree`]).
///
/// Each worker derives per-file output/dep names from the input stem,
/// clones the `Config`, and calls `run()` for the single file.
fn compile_multiple_files(cfg: &Config) -> Result<(), Vec<Diagnostic>> {
    let n = cfg.inputs.len();
    // `-E` / `-M`/`-MM` 把结果写进**同一个流**：多文件时 CLI 已禁止 `-o`，因此
    // `-E` 恒走 stdout；`-M` 无 `-MF` 也走 stdout，有 `-MF` 则多个 worker 共写
    // 一个文件。这与 `-c`/`-S` 的「每文件一份独立产物」不同 —— 并行 worker 的
    // 写出顺序由完成顺序决定，实测同一条 `dcc -E a.c b.c` 连跑会得到两种字节，
    // `-M` 的两行也会换位。GCC 这两档同样逐文件串行，且它们的单文件开销只有
    // 预处理，串行的代价可以忽略。`-fsyntax-only` 不走这条路（诊断先收集后统一
    // 打印），`-MD`/`-MMD` 的 `.d` 也是每文件独立，二者仍可并行。
    let shared_stream_output = cfg.preprocess_only || cfg.dep_no_compile;
    let force_single = cfg.jobs == Some(1) || shared_stream_output;
    let degree = if force_single { 1 } else { parallel_degree(cfg.jobs, n) };

    if cfg.verbose {
        eprintln!("dcc: compiling {} files with {} worker(s)", n, degree);
    }

    // Sequential fallback for -j1 or single effective worker
    if degree <= 1 {
        let mut all_diags: Vec<Diagnostic> = Vec::new();
        for input in &cfg.inputs {
            let mut c = cfg.clone();
            c.inputs = vec![input.clone()];
            let stem = input
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if cfg.emit_asm {
                c.output = PathBuf::from(format!("{}.s", stem));
            } else if cfg.relocatable {
                c.output = PathBuf::from(format!("{}.o", stem));
            }
            // Per-file dep file (only for -MD/-MMD, not -M/-MM)
            if cfg.gen_dep && !cfg.dep_no_compile {
                c.dep_file = Some(PathBuf::from(format!("{}.d", stem)));
                c.dep_target = Some(c.output.display().to_string());
            }
            if let Err(diags) = run(c) {
                all_diags.extend(diags);
            }
        }
        if all_diags.is_empty() {
            return Ok(());
        } else {
            return Err(all_diags);
        }
    }

    // Parallel compilation using std::thread::scope.
    // Explicit 64 MiB stacks: workers run the full pipeline (including
    // codegen/emit) on behalf of each file; the default 2 MiB spawned-thread
    // stack overflows on deeply nested debug emit/parse frames, and spawned
    // threads do not inherit the shell ulimit -s.
    let next_job = std::sync::atomic::AtomicUsize::new(0);
    let slots = std::sync::Mutex::new(vec![None; n]);
    std::thread::scope(|scope| {
        for _ in 0..degree {
            std::thread::Builder::new()
                .stack_size(64 * 1024 * 1024)
                .spawn_scoped(scope, || loop {
                    let idx = next_job.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if idx >= n {
                        break;
                    }
                    let input = &cfg.inputs[idx];
                    let mut c = cfg.clone();
                    c.inputs = vec![input.clone()];

                    let stem = input
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    if cfg.emit_asm {
                        c.output = PathBuf::from(format!("{}.s", stem));
                    } else if cfg.relocatable {
                        c.output = PathBuf::from(format!("{}.o", stem));
                    }
                    if cfg.gen_dep && !cfg.dep_no_compile {
                        c.dep_file = Some(PathBuf::from(format!("{}.d", stem)));
                        c.dep_target = Some(c.output.display().to_string());
                    }

                    let result = run(c);
                    slots.lock().unwrap()[idx] = Some(result);
                })
                .expect("failed to spawn compilation worker thread");
        }
    });

    let results: Vec<Result<(), Vec<Diagnostic>>> = slots
        .into_inner()
        .expect("parallel compilation mutex poisoned")
        .into_iter()
        .map(|r| r.expect("parallel compilation dropped a file"))
        .collect();

    // Collect results in input order; merge all diagnostics
    let mut all_diags: Vec<Diagnostic> = Vec::new();
    for result in results {
        if let Err(diags) = result {
            all_diags.extend(diags);
        }
    }
    if all_diags.is_empty() {
        Ok(())
    } else {
        Err(all_diags)
    }
}

/// 过滤 -MMD 模式下的系统头文件依赖。
fn filter_user_deps(deps: Vec<String>, system_paths: &[std::path::PathBuf]) -> Vec<String> {
    deps.into_iter()
        .filter(|dep| {
            let path = std::path::Path::new(dep);
            !system_paths.iter().any(|sys| path.starts_with(sys))
                && !dep.starts_with("/usr/include")
                && !dep.starts_with("/usr/lib/gcc")
        })
        .collect()
}

/// 转义依赖文件路径中的 Make 特殊字符 (空格, `#`, `:` 等).
/// GCC 对这些字符用 `\` 前缀转义, 使 Make 能正确解析.
fn escape_dep_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for ch in path.chars() {
        match ch {
            ' ' | '\t' | '#' | ':' => {
                out.push('\\');
                out.push(ch);
            },
            _ => out.push(ch),
        }
    }
    out
}

/// -MQ 目标名转义: 将 `$` 转义为 `$$`, 防止 Make 将其解释为变量引用.
/// GCC 的 -MQ 对目标名中的 `$`, `:`, ` ` 等 Make 特殊字符进行转义.
fn quote_make_target(target: &str) -> String {
    let mut out = String::with_capacity(target.len() + 8);
    for ch in target.chars() {
        match ch {
            '$' => out.push_str("$$"),
            ' ' | '\t' | '#' | ':' => {
                out.push('\\');
                out.push(ch);
            },
            _ => out.push(ch),
        }
    }
    out
}

/// 写 GCC 兼容的 .d 依赖文件.
///
/// 格式:
/// ```text
/// target: source \
///   dep1 \
///   dep2 \
///   dep3
/// ```
///
/// - 用 `\` 行续符连接所有依赖, 使 Make 将其视为单条规则
/// - 行宽超过 72 字符时折行 (与 GCC 行为一致)
/// - 路径中特殊字符 (` `, `#`, `:`) 用 `\` 转义
/// - `-MP` 时为每个头文件生成 phony 目标
fn write_dep_file(
    out: &mut dyn Write,
    target: &str,
    source: &str,
    deps: &[String],
    phony: bool,
) -> io::Result<()> {
    let esc_source = escape_dep_path(source);

    // GCC 格式: 每个依赖独占一行, 用 `\` 续行符连接, 最后一个无续行符
    // ```
    // target: source \
    //   dep1 \
    //   dep2 \
    //   dep3
    // ```
    // 源文件是 `-` (stdin) 时不包含它, 避免 fixdep 尝试打开无效路径
    let include_source = source != "-";
    if deps.is_empty() {
        if include_source {
            writeln!(out, "{}: {}", target, esc_source)?;
        } else {
            writeln!(out, "{}:", target)?;
        }
    } else {
        // 第一行: target: source \ 或 target: \
        if include_source {
            writeln!(out, "{}: {} \\", target, esc_source)?;
        } else {
            writeln!(out, "{}: \\", target)?;
        }
        // 中间依赖:  dep \
        for dep in &deps[..deps.len() - 1] {
            let esc_dep = escape_dep_path(dep);
            writeln!(out, "  {} \\", esc_dep)?;
        }
        // 最后一个依赖 (无续行符)
        let esc_dep = escape_dep_path(&deps[deps.len() - 1]);
        writeln!(out, "  {}", esc_dep)?;
    }

    // -MP: 为每个依赖生成空 phony 目标 (防止删除头文件后 make 报错)
    if phony {
        for dep in deps {
            let esc_dep = escape_dep_path(dep);
            writeln!(out)?;
            writeln!(out, "{}:", esc_dep)?;
        }
    }
    Ok(())
}

/// 把 `PreprocessOutput::line_map`（预处理输出行 → 源文件/源行）转成 cpp 风格的
/// `# <line> "<file>"` 行标记，插到交给 `as` 的文本里。
///
/// 为什么必须插：`as --gdwarf-N` 用**输入流的物理行号**填 `.debug_line`，而 dcc 的
/// 预处理输出是把 `-include`/`#include` 内容顺次展开后的单一流（还按源行补了空行
/// 占位）。没有行标记时，内核 `.S` 的调试行号会整体偏移（`copy.S` 的 19 行被记成
/// 366 行），且临时文件路径 `/tmp/dcc-asm-<pid>.s` 会进 `.debug_str` /
/// `.debug_line_str` —— 既错又不可复现（带 PID）。gcc 的 cpp 在每个文件切换 /
/// 行号跳变处发 `# <line> "<file>"`，`as` 据此重置 (file, line)，产物才能与
/// `gcc -m16 -c` 逐字节相同。
fn insert_linemarkers(text: &str, line_map: &[crate::preproc::LineSpan]) -> String {
    if line_map.is_empty() {
        return text.to_string();
    }
    let max_out = line_map
        .iter()
        .map(|s| s.out_start as usize + s.count as usize)
        .max()
        .unwrap_or(0);
    let total_lines = text.lines().count();
    let mut per_line: Vec<Option<(&str, u32)>> = vec![None; max_out.max(total_lines) + 2];
    for span in line_map {
        if span.count == 0 {
            continue; // preserve_lines: 该段没有实际输出行
        }
        for i in 0..span.count {
            let out_idx = span.out_start as usize + i as usize;
            if out_idx < per_line.len() {
                per_line[out_idx] = Some((span.file.as_str(), span.src_start + i));
            }
        }
    }

    let mut out = String::with_capacity(text.len() + line_map.len() * 48);
    let mut cur: Option<(&str, u32)> = None;
    for (idx, line) in text.lines().enumerate() {
        let out_no = idx + 1;
        if let Some((file, src)) = per_line.get(out_no).copied().flatten() {
            // 只在“文件变了”或“行号不连续”时发标记（cpp 同构）。
            let need_marker = match cur {
                Some((cur_file, cur_src)) => cur_file != file || src != cur_src + 1,
                None => true,
            };
            if need_marker {
                let escaped = file.replace('\\', "\\\\").replace('"', "\\\"");
                out.push_str(&format!("# {} \"{}\"\n", src, escaped));
            }
            cur = Some((file, src));
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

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
/// (D1、Step 2；结论见 `docs/cpp_native_gcc_ledger_local.md` 的 D1)。
///
/// 现在的分工:
/// - 宿主 cc 调用、临时 `.c` 落地、`E0504`/`E0503`/`E0202` 那套代码整体删除,
///   仓库里不再存在"C++ 产物由宿主 cc 生成"的代码路径;
/// - `cpp::legacy` 保留**纯文本**入口 `lower_to_c`, 只服务
///   `tests/common/harness/cpp_frontend.rs` 的 native/legacy 实体对照测试 ——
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
        // 机器码，必须在链接期重新 codegen（尚未实现，见 docs/roadmap.md）。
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
                 先跑 scripts/build_msan_runtime.sh 或设 DCC_MSAN_RUNTIME"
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
/// 路径会 ENOENT (见 docs/dcc-sqlite-build-verify-report.md :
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_dep_path_no_special() {
        assert_eq!(escape_dep_path("/usr/include/stdio.h"), "/usr/include/stdio.h");
    }

    #[test]
    fn escape_dep_path_with_space() {
        assert_eq!(escape_dep_path("/my path/file.h"), "/my\\ path/file.h");
    }

    #[test]
    fn escape_dep_path_with_hash() {
        assert_eq!(escape_dep_path("/a#b.h"), "/a\\#b.h");
    }

    #[test]
    fn escape_dep_path_with_colon() {
        assert_eq!(escape_dep_path("/a:b.h"), "/a\\:b.h");
    }

    #[test]
    fn write_dep_file_basic_format() {
        let mut buf = Vec::new();
        write_dep_file(
            &mut buf,
            "foo.o",
            "foo.c",
            &["bar.h".to_string(), "baz.h".to_string()],
            false,
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        // 第一行包含 target: source
        assert!(out.starts_with("foo.o: foo.c"));
        // 包含依赖
        assert!(out.contains("bar.h"));
        assert!(out.contains("baz.h"));
        // 使用 \ 续行符
        assert!(out.contains("\\\n"));
    }

    #[test]
    fn write_dep_file_phony_targets() {
        let mut buf = Vec::new();
        write_dep_file(&mut buf, "foo.o", "foo.c", &["bar.h".to_string()], true).unwrap();
        let out = String::from_utf8(buf).unwrap();
        // -MP: 每个依赖应有空 phony 目标
        assert!(out.contains("\nbar.h:"));
    }

    #[test]
    fn write_dep_file_line_wrapping() {
        let mut buf = Vec::new();
        // 构造足够长的路径使行宽超过 72
        let long_dep = format!("{}{}", "/long/path/", "x".repeat(60));
        write_dep_file(&mut buf, "foo.o", "foo.c", std::slice::from_ref(&long_dep), false).unwrap();
        let out = String::from_utf8(buf).unwrap();
        // 应包含续行符
        assert!(out.contains("\\\n"));
    }

    #[test]
    fn write_dep_file_make_parseable() {
        // 验证输出可被 Make 正确解析: 所有依赖在同一规则中
        let mut buf = Vec::new();
        write_dep_file(
            &mut buf,
            "out.o",
            "src.c",
            &[
                "inc/a.h".to_string(),
                "inc/b.h".to_string(),
                "inc/c.h".to_string(),
            ],
            false,
        )
        .unwrap();
        let out = String::from_utf8(buf).unwrap();
        // 所有依赖应通过 \ 连接, 不应出现裸新行分隔依赖
        let lines: Vec<&str> = out.lines().collect();
        // 除最后一行外, 每行应以 \ 结尾
        for line in &lines[..lines.len().saturating_sub(1)] {
            assert!(line.ends_with('\\'), "non-final line should end with \\: {line:?}");
        }
    }

    #[test]
    fn quote_make_target_dollar_sign() {
        // -MQ: $ 应转义为 $$
        assert_eq!(quote_make_target("foo$bar.o"), "foo$$bar.o");
    }

    #[test]
    fn quote_make_target_no_special() {
        // 无特殊字符时保持不变
        assert_eq!(quote_make_target("foo.o"), "foo.o");
    }

    #[test]
    fn quote_make_target_space_and_colon() {
        // 空格和冒号用 \ 转义
        assert_eq!(quote_make_target("my obj.o"), "my\\ obj.o");
        assert_eq!(quote_make_target("a:b.o"), "a\\:b.o");
    }

    #[test]
    fn quote_make_target_multiple_dollars() {
        // 多个 $ 各自转义
        assert_eq!(quote_make_target("$a$b$"), "$$a$$b$$");
    }

    #[test]
    fn parallel_degree_is_cpu_when_memory_is_unknown() {
        assert_eq!(cap_degree_by_memory(8, None, 512, 80), 8);
    }

    #[test]
    fn parallel_degree_zero_per_job_disables_memory_cap() {
        assert_eq!(cap_degree_by_memory(8, Some(1), 0, 80), 8);
    }

    #[test]
    fn parallel_degree_caps_by_available_memory() {
        // 4 GiB 可用、80% headroom ⇒ 3276 MiB；每 worker 512 MiB ⇒ 6 个。
        let avail_kb = 4 * 1024 * 1024u64;
        assert_eq!(cap_degree_by_memory(16, Some(avail_kb), 512, 80), 6);
    }

    #[test]
    fn parallel_degree_keeps_cpu_when_memory_is_ample() {
        let avail_kb = 64 * 1024 * 1024u64;
        assert_eq!(cap_degree_by_memory(8, Some(avail_kb), 512, 80), 8);
    }

    #[test]
    fn parallel_degree_never_returns_zero() {
        // 内存连一个 worker 都不够时仍串行编译，而不是 0。
        assert_eq!(cap_degree_by_memory(8, Some(100 * 1024), 512, 80), 1);
        assert_eq!(cap_degree_by_memory(8, Some(4 * 1024 * 1024), 512, 0), 1);
    }

    #[test]
    fn parallel_degree_clamps_headroom_to_100_percent() {
        let avail_kb = 2 * 1024 * 1024u64;
        assert_eq!(cap_degree_by_memory(8, Some(avail_kb), 512, 250), 4);
    }
}
