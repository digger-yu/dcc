// src/link/host_ld.rs - 宿主 GNU ld 直驱（链接步骤不起 gcc/cc）
//
// `dcc a.c -o prog` 的历史实现是「先编临时 .o，再调 host cc 链接」。
// 那样链接一步仍会起 gcc，于是内核构建里 HOSTCC 走到链接时无法满足「全链不许出现
// gcc」，`scripts/kernel/dcc-host-wrapper.sh` 只好在 bash 里自己拼 crt1/crti/crtn + `-lc`
// + `-dynamic-linker` —— 同一套链接语义被迫存在两份（bash 一份、cc 一份）。
//
// 本模块把那一套搬进 dcc 自己：发现宿主 crt 启动文件、libc 搜索路径与动态解释器，
// 用 `ld` 直接链出可执行文件。cc 只在**环境不可用**时兜底（缺 ld/crt/解释器、
// 交叉目标、`-static` 等未建模形状），且必须由调用方显式说出走了哪条路。
//
// 发现顺序与 gcc 驱动逐条对齐（任一环缺失就报 Unavailable，不猜）：
//   crt1.o / crti.o / crtn.o     - /usr/lib/<multiarch>、/usr/lib64、/usr/lib …
//   crtbegin.o / crtend.o        - GCC 工具链目录（提供 __dso_handle/init_array 支撑）
//   libgcc.a                     - 同一目录（`_Float128`、128 位整型等会调 __fixtfsi 一族）
//   -lc                          - 交给 ld 自己的 SEARCH_DIR（GNU ld 内置了 multiarch 路径）
//   动态解释器                    - /lib64/ld-linux-x86-64.so.2 或 multiarch 下的同名文件

use std::path::{Path, PathBuf};
use std::process::Command;

/// 一次链接请求：与「用谁来链」无关的那部分，host cc / host ld 两条路共用。
pub struct LinkRequest<'a> {
    pub objects: &'a [PathBuf],
    pub output: &'a Path,
    pub link_libs: &'a [String],
    pub whole_archive_libs: &'a [String],
    /// 位于 `--whole-archive` 区间内的显式输入（`.a` 路径）。
    ///
    /// `ld` 的 `--whole-archive` 是位置相关的；只把它透传到对象列表之后，
    /// 显式归档里的未被引用成员仍会被丢弃。这里按输入路径逐个包裹。
    pub whole_archive_inputs: &'a [PathBuf],
    pub search_paths: &'a [PathBuf],
    pub host_link_args: &'a [String],
    /// `-Wl,--dynamic-linker=` 显式覆盖；None 用本机默认解释器
    pub dynamic_linker: Option<&'a str>,
    pub sysroot: Option<&'a Path>,
    pub verbose: bool,
    /// `-shared`：产出 ET_DYN 共享库。与可执行的区别不只是少一个 `-shared`：
    /// 不要 crt1、不要 PT_INTERP，用的是 crtbeginS/crtendS 而不是 crtbegin/crtend。
    pub shared: bool,
    /// `-Wl,-soname,<name>`：写进 DT_SONAME。只在 `shared` 下有语义。
    pub soname: Option<&'a str>,
    /// `-static`：静态链接。不写 PT_INTERP、不找动态解释器，`-lc` 落向
    /// `libc.a`。此时 crt1/crti/crtbegin 仍要（glibc 的静态路径也需要
    /// `__libc_csu_init` 一类启动代码），只是解不出共享库而是解出归档成员。
    pub static_link: bool,
    /// 这次链接需要 C++ 运行时（`-lstdc++ -lm`）。
    ///
    /// 纯 `.o` 链接没有扩展名可判语言，`_Unwind_Resume` /
    /// `__gxx_personality_v0` / `__cxa_pure_virtual` 只能靠 libstdc++ 解析；
    /// g++ 驱动会自动补，直驱必须自己加（GCC 的 builder 链接带
    /// `-static-libstdc++`，那是唯一可靠信号）。
    pub link_cpp_runtime: bool,
}

pub enum Outcome {
    Linked,
    /// 宿主环境不满足直驱条件 —— 调用方退回 host cc，并把原因讲出来
    Unavailable(String),
}

