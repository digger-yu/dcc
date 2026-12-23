// 公共 API

/// 兼容旧签名：构造一个最小 DWARF v4/v5 CU。
/// 内部委托给完整 `build_dwarf_full`。
pub fn build_dwarf(source: &str, functions: &[(&str, u64)]) -> DebugSections {
    let funcs: Vec<DwarfFuncInfo> = functions
        .iter()
        .map(|(name, pc)| DwarfFuncInfo {
            name: (*name).to_string(),
            linkage_name: None,
            low_pc: *pc,
            high_pc: *pc + 16,
            decl_line: 1,
            decl_file_idx: 0,
            return_type: DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            params: vec![],
            param_locations: vec![],
            local_vars: vec![],
            lexical_blocks: vec![],
            is_external: true,
            is_inline: false,
            is_declaration: false,
        })
        .collect();
    let cu = CompileUnit {
        source_name: source.to_string(),
        comp_dir: None,
        producer: format!("dcc {}", env!("CARGO_PKG_VERSION")),
        language: DW_LANG_C99,
        functions: funcs,
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec![source.to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: functions.iter().map(|(_, pc)| (*pc, *pc + 16)).collect(),
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        source_name: source.to_string(),
        ..Default::default()
    };
    build_dwarf_full(cu.clone(), &opts)
}

/// 指定目标架构的 DWARF 生成（AArch64 / RISC-V 等）
pub fn build_dwarf_arch(source: &str, functions: &[(&str, u64)], arch: ArchKind) -> DebugSections {
    let funcs: Vec<DwarfFuncInfo> = functions
        .iter()
        .map(|(name, pc)| DwarfFuncInfo {
            name: (*name).to_string(),
            linkage_name: None,
            low_pc: *pc,
            high_pc: *pc + 16,
            decl_line: 1,
            decl_file_idx: 0,
            return_type: DwarfType {
                name: "int".to_string(),
                byte_size: 4,
                kind: DwarfTypeKind::Base(TypeEncoding::Signed),
            },
            params: vec![],
            param_locations: vec![],
            local_vars: vec![],
            lexical_blocks: vec![],
            is_external: true,
            is_inline: false,
            is_declaration: false,
        })
        .collect();
    let cu = CompileUnit {
        source_name: source.to_string(),
        comp_dir: None,
        producer: format!("dcc {}", env!("CARGO_PKG_VERSION")),
        language: DW_LANG_C99,
        functions: funcs,
        globals: vec![],
        types: vec![],
        line_entries: vec![],
        line_files: vec![source.to_string()],
        line_dirs: vec![".".to_string()],
        low_pc: 0,
        high_pc: 0,
        func_ranges: functions.iter().map(|(_, pc)| (*pc, *pc + 16)).collect(),
        cfi_rows: vec![],
    };
    let opts = DebugOptions {
        level: 2,
        source_name: source.to_string(),
        arch,
        ..Default::default()
    };
    build_dwarf_full(cu.clone(), &opts)
}

/// `.debug_*` 各子节的**唯一口径**：把输入 CU 的函数表整理成「一条一函数、按地址升序、
/// CU 范围覆盖全部函数」的形状，返回归一化后的副本（下游一律只读这份）。
///
/// 为什么必须在发射之前、在一处做，而不是让各节自己整理：`.debug_info` 的
/// `DW_AT_low_pc`/`DW_AT_high_pc`、`.debug_line` 的地址序列、`.debug_aranges` 的表项、
/// `.debug_frame` 的 FDE 读的是**同一批事实**（函数在 `.text` 里的位置）。此前四个消费者
/// 各自直接扫 `cu.functions`，于是同一个缺陷在四个节里长成四种症状，而在 gdb 那边只
/// 表现为一句 warning。逐条：
///
/// 1. **同一个函数不得有两条 DIE**。IR 里一个函数可以同时存在「原型声明」与「定义」
///    两个条目，而上游 `func_pcs` 是按**名字**取 label 的，两条于是拿到同一个 PC ——
///    发出去就是两个同名同址的 `DW_TAG_subprogram`、行表两行、两个完全重叠的 FDE。
///    重叠 FDE 是 CFI 层的硬错误（`.debug_frame`/`.eh_frame` 不允许同一地址区间两条
///    记录），重复 DIE 则让调试器在两个描述之间猜。合并规则：区间取并，非空的
///    局部表 / 形参位置表 / 词法块表取「有内容的那一侧」，`decl_line` 取第一个非零值。
/// 2. **地址必须单调递增**。`cu.functions` 是源码序，`.text` 里是链接序，两者不同序；
///    而行号程序的状态机只能用「相对上一步的 advance」表达，倒退无法编码，DWARF
///    也要求序列内地址递增；gdb 对行表做二分查找，乱序的表它查不到。
/// 3. **CU 自身的范围必须是 min/max，不是首尾**。原来取 `functions.first()/last()`
///    （= 源码序首尾），实测产物里 CU 范围是 `[0x401190, +0xad)`，而真正最靠前的函数
///    `f` 在 `0x401110` —— 整个落在 CU 范围之外，这正是 gdb 那句
///    `Internal error: pc 0x401110 in read in CU, but not in symtab.` 的字面意思。
///
/// 没有函数时（只有 `func_ranges` 或只有行表的输入）一律**不改** `low_pc`/`high_pc`/
/// `func_ranges`：这三个字段是输入的一部分，不能因为本函数「看起来该管它们」就被清空。
pub fn normalize_cu(cu: CompileUnit) -> CompileUnit {
    // 就地取走而不是 `cu.clone()`：`cu.types` 是逐声明展开的完整类型树（`sqlite3.c`
    // 实测 287MB），整体克隆等于把它再来一份。归一化本来就要独占这份数据，按值传入后
    // 直接搬移即可，产物逐字节不变。
    let mut out = cu; // 下面只改 `functions`/`low_pc`/`high_pc`/`func_ranges`

    // 1) 同名合并（保持首次出现的顺序，排序留给下一步）
    let funcs = std::mem::take(&mut out.functions);
    let mut merged: Vec<DwarfFuncInfo> = Vec::with_capacity(funcs.len());
    for mut f in funcs {
        if let Some(prev) = merged.iter_mut().find(|p| p.name == f.name) {
            prev.low_pc = prev.low_pc.min(f.low_pc);
            prev.high_pc = prev.high_pc.max(f.high_pc);
            if prev.decl_line == 0 {
                prev.decl_line = f.decl_line;
            }
            if prev.linkage_name.is_none() {
                prev.linkage_name = f.linkage_name.take();
            }
            if prev.local_vars.is_empty() {
                prev.local_vars = std::mem::take(&mut f.local_vars);
            }
            if prev.param_locations.is_empty() {
                prev.param_locations = std::mem::take(&mut f.param_locations);
            }
            if prev.lexical_blocks.is_empty() {
                prev.lexical_blocks = std::mem::take(&mut f.lexical_blocks);
            }
            if prev.params.is_empty() {
                prev.params = std::mem::take(&mut f.params);
            }
            prev.is_external |= f.is_external;
        } else {
            merged.push(f);
        }
    }

    // 2) 按起始 PC 升序；同 PC（不该发生，但输入错了也不得让行表倒退）再按名字定序
    merged.sort_by(|a, b| a.low_pc.cmp(&b.low_pc).then_with(|| a.name.cmp(&b.name)));

    // 3) CU 范围 = 所有函数区间的 min/max
    if let Some(lo) = merged.iter().map(|f| f.low_pc).min() {
        out.low_pc = lo;
        out.high_pc = merged.iter().map(|f| f.high_pc).max().unwrap_or(lo);
        out.func_ranges = merged.iter().map(|f| (f.low_pc, f.high_pc)).collect();
    }
    out.functions = merged;
    out
}

/// 诊断用内存打点：`DCC_DBG_MEM=1` 时在 stderr 打印当前 RSS。
///
/// 调试信息这一段的峰值内存对大文件极敏感（`sqlite3.c -O0 -g` 曾经 >6.5GB 被 OOM），
/// 而它由好几步拼起来，光看总峰值分不清是哪一步。只在环境变量存在时读一次
/// `/proc/self/statm`，不参与任何判据、不进产物字节。
pub(crate) fn dbg_mem(tag: &str) {
    if std::env::var_os("DCC_DBG_MEM").is_none() {
        return;
    }
    let kb = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|p| p.parse::<u64>().ok())
        })
        .map(|pages| pages * 4)
        .unwrap_or(0);
    eprintln!("DBGMEM {tag}: {} MB", kb / 1024);
}

