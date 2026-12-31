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
    // （docs/reference/missing_features.md 的 IFUNC 行）。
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

    // 跨数据源权重下发提前到 IPA-SRA / 内联 / 循环优化之前：profile 给出的
    // is_hot / is_cold 阈值必须对所有后续 pass 可见（PGO 热度阈值传递）。
    // 任意 -fprofile-use / -fauto-profile / -flbr-profile / -fmemory-profile-use
    // 任一被设置才执行; 缺省保持 noop, 不影响默认编译.
    if cfg.profile.any_use() {
        apply_profile_weights(&mut prog, &cfg.profile);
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

    // 跨数据源权重下发: 已在 IPA-SRA 之前统一执行（见上方），让所有优化 pass
    // 看到 is_cold / is_hot；此处不再重复读取 profile 文件。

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
    // MIR 后端（x86_64、-O1 起默认、普通 C 源）自己拥有寄存器分配，
    // `try_emit_function` 会先 `strip_auto_homes`。在该路径上跳过 legacy
    // SSA regalloc 的 plan/deliver，避免为随后被丢弃的家做一次全函数
    // 干涉/分裂分析；`DCC_SSA_REGALLOC=1` 可恢复旧行为做 A/B，
    // `DCC_MIR=0` 或 MIR 不适用的目标/语言仍保留 legacy 家。
    let mir_owns_ra = {
        let low = file_name.to_ascii_lowercase();
        let cpp = low.ends_with(".cpp")
            || low.ends_with(".cc")
            || low.ends_with(".cxx")
            || low.ends_with(".c++")
            || low.ends_with(".hpp");
        // Keep the legacy home allocator when the user/self-tests ask for
        // its diagnostics or A/B switches; normal MIR compilations skip
        // the redundant plan/deliver because try_emit_function strips the
        // homes again.
        let diag_env = std::env::vars_os().any(|(k, _)| {
            let k = k.to_string_lossy();
            // Only these explicit env vars may request legacy home allocator
            // for diagnostics/A-B testing.  All DCC_MIR/DCC_SSA/DCC_REGALLOC
            // /DCC_HOME tuning vars MUST NOT switch the unified path.
            matches!(
                k.as_ref(),
                "DCC_EXT_POOL" | "DCC_OPT_SKIP" | "DCC_MIR_FALLBACK"
            )
        });
        // Architecture-level change: unify SSA for x86_64 by default,
        // eliminating the AST→SSA→AST round-trip. The legacy path remains
        // as a fallback for functions the MIR backend cannot handle.
        let unified = std::env::var("DCC_UNIFIED_SSA").ok();
        let base_ok = cfg.target.arch == crate::cli::Arch::X86_64
            && !cfg.m16
            && !cfg.sanitizers.any()
            && !cpp
            && std::env::var("DCC_SSA_REGALLOC").as_deref() != Ok("1");
        // Default to MIR path for x86_64 at -O2+ (unified SSA)
        // User can override with DCC_UNIFIED_SSA=0 for legacy, or DCC_UNIFIED_SSA=1 to force MIR
        match unified.as_deref() {
            Some("0") => false,
            Some("1") => base_ok,
            // Architecture-level change: default to true for x86_64 when not explicitly opting out
            _ => cfg.target.arch == crate::cli::Arch::X86_64 && base_ok && !diag_env,
        }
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
        ) && !mir_owns_ra,
        // 注释式 `#pragma omp simd` 只有 x86_64 的汇编器会当注释吞掉（见
        // `loop_opt::parallelize_block`）。
        cfg.target.arch == crate::cli::Arch::X86_64,
        mir_owns_ra,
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