/// 探索到的宿主链接工具链。字段都是**已存在**的绝对路径（解释器除外，它是
/// 写进 PT_INTERP 的运行期路径，未必在当前 rootfs 可见）。
struct Toolchain {
    ld: String,
    crt_dir: PathBuf,
    crt1: PathBuf,
    crti: PathBuf,
    crtn: PathBuf,
    crtbegin: Option<PathBuf>,
    crtend: Option<PathBuf>,
    /// 共享库专用的 PIC 版启动对象（crtbeginS.o / crtendS.o）。
    /// 与 crtbegin/crtend 不是同一套：`S` 版没有可执行文件那套 entry/prologue。
    crtbegin_s: Option<PathBuf>,
    crtend_s: Option<PathBuf>,
    /// libgcc.a 所在目录；cc 驱动会自动把 `-lgcc` 加两次，直驱必须自己补
    libgcc_dir: Option<PathBuf>,
    interp: Option<String>,
    /// 传给 ld 的 --sysroot（仅当 crt 文件来自 sysroot 时）
    ld_sysroot: Option<PathBuf>,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// 关掉直驱的唯一开关：`DCC_LINK_VIA=cc`（排障/对照用）。默认 `ld`。
fn driver_forced_away() -> Option<String> {
    match env_nonempty("DCC_LINK_VIA").as_deref() {
        Some("cc") => Some("DCC_LINK_VIA=cc".into()),
        _ => None,
    }
}

fn has_crt_triplet(dir: &Path) -> bool {
    dir.join("crt1.o").is_file() && dir.join("crti.o").is_file() && dir.join("crtn.o").is_file()
}

/// crt1/crti/crtn 所在目录。`DCC_HOST_CRT_DIR` 显式覆盖；否则按多架构布局找。
///
/// sysroot 存在时**只**在 sysroot 内找：拿宿主 crt 去链 sysroot 的 libc 是最坏的
/// 混合，宁可退回 cc 让它按自己的规则处理。
fn find_crt_dir(sysroot: Option<&Path>) -> Option<(PathBuf, Option<PathBuf>)> {
    if let Some(sr) = sysroot {
        let rels = [
            "usr/lib/x86_64-linux-gnu",
            "lib/x86_64-linux-gnu",
            "usr/lib64",
            "lib64",
            "usr/lib",
            "lib",
        ];
        for rel in rels {
            let d = sr.join(rel);
            if has_crt_triplet(&d) {
                return Some((d, Some(sr.to_path_buf())));
            }
        }
        return None;
    }
    if let Some(d) = env_nonempty("DCC_HOST_CRT_DIR") {
        let d = PathBuf::from(d);
        if has_crt_triplet(&d) {
            return Some((d, None));
        }
    }
    for d in [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/lib/x86_64-linux-gnu",
        "/lib64",
        "/lib",
    ] {
        let d = PathBuf::from(d);
        if has_crt_triplet(&d) {
            return Some((d, None));
        }
    }
    None
}

/// GCC 工具链目录里的 crtbegin.o/crtend.o。
///
/// 为什么必须找它们：glibc 的 `atexit()` 在 `libc_nonshared.a` 里引用 `__dso_handle`，
/// 该符号由 crtbegin.o 提供；gcc 驱动自动加，直接 `ld` 必须自己加。实测缺它时
/// `scripts/sign-file`/`objtool` 报 `undefined reference to __dso_handle`。
/// 找不到**不判失败**（静态桩场景仍可链），只是少了 ABI 支撑对象。
fn find_crt_begin_end(
    crt_dir: &Path,
    sysroot: Option<&Path>,
) -> (Option<PathBuf>, Option<PathBuf>) {
    find_crt_begin_end_named(crt_dir, sysroot, "")
}

/// 按后缀找 crtbegin/crtend：`""` 是可执行文件那一套（crtbegin.o/crtend.o），
/// `"S"` 是共享库那一套（crtbeginS.o/crtendS.o）。
///
/// 为什么要分：`gcc -shared` 用的是 `crtbeginS.o`。用错不会立刻报错，但会把
/// 可执行文件那套 `__libc_csu_init`/entry 语义塞进 .so（且不给 `crtbeginS` 提供的
/// `__dso_handle` 弱定义形状）—— 形状对不上才是真问题。
fn find_crt_begin_end_named(
    crt_dir: &Path,
    sysroot: Option<&Path>,
    suffix: &str,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let bn = format!("crtbegin{}.o", suffix);
    let en = format!("crtend{}.o", suffix);
    let ok = |d: &Path| {
        let b = d.join(&bn);
        let e = d.join(&en);
        (b.is_file() && e.is_file()).then_some((b, e))
    };
    // 环境变量覆盖按后缀区分：`DCC_HOST_CRT_BEGIN_DIR` 依旧只管可执行文件那套，
    // 免得旧用法被静默改到 .so 上。
    let env_name = if suffix.is_empty() {
        "DCC_HOST_CRT_BEGIN_DIR"
    } else {
        "DCC_HOST_CRT_BEGIN_S_DIR"
    };
    if let Some(d) = env_nonempty(env_name) {
        if let Some(pair) = ok(Path::new(&d)) {
            return (Some(pair.0), Some(pair.1));
        }
    }
    if let Some(sr) = sysroot {
        if let Some(pair) = ok(sr) {
            return (Some(pair.0), Some(pair.1));
        }
    }
    if let Some(pair) = ok(crt_dir) {
        return (Some(pair.0), Some(pair.1));
    }
    // /usr/lib/gcc/<target>/*/crtbegin.o：版本号取**最大**的一个（目录名降序）。
    for base in ["/usr/lib/gcc/x86_64-linux-gnu", "/usr/lib/gcc"] {
        let base = Path::new(base);
        let mut versions: Vec<PathBuf> = match std::fs::read_dir(base) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect(),
            Err(_) => continue,
        };
        versions.sort();
        for v in versions.iter().rev() {
            if let Some(pair) = ok(v) {
                return (Some(pair.0), Some(pair.1));
            }
            // /usr/lib/gcc/*/<target>/*：多一层 target 目录
            let mut subs: Vec<PathBuf> = match std::fs::read_dir(v) {
                Ok(rd) => rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect(),
                Err(_) => continue,
            };
            subs.sort();
            for s in subs.iter().rev() {
                if let Some(pair) = ok(s) {
                    return (Some(pair.0), Some(pair.1));
                }
            }
        }
    }
    (None, None)
}