/// 阶段级打点：`DCC_DBG_MEM=1` 时打印「阶段名 + 自入口开始的墙钟 + RSS」。
///
/// 只解决一个具体问题：内核 TU 的峰值内存/耗时到底落在预处理、解析、插桩、
/// 优化还是发码——只看总峰值分不出责任段。不参与任何判据、不进产物字节。
pub(crate) fn dbg_phase(tag: &str, t0: std::time::Instant) {
    if std::env::var_os("DCC_DBG_MEM").is_none() {
        return;
    }
    let kb = crate::debug::dbg_rss_kb();
    eprintln!("DBGPHASE {tag}: t={:.3}s rss={} MB", t0.elapsed().as_secs_f64(), kb / 1024);
}

/// 当前进程常驻集（kB）。读不到就报 0，不让诊断改变行为。
pub(crate) fn dbg_rss_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .nth(1)
                .and_then(|p| p.parse::<u64>().ok())
        })
        .map(|pages| pages * 4)
        .unwrap_or(0)
}

/// 阶段**内部**分段的墙钟打点：`DCC_DBG_MEM=1` 时打印「距上次 lap 的墙钟 + RSS」，
/// 并把 `t` 重置到当前时刻。
///
/// 与 `dbg_phase` 的分工：`dbg_phase` 是从 TU 入口起的累计时间，只看阶段边界；
/// codegen 内部有 6–7 段，拿累计读数相减既容易串段，也会把上一段耗时混进来
/// （以前只有 `DBGRSS`，所以才出现「codegen 44% 却没有计时台账」）。
/// 不参与任何判据、不进产物字节。
pub(crate) fn dbg_lap(tag: &str, t: &mut std::time::Instant) {
    if std::env::var_os("DCC_DBG_MEM").is_none() {
        return;
    }
    let now = std::time::Instant::now();
    let kb = crate::debug::dbg_rss_kb();
    eprintln!(
        "DBGLAP {tag}: t={:.3}s rss={} MB",
        now.duration_since(*t).as_secs_f64(),
        kb / 1024
    );
    *t = now;
}

/// `DCC_DBG_MEM=1` 时报告「本次真的走了单 TU 内分块并行发射」。
///
/// 存在理由：并行现在是 opt-in（`DCC_PARALLEL=1`），而「这条命令行到底走没走并行」
/// 从产物上看不出来（两条路的 `.text` 已逐字节相同，只有 `.L` 标号命名不同）。
/// 用例需要一条**外部可观测**的信号来防「串行比串行」的假绿，而不是在自己的进程里
/// 改环境变量去问 CLI 解析结果（那既假绿又违反 `env_hygiene_tests`）。
/// 只写 stderr，不参与任何判据、不进产物字节。
pub(crate) fn dbg_parallel_emit(workers: usize, funcs: usize) {
    if std::env::var_os("DCC_DBG_MEM").is_none() {
        return;
    }
    eprintln!("DBGPAR parallel-emit: workers={workers} funcs={funcs}");
}

/// 代码生成内部的粗粒度打点（`DCC_DBG_MEM=1` 或 `DCC_FN_RSS=1` 时打到 stderr）。
///
/// 存在理由：`driver.rs` 的 `DBGPHASE codegen` 只有进入/离开两个点，而
/// `compile_rel` 在 `emit_functions` 之后还有一整串后处理（自定义节搬迁、
/// ifunc 合成、重定位回填）。单靠两个点分不清是哪一段把 RSS 拉上去的。
pub(crate) fn dbg_rss(tag: &str) {
    if std::env::var_os("DCC_DBG_MEM").is_none() && std::env::var_os("DCC_FN_RSS").is_none() {
        return;
    }
    eprintln!("DBGRSS {tag}: rss={} MB", crate::debug::dbg_rss_kb() / 1024);
}

