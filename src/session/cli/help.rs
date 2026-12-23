/// 简易 `which` 实现: 在 PATH 中查找可执行文件。
fn which(prog: &str) -> Result<String, ()> {
    if prog.contains('/') {
        return if std::path::Path::new(prog).exists() {
            Ok(prog.to_string())
        } else {
            Err(())
        };
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            let full = format!("{}/{}", dir, prog);
            if std::path::Path::new(&full).exists() {
                return Ok(full);
            }
        }
    }
    Err(())
}

/// 拆分 `-fopenmp-targets=` 的逗号分隔 triple 列表 (去空白/去空项).
fn split_offload_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// 把 `offload` 子状态合并到 `profile` 顶层 (openmp / cuda / hip / targets).
fn merge_profile_config(
    mut p: crate::profile::ProfileConfig,
    o: crate::profile::offload::OffloadConfig,
) -> crate::profile::ProfileConfig {
    p.openmp = o.openmp || o.openmp_simd;
    p.openmp_target = if o.target_triples.is_empty() {
        None
    } else {
        Some(o.target_triples.join(","))
    };
    p.cuda = o.cuda;
    p.hip = o.hip;
    p.offload = o;
    p
}

fn print_help() {
    println!("dcc - suckless C compiler");
    println!();
    println!("USAGE:");
    println!("    dcc [options] <input.c>              compile / assemble one TU");
    println!("    dcc -c -o out.o input.c            emit relocatable object");
    println!("    dcc -r -o merged.o a.o b.o         merge .o via host ld(1)");
    println!("    dcc -r -flto -o merged.o a.o b.o   merge + .llvm.lto + gc-sections");
    println!();
    println!("LINKING NOTE:");
    println!("    dcc supports multi-file parallel compilation with -j:");
    println!("      dcc -c a.c b.c c.c     # compile each to a.o b.o c.o in parallel");
    println!("      dcc -c -j4 a.c b.c     # limit to 4 parallel jobs");
    println!("    Auto/-jN worker counts are capped by available memory");
    println!("    (DCC_JOBS_RSS_MB, default 512 MB per worker; 0 disables the cap).");
    println!("    Multi-file executables:");
    println!("      gcc a.o b.o -o prog    # or: dcc -r -o all.o a.o b.o");
    println!();
    println!("OPTIONS:");
    println!("    -c                  emit relocatable object (.o), do not link");
    println!("    -S                  emit assembly text (.s)");
    println!("    --asm-fallback=gas|error");
    println!("                        inline asm beyond dcc's instruction table:");
    println!("                          error (default) -> hard E0311 per statement");
    println!("                          gas             -> emit whole TU as GAS text");
    println!("                                            (needs backend GasTextOutput,");
    println!("                                             otherwise E0312)");
    println!("    -r                  merge .o files (requires host ld, objcopy)");
    println!("    -flto               per-function sections + .llvm.lto summary");
    println!("    -O0|-O1|-O2|-O3     optimization level (default O0)");
    println!("    -o <file>           output file (default a.out)");
    println!("    -j<N>               multi-file parallel compilation jobs (default: auto)");
    println!("    --target <triple>   target triple (e.g. aarch64-linux-gnu)");
    println!("    -std=c99|gnu11|...  C standard (default gnu23, 与宿主 gcc 15 同档)");
    println!("    -ffreestanding      freestanding (no libc)");
    println!("    -dump-ast           print AST and exit");
    println!("    -E                  preprocess only; emits \"# <line> \"<file>\"\" markers");
    println!("    -P                  with -E: suppress the line markers");
    println!("    -fpreprocessed      input already preprocessed (no macro expansion)");
    // C++ 原生后端开关（行为由 tests/integration/cpp_runtime.rs 的 cpp_cxx_native_*
    // 用例钉住）: 不在 help 里就等于没有落地 —— 用户与脚本需要能显式选路径并验证 native 覆盖率。
    println!("    --cxx-native=<mode> C++ backend: auto (default, native C++ path; fallback to legacy if feature matrix says no) | off (legacy C-text) | on");
    println!("                        on never falls back silently (unsupported => E0500)");
    println!("                        -v prints the decision, fallback reason and path summary");
    println!("    -v, --verbose       verbose output");
    println!("    --version           show version");
    println!("    -h, --help          show this help");
}

#[derive(Debug)]
pub struct CliError {
    pub msg: String,
}
impl CliError {
    pub fn new(m: &str) -> Self {
        Self { msg: m.into() }
    }
    pub fn print(&self) {
        eprintln!("dcc: error: {}", self.msg);
    }
}