/// 运行期动态解释器路径。显式覆盖优先；否则从两个常见位置里挑实际存在的那个，
/// 返回的字符串是**写进 PT_INTERP 的路径**（不是宿主绝对路径的 sysroot 展开）。
///
/// 覆盖入口：`-Wl,--dynamic-linker=…`（`explicit`）、`DCC_HOST_DYN_LINKER`、
/// `DCC_HOST_LD_SO`（后者是 wrapper 时代沿用的名字，保留以免旧脚本失效）。
fn find_interp(explicit: Option<&str>, sysroot: Option<&Path>) -> Option<String> {
    if let Some(p) = explicit {
        return Some(p.to_string());
    }
    if let Some(p) = env_nonempty("DCC_HOST_DYN_LINKER").or_else(|| env_nonempty("DCC_HOST_LD_SO"))
    {
        return Some(p);
    }
    for cand in [
        "/lib64/ld-linux-x86-64.so.2",
        "/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2",
    ] {
        let visible = match sysroot {
            Some(sr) => sr.join(cand.trim_start_matches('/')).is_file(),
            None => Path::new(cand).is_file(),
        };
        if visible {
            return Some(cand.to_string());
        }
    }
    None
}

/// `libgcc.a` 所在目录。
///
/// 为什么必须有：cc 驱动隐式链 `-lgcc`，而 dcc 的 `_Float128`/`__int128` 运行期
/// 支撑（`__fixtfsi`、`__divti3` 一族）不在 libc 里。缺它时链接报
/// `undefined reference to __fixtfsi` —— 不是「优化不够」，是 ABI 支撑缺失。
/// 探测与 crtbegin 同一套布局，优先 `DCC_HOST_LIBGCC_DIR` 覆盖。
fn find_libgcc_dir() -> Option<PathBuf> {
    if let Some(d) = env_nonempty("DCC_HOST_LIBGCC_DIR") {
        let d = PathBuf::from(d);
        if d.join("libgcc.a").is_file() {
            return Some(d);
        }
    }
    for base in [
        "/usr/lib/gcc/x86_64-linux-gnu",
        "/usr/lib/gcc/x86_64-pc-linux-gnu",
        "/usr/lib/gcc",
    ] {
        let base = Path::new(base);
        let mut versions: Vec<PathBuf> = match std::fs::read_dir(base) {
            Ok(rd) => rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect(),
            Err(_) => continue,
        };
        versions.sort();
        for v in versions.iter().rev() {
            if v.join("libgcc.a").is_file() {
                return Some(v.clone());
            }
            let mut subs: Vec<PathBuf> = match std::fs::read_dir(v) {
                Ok(rd) => rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect(),
                Err(_) => continue,
            };
            subs.sort();
            for s in subs.iter().rev() {
                if s.join("libgcc.a").is_file() {
                    return Some(s.clone());
                }
            }
        }
    }
    None
}