/// per-TU RSS 预算检查。
///
/// 由 `driver.rs` 的 `phase` 闭包**无条件**调用：独立于 `DCC_DBG_MEM`，否则
/// 「要诊断内存就得先打开会改变时序的 mem 打点」就绕不开。关闭态（默认
/// `DCC_MAX_RSS_MB=0`）只多一次 `OnceLock` 读 + 分支。
///
/// * `DCC_MAX_RSS_MB=N`（N>0）：当前 RSS 超过 N MB 时发 `W1018`（含阶段与
///   当前/上限 MB）；
/// * `DCC_MAX_RSS_MB_ABORT=1`：超限时直接失败退出（非 0 退出码）。
///
/// 该环境变量名同时是 `scripts/kernel/perf_baseline.sh` capability probe 的
/// 探测目标（之前基线 RSS 列打印 `SKIP`）。
pub(crate) fn rss_budget_check(tag: &str) {
    static LIMIT_MB: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    static ABORT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let limit = *LIMIT_MB.get_or_init(|| {
        std::env::var("DCC_MAX_RSS_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(0)
    });
    if limit == 0 {
        return;
    }
    let cur_mb = crate::debug::dbg_rss_kb() / 1024;
    if cur_mb <= limit {
        return;
    }
    eprintln!("dcc: warning[W1018]: RSS 预算超限：阶段 {tag}，当前 {cur_mb} MB，上限 {limit} MB");
    let abort = *ABORT.get_or_init(|| {
        std::env::var("DCC_MAX_RSS_MB_ABORT")
            .map(|v| v == "1")
            .unwrap_or(false)
    });
    if abort {
        eprintln!("dcc: error[W1018]: 已设置 DCC_MAX_RSS_MB_ABORT=1，编译中止");
        std::process::exit(1);
    }
}

/// 完整 DWARF v4/v5 + 辅助节生成（主入口）
pub fn build_dwarf_full(cu: CompileUnit, opts: &DebugOptions) -> DebugSections {
    // 四个消费者（info / line / aranges / frame）一律只读归一化后的这一份，见 `normalize_cu`。
    dbg_mem("full:start");
    let cu = &normalize_cu(cu);
    dbg_mem("full:normalized");
    let mut sec = DebugSections::default();

    let mut strs = StringTable::new();
    let mut abb = AbbrevBuilder::default();

    // 1) .debug_str —— 先按已知名字定下顺序（下面的第 2 步会复用同一张表，不会重排）
    sec.str = strl_section(&mut strs, cu, opts);
    dbg_mem("full:str");

    // 2) .debug_abbrev + .debug_info
    let (abbrev, info, relocs, loc, loc_relocs) =
        build_abbrev_and_info(cu, opts, &mut strs, &mut abb);
    dbg_mem("full:info");
    sec.loc = loc;
    sec.loc_relocs = loc_relocs;
    // 节内容必须在这一步**之后**重新取。`StringTable::intern` 是「去重 + 往后追加」，
    // 所以重取只会多出新串、不改动已有串的偏移（逐字节前缀相同）。
    //
    // 为什么这是结构性修法而不是「给上面那个枚举多一行」：`strl_section` 是「哪些串会
    // 出现在 .debug_info 里」的**第二份知道**，它漏一个 DIE 种类，那个种类的 DW_FORM_strp
    // 就指向节外（实测：新接上的 `DW_TAG_variable` 名字让 readelf 报「偏移量过大」，
    // 而编译与链接完全无感）。以后新增任何带名字的 DIE 都不必再动 `strl_section`；
    // 它剩下的作用只是固定已知串的顺序（不固定也不会错，只是字节会漂）。
    sec.str = strs.clone().into_bytes();
    sec.abbrev = abbrev;
    sec.info = info;
    sec.debug_info_relocs = relocs;

    // 3) .debug_line
    let (line, line_relocs) = build_line_program(cu, opts);
    dbg_mem("full:line");
    sec.line = line;
    sec.debug_line_relocs = line_relocs;

    // 4) .debug_aranges
    let (aranges, aranges_relocs) = build_aranges(cu, opts);
    dbg_mem("full:aranges");
    sec.aranges = aranges;
    sec.debug_aranges_relocs = aranges_relocs;

    // 5) .debug_frame
    sec.frame = build_debug_frame(cu, opts);
    dbg_mem("full:frame");

    // 6) -gpubnames: .debug_pubnames + .debug_pubtypes + .debug_names
    if opts.pubnames {
        let (pn, pt) = build_pubnames(cu, opts);
        sec.pubnames = pn;
        sec.pubtypes = pt;
        sec.names = build_debug_names(cu, opts);
    }

    // 7) -g3: .debug_macro
    if opts.level >= 3 {
        sec.macro_ = build_debug_macro(cu, opts);
    }

    // 8) DWARF v5: .debug_str_offsets + .debug_addr + .debug_line_str
    if opts.dwarf_version >= 5 {
        sec.str_offsets = build_str_offsets(cu, opts);
        sec.addr = build_addr(cu, opts);
        sec.line_str = build_line_str(cu, opts);
    }

    // 9) -gsplit-dwarf: dwo + skeleton
    if opts.split_dwarf {
        let split = build_split_dwarf(cu, opts);
        sec.info_dwo = split.info_dwo;
        sec.abbrev_dwo = split.abbrev_dwo;
        sec.str_dwo = split.str_dwo;
        sec.line_dwo = split.line_dwo;
        sec.macro_dwo = split.macro_dwo;
        sec.rnglists_dwo = split.rnglists_dwo;
        sec.loclists_dwo = split.loclists_dwo;
        sec.skeleton = split.skeleton;
        sec.skeleton_type = split.skeleton_type;
    }

    // 10) BTF - 生成完整类型信息
    //
    // `-gmlt` 的语义是「只要行号表，不要类型信息」。BTF 是**另一种类型图**
    // （`build_btf_full` 同样从 module 的 decl 全量重建一遍），所以一并不发。
    // 实测 `init/main.c`：`full:btf` 阶段 2513MB → 8140MB，是当前单 TU 峰值的
    // 主因；而且本内核是 `CONFIG_DEBUG_INFO_NONE=y`，BTF 没有任何消费者
    // （`CONFIG_DEBUG_INFO_BTF` 依赖 `DEBUG_INFO`）。完整的 `-g` 构建照旧发。
    if !opts.line_tables_only {
        sec.btf = build_btf_full(cu);
        dbg_mem("full:btf");

        // 11) .BTF.ext - func_info + line_info (BPF verifier 需要)
        sec.btf_ext = build_btf_ext(cu);
        dbg_mem("full:btf_ext");
    }

    sec
}

// .debug_str + .debug_info + .debug_abbrev

fn strl_section(strs: &mut StringTable, cu: &CompileUnit, opts: &DebugOptions) -> Vec<u8> {
    strs.intern(&cu.source_name);
    if let Some(cd) = &cu.comp_dir {
        strs.intern(cd);
    }
    strs.intern(&opts.producer);
    for f in &cu.functions {
        strs.intern(&f.name);
        if let Some(ln) = &f.linkage_name {
            strs.intern(ln);
        }
        for (pname, _) in &f.params {
            strs.intern(pname);
        }
        intern_type(strs, &f.return_type);
    }
    for g in &cu.globals {
        strs.intern(&g.name);
        if let Some(ln) = &g.linkage_name {
            strs.intern(ln);
        }
        intern_type(strs, &g.ty);
    }
    for t in &cu.types {
        intern_type(strs, t);
    }
    strs.clone().into_bytes()
}

fn intern_type(strs: &mut StringTable, ty: &DwarfType) {
    strs.intern(&ty.name);
    match &ty.kind {
        DwarfTypeKind::Struct { members } | DwarfTypeKind::Union { members } => {
            for m in members {
                strs.intern(&m.name);
                intern_type(strs, &m.ty);
            }
        },
        DwarfTypeKind::Class { members, bases, .. } => {
            for m in members {
                strs.intern(&m.name);
                intern_type(strs, &m.ty);
            }
            for b in bases {
                intern_type(strs, &b.base_type);
            }
        },
        DwarfTypeKind::Array { element, .. } => intern_type(strs, element),
        DwarfTypeKind::Pointer(p)
        | DwarfTypeKind::Const(p)
        | DwarfTypeKind::Volatile(p)
        | DwarfTypeKind::Restrict(p) => intern_type(strs, p),
        DwarfTypeKind::Func { ret, params } => {
            intern_type(strs, ret);
            for p in params {
                intern_type(strs, p);
            }
        },
        DwarfTypeKind::Enum {
            members,
            underlying,
        } => {
            for (n, _) in members {
                strs.intern(n);
            }
            intern_type(strs, underlying);
        },
        DwarfTypeKind::Typedef { alias, target } => {
            strs.intern(alias);
            intern_type(strs, target);
        },
        _ => {},
    }
}

/// Recursively collect a type and all nested types into the ordered list.
fn collect_all_types_from(ty: &DwarfType, out: &mut Vec<DwarfType>) {
    if out.iter().any(|t: &DwarfType| t.name == ty.name) {
        return;
    }
    out.push(ty.clone());
    match &ty.kind {
        DwarfTypeKind::Pointer(inner)
        | DwarfTypeKind::Const(inner)
        | DwarfTypeKind::Volatile(inner)
        | DwarfTypeKind::Restrict(inner) => {
            collect_all_types_from(inner, out);
        },
        DwarfTypeKind::Array { element, .. } => {
            collect_all_types_from(element, out);
        },
        DwarfTypeKind::Struct { members } | DwarfTypeKind::Union { members } => {
            for m in members {
                collect_all_types_from(&m.ty, out);
            }
        },
        DwarfTypeKind::Class { members, bases, .. } => {
            for m in members {
                collect_all_types_from(&m.ty, out);
            }
            for b in bases {
                collect_all_types_from(&b.base_type, out);
            }
        },
        DwarfTypeKind::Enum { underlying, .. } => {
            collect_all_types_from(underlying, out);
        },
        DwarfTypeKind::Func { ret, params } => {
            collect_all_types_from(ret, out);
            for p in params {
                collect_all_types_from(p, out);
            }
        },
        DwarfTypeKind::Typedef { target, .. } => {
            collect_all_types_from(target, out);
        },
        _ => {},
    }
}

/// Collect all types referenced in the CU (from functions, globals, etc.)
/// in dependency order so that base types appear before derived types.
fn collect_all_cu_types(cu: &CompileUnit) -> Vec<DwarfType> {
    let mut types = Vec::new();
    for f in &cu.functions {
        collect_types_ordered(&f.return_type, &mut types);
        for (_, pty) in &f.params {
            collect_types_ordered(pty, &mut types);
        }
        for v in &f.local_vars {
            collect_types_ordered(&v.ty, &mut types);
        }
        for block in &f.lexical_blocks {
            for v in &block.variables {
                collect_types_ordered(&v.ty, &mut types);
            }
        }
    }
    for g in &cu.globals {
        collect_types_ordered(&g.ty, &mut types);
    }
    for t in &cu.types {
        collect_types_ordered(t, &mut types);
    }
    types
}

/// Collect a type and its nested types into the ordered list.
fn collect_types_ordered(ty: &DwarfType, out: &mut Vec<DwarfType>) {
    collect_all_types_from(ty, out);
}

fn build_abbrev_and_info(
    cu: &CompileUnit,
    opts: &DebugOptions,
    strs: &mut StringTable,
    abb: &mut AbbrevBuilder,
) -> (Vec<u8>, Vec<u8>, Vec<(u64, String)>, Vec<u8>, Vec<(u64, String, i64)>) {
    let mut type_offsets: std::collections::HashMap<String, u32> = Default::default();
    let mut relocs: Vec<(u64, String)> = Vec::new();
    // 分段位置（loclist）的累加器与它的重定位表（DWARF4 逐条挂函数符号）。
    let mut loc = Vec::new();
    let mut loc_relocs: Vec<(u64, String, i64)> = Vec::new();
    let dwarf_ver = opts.dwarf_version;

    // info header
    let mut info = Vec::new();
    info.extend_from_slice(&[0u8; 4]); // unit_length 占位
    info.extend_from_slice(&(dwarf_ver as u16).to_le_bytes()); // version
    if dwarf_ver >= 5 {
        // DWARF v5: unit_type(1) + address_size(1) + debug_abbrev_offset(4)
        info.push(DW_UT_compile);
        info.push(opts.arch.address_size());
        info.extend_from_slice(&0u32.to_le_bytes()); // debug_abbrev_offset
    } else {
        // DWARF v4: debug_abbrev_offset(4) + address_size(1)
        info.extend_from_slice(&0u32.to_le_bytes()); // debug_abbrev_offset
        info.push(opts.arch.address_size());
    }

    // CU DIE
    let mut cu_attrs: Vec<(u16, u16)> = Vec::new();
    if dwarf_ver >= 5 {
        // DWARF v5: base attributes must appear first in CU DIE
        cu_attrs.push((DW_AT_str_offsets_base, DW_FORM_sec_offset));
        cu_attrs.push((DW_AT_addr_base, DW_FORM_sec_offset));
    }
    cu_attrs.push((DW_AT_producer, DW_FORM_strp));
    cu_attrs.push((DW_AT_language, DW_FORM_data2));
    cu_attrs.push((DW_AT_name, DW_FORM_strp));
    cu_attrs.push((DW_AT_comp_dir, DW_FORM_strp));
    cu_attrs.push((DW_AT_low_pc, DW_FORM_addr));
    cu_attrs.push((DW_AT_high_pc, DW_FORM_data8)); // constant offset, not address
    cu_attrs.push((DW_AT_stmt_list, DW_FORM_sec_offset));
    let cu_code = abb.get_or_create(DW_TAG_compile_unit, DW_CHILDREN_yes, &cu_attrs);
    write_uleb128(&mut info, cu_code as u64);

    // DWARF v5: base attribute values (placeholder offsets = 0)
    if dwarf_ver >= 5 {
        // str_offsets_base: offset to .debug_str_offsets (0 = not yet populated)
        info.extend_from_slice(&0u32.to_le_bytes());
        // addr_base: offset to .debug_addr (0 = not yet populated)
        info.extend_from_slice(&0u32.to_le_bytes());
    }

    // producer
    write_attr_strp(&mut info, strs.intern(&opts.producer));
    // language
    info.extend_from_slice(&cu.language.to_le_bytes());
    // name
    write_attr_strp(&mut info, strs.intern(&cu.source_name));
    // comp_dir (always write to match abbrev table)
    write_attr_strp(&mut info, strs.intern(cu.comp_dir.as_deref().unwrap_or("")));
    // low_pc (relocated to first function address)
    let cu_low_pc_off = info.len() as u64;
    info.extend_from_slice(&cu.low_pc.to_le_bytes());
    if let Some(first_func) = cu.functions.first() {
        relocs.push((cu_low_pc_off, first_func.name.clone()));
    }
    // high_pc (DWARF 4: can be constant offset)
    let high_pc_val = cu.high_pc.saturating_sub(cu.low_pc);
    info.extend_from_slice(&high_pc_val.to_le_bytes());
    // stmt_list: 占位, .debug_line 偏移 = 0（GDB 接受 0 表示无行号程序）
    info.extend_from_slice(&0u32.to_le_bytes());

    // `-gmlt` / `-gline-tables-only`：只要行号表 + 子程序骨架，**不发任何类型/变量 DIE**。
    //
    // 为什么不能靠「`cu.types` 已经少了」了事：子程序 DIE 的 `DW_AT_type`（返回类型）
    // 与每个形参/局部/词法块变量的类型是**按需**发 DIE 的（`ensure_type_die`，键是
    // 类型名）。内联把整条 `pr_debug()`/`static_branch()` 链搬进来之后，局部变量里
    // 躺着成千上万个内联临时量，而匿名聚合类型的名字是空串 —— 每次查不到就重发一整棵
    // 类型 DIE，于是发出去的量是 O(局部数 × 类型尺寸)。实测 `init/main.c`：
    // `full:info` 阶段 1635MB → 7263MB（全 TU 峰值也从这里来，8 核上是 5 个 TU
    // 同时 OOM 的主因）。gcc 在 `-gmlt` 下一个类型 DIE 都不发，对照着改。
    let line_only = opts.line_tables_only;
    // Pre-collect all types from functions/globals to avoid inline
    // type DIE writes during function attribute encoding.
    let all_types = if line_only {
        Vec::new()
    } else {
        collect_all_cu_types(cu)
    };
    // type DIEs（顶级类型 — written before function/global DIEs）
    for t in &all_types {
        let off = info.len() as u32;
        type_offsets.insert(t.name.clone(), off);
        write_type_die(&mut info, abb, strs, &mut type_offsets, t);
    }

    // function DIEs
    for f in &cu.functions {
        let has_params = !f.params.is_empty();
        let has_local_vars = !f.local_vars.is_empty();
        let has_lexical_blocks = !f.lexical_blocks.is_empty();
        // `-gmlt` 不发子程序子 DIE（形参/局部/词法块），所以 children 位置零。
        let has_children = !line_only && (has_params || has_local_vars || has_lexical_blocks);
        let has_linkage = f.linkage_name.is_some();
        let has_decl_line = f.decl_line > 0;
        // Build attribute list conditionally:
        // - DW_AT_linkage_name only when C++ mangled name exists
        // - DW_AT_decl_file + DW_AT_decl_line always (source location)
        let mut sub_attrs: Vec<(u16, u16)> = vec![(DW_AT_name, DW_FORM_strp)];
        if !line_only {
            sub_attrs.push((DW_AT_type, DW_FORM_ref4));
        }
        sub_attrs.push((DW_AT_external, DW_FORM_flag_present));
        sub_attrs.push((DW_AT_low_pc, DW_FORM_addr));
        sub_attrs.push((DW_AT_high_pc, DW_FORM_data8)); // constant offset, not address
        if has_linkage {
            sub_attrs.insert(1, (DW_AT_linkage_name, DW_FORM_strp));
        }
        if has_decl_line {
            sub_attrs.push((DW_AT_decl_file, DW_FORM_data1));
            sub_attrs.push((DW_AT_decl_line, DW_FORM_data4));
        }
        // DW_AT_frame_base：变量位置用 `DW_OP_fbreg` 时，它的基准就是本属性算出来的值。
        // 缺它 gdb 直接报「Could not find the frame base for "f"」并拒读局部（实测），
        // 所以这不是可选装饰而是 fbreg 能用的前提。选 `DW_OP_call_frame_cfa` 而不是
        // `DW_OP_reg6`：本后端的 `DW_OP_fbreg` 偏移是按 **CFA** 算的（见
        // `cfa_frame_offset`），与有没有 frame pointer 无关。
        // `-gmlt` 下没有 `DW_AT_frame_base`（也没有任何位置描述），所以不发。
        if !line_only {
            sub_attrs.push((DW_AT_frame_base, DW_FORM_exprloc));
        }
        let code = abb.get_or_create(
            DW_TAG_subprogram,
            if has_children { DW_CHILDREN_yes } else { DW_CHILDREN_no },
            &sub_attrs,
        );
        // 返回类型的 DIE 必须先发完（见 `write_type_die` 里同一理由的注释）；下面形参与
        // 局部变量的类型同理，全部在写本 DIE 的字节之前算好偏移。
        // `-gmlt` 下一个类型 DIE 都不发（见上面 `line_only` 的注释），偏移量也就不必算。
        let ret_off = if line_only {
            0
        } else {
            ensure_type_die(&mut info, abb, strs, &mut type_offsets, &f.return_type)
        };
        let param_type_offs: Vec<u32> = if line_only {
            Vec::new()
        } else {
            f.params
                .iter()
                .map(|(_, pty)| ensure_type_die(&mut info, abb, strs, &mut type_offsets, pty))
                .collect()
        };
        let local_var_type_offs: Vec<u32> = if line_only {
            Vec::new()
        } else {
            f.local_vars
                .iter()
                .map(|v| ensure_type_die(&mut info, abb, strs, &mut type_offsets, &v.ty))
                .collect()
        };
        let block_var_type_offs: Vec<Vec<u32>> = if line_only {
            Vec::new()
        } else {
            f.lexical_blocks
                .iter()
                .map(|b| {
                    b.variables
                        .iter()
                        .map(|v| ensure_type_die(&mut info, abb, strs, &mut type_offsets, &v.ty))
                        .collect()
                })
                .collect()
        };
        write_uleb128(&mut info, code as u64);

        // name
        write_attr_strp(&mut info, strs.intern(&f.name));
        // linkage_name (only when present)
        if let Some(ln) = &f.linkage_name {
            write_attr_strp(&mut info, strs.intern(ln));
        }
        // type (return type)
        if !line_only {
            info.extend_from_slice(&ret_off.to_le_bytes());
        }
        // DW_FORM_flag_present: zero-length form, no bytes written
        // low_pc (relocated to function address) / high_pc (size, no reloc)
        let func_low_pc_off = info.len() as u64;
        info.extend_from_slice(&f.low_pc.to_le_bytes());
        relocs.push((func_low_pc_off, f.name.clone()));
        info.extend_from_slice(&(f.high_pc - f.low_pc).to_le_bytes());
        // decl_file + decl_line (source location for GDB backtrace)
        if has_decl_line {
            info.push(f.decl_file_idx as u8 + 1); // 1-based file index
            info.extend_from_slice(&(f.decl_line).to_le_bytes());
        }
        // frame_base 表达式：单个 `DW_OP_call_frame_cfa`（exprloc = ULEB 长度 + 字节）
        if !line_only {
            write_uleb128(&mut info, 1);
            info.push(DW_OP_call_frame_cfa);
        }

        // `-gmlt` 下形参/局部/词法块整段都不发（属性表里也已经没有对应的 form）。
        if !line_only {
            // formal parameters (with DW_AT_location for GDB variable inspection)
            for (idx, (pname, _pty)) in f.params.iter().enumerate() {
                let has_location = f.param_locations.len() > idx;
                let mut param_attrs: Vec<(u16, u16)> =
                    vec![(DW_AT_name, DW_FORM_strp), (DW_AT_type, DW_FORM_ref4)];
                if has_location {
                    param_attrs.push((DW_AT_location, DW_FORM_exprloc));
                }
                let pcode =
                    abb.get_or_create(DW_TAG_formal_parameter, DW_CHILDREN_no, &param_attrs);
                write_uleb128(&mut info, pcode as u64);
                write_attr_strp(&mut info, strs.intern(pname));
                let pty_off = param_type_offs[idx];
                info.extend_from_slice(&pty_off.to_le_bytes());
                if has_location {
                    write_location_expr(&mut info, &f.param_locations[idx]);
                }
            }

            // local variables in function scope (DW_TAG_variable)
            for (var, ty_off) in f.local_vars.iter().zip(&local_var_type_offs) {
                let mut sk = LocSink {
                    bytes: &mut loc,
                    relocs: &mut loc_relocs,
                    fn_name: &f.name,
                    fn_base: f.low_pc,
                    addr_size: opts.arch.address_size(),
                };
                // DWARF5 不带 loclist（见 `LocSink` 的注释）：那时传 `None`，变量退回单 exprloc。
                emit_local_var_die(
                    &mut info,
                    abb,
                    strs,
                    cu,
                    var,
                    *ty_off,
                    if dwarf_ver >= 5 { None } else { Some(&mut sk) },
                );
            }

            // lexical blocks (DW_TAG_lexical_block) with nested variables
            for (bi, block) in f.lexical_blocks.iter().enumerate() {
                let block_has_vars = !block.variables.is_empty();
                let block_attrs: Vec<(u16, u16)> =
                    vec![(DW_AT_low_pc, DW_FORM_addr), (DW_AT_high_pc, DW_FORM_addr)];
                let bcode = abb.get_or_create(
                    DW_TAG_lexical_block,
                    if block_has_vars {
                        DW_CHILDREN_yes
                    } else {
                        DW_CHILDREN_no
                    },
                    &block_attrs,
                );
                write_uleb128(&mut info, bcode as u64);
                info.extend_from_slice(&block.low_pc.to_le_bytes());
                info.extend_from_slice(&(block.high_pc - block.low_pc).to_le_bytes());
                // 类型 DIE 已在 subprogram 之前全部发完（否则它们会变成这个 block 的子 DIE）
                for (var, ty_off) in block.variables.iter().zip(&block_var_type_offs[bi]) {
                    let mut sk = LocSink {
                        bytes: &mut loc,
                        relocs: &mut loc_relocs,
                        fn_name: &f.name,
                        fn_base: f.low_pc,
                        addr_size: opts.arch.address_size(),
                    };
                    emit_local_var_die(
                        &mut info,
                        abb,
                        strs,
                        cu,
                        var,
                        *ty_off,
                        if dwarf_ver >= 5 { None } else { Some(&mut sk) },
                    );
                }
                if block_has_vars {
                    info.push(0); // terminate lexical_block children
                }
            }
        }

        // subprogram 终止
        if has_children {
            info.push(0);
        }
    }

    // globals DIEs（`-gmlt` 不发）
    if !line_only {
        for g in &cu.globals {
            let var_attrs: Vec<(u16, u16)> = vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_linkage_name, DW_FORM_strp),
                (DW_AT_type, DW_FORM_ref4),
                (DW_AT_external, DW_FORM_flag_present),
            ];
            let code = abb.get_or_create(DW_TAG_variable, DW_CHILDREN_no, &var_attrs);
            // 类型 DIE 先发完：本全局 DIE 自己已经在属性字节里插过内层类型了，同一个 CU 深度
            // 上多一个兄弟 DIE 合法，插在属性字节中间则不合法。
            let ty_off = ensure_type_die(&mut info, abb, strs, &mut type_offsets, &g.ty);
            write_uleb128(&mut info, code as u64);
            write_attr_strp(&mut info, strs.intern(&g.name));
            if let Some(ln) = &g.linkage_name {
                write_attr_strp(&mut info, strs.intern(ln));
            }
            info.extend_from_slice(&ty_off.to_le_bytes());
            // DW_FORM_flag_present: zero-length form, no bytes written
        }
    }

    // CU DIE 终止
    info.push(0);

    // 回填 unit_length
    let unit_len = (info.len() - 4) as u32;
    info[0..4].copy_from_slice(&unit_len.to_le_bytes());

    (abb.clone().into_bytes(), info, relocs, loc, loc_relocs)
}

/// 一个函数的 loclist 发射现场（DWARF4 `.debug_loc`）。
///
/// 地址口径：字段里写「相对本函数起点的偏移」，同时挂一条 `(偏移位置, 函数符号, 加数)`
/// 重定位。为什么不像 `DW_AT_low_pc` 那样只靠字段内容当加数：那些位置只问函数**起点**
/// 一个地址，而 loclist 的 begin/end 是函数**中间**的任意 pc，拿「符号值 + 字段」这种
/// 隐式加数会被链接器按 `S(f) + 0` 算回函数起点（实测每个区间都塌到同一个地址）。
///
/// **不做 DWARF5**：`.debug_loclists` 还要一段节头（unit_length / version / address_size /
/// segment_selector_size / offset_entry_count）才能被读，那是另一件事。`dwarf_version>=5`
/// 时调用方传 `None`，变量退回单 `exprloc`（位置仍正确，只是不描述分段区间）。
pub(crate) struct LocSink<'a> {
    pub bytes: &'a mut Vec<u8>,
    pub relocs: &'a mut Vec<(u64, String, i64)>,
    pub fn_name: &'a str,
    pub fn_base: u64,
    pub addr_size: u8,
}

impl<'a> LocSink<'a> {
    /// 把一批区间追写成一段 loclist，返回它在本节里的起始偏移（写进 `DW_AT_location`）。
    /// 一条也没写进去（区间为空或全不可编码）时返 `None`，调用方退回单 `exprloc`。
    fn emit(&mut self, ranges: &[DwarfLocRange]) -> Option<u32> {
        let start = self.bytes.len() as u32;
        let mut wrote = 0usize;
        for r in ranges {
            let mut expr = Vec::new();
            if r.loc.encode_into(&mut expr).is_err() {
                // 编不出表达式的位置不能入表（入了就是给一段 PC 发一个错表达式）：
                // 宁缺勿错，该区间仍由单 `location` 那条路描述。
                continue;
            }
            wrote += 1;
            // begin/end 都是函数内偏移；加数同值，链接后的真值是 S(f) + 偏移。
            let (bo, eo) = (
                r.begin_pc.wrapping_sub(self.fn_base) as i64,
                r.end_pc.wrapping_sub(self.fn_base) as i64,
            );
            let off = self.bytes.len() as u64;
            self.push_addr(bo as u64);
            self.relocs.push((off, self.fn_name.to_string(), bo));
            let off2 = self.bytes.len() as u64;
            self.push_addr(eo as u64);
            self.relocs.push((off2, self.fn_name.to_string(), eo));
            self.bytes
                .extend_from_slice(&(expr.len() as u16).to_le_bytes());
            self.bytes.extend_from_slice(&expr);
        }
        if wrote == 0 {
            return None;
        }
        // 表尾：begin 与 end 都是 0 的一对地址，**不带**后面的 2 字节长度（与 gcc 的
        // `.debug_loc` 逐字节对齐：多发那 2 字节会让 readelf 报
        // "There are 2 unused bytes at the end of section .debug_loc"）。
        self.push_addr(0);
        self.push_addr(0);
        Some(start)
    }