fn probe(req: &LinkRequest<'_>) -> Result<Toolchain, String> {
    let (crt_dir, ld_sysroot) = find_crt_dir(req.sysroot)
        .ok_or_else(|| "找不到 crt1.o/crti.o/crtn.o（可用 DCC_HOST_CRT_DIR 指定）".to_string())?;
    let (crtbegin, crtend) = find_crt_begin_end(&crt_dir, req.sysroot);
    // `S` 版只给 -shared 用：可执行路径不该在这里多做一次目录扫描。
    let (crtbegin_s, crtend_s) = if req.shared {
        find_crt_begin_end_named(&crt_dir, req.sysroot, "S")
    } else {
        (None, None)
    };
    let libgcc_dir = find_libgcc_dir();
    let interp = find_interp(req.dynamic_linker, req.sysroot);
    let ld = env_nonempty("DCC_LD").unwrap_or_else(|| "ld".to_string());
    Ok(Toolchain {
        ld,
        crt1: crt_dir.join("crt1.o"),
        crti: crt_dir.join("crti.o"),
        crtn: crt_dir.join("crtn.o"),
        crt_dir,
        crtbegin,
        crtend,
        crtbegin_s,
        crtend_s,
        libgcc_dir,
        interp,
        ld_sysroot,
    })
}

/// `-Wl,a,b,c` → `a b c`。cc 驱动会把它们原样转给 ld，直驱时必须自己拆。
fn translate_wl(arg: &str) -> Vec<String> {
    match arg.strip_prefix("-Wl,") {
        Some(rest) => rest.split(',').map(str::to_string).collect(),
        None => vec![arg.to_string()],
    }
}