    fn push_addr(&mut self, v: u64) {
        match self.addr_size {
            8 => self.bytes.extend_from_slice(&v.to_le_bytes()),
            4 => self.bytes.extend_from_slice(&(v as u32).to_le_bytes()),
            // 其它地址宽度本 target 不发；写零长度会让整段表错位，所以直接跳过本条。
            _ => {},
        }
    }
}

fn write_attr_strp(info: &mut Vec<u8>, off: u32) {
    info.extend_from_slice(&off.to_le_bytes());
}

/// Emit a DW_TAG_variable DIE for a local variable with location
///
/// `loc` 为 `Some` 时，本变量的 `DW_AT_location` 走 loclist（多段位置）；为 `None` 时
/// 照旧发一条 `DW_FORM_exprloc`。两种形状各自一个缩写码（属性 form 不同，不能共用），
/// 所以没分段位置的产物与今天逐字节相同。
fn emit_local_var_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    _cu: &CompileUnit,
    var: &DwarfLocalVar,
    ty_off_prepared: u32,
    sink: Option<&mut LocSink<'_>>,
) {
    // 只有「确实多于一区间」才开表；空表与单区间仍走 exprloc（不多发明一个节、不改字节）。
    let list_off: Option<u32> = match sink {
        Some(s) if var.ranges.len() > 1 => s.emit(&var.ranges),
        _ => None,
    };
    // 三种形状各自一个缩写码：sec_offset / exprloc / 无 location 属性。
    let mut var_attrs: Vec<(u16, u16)> =
        vec![(DW_AT_name, DW_FORM_strp), (DW_AT_type, DW_FORM_ref4)];
    if let Some(off) = list_off {
        var_attrs.push((DW_AT_location, DW_FORM_sec_offset));
        let vcode = abb.get_or_create(DW_TAG_variable, DW_CHILDREN_no, &var_attrs);
        write_uleb128(info, vcode as u64);
        write_attr_strp(info, strs.intern(&var.name));
        info.extend_from_slice(&ty_off_prepared.to_le_bytes());
        info.extend_from_slice(&off.to_le_bytes());
        return;
    }
    if var.location.encode_usable() {
        var_attrs.push((DW_AT_location, DW_FORM_exprloc));
    }
    let vcode = abb.get_or_create(DW_TAG_variable, DW_CHILDREN_no, &var_attrs);
    write_uleb128(info, vcode as u64);
    write_attr_strp(info, strs.intern(&var.name));
    info.extend_from_slice(&ty_off_prepared.to_le_bytes());
    if var.location.encode_usable() {
        write_location_expr(info, &var.location);
    }
}

impl DwarfParamLocation {
    /// 本位置能不能被编码成一段合法表达式（`encode_into` 的谓词形式）。
    ///
    /// `DW_AT_location` 一旦声明就必须带内容，而未知操作码只能发一个孤立
    /// 字节（那是给调试器一个错表达式）。发之先问一句，不能就整条属性不发。
    pub(crate) fn encode_usable(&self) -> bool {
        let mut tmp = Vec::new();
        self.encode_into(&mut tmp).is_ok()
    }
}

/// 把一条位置描述编成 `DW_FORM_exprloc` 形式的属性值。
///
/// `exprloc` 的布局是 **ULEB128 长度 + 表达式字节**。以前这里直接发 `op + sleb(offset)`
/// 而没有长度前缀：解析器会把第一个操作码当长度读，后面全错。今天
/// `param_locations`/`local_vars` 还是空列表所以这条路径从未被踩到，但要往里
/// 送寄存器家 —— 不先修好编码，升上去就是把一坑旧的错位变成新的。
fn write_location_expr(info: &mut Vec<u8>, loc: &DwarfParamLocation) {
    let mut expr: Vec<u8> = Vec::new();
    if loc.encode_into(&mut expr).is_err() {
        // 未识别的操作码：只发那个操作码本身，不自发明偏移。调用方今天只能从
        // `fbreg`/`cfa`/`reg()` 三个构造器拿到值，所以这条路不可达；走到这里就是新增了
        // 一种位置形状却没同时更新 `encode_into`，那由下面那条逐形状用例把住。
        expr.clear();
        expr.push(loc.op); // 只发操作码，不编偏移（编了就是拿一个假偏移骗调试器）
    }
    write_uleb128(info, expr.len() as u64);
    info.extend_from_slice(&expr);
}