/// 尝试用宿主 `ld` 直接链接。
///
/// 返回 `Ok(Unavailable)` 表示「这条路不适用」，调用方应退回 host cc 并如实告知；
/// `Err` 表示确实尝试过且链接失败 —— 不许静默改道（那正是要消灭的形状）。
pub fn link(req: &LinkRequest<'_>) -> Result<Outcome, String> {
    if let Some(why) = driver_forced_away() {
        return Ok(Outcome::Unavailable(why));
    }
    if req.objects.is_empty() {
        return Ok(Outcome::Unavailable("no objects".into()));
    }
    // `-static` 已建模（见 `LinkRequest::static_link`）：不写 PT_INTERP、
    // `-lc` 落向 `libc.a`。以前这里把 `-Wl,-static`/`-static` 一律判成
    // 「未建模」退回 host cc，于是用户看到的 `-static` 产物仍是动态可执行的
    // ——`file` 一看就破（实测 `/tmp/init_test`）。
    let static_link = req.static_link
        || req
            .host_link_args
            .iter()
            .any(|a| a.as_str() == "-Wl,-static" || a.as_str() == "-static");
    let tc = match probe(req) {
        Ok(tc) => tc,
        Err(why) => return Ok(Outcome::Unavailable(why)),
    };
    // `.so` 没有 PT_INTERP，也不需要解释器；静态可执行同理。
    let interp = if req.shared || static_link {
        None
    } else {
        match tc.interp.clone() {
            Some(i) => Some(i),
            None => {
                return Ok(Outcome::Unavailable(
                    "找不到动态解释器（可用 DCC_HOST_DYN_LINKER 指定）".into(),
                ));
            },
        }
    };

    let mut cmd = Command::new(&tc.ld);
    cmd.arg("-o").arg(req.output);
    cmd.arg("--eh-frame-hdr");
    cmd.arg("-m").arg("elf_x86_64");
    if req.shared {
        // `-shared`：ET_DYN、无 crt1、无 `-dynamic-linker`（.so 不写 PT_INTERP）。
        // 未定义符号默认允许（与 `ld -shared` / gcc 同口径）——动态模块的
        // `lua_*` 正是靠这条在加载时从主程序已导出的符号里解析。
        cmd.arg("-shared");
        if let Some(name) = req.soname {
            cmd.arg("-soname").arg(name);
        }
    } else {
        cmd.arg("-no-pie");
        cmd.arg("-z").arg("norelro");
        if static_link {
            // `ld -static`：不生成 PT_INTERP/DT_NEEDED，`-lc` 解归档成员
            // （`libc.a`）而不是共享库。
            cmd.arg("-static");
        } else {
            cmd.arg("-dynamic-linker")
                .arg(interp.as_deref().unwrap_or_default());
        }
    }
    if let Some(sr) = &tc.ld_sysroot {
        cmd.arg(format!("--sysroot={}", sr.display()));
    }
    if req.shared {
        // gcc `-shared` 的启动对象是 crti + crtbeginS（+ 末尾 crtendS + crtn）。
        // crtbeginS 提供 `__dso_handle` / `.init_array` 支撑，缺了它 `atexit` 一族
        // 在 .so 里会报 `undefined reference to __dso_handle`。
        cmd.arg(&tc.crti);
        if let Some(b) = &tc.crtbegin_s {
            cmd.arg(b);
        }
    } else {
        cmd.arg(&tc.crt1).arg(&tc.crti);
        if let Some(b) = &tc.crtbegin {
            cmd.arg(b);
        }
    }
    for o in req.objects {
        // `--whole-archive` 紧贴归档，不能堆到所有对象之后（位置相关）。
        let wa = req.whole_archive_inputs.iter().any(|w| w == o);
        if wa {
            cmd.arg("--whole-archive");
        }
        cmd.arg(o);
        if wa {
            cmd.arg("--no-whole-archive");
        }
    }
    // `-Wl,` 透传参数（`-E`、`-rpath`、`-z now` 等）按 cc 的规则拆开交给 ld。
    // 显式 dynamic-linker 已经在上面统一处理，这里跳过重复项。
    for a in req.host_link_args {
        let parts = translate_wl(a);
        if parts
            .iter()
            .any(|p| p == "-dynamic-linker" || p.starts_with("--dynamic-linker="))
        {
            continue;
        }
        for p in parts {
            cmd.arg(p);
        }
    }
    for p in req.search_paths {
        cmd.arg(format!("-L{}", p.display()));
    }
    // crt 目录也要显式进搜索路径：GNU ld 内置的 SEARCH_DIR 未必覆盖多架构布局，
    // 而 `-lc` 会顺着 libc.so 这条链接脚本摸到 libc_nonshared.a。
    cmd.arg(format!("-L{}", tc.crt_dir.display()));
    if let Some(d) = &tc.libgcc_dir {
        cmd.arg(format!("-L{}", d.display()));
    }
    for lib in req.link_libs {
        if req.whole_archive_libs.contains(lib) {
            cmd.arg("--whole-archive");
        }
        cmd.arg(format!("-l{}", lib));
        if req.whole_archive_libs.contains(lib) {
            cmd.arg("--no-whole-archive");
        }
    }
    if req.link_cpp_runtime {
        // C++ 运行时: `_Unwind_Resume` / `__gxx_personality_v0` /
        // `__cxa_pure_virtual` 都在 libstdc++ / libgcc_s 里, cc 驱动 (g++) 会自动补,
        // 直驱必须自己加。顺序同 g++: `-lstdc++ -lm` 在 `-lgcc` / `-lc` 之前。
        //
        // `-lgcc_s` 不能省: libstdc++ 的异常路径引用 `_Unwind_Resume`, 那只在
        // `libgcc_s.so` 而不在静态 `libgcc.a` 里 (实测缺它时 ld 报
        // `DSO missing from command line: libgcc_s.so.1`)。
        cmd.arg("-lstdc++").arg("-lm").arg("-lgcc_s");
    }
    // cc 驱动把 `-lgcc` 放在 libc **两侧**：前一次解用户对象里的引用，后一次解
    // libc 内部对 libgcc 的反向引用（如 `__gcc_personality_v0`）。照抄这个顺序。
    //
    // 静态链接还必须带 `-lgcc_eh`：`libc.a` 的 `*.cold` 分区里成片引用
    // `_Unwind_Resume` / `__gcc_personality_v0`，那两只不在 `libgcc.a` 而在
    // `libgcc_eh.a`（实测缺它时 ld 报一屏 `undefined reference to _Unwind_Resume`）。
    // 两者与 `-lc` 互为反向引用，包进 `--start-group/--end-group` 才能一遍收敛。
    if tc.libgcc_dir.is_some() {
        cmd.arg("-lgcc");
        if static_link {
            cmd.arg("-lgcc_eh");
        }
    }
    if static_link {
        cmd.arg("--start-group");
    }
    cmd.arg("-lc");
    if static_link {
        if tc.libgcc_dir.is_some() {
            cmd.arg("-lgcc").arg("-lgcc_eh");
        }
        cmd.arg("--end-group");
    }
    if req.shared {
        // .so 末尾同 gcc：crtendS + crtn（不需要第二份 -lgcc）。
        if let Some(e) = &tc.crtend_s {
            cmd.arg(e);
        }
        cmd.arg(&tc.crtn);
    } else {
        if let Some(e) = &tc.crtend {
            cmd.arg(e);
        }
        if tc.libgcc_dir.is_some() {
            cmd.arg("-lgcc");
        }
        cmd.arg(&tc.crtn);
    }

    if req.verbose {
        eprintln!("dcc: invoking {}: {:?}", tc.ld, cmd);
    }
    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            return Ok(Outcome::Unavailable(format!("cannot invoke {}: {}", tc.ld, e)));
        },
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut msg = format!("{} link failed (exit {:?})", tc.ld, out.status.code());
        for chunk in [stderr.trim_end(), stdout.trim_end()] {
            if !chunk.is_empty() {
                msg.push_str(": ");
                msg.push_str(chunk);
            }
        }
        return Err(msg);
    }
    Ok(Outcome::Linked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wl_args_are_split_like_cc_does() {
        assert_eq!(translate_wl("-Wl,-E"), vec!["-E".to_string()]);
        assert_eq!(
            translate_wl("-Wl,-rpath,/opt/lib"),
            vec!["-rpath".to_string(), "/opt/lib".to_string()]
        );
        // 不是 -Wl 的原样保留（防御性：调用点可能混入裸参数）
        assert_eq!(translate_wl("-z"), vec!["-z".to_string()]);
    }

    #[test]
    fn crt_dir_discovery_finds_a_triplet_on_this_host() {
        // 本机（glibc x86_64）必须能找到；找不到说明环境不完整，测试应报出来
        // 而不是静默跳过 —— 直驱链路依赖这一项。
        let (dir, sysroot) = find_crt_dir(None).expect("本机应有 crt1.o/crti.o/crtn.o");
        assert!(sysroot.is_none());
        assert!(dir.join("crt1.o").is_file());
    }

    #[test]
    fn explicit_interp_wins_over_probing() {
        assert_eq!(find_interp(Some("/custom/ld.so"), None).as_deref(), Some("/custom/ld.so"));
    }
}