fn ensure_type_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    type_offsets: &mut std::collections::HashMap<String, u32>,
    ty: &DwarfType,
) -> u32 {
    if let Some(&off) = type_offsets.get(&ty.name) {
        return off;
    }
    let off = info.len() as u32;
    type_offsets.insert(ty.name.clone(), off);
    write_type_die(info, abb, strs, type_offsets, ty);
    off
}

fn write_type_die(
    info: &mut Vec<u8>,
    abb: &mut AbbrevBuilder,
    strs: &mut StringTable,
    type_offsets: &mut std::collections::HashMap<String, u32>,
    ty: &DwarfType,
) {
    match &ty.kind {
        DwarfTypeKind::Base(enc) => {
            let attrs: Vec<(u16, u16)> = vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_byte_size, DW_FORM_data1),
                (DW_AT_encoding, DW_FORM_data1),
            ];
            let code = abb.get_or_create(DW_TAG_base_type, DW_CHILDREN_no, &attrs);
            write_uleb128(info, code as u64);
            write_attr_strp(info, strs.intern(&ty.name));
            info.push(ty.byte_size as u8);
            info.push(*enc as u8);
        },
        DwarfTypeKind::Pointer(inner) => {
            let attrs: Vec<(u16, u16)> =
                vec![(DW_AT_byte_size, DW_FORM_data1), (DW_AT_type, DW_FORM_ref4)];
            let code = abb.get_or_create(DW_TAG_pointer_type, DW_CHILDREN_no, &attrs);
            // 嵌套类型的 DIE 必须在写本 DIE 的 abbreviation 号**之前**发完：DWARF 是流式
            // 编码，一个 DIE 的属性字节必须连续，否则解析器会把内层 DIE 的字节当本 DIE 的
            // 属性读，从这一点开始整个 unit 全错位（实测 readelf：`Bogus end-of-siblings
            // marker` + `abbreviation number 94 which does not exist`，而编译器自己无感）。
            let inner_off = ensure_type_die(info, abb, strs, type_offsets, inner);
            write_uleb128(info, code as u64);
            info.push(ty.byte_size as u8);
            info.extend_from_slice(&inner_off.to_le_bytes());
        },
        DwarfTypeKind::Struct { members } => {
            write_aggregate_die(info, abb, strs, type_offsets, ty, members, false);
        },
        DwarfTypeKind::Union { members } => {
            write_aggregate_die(info, abb, strs, type_offsets, ty, members, true);
        },
        DwarfTypeKind::Array { element, count } => {
            let attrs: Vec<(u16, u16)> =
                vec![(DW_AT_type, DW_FORM_ref4), (DW_AT_count, DW_FORM_data4)];
            let code = abb.get_or_create(DW_TAG_array_type, DW_CHILDREN_yes, &attrs);
            // 同上：元素类型的 DIE 先发完，再写本 array DIE 的属性字节
            let elem_off = ensure_type_die(info, abb, strs, type_offsets, element);
            write_uleb128(info, code as u64);
            info.extend_from_slice(&elem_off.to_le_bytes());
            info.extend_from_slice(&(*count as u32).to_le_bytes());
            // subrange child
            let sub_attrs: Vec<(u16, u16)> = vec![(DW_AT_upper_bound, DW_FORM_data4)];
            let sub_code = abb.get_or_create(DW_TAG_subrange_type, DW_CHILDREN_no, &sub_attrs);
            write_uleb128(info, sub_code as u64);
            info.extend_from_slice(&((*count as u32).saturating_sub(1)).to_le_bytes());
            info.push(0); // array_type children 终止
        },
        DwarfTypeKind::Const(inner) => {
            write_qualifier_die(info, abb, strs, type_offsets, ty, inner, DW_TAG_const_type);
        },
        DwarfTypeKind::Volatile(inner) => {
            write_qualifier_die(info, abb, strs, type_offsets, ty, inner, DW_TAG_volatile_type);
        },
        DwarfTypeKind::Restrict(inner) => {
            write_qualifier_die(info, abb, strs, type_offsets, ty, inner, DW_TAG_restrict_type);
        },
        DwarfTypeKind::Enum {
            members,
            underlying,
        } => {
            let attrs: Vec<(u16, u16)> = vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_byte_size, DW_FORM_data1),
                (DW_AT_type, DW_FORM_ref4),
            ];
            let code = abb.get_or_create(DW_TAG_enumeration_type, DW_CHILDREN_yes, &attrs);
            // 底层类型先发完（同一个「属性字节必须连续」的理由）
            let u_off = ensure_type_die(info, abb, strs, type_offsets, underlying);
            write_uleb128(info, code as u64);
            write_attr_strp(info, strs.intern(&ty.name));
            info.push(ty.byte_size as u8);
            info.extend_from_slice(&u_off.to_le_bytes());
            for (name, val) in members {
                let mem_attrs: Vec<(u16, u16)> = vec![
                    (DW_AT_name, DW_FORM_strp),
                    (DW_AT_const_value, DW_FORM_data4),
                ];
                let mem_code = abb.get_or_create(DW_TAG_enumerator, DW_CHILDREN_no, &mem_attrs);
                write_uleb128(info, mem_code as u64);
                write_attr_strp(info, strs.intern(name));
                info.extend_from_slice(&(*val as i64 as u32).to_le_bytes());
            }
            info.push(0); // enum children 终止
        },
        DwarfTypeKind::Func { ret, params } => {
            let attrs: Vec<(u16, u16)> = vec![(DW_AT_type, DW_FORM_ref4)];
            let code = abb.get_or_create(DW_TAG_subroutine_type, DW_CHILDREN_yes, &attrs);
            // 返回类型与全部形参类型都要先发完：本 DIE 与它那些 formal_parameter 子 DIE
            // 属性字节里不得插入其它 DIE（同一个「流式编码」理由）。
            let ret_off = ensure_type_die(info, abb, strs, type_offsets, ret);
            let p_offs: Vec<u32> = params
                .iter()
                .map(|p| ensure_type_die(info, abb, strs, type_offsets, p))
                .collect();
            write_uleb128(info, code as u64);
            info.extend_from_slice(&ret_off.to_le_bytes());
            for p_off in p_offs {
                let param_attrs: Vec<(u16, u16)> = vec![(DW_AT_type, DW_FORM_ref4)];
                let pcode =
                    abb.get_or_create(DW_TAG_formal_parameter, DW_CHILDREN_no, &param_attrs);
                write_uleb128(info, pcode as u64);
                info.extend_from_slice(&p_off.to_le_bytes());
            }
            info.push(0);
        },
        DwarfTypeKind::Typedef { alias, target } => {
            let attrs: Vec<(u16, u16)> =
                vec![(DW_AT_name, DW_FORM_strp), (DW_AT_type, DW_FORM_ref4)];
            let code = abb.get_or_create(DW_TAG_typedef, DW_CHILDREN_no, &attrs);
            let t_off = ensure_type_die(info, abb, strs, type_offsets, target);
            write_uleb128(info, code as u64);
            write_attr_strp(info, strs.intern(alias));
            info.extend_from_slice(&t_off.to_le_bytes());
        },
        DwarfTypeKind::Class {
            members,
            bases,
            vtable_count,
        } => {
            write_class_die(info, abb, strs, type_offsets, ty, members, bases, *vtable_count);
        },
        DwarfTypeKind::Void => {
            // DW_ATE_void (0x00) 兜底
            let attrs: Vec<(u16, u16)> = vec![
                (DW_AT_name, DW_FORM_strp),
                (DW_AT_byte_size, DW_FORM_data1),
                (DW_AT_encoding, DW_FORM_data1),
            ];
            let code = abb.get_or_create(DW_TAG_base_type, DW_CHILDREN_no, &attrs);
            write_uleb128(info, code as u64);
            write_attr_strp(info, strs.intern("void"));
            info.push(0);
            info.push(0x00);
        },
    }
}
