//! 集成测试公共 harness：编译/运行/ELF 解析/C++ 交叉对照等跨主题复用助手。
//!
//! 由壳 `tests/integration.rs` 以 `#[path = "common/harness.rs"] mod harness;` 挂载，
//! 再 `use harness::*;` 注入各主题子文件（子文件自身不得写 `use`/`mod`）。条目一律
//! `pub(crate)`：integration target 是独立 crate，`pub(crate)` 与 `pub` 效果相同，但
//! 显式收敛可见面不对外承诺 API。体量自成一体的几组助手分入子模块后重导出：
//! `harness/elf.rs`（ELF64 解析）、`harness/{driver_cli,cpp_frontend}.rs`（驱动 CLI 与 C++ 前端）、
//! `harness/probe.rs`（编译探针与 `.s`/`readelf` 读数）。
//! 因本文件由 `#[path]` 挂载（子模块默认解析落到 `tests/common/`），需显式写前缀。

#[path = "harness/cpp_frontend.rs"]
mod cpp_frontend;
#[path = "harness/driver_cli.rs"]
mod driver_cli;
#[path = "harness/elf.rs"]
mod elf;
#[path = "harness/probe.rs"]
mod probe;
// 单入口重导出：同一 harness 被多个 target 共用（`integration` 与 `profile`），
// 每个 target 只消费其中一部分属预期设计，所以在此声明点放宽 unused_imports；
// 真正未使用的条目仍由 `dead_code` 在各 target 的挂载点上把关。
#[allow(unused_imports)]
pub(crate) use cpp_frontend::*;
pub(crate) use driver_cli::*;
pub(crate) use elf::*;
#[allow(unused_imports)]
pub(crate) use probe::*;

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Default)]
struct GccCapabilities {
    major: Option<u32>,
    accepts_gnu23: bool,
}

fn gcc_capabilities(compiler: &str) -> GccCapabilities {
    static CACHE: OnceLock<Mutex<HashMap<String, GccCapabilities>>> = OnceLock::new();
    let mut cache = CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("gcc capability cache");
    if let Some(capabilities) = cache.get(compiler) {
        return *capabilities;
    }

    let major = Command::new(compiler)
        .arg("-dumpfullversion")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|version| version.trim().split('.').next()?.parse().ok());
    let accepts_gnu23 = Command::new(compiler)
        .args(["-std=gnu23", "-x", "c", "-fsyntax-only", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false);
    let capabilities = GccCapabilities {
        major,
        accepts_gnu23,
    };
    cache.insert(compiler.to_owned(), capabilities);
    capabilities
}

pub(crate) fn gcc_is_available(compiler: &str) -> bool {
    gcc_capabilities(compiler).major.is_some()
}

pub(crate) fn gcc_is_15_or_newer(compiler: &str) -> bool {
    gcc_capabilities(compiler)
        .major
        .is_some_and(|major| major >= 15)
}

pub(crate) fn host_gcc_is_15_or_newer() -> bool {
    gcc_is_15_or_newer("gcc")
}

pub(crate) fn gcc_arg(compiler: &str, arg: &str) -> String {
    if arg == "-std=gnu23" && !gcc_capabilities(compiler).accepts_gnu23 {
        "-std=gnu2x".to_owned()
    } else {
        arg.to_owned()
    }
}

pub(crate) fn gcc_args(compiler: &str, args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| gcc_arg(compiler, arg)).collect()
}

pub(crate) struct GccCommand {
    inner: Command,
    compiler: String,
}

impl GccCommand {
    pub(crate) fn new(compiler: &str) -> Self {
        Self {
            inner: Command::new(compiler),
            compiler: compiler.to_owned(),
        }
    }

    pub(crate) fn arg<S: AsRef<OsStr>>(&mut self, arg: S) -> &mut Self {
        let arg = arg.as_ref();
        if arg == OsStr::new("-std=gnu23") && !gcc_capabilities(&self.compiler).accepts_gnu23 {
            self.inner.arg("-std=gnu2x");
        } else {
            self.inner.arg(arg);
        }
        self
    }

    pub(crate) fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        for arg in args {
            self.arg(arg);
        }
        self
    }
}

impl Deref for GccCommand {
    type Target = Command;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for GccCommand {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

pub(crate) fn host_gcc_command() -> GccCommand {
    GccCommand::new("gcc")
}

pub(crate) fn gcc_source_compiles(compiler: &str, source: &str, flags: &[&str]) -> bool {
    let mut child = match GccCommand::new(compiler)
        .args(gcc_args(compiler, flags))
        .args(["-x", "c", "-fsyntax-only", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return false,
    };
    let write_result = child
        .stdin
        .take()
        .expect("probe stdin")
        .write_all(source.as_bytes());
    write_result.is_ok() && child.wait().map(|status| status.success()).unwrap_or(false)
}

/// 每个临时文件都必须带一个**每次调用都不同**的序号。
///
/// 只用 pid 不够：`tests/integration.rs` 是**一个进程里的多线程测试**，而路径里的
/// `name` 会重复——实测两条用例都用 `"cta-block-proto"`（一条钉「死臂不留重定位」、
/// 一条钉「与 gcc 逐档对齐」），两条并发时其中一条 `remove_file` 把另一条刚写下的
/// 源文件删了，症状是随机一条红：
///   `dcc 应能编译: error[E0100]: cannot read /tmp/dcc-cta-block-proto-<pid>.c: No such file`
/// 这不是被测编译器的缺陷，是判据自己的隔离问题；它会在完全无关的改动后随机重现，
/// 所以必须堵在取名这一层（而不是给用例改名，那只是把冲突藏起来）。
pub(crate) fn temp_tag() -> String {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{n}", std::process::id())
}

/// 铺一套**内核风格**的最小头文件树：include guard、嵌套 include、
/// `READ_ONCE`/`WRITE_ONCE` 与 `CONFIG_*` 宏。
///
/// 集成用例的夹具零第三方文件：不读宿主的 `/usr/src` 或任何发行版内核头，
/// 换一台机器 clone 下来跑 `cargo test`，输入与断言完全一致。真实内核头的
/// 覆盖由 `scripts/kernel/full_check.sh` 的全树构建负责。
pub(crate) fn write_kernel_style_headers(root: &std::path::Path) {
    fs::create_dir_all(root.join("include/linux")).expect("mkdir include/linux");
    fs::create_dir_all(root.join("include/asm-generic")).expect("mkdir include/asm-generic");
    fs::create_dir_all(root.join("generated")).expect("mkdir generated");
    fs::write(
        root.join("include/linux/compiler_attributes.h"),
        "#ifndef _LINUX_COMPILER_ATTRIBUTES_H\n\
         #define _LINUX_COMPILER_ATTRIBUTES_H\n\
         #define __maybe_unused __attribute__((__unused__))\n\
         #define __always_inline inline __attribute__((always_inline))\n\
         #endif\n",
    )
    .expect("write compiler_attributes.h");
    fs::write(
        root.join("include/linux/compiler_types.h"),
        "#ifndef _LINUX_COMPILER_TYPES_H\n\
         #define _LINUX_COMPILER_TYPES_H\n\
         #include <linux/compiler_attributes.h>\n\
         #ifndef __CHECKER__\n\
         # define __force\n\
         # define __rcu\n\
         #endif\n\
         #endif\n",
    )
    .expect("write compiler_types.h");
    fs::write(
        root.join("include/asm-generic/rwonce.h"),
        "#ifndef __ASM_GENERIC_RWONCE_H\n\
         #define __ASM_GENERIC_RWONCE_H\n\
         #define READ_ONCE(x) (*(const volatile __typeof__(x) *)&(x))\n\
         #define WRITE_ONCE(x, val) do { *(volatile __typeof__(x) *)&(x) = (val); } while (0)\n\
         #endif\n",
    )
    .expect("write rwonce.h");
    fs::write(
        root.join("generated/autoconf.h"),
        "#define CONFIG_MTRR 1\n#define CONFIG_SMP 1\n",
    )
    .expect("write autoconf.h");
}

pub(crate) fn run_syntax_test(name: &str, source: &str) -> std::process::Output {
    let path = std::env::temp_dir().join(format!("dcc-{name}-{}.c", temp_tag()));
    fs::write(&path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-fsyntax-only")
        .arg(&path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(path);
    output
}

/// 只断言 stderr/退出码、不消费产物的用例所用的**占位输出路径**。
///
/// 为什么不能用 `/dev/null`：编译器写产物都是「先 unlink 再新建」，所以 `-o /dev/null`
/// 会把系统的 `/dev/null` 节点替换成按调用方 umask 生成的权限（实测 755）的字符设备；
/// 之后任何以非特权用户跑的构建/测试都写不了它，而症状完全看不出是权限问题（SQLite
/// 套件的 `configure` 只会先报 `cannot create /dev/null`，再接一句 `No working C
/// compiler found`，看上去像工具链坏了）。路径带 pid 与序号，同进程内并行用例也不会
/// 互相覆盖。
/// 产物路径归调用方负责：要么根本不该被创建（拒收类断言），要么用完 `remove_file`。
pub(crate) fn discard_out(tag: &str) -> std::path::PathBuf {
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("dcc-discard-{tag}-{}-{n}.o", temp_tag()))
}

pub(crate) fn run_object_test(
    name: &str,
    source: &str,
) -> (std::process::Output, std::path::PathBuf) {
    run_object_test_flags(name, source, &[])
}

pub(crate) fn run_object_test_flags(
    name: &str,
    source: &str,
    extra_flags: &[&str],
) -> (std::process::Output, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let object_path = dir.join(format!("dcc-{name}-{}.o", temp_tag()));
    fs::write(&source_path, source).expect("write C fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-c");
    for flag in extra_flags {
        cmd.arg(flag);
    }
    let output = cmd
        .arg("-o")
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    (output, object_path)
}

pub(crate) fn run_asm_output_test(name: &str, source: &str) -> (std::process::Output, String) {
    run_asm_output_test_flags(name, source, "")
}

/// 同一件事，但可以额外传一组 flags（按空白分开）。
///
/// 为什么需要：有些性质只在特定档位上成立/失效。实例：`__seg_gs` 的 pointee 段前缀
/// 在 -O0 下发得对，-O2 的 SSA 往返会把段信息弄丢（只在部分访问形态上发）—— 只看
/// 默认档位就抓不到。空串时行为与 `run_asm_output_test` 一字不差。
pub(crate) fn run_asm_output_test_flags(
    name: &str,
    source: &str,
    extra_flags: &str,
) -> (std::process::Output, String) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let asm_path = dir.join(format!("dcc-{name}-{}.s", temp_tag()));
    fs::write(&source_path, source).expect("write C fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    if !extra_flags.is_empty() {
        cmd.args(extra_flags.split_whitespace());
    }
    let output = cmd
        .args(["-S", "-o"])
        .arg(&asm_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let asm_text = fs::read_to_string(&asm_path).unwrap_or_default();
    let _ = fs::remove_file(source_path);
    let _ = fs::remove_file(asm_path);
    (output, asm_text)
}

/// 给一组环境变量算一个**确定的**文件名标记。
///
/// 为什么必须由它管输出文件名：`run_compile_and_run_env` 返回的是**路径**，调用方常常
/// 先编译两臂、之后才分别运行。早先路径里只编了 `envs.len()`，于是「关」臂与「开」臂
/// （各带一个变量、长度都是 1）**写到同一个文件**：第二臂把第一臂的可执行文件覆盖掉，
/// `assert_eq!(r_off, r_on)` 恒真，判据当场空跑（实测就是这样把一次真误编译藏成了绿）。
/// 标记取自键值本身，重复同配置仍是覆盖（行为不变），只有真两臂才分文件。
fn env_tag(envs: &[(&str, &str)]) -> String {
    if envs.is_empty() {
        return "noenv".to_string();
    }
    let raw = envs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(";");
    // 文件名只留 [A-Za-z0-9_]，长度封顶；超长时把完整内容压成 FNV-1a（同一套 32 位口径，
    // 与 rodata label 用的 FNV 一致），保证不同配置不会撞到同一个名字。
    let mut safe: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if safe.len() > 40 {
        let mut h: u32 = 2166136261;
        for b in raw.as_bytes() {
            h = (h ^ (*b as u32)).wrapping_mul(16777619);
        }
        safe.truncate(24);
        safe.push('_');
        safe.push_str(
            &h.to_le_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        );
    }
    safe
}

/// 编译为可执行文件并返回路径（Linux 远程测试用）
pub(crate) fn run_compile_and_run(
    name: &str,
    source: &str,
) -> (std::process::Output, std::path::PathBuf) {
    run_compile_and_run_flags(name, source, &[])
}

/// 带额外参数的编译并运行
pub(crate) fn run_compile_and_run_flags(
    name: &str,
    source: &str,
    extra_flags: &[&str],
) -> (std::process::Output, std::path::PathBuf) {
    run_compile_and_run_env(name, source, extra_flags, &[])
}

/// 同上，但可以给子进程加环境变量（布局旋钮类判据的唯一入口）。
///
/// 为什么需要单独一个：`DCC_COLD_OUTLINE` / `DCC_BLOCKOPT_RULES` 这类旋钮是 dcc 进程
/// 读 env 生效的，而本套件跑在同一个 `cargo test` 进程里 —— 用 `std::env::set_var`
/// 会污染并发跑的其他用例。旋钮一律随子进程下发，测什么就是什么。
pub(crate) fn run_compile_and_run_env(
    name: &str,
    source: &str,
    extra_flags: &[&str],
    envs: &[(&str, &str)],
) -> (std::process::Output, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let exe_path = dir.join(format!("dcc-{name}-{}-{}.exe", temp_tag(), env_tag(envs)));
    fs::write(&source_path, source).expect("write C fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.args(["-std=gnu23"]);
    for flag in extra_flags {
        cmd.arg(flag);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.args(["-o"]).arg(&exe_path).arg(&source_path);
    let output = cmd.output().expect("run dcc");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_file(source_path);
    (output, exe_path)
}

/// 运行上限时间 (秒), 由 `DCC_TEST_EXE_TIMEOUT_SECS` 覆盖, 默认 20。
const EXE_TIMEOUT_DEFAULT: u64 = 20;

fn exe_timeout_secs() -> u64 {
    std::env::var("DCC_TEST_EXE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(EXE_TIMEOUT_DEFAULT)
}

/// **有界**地运行一个可执行文件, 返回 (退出码, stdout, stderr)。
///
/// 为什么必须由这一个函数管: 优化器最危险的失效形态是静默误编译出来的**死循环**
/// (`-O2` 的 LICM 曾把整个 while 体外提成空转)。而 `Command::output()` 会无限阻塞,
/// 于是这种缺陷不是把测试跑红, 而是把整个 `cargo test` 吊死 —— 门禁看起来“还在跑”,
/// 实际永远不给出结论。超时一律当失败 (panic), 让缺陷以红色测试的形式可定位。
///
/// 读两个管道在单独线程里 `read_to_end`: 不在主线程排空的话, 子进程写满 pipe 缓冲区
/// 会阻塞在 write 上, `try_wait` 永远拿不到退出状态 → 正常程序被误判为挂死。
pub(crate) fn run_exe_bounded(path: &std::path::Path) -> (i32, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("run {}: {e}", path.display()));
    let mut out = child.stdout.take().expect("stdout piped");
    let mut err = child.stderr.take().expect("stderr piped");
    let out_join = std::thread::spawn(move || {
        let mut v: Vec<u8> = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut v);
        v
    });
    let err_join = std::thread::spawn(move || {
        let mut v: Vec<u8> = Vec::new();
        let _ = std::io::Read::read_to_end(&mut err, &mut v);
        v
    });
    let limit = exe_timeout_secs();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(limit);
    let status = loop {
        match child.try_wait().expect("try_wait") {
            Some(st) => break st,
            None => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // 等排空线程收尾, 否则它们会拿着已关闭的 fd 继续重试。
                    let _ = out_join.join();
                    let _ = err_join.join();
                    panic!(
                        "HANG: {} 未在 {limit}s 内退出 (很可能是优化器造成的死循环误编译)",
                        path.display()
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            },
        }
    };
    let stdout = out_join.join().expect("stdout reader thread");
    let stderr = err_join.join().expect("stderr reader thread");
    (status.code().unwrap_or(-1), stdout, stderr)
}

pub(crate) fn run_exe(path: &std::path::Path) -> i32 {
    run_exe_bounded(path).0
}

/// GCC 交叉验证: 同一份 C 源分别用 `gcc -O0` 与 dcc 编译链接并运行, 要求
/// **退出码相同**且 **stdout 逐字节一致**, 然后返回该退出码供调用方再断言具体值。
///
/// 为什么变参 ABI 用例必须这样测: 只断言"dcc 产物返回 0"时, caller 与 callee
/// 若把某一类参数错放到同一个位置 (两侧同错), 夹具依然自洽通过 —— 而这正是
/// ABI 互操作性最坏的失效形态。外部权威实现 (gcc) 的逐字节输出对照能把这类
/// "内部一致但与世不符"的错误照出来。
///
pub(crate) fn run_gcc_cross_check(name: &str, source: &str) -> i32 {
    let dir = std::env::temp_dir();
    let gsrc = dir.join(format!("dcc-xcheck-{name}-{}.c", temp_tag()));
    let gexe = dir.join(format!("dcc-xcheck-{name}-{}.gcc", temp_tag()));
    fs::write(&gsrc, source).expect("write C fixture for gcc");
    let gbuild = host_gcc_command()
        .args(["-O0", "-std=gnu23", "-w", "-o"])
        .arg(&gexe)
        .arg(&gsrc)
        .output()
        .expect("run gcc");
    let (dcompile, dexe) = run_compile_and_run(name, source);
    let _ = fs::remove_file(&gsrc);
    assert!(
        gbuild.status.success(),
        "gcc 应能编译 {name}: {}",
        String::from_utf8_lossy(&gbuild.stderr)
    );
    assert!(
        dcompile.status.success(),
        "dcc 应能编译 {name}: {}",
        String::from_utf8_lossy(&dcompile.stderr)
    );
    let (gcode, gstdout, _gerr) = run_exe_bounded(&gexe);
    let (dcode, dstdout, _derr) = run_exe_bounded(&dexe);
    let _ = fs::remove_file(&gexe);
    let _ = fs::remove_file(&dexe);
    assert_eq!(
        String::from_utf8_lossy(&gstdout),
        String::from_utf8_lossy(&dstdout),
        "{name}: gcc 与 dcc 的 stdout 不一致 (gcc_rc={gcode} dcc_rc={dcode})"
    );
    assert_eq!(gcode, dcode, "{name}: gcc 与 dcc 的退出码不一致");
    dcode
}

/// 带优化档位的 gcc 交叉对照: 同一 C 源由 `gcc -O0` 与 `dcc <dcc_flags>` 各自编译,
/// 要求 stdout 逐字节一致且退出码相同, 返回该退出码供调用方再断言具体值。
///
/// 为什么必须新添一个而不是复用 [`run_gcc_cross_check`]: 后者内部走
/// `run_compile_and_run`, 零参数 = **-O0**。本项目全部“优化夹具”（
/// `tests/integration/opt.rs` 里的 m16_*）就是这样“用 -O0 的结果当 -O2 的结论”:
/// 同一批夹具手动加 `-O2` 后有 5 个 SEGV/HANG/错值, 而门禁全绿。
/// 优化类测试的参照系必须是 gcc, 否则两个编译器“一致地错”依旧通过。
///
/// 运行两侧均走 [`run_exe_bounded`]: -O2 的误编译典型形态是死循环, 无上限时会把
/// 整个测试目标吊死而不是跑红。
pub(crate) fn run_gcc_cross_check_opt(name: &str, source: &str, dcc_flags: &[&str]) -> i32 {
    run_gcc_cross_check_opt_env(name, source, dcc_flags, &[])
}

pub(crate) fn run_gcc_cross_check_opt_env(
    name: &str,
    source: &str,
    dcc_flags: &[&str],
    envs: &[(&str, &str)],
) -> i32 {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let gsrc = dir.join(format!("dcc-xopt-{name}-{pid}.c"));
    let gexe = dir.join(format!("dcc-xopt-{name}-{pid}.gcc"));
    fs::write(&gsrc, source).expect("write C fixture for gcc");
    let gbuild = host_gcc_command()
        .args(["-O0", "-std=gnu23", "-w", "-o"])
        .arg(&gexe)
        .arg(&gsrc)
        .output()
        .expect("run gcc");
    let (dbuild, dexe) = run_compile_and_run_env(name, source, dcc_flags, envs);
    let _ = fs::remove_file(&gsrc);
    assert!(
        gbuild.status.success(),
        "{name} [{}]: gcc 应能编译: {}",
        dcc_flags.join(" "),
        String::from_utf8_lossy(&gbuild.stderr)
    );
    assert!(
        dbuild.status.success(),
        "{name} [{}]: dcc 应能编译: {}",
        dcc_flags.join(" "),
        String::from_utf8_lossy(&dbuild.stderr)
    );
    let (gcode, gstdout, _) = run_exe_bounded(&gexe);
    let (dcode, dstdout, _) = run_exe_bounded(&dexe);
    let _ = fs::remove_file(&gexe);
    let _ = fs::remove_file(&dexe);
    assert_eq!(
        String::from_utf8_lossy(&gstdout),
        String::from_utf8_lossy(&dstdout),
        "{name} [{}]: gcc 与 dcc 的 stdout 不一致 (gcc_rc={gcode} dcc_rc={dcode})",
        dcc_flags.join(" ")
    );
    assert_eq!(gcode, dcode, "{name} [{}]: gcc 与 dcc 的退出码不一致", dcc_flags.join(" "));
    dcode
}

/// 与 [`run_gcc_cross_check_opt`] 同一套路，但参照侧的 -O 档也能指定。
///
/// 为什么需要它：`__always_inline` 体里带 `"i"(形参)` 这一族写法（内核
/// `cpufeature.h` 的 `_static_cpu_has`）在 **gcc -O0 下 gcc 自己就报错**
/// `impossible constraint in 'asm'` —— GCC 在 -O0 的展开不把常量传给 asm 操作数。
/// 拿这种夹具跑「gcc -O0 对照」只会测到 gcc 的报错，而内核的真实档位是 -O2，
/// 所以两侧必须同档跑。返回两边一致的退出码供调用方再断言具体值。
pub(crate) fn run_gcc_cross_check_both_opts(
    name: &str,
    source: &str,
    gcc_flags: &[&str],
    dcc_flags: &[&str],
) -> i32 {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let gsrc = dir.join(format!("dcc-xboth-{name}-{pid}.c"));
    let gexe = dir.join(format!("dcc-xboth-{name}-{pid}.gcc"));
    fs::write(&gsrc, source).expect("write C fixture for gcc");
    let mut gbuild = host_gcc_command();
    gbuild
        .args(gcc_flags)
        .args(["-std=gnu23", "-w", "-o"])
        .arg(&gexe)
        .arg(&gsrc);
    let gbuild = gbuild.output().expect("run gcc");
    let (dbuild, dexe) = run_compile_and_run_flags(name, source, dcc_flags);
    let _ = fs::remove_file(&gsrc);
    assert!(
        gbuild.status.success(),
        "{name} [gcc {}]: gcc 应能编译: {}",
        gcc_flags.join(" "),
        String::from_utf8_lossy(&gbuild.stderr)
    );
    assert!(
        dbuild.status.success(),
        "{name} [{}]: dcc 应能编译: {}",
        dcc_flags.join(" "),
        String::from_utf8_lossy(&dbuild.stderr)
    );
    let (gcode, gstdout, _) = run_exe_bounded(&gexe);
    let (dcode, dstdout, _) = run_exe_bounded(&dexe);
    let _ = fs::remove_file(&gexe);
    let _ = fs::remove_file(&dexe);
    assert_eq!(
        String::from_utf8_lossy(&gstdout),
        String::from_utf8_lossy(&dstdout),
        "{name}: gcc({}) 与 dcc({}) 的 stdout 不一致 (gcc_rc={gcode} dcc_rc={dcode})",
        gcc_flags.join(" "),
        dcc_flags.join(" ")
    );
    assert_eq!(
        gcode,
        dcode,
        "{name}: gcc({}) 与 dcc({}) 的退出码不一致",
        gcc_flags.join(" "),
        dcc_flags.join(" ")
    );
    dcode
}

/// 带环境变量与档位的汇编输出：给「某条 pass 是否真的改变了产物」这类断言用。
///
/// 为什么必须有它：一次 pass 接进管线后，单测全绿并不能证明它到达了产物
/// （接入点放在管线末尾时，开与关的汇编逐字节相同）。唯一可信的证据是「关掉它，产物不一样」，
/// 而这需要一个能传 `DCC_OPT_SKIP` 的编译入口。
///
/// 返回 `(汇编文本, stderr)`：stderr 一并给出，是因为「诊断里说绑了谁」与「产物是否
/// 因此改变」是两个必须同时成立的证据，只看其中一个都会假绿。
pub(crate) fn compile_asm_text_with_env(
    name: &str,
    source: &str,
    flags: &[&str],
    envs: &[(&str, &str)],
) -> (String, String) {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let src = dir.join(format!("dcc-asmenv-{name}-{pid}.c"));
    let out = dir.join(format!("dcc-asmenv-{name}-{pid}.s"));
    fs::write(&src, source).expect("write C source");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-S").arg("-o").arg(&out);
    for f in flags {
        cmd.arg(f);
    }
    cmd.arg(&src);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let status = cmd.output().expect("run dcc");
    assert!(
        status.status.success(),
        "dcc 编译失败: {src:?}: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let text = fs::read_to_string(&out).unwrap_or_default();
    let err = String::from_utf8_lossy(&status.stderr).into_owned();
    let _ = fs::remove_file(src);
    let _ = fs::remove_file(out);
    (text, err)
}

/// 跨 TU ABI 互操作对照: 同一对 C 源 (provider 无 main, consumer 有 main)
/// 用 gcc / dcc **各自单独编译**后由主机 gcc 链接, 要求四种组合的 stdout
/// 逐字节一致且退出码相同:
///  (gcc|gcc) 参照基准、(dcc|dcc) 全 dcc、(gcc|dcc) 与 (dcc|gcc) 混合。
///
/// 为什么必须是四种而不是两个单文件对照: `run_gcc_cross_check` 里 caller 与
/// callee 由同一个编译器产出, 两侧**对称地**错 (例如把 `_Complex double` 的两个
/// SSE eightbyte 都塞进 xmm0, 或把聚合的第二字读漏) 时程序内部依然自洽、
/// 退出码依然 0 —— 只有让一侧的对象表示由另一个实现负责, ABI 约定才成为
/// 被检验的对象。混合链接正是 `_Complex` / 聚合传参这类缺陷的唯一真判据。
#[cfg(unix)]
pub(crate) fn run_gcc_two_tu_cross_check(name: &str, provider: &str, consumer: &str) -> i32 {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let psrc = dir.join(format!("dcc-2tu-{name}-{pid}-p.c"));
    let csrc = dir.join(format!("dcc-2tu-{name}-{pid}-c.c"));
    fs::write(&psrc, provider).expect("write provider");
    fs::write(&csrc, consumer).expect("write consumer");

    // obj 前缀 "g" = gcc 产出, "d" = dcc 产出
    let dcc_bin = env!("CARGO_BIN_EXE_dcc");
    let mut objs: Vec<(char, std::path::PathBuf)> = Vec::new();
    for (compiler, tag, extra) in [
        ("gcc", 'g', vec!["-O0", "-std=gnu23", "-w"]),
        (dcc_bin, 'd', vec!["-std=gnu23"]),
    ] {
        for (src, which) in [(&psrc, "p"), (&csrc, "c")] {
            let obj = dir.join(format!("dcc-2tu-{name}-{pid}-{tag}-{which}.o"));
            let mut cmd = Command::new(compiler);
            for f in &extra {
                cmd.arg(if compiler == "gcc" {
                    gcc_arg(compiler, f)
                } else {
                    f.to_string()
                });
            }
            let out = cmd
                .args(["-c", "-o"])
                .arg(&obj)
                .arg(src)
                .output()
                .unwrap_or_else(|e| panic!("{compiler} 编译 {name} 失败: {e}"));
            assert!(
                out.status.success(),
                "{compiler} 应能编译 {name} ({which}): {}",
                String::from_utf8_lossy(&out.stderr)
            );
            objs.push((tag, obj));
        }
    }
    let g = |tag: char, which: &str| -> &std::path::Path {
        objs.iter()
            .find(|(t, p)| {
                *t == tag
                    && p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .ends_with(&format!("-{which}.o"))
            })
            .map(|(_, p)| p.as_path())
            .expect("object produced above")
    };

    let run = |combo: &[&std::path::Path]| -> (i32, String) {
        let exe = dir.join(format!("dcc-2tu-{name}-{pid}-link.bin"));
        let mut cmd = Command::new("gcc");
        cmd.arg("-w");
        for o in combo {
            cmd.arg(o);
        }
        cmd.arg("-o").arg(&exe);
        let link = cmd.output().expect("host gcc link");
        assert!(
            link.status.success(),
            "{name}: 链接 {:?} 失败: {}",
            combo
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            String::from_utf8_lossy(&link.stderr)
        );
        let run = Command::new(&exe).output().expect("run linked exe");
        let _ = fs::remove_file(&exe);
        (
            run.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&run.stdout).into_owned(),
        )
    };

    // (gcc|gcc) 为参照, 其余三种都必须与它逐字节一致
    let want = run(&[g('g', "p"), g('g', "c")]);
    for (label, combo) in [
        ("dcc|dcc", vec![g('d', "p"), g('d', "c")]),
        ("gcc|dcc", vec![g('g', "p"), g('d', "c")]),
        ("dcc|gcc", vec![g('d', "p"), g('g', "c")]),
    ] {
        let got = run(&combo);
        assert_eq!(want.1, got.1, "{name}: {label} 组合的 stdout 与 gcc|gcc 参照不一致");
        assert_eq!(want.0, got.0, "{name}: {label} 组合的退出码与参照不一致");
    }
    for (_, obj) in &objs {
        let _ = fs::remove_file(obj);
    }
    let _ = fs::remove_file(&psrc);
    let _ = fs::remove_file(&csrc);
    want.0
}

/// C++ 夹具的 g++ 逐字节 + 退出码对照。实现**完全委派**
/// [`cpp_coroutine_cross_check`] (同一真源: g++ -std=c++20 参照、`dcc -c`、
/// 主机 gcc 链接、3 轮自洽), 只是换个与协程无关的名字 —— 块名/迭代序
/// 驱动的后端 (switch `case_<v>` 前缀匹配) 同样需要多轮自洽。
#[cfg(unix)]
pub(crate) fn cpp_gcc_cross_check(name: &str, source: &str) {
    cpp_coroutine_cross_check(name, source)
}

#[cfg(unix)]
pub(crate) fn run_sanitized_binary(
    name: &str,
    source: &str,
    flags: &[&str],
) -> (std::process::Output, std::process::Output, String, std::path::PathBuf) {
    run_sanitized_binary_env(name, source, flags, &[])
}

/// 同上，但把环境变量下发给 dcc 子进程（`DCC_MSAN_RUNTIME` 这类旋钮）。
///
/// 为什么不在这里用 `std::env::set_var`：本套件跑在同一个 `cargo test` 进程里，
/// 改进程环境会污染并发用例，`src/env_hygiene_tests.rs` 会直接点名。
#[cfg(unix)]
pub(crate) fn run_sanitized_binary_env(
    name: &str,
    source: &str,
    flags: &[&str],
    envs: &[(&str, &str)],
) -> (std::process::Output, std::process::Output, String, std::path::PathBuf) {
    let (compile, exe_path) = run_compile_and_run_env(name, source, flags, envs);
    assert!(
        compile.status.success(),
        "dcc should compile {name}: {}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&exe_path)
        .output()
        .unwrap_or_else(|e| panic!("run {name} binary: {e}"));
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    (compile, run, log, exe_path)
}

#[cfg(unix)]
pub(crate) fn assert_runtime_fails_with(run: &std::process::Output, log: &str, needles: &[&str]) {
    assert!(
        !run.status.success(),
        "sanitized binary should fail at runtime, rc={:?}, log={log}",
        run.status.code()
    );
    assert!(
        needles.iter().any(|needle| log.contains(needle)),
        "runtime log should contain one of {needles:?}: {log}"
    );
}

#[cfg(unix)]
pub(crate) fn assert_exit_code(run: &std::process::Output, code: i32, log: &str) {
    assert_eq!(
        run.status.code().unwrap_or(-1),
        code,
        "unexpected sanitizer handler exit code, log={log}"
    );
}

pub(crate) fn tool_exists(name: &str) -> bool {
    Command::new("sh")
        .args(["-c", &format!("command -v {name} >/dev/null 2>&1")])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// 本机 gcc 若没装 sanitizer runtime（`-print-file-name=libasan_preinit.o`
/// 只回名字、不回路径），返回发行版 gcc 库目录的 `-B` 参数；否则返回空。
/// 供测试里**直接调用 gcc 链接**的那几处使用（dcc 自己链接时 driver 已兜底）。
pub(crate) fn sanitizer_gcc_extra_args() -> Vec<String> {
    let out = match Command::new("gcc")
        .args(["-print-file-name=libasan_preinit.o"])
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if std::path::Path::new(&p).is_absolute() && std::path::Path::new(&p).exists() {
        return Vec::new();
    }
    let base = std::path::Path::new("/usr/lib/gcc/x86_64-linux-gnu");
    let mut vers: Vec<String> = match std::fs::read_dir(base) {
        Ok(rd) => rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|v| {
                let d = base.join(v);
                d.join("libasan_preinit.o").exists() || d.join("libubsan_preinit.o").exists()
            })
            .collect(),
        Err(_) => return Vec::new(),
    };
    vers.sort();
    match vers.last() {
        Some(v) => vec![format!("-B{}/", base.join(v).display())],
        None => Vec::new(),
    }
}

pub(crate) fn qemu_runtime_target(
    name: &str,
    target: &str,
    qemu: &str,
    expected: i32,
    source: &str,
) -> Option<()> {
    if !tool_exists(qemu) {
        eprintln!("skip {target} runtime: {qemu} not found");
        return None;
    }
    // 非宿主目标要能链接出可执行文件, 必须有该目标的 gcc (dcc::driver::cross_linker_prefix)。
    // 缺它时链接期会报 `Relocations in generic ELF (EM: ...)` —— 那是**环境不具备**,
    // 不是后端 ABI 错, 所以这里诚实跳过而不是让它红。
    let arch = dcc::cli::TargetTriple::parse(target)
        .ok()
        .map(|t| t.arch)
        .unwrap_or(dcc::cli::TargetTriple::host().arch);
    if arch != dcc::cli::TargetTriple::host().arch {
        if let Some(prefix) = dcc::driver::cross_linker_prefix(arch) {
            let cross_gcc = format!("{prefix}gcc");
            if !tool_exists(&cross_gcc) {
                eprintln!("skip {target} runtime: {cross_gcc} not found (交叉工具链未安装)");
                return None;
            }
        }
    }
    run_qemu(name, target, qemu, expected, source)
}

fn run_qemu(name: &str, target: &str, qemu: &str, expected: i32, source: &str) -> Option<()> {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let exe_path = dir.join(format!("dcc-{name}-{}", temp_tag()));
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["--target", target, "-o"])
        .arg(&exe_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    assert!(
        output.status.success(),
        "target {target}: compile failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut q = Command::new(qemu);
    // qemu 需要目标 sysroot 才能找到 `ld-linux-<arch>.so.1`; 不传 `-L` 会得到
    // `Could not open '/lib/ld-linux-aarch64.so.1'` + 退出码 255, 那样测的是
    // "qemu 能否启动" 而不是后端的 ABI。
    let sysroot = format!("/usr/{target}");
    if std::path::Path::new(&sysroot).exists() {
        q.arg("-L").arg(&sysroot);
    }
    let run = q.arg(&exe_path).output().expect("run qemu");
    let _ = fs::remove_file(&exe_path);
    assert_eq!(
        run.status.code().unwrap_or(-1),
        expected,
        "target {target}: runtime stderr={} stdout={}",
        String::from_utf8_lossy(&run.stderr),
        String::from_utf8_lossy(&run.stdout)
    );
    Some(())
}

pub(crate) fn compile_legacy_asm_object(name: &str, source: &str) -> (Vec<u8>, String) {
    let (output, obj_path) = run_object_test(name, source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(!stderr.contains("emitted as nop"), "unexpected nop fallback: {stderr}");

    let obj = fs::read(&obj_path).expect("read object file");
    let text = elf64_section_data(&obj, ".text")
        .expect("missing .text section")
        .to_vec();
    let dump = Command::new("objdump")
        .args(["-d"])
        .arg(&obj_path)
        .output()
        .expect("objdump");
    let _ = fs::remove_file(&obj_path);
    assert!(dump.status.success(), "objdump -d failed");
    let disasm = String::from_utf8_lossy(&dump.stdout).into_owned();
    (text, disasm)
}

pub(crate) fn assert_bytes_present(text: &[u8], needle: &[u8], label: &str) {
    assert!(
        text.windows(needle.len()).any(|w| w == needle),
        "missing {label} bytes {needle:02x?} in .text {text:02x?}"
    );
}

/// 与 `assert_bytes_present` 相同，但允许 needle 里的某些字节是通配（`None`）。
///
/// 用于「指令存在性」判据：`mov %rbx, disp8(%r13)` 的 disp8 由帧布局决定，
/// 布局调整时判据不该跟着改；要钉的是这条保存本身没被 patch 成 nop。
pub(crate) fn assert_bytes_present_pattern(text: &[u8], needle: &[Option<u8>], label: &str) {
    let ok = text
        .windows(needle.len())
        .any(|w| w.iter().zip(needle).all(|(b, n)| n.is_none_or(|n| *b == n)));
    assert!(
        ok,
        "missing {label} bytes {:02x?} in .text",
        needle.iter().map(|b| b.unwrap_or(0)).collect::<Vec<u8>>()
    );
}

pub(crate) fn assert_disasm_present(disasm: &str, needle: &str) {
    assert!(disasm.contains(needle), "missing disassembly pattern `{needle}`:\n{disasm}");
}

/// C++ 前端集成测试: 编译 .cpp 到 .o (m17_* fixture 用)
/// 与 run_object_test 类似, 但显式写 .cpp 扩展名以触发 C++ 前端.
pub(crate) fn run_cpp_object_test(
    name: &str,
    source: &str,
) -> (std::process::Output, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-cpp-{name}-{}.cpp", temp_tag()));
    let object_path = dir.join(format!("dcc-cpp-{name}-{}.o", temp_tag()));
    fs::write(&source_path, source).expect("write C++ fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    (output, object_path)
}

/// 用主机 g++ 把 dcc 产出的 .o 链接成可执行文件并运行, 返回退出码.
/// 链接失败返回 -2, 主机没有 g++ 返回 -100 (便于和夹具自身的断言退出码区分).
#[allow(dead_code)]
pub(crate) fn host_link_cpp_object_and_run(name: &str, object: &std::path::Path) -> i32 {
    host_link_cpp_object_and_run_capture(name, object).0
}

/// `nm -S --defined-only` 的 (类型, 名字, 尺寸) 三元组.
///
/// 供夹具断言「该重载**有定义**」而不是只看到一条调用: 只按字符串 grep 会把
/// `U` 与 `W` 混在一起, 尺寸也读不出来.
#[allow(dead_code)]
pub(crate) fn defined_symbols(object: &std::path::Path) -> Vec<(String, String, u64)> {
    let out = Command::new("nm")
        .args(["-S", "--defined-only"])
        .arg(object)
        .output()
        .expect("run nm");
    assert!(out.status.success(), "nm 失败: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let _addr = fields.next()?;
            let size = u64::from_str_radix(fields.next()?, 16).ok()?;
            let ty = fields.next()?.to_string();
            let name = fields.next()?.to_string();
            Some((ty, name, size))
        })
        .collect()
}

/// 与 [`host_link_cpp_object_and_run`] 同一座链接通道, 但把运行期 stdout 一并交回:
/// 夹具的判据是输出文本时走这一座.
#[allow(dead_code)]
pub(crate) fn host_link_cpp_object_and_run_capture(
    name: &str,
    object: &std::path::Path,
) -> (i32, String) {
    link_and_run_cpp_object(name, object, false)
}

/// 同上, 并额外链上 dcc 的 C++ 运行时 (`src/cpp/stdlib/runtime/dccpp_runtime.c`).
///
/// `dcc -c` 不打包运行时; 用到 `std::string` 这类替身头的夹具会引用
/// `dccpp_string_*`, 只经宿主 g++ 链接会留 undefined reference.
/// 运行时必须用 **C 编译器** 预编: 把 `.c` 直接丢给 g++ 会按 C++ mangling
/// `dccpp_*`, 反而自造 undefined reference (与
/// `tests/cpp_abi_gcc_cross_check.rs` / `scripts/cpp/abi_gcc_cross_check.sh` 同一理由).
#[allow(dead_code)]
pub(crate) fn host_link_cpp_object_and_run_capture_with_runtime(
    name: &str,
    object: &std::path::Path,
) -> (i32, String) {
    link_and_run_cpp_object(name, object, true)
}

fn link_and_run_cpp_object(
    name: &str,
    object: &std::path::Path,
    with_runtime: bool,
) -> (i32, String) {
    if Command::new("g++").arg("--version").output().is_err() {
        return (-100, String::new());
    }
    let dir = std::env::temp_dir().join(format!("dcc-cpp-link-{name}-{}", temp_tag()));
    let _ = fs::create_dir_all(&dir);
    let exe = dir.join("a.out");
    let mut link = Command::new("g++");
    link.arg("-no-pie").arg("-o").arg(&exe).arg(object);
    if with_runtime {
        let rt = dir.join("dccpp_runtime.o");
        let rt_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/cpp/stdlib/runtime/dccpp_runtime.c");
        let cc = std::env::var("CC_BIN").unwrap_or_else(|_| "gcc".to_string());
        let built = Command::new(&cc)
            .args(["-std=gnu11", "-O0", "-c", "-o"])
            .arg(&rt)
            .arg(&rt_src)
            .output()
            .expect("run cc on dccpp_runtime.c");
        if !built.status.success() {
            let _ = fs::remove_dir_all(&dir);
            return (-101, String::from_utf8_lossy(&built.stderr).to_string());
        }
        link.arg(&rt).arg("-lstdc++");
    }
    let link = link.output().expect("run g++");
    if !link.status.success() {
        let _ = fs::remove_dir_all(&dir);
        return (-2, String::from_utf8_lossy(&link.stderr).to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe, fs::Permissions::from_mode(0o755));
    }
    let run = Command::new(&exe)
        // 宿主环境（IDE/agent）会注入它自带的 libstdc++ 路径；可执行文件是用系统
        // g++ 链接的，混用两套 libstdc++ 会让 libstdc++ 的 `__dynamic_cast` 与
        // dcc 发射的 typeinfo 布局对不上（实测 SIGSEGV），与代码生成无关。
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run exe");
    let _ = fs::remove_dir_all(&dir);
    (
        run.status.code().unwrap_or(-3),
        String::from_utf8_lossy(&run.stdout).to_string(),
    )
}

/// 配套真值: 用主机 g++ **原生**编译并运行同一 C++ 夹具, 返回退出码.
/// 与 `host_link_cpp_object_and_run` 配对使用: 后者跑的是 dcc 产出的代码,
/// 前者是 g++ 自己的代码, 两者退出码必须相等. 主机无 g++ 返回 -100,
/// g++ 编译失败返回 -4 (与 dcc 侧的 -1/-2/-3 区分).
#[allow(dead_code)]
pub(crate) fn gxx_native_cpp_exit_code(name: &str, source: &str) -> i32 {
    if Command::new("g++").arg("--version").output().is_err() {
        return -100;
    }
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-gxx-native-{name}-{}.cpp", temp_tag()));
    let exe = dir.join(format!("dcc-gxx-native-{name}-{}.bin", temp_tag()));
    fs::write(&src, source).expect("write g++ fixture");
    let compile = Command::new("g++")
        .arg("-std=c++17")
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("run g++");
    let _ = fs::remove_file(&src);
    if !compile.status.success() {
        eprintln!("g++ native compile failed: {}", String::from_utf8_lossy(&compile.stderr));
        return -4;
    }
    // 与 `host_link_cpp_object_and_run` 同一份环境口径：两侧都不许吃注入的库路径。
    let run = Command::new(&exe)
        .env_remove("LD_LIBRARY_PATH")
        .output()
        .expect("run exe");
    let _ = fs::remove_file(&exe);
    run.status.code().unwrap_or(-3)
}

/// dcc -c + 主机 gcc 链接 + 运行. 用于验证运行时行为 (libc 调用等).
/// 返回 (编译输出, 链接+运行退出码). 退出码 0 表示通过.
/// link_extra_args: 传给 gcc 的额外参数 (如 "-lm" 用于 libm 转发).
pub(crate) fn run_host_link_and_run(name: &str, source: &str) -> (std::process::Output, i32) {
    run_host_link_and_run_with(name, source, &[])
}

pub(crate) fn run_host_link_and_run_with(
    name: &str,
    source: &str,
    link_extra_args: &[&str],
) -> (std::process::Output, i32) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-link-{name}-{}.c", temp_tag()));
    let object_path = dir.join(format!("dcc-link-{name}-{}.o", temp_tag()));
    let exe_path = dir.join(format!("dcc-link-{name}-{}", temp_tag()));
    fs::write(&source_path, source).expect("write C fixture");
    let compile = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-c", "-o"])
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(&source_path);
    if !compile.status.success() {
        let _ = fs::remove_file(&object_path);
        return (compile, -1);
    }
    let link = Command::new("gcc")
        .args(["-o"])
        .arg(&exe_path)
        .arg(&object_path)
        .args(link_extra_args)
        .output()
        .expect("run gcc");
    let _ = fs::remove_file(&object_path);
    if !link.status.success() {
        let combined = std::process::Output {
            status: link.status,
            stdout: compile.stdout,
            stderr: {
                let mut s = compile.stderr;
                s.extend_from_slice(b"\n--- link ---\n");
                s.extend_from_slice(&link.stderr);
                s
            },
        };
        return (combined, -2);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755));
    }
    let run = Command::new(&exe_path).output().expect("run exe");
    let _ = fs::remove_file(&exe_path);
    let code = run.status.code().unwrap_or(-3);
    (compile, code)
}

/// 解析外部 GCC 源码树位置 (供 libdecnumber / cc1plus 两个集成用例共用).
///
/// 契约:
///   - `GCC_SRC` 指向真实源码树且含 `required_subdir` → `Some(tree)`;
///   - 否则: 打印一行 SKIP 并返回 `None` (本机无 GCC 树时 `cargo test` 仍全绿,
///     与仓内其他依赖外部工具的用例同一写法).
#[cfg(unix)]
pub(crate) fn gcc_src_tree_or_skip(required_subdir: &str) -> Option<std::path::PathBuf> {
    let tree = std::env::var("GCC_SRC").ok().map(std::path::PathBuf::from);
    if let Some(p) = tree {
        if p.join(required_subdir).exists() {
            return Some(p);
        }
    }
    eprintln!(
        "SKIP: GCC source tree with `{required_subdir}/` not found (GCC_SRC={:?})",
        std::env::var("GCC_SRC").ok()
    );
    None
}

/// 从汇编文本中提取 `funcname:` 到下一个 `.size funcname, .-funcname` 的内容
pub(crate) fn extract_function_body(asm: &str, name: &str) -> String {
    let label = format!("\n{name}:\n");
    let start = match asm.find(&label) {
        Some(s) => s + 1, // skip the leading '\n'
        None => return String::new(),
    };
    let end_marker = format!(".size {name}, .-{name}");
    let end = asm[start..]
        .find(&end_marker)
        .map(|i| start + i)
        .unwrap_or(asm.len());
    asm[start..end].to_string()
}

/// 通用工具：编译一个 C 源文件并返回 output + 可执行路径
#[allow(dead_code)]
pub(crate) fn run_compile_o(
    name: &str,
    source: &str,
    opt: &str,
) -> (std::process::Output, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let exe_path = dir.join(format!("dcc-{name}-{}", temp_tag()));
    fs::write(&source_path, source).expect("write C fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-std=gnu23", opt, "-o"])
        .arg(&exe_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&exe_path, fs::Permissions::from_mode(0o755));
    }
    (output, exe_path)
}

/// 编到**可重定位对象**并可以带 env 旋钮（布局类改动的结构判据用）。
///
/// 为什么用对象而不是可执行文件：旋钮只改一个函数内部的排布时，链接后的总大小很可能
/// 一字不变（外置一条冷边是一个 jcc + 一个 jmp 换了位置），拿尺寸当判据会漏；而
/// `.text` 的**字节序列**一定变。于是「旋钮真的动了」与「旋钮不该动的地方没动」
/// 两类判据都能用同一条命令表达。
pub(crate) fn run_compile_object_env(
    name: &str,
    source: &str,
    opt: &str,
    envs: &[(&str, &str)],
) -> (std::process::Output, Vec<u8>) {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let obj_path = dir.join(format!("dcc-{name}-{}-{}.o", temp_tag(), env_tag(envs)));
    fs::write(&source_path, source).expect("write C fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.args(["-std=gnu23", opt, "-c"]);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let output = cmd
        .args(["-o"])
        .arg(&obj_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    let bytes = fs::read(&obj_path).unwrap_or_default();
    let _ = fs::remove_file(obj_path);
    (output, bytes)
}

// kernel object corpus

pub(crate) fn assert_kernel_corpus_object(rel: &str, expected_symbol: &str) {
    let path = fixtures_dir().join("corpus").join(rel);
    let obj = fs::read(&path).unwrap_or_else(|e| panic!("missing corpus object {path:?}: {e}"));
    assert!(obj.len() >= 64, "object too small: {path:?}");
    assert_eq!(&obj[0..4], &[0x7f, b'E', b'L', b'F'], "bad ELF magic: {path:?}");
    assert_eq!(obj[4], 2, "expected ELF64 class: {path:?}");
    assert_eq!(obj[5], 1, "expected little-endian ELF: {path:?}");
    let kind = u16::from_le_bytes([obj[16], obj[17]]);
    let machine = u16::from_le_bytes([obj[18], obj[19]]);
    assert_eq!(kind, 1, "expected ET_REL object: {path:?}");
    assert_eq!(machine, 0x3e, "expected EM_X86_64 object: {path:?}");

    let sections = elf64_sections(&obj);
    for section in [
        ".text",
        ".symtab",
        ".strtab",
        ".orc_unwind",
        ".orc_unwind_ip",
    ] {
        let (_, _, size) = sections
            .get(section)
            .unwrap_or_else(|| panic!("missing section {section} in {path:?}"));
        assert!(*size > 0, "empty section {section} in {path:?}");
    }

    let funcs = elf64_func_symbols(&obj);
    assert!(
        funcs
            .iter()
            .any(|(name, _, size)| name == expected_symbol && *size > 0),
        "missing expected function {expected_symbol} in {path:?}: {funcs:?}"
    );
}

/// 模板 / 别名模板 / 协程-awaitor 夹具的统一交叉验证.
///
/// 与 `gxx_native_cpp_exit_code` 的区别: 那个固定用 `-std=c++17`, 而本域夹具都是
/// C++20 语法 (模板别名 / concepts / 协程). 流程:
///   1. `g++ -std=c++20` 必须**接受**夹具 (否则夹具只是 dcc 方言, 失去意义);
///   2. `g++ -std=c++20` 编译运行得参照退出码;
///   3. `dcc -c` + host g++ 链接 + 运行, 退出码必须与参照相等.
///
/// 夹具把每个验证点编成 `return N`, 所以退出码相等就是逐条语义一致.
/// 主机无 g++ 时降级为"dcc 侧必须 exit 0".
#[cfg(unix)]
pub(crate) fn cpp_std20_exit_code_cross_check(name: &str, source: &str) {
    let dir = std::env::temp_dir();
    let src = dir.join(format!("dcc-cpp-{name}-{}.cpp", temp_tag()));
    fs::write(&src, source).expect("write fixture");
    let reference: Option<i32> = if Command::new("g++").arg("--version").output().is_ok() {
        let exe = dir.join(format!("dcc-cpp-{name}-{}-ref.bin", temp_tag()));
        let g = Command::new("g++")
            .args(["-std=c++20", "-o"])
            .arg(&exe)
            .arg(&src)
            .output()
            .expect("run g++");
        assert!(
            g.status.success(),
            "{name}: g++ -std=c++20 必须接受该夹具: {}",
            String::from_utf8_lossy(&g.stderr)
        );
        let run = Command::new(&exe)
            .output()
            .expect("run g++ reference binary");
        let _ = fs::remove_file(&exe);
        Some(run.status.code().unwrap_or(-3))
    } else {
        None
    };
    let _ = fs::remove_file(&src);

    let (out, obj) = run_cpp_object_test(name, source);
    assert!(
        out.status.success(),
        "{name}: dcc -c 失败: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got = host_link_cpp_object_and_run(name, &obj);
    let _ = fs::remove_file(&obj);
    match reference {
        Some(want) => assert_eq!(
            got, want,
            "{name}: dcc 退出码 {got} 与 g++ -std=c++20 的 {want} 不一致 (夹具内 `return N` 逐条对应验证点)"
        ),
        None => assert_eq!(got, 0, "{name}: 无 g++ 参照, dcc 侧必须 exit 0 (实得 {got})"),
    }
}

// Section 11.4: x86_64 SysV va_arg 全栈支持

pub(crate) const VA_LIST_TYPEDEF: &str = "typedef __builtin_va_list va_list;\n";

// 协程真状态机 / modules BMF / GCC ABI 运行时

/// C++20 协程三测试共用的交叉验证骨架.
///
/// 流程: 夹具先经 `g++ -std=c++20` 编译并运行作为**参照基准** (宿主无 g++ 则降级为
/// 只看 dcc 自己), 然后 `dcc -c` + host gcc 链接 + 运行, 比对退出码与 stdout.
///
/// 为什么还跑 **3 遍** dcc: 协程状态机是一个多臂 switch CFG, 一旦后端某处用
/// HashMap 迭代序驱动块名匹配 (`case_<v>` 前缀查找就是实测踩到的坑), 同一份源码
/// 每次进程会得到不同代码而退出码随机翻转. 只跑一遍能偶然对上 g++, 掩盖这类 bug.
pub(crate) fn cpp_coroutine_cross_check(name: &str, source: &str) {
    let dir = std::env::temp_dir();
    let src_path = dir.join(format!("dcc-cpp-{name}-{}.cpp", temp_tag()));
    fs::write(&src_path, source).expect("write C++ coroutine fixture");

    let mut reference: Option<(i32, String)> = None;
    if Command::new("g++").arg("--version").output().is_ok() {
        let ref_bin = dir.join(format!("dcc-cpp-{name}-{}-ref.bin", temp_tag()));
        let g = Command::new("g++")
            .args(["-std=c++20", "-o"])
            .arg(&ref_bin)
            .arg(&src_path)
            .output()
            .expect("run g++");
        // 夹具必须是标准 C++20: g++ 拒收即夹具退化成方言子集, 直接失败.
        assert!(
            g.status.success(),
            "{name}: g++ -std=c++20 必须接受该夹具: {}",
            String::from_utf8_lossy(&g.stderr)
        );
        let grun = Command::new(&ref_bin)
            .output()
            .expect("run g++ reference binary");
        let _ = fs::remove_file(&ref_bin);
        reference = Some((
            grun.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&grun.stdout).to_string(),
        ));
    }

    let obj = dir.join(format!("dcc-cpp-{name}-{}.o", temp_tag()));
    let mut dcc_run: Option<(i32, String)> = None;
    for round in 0..3 {
        let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
            .args(["-c", "-o"])
            .arg(&obj)
            .arg(&src_path)
            .output()
            .expect("run dcc");
        assert!(
            out.status.success(),
            "{name}: dcc -c 失败 (round {round}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let exe = dir.join(format!("dcc-cpp-{name}-{}.bin", temp_tag()));
        let link = Command::new("gcc")
            .arg(&obj)
            .arg("-o")
            .arg(&exe)
            .output()
            .expect("host gcc link");
        assert!(
            link.status.success(),
            "{name}: link 失败: {}",
            String::from_utf8_lossy(&link.stderr)
        );
        let run = Command::new(&exe).output().expect("run coroutine binary");
        let _ = fs::remove_file(&exe);
        let got = (
            run.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&run.stdout).to_string(),
        );
        if let Some(prev) = &dcc_run {
            assert_eq!(
                prev, &got,
                "{name}: dcc 自洽性破坏 (round {round} 与 round 0 结果不同, 通常是后端顺序依赖)"
            );
        }
        dcc_run = Some(got);
    }
    let _ = fs::remove_file(&obj);
    let _ = fs::remove_file(&src_path);
    let got = dcc_run.expect("dcc run result");
    match reference {
        Some(want) => {
            assert_eq!(
                want.0, got.0,
                "{name}: dcc 退出码 {} 与 g++ {} 不一致 (夹具内 `return N` 逐条对应验证点)",
                got.0, want.0
            );
            assert_eq!(want.1, got.1, "{name}: dcc stdout 与 g++ 不一致");
        },
        None => assert_eq!(got.0, 0, "{name}: 无 g++ 参照, dcc 侧必须 exit 0"),
    }
}

/// 在 `dir` 里写 `<name>.cpp` 并用 dcc 编译为 `<name>.o`.
/// `emit_bmf` = true 时附 `--emit-module-file=<dir>/<name>.bmf`.
/// 返回子进程 Output (调用方自行断言 status / 读 stderr).
#[cfg(unix)]
pub(crate) fn dcc_compile_module(
    dir: &std::path::Path,
    name: &str,
    src: &str,
    emit_bmf: bool,
) -> std::process::Output {
    let sp = dir.join(format!("{}.cpp", name));
    fs::write(&sp, src).unwrap_or_else(|e| panic!("write {}: {}", sp.display(), e));
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.args(["-c", "-o"])
        .arg(dir.join(format!("{}.o", name)))
        .arg(&sp);
    if emit_bmf {
        cmd.arg(format!("--emit-module-file={}", dir.join(format!("{}.bmf", name)).display()));
    }
    cmd.output()
        .unwrap_or_else(|e| panic!("run dcc on {}: {}", name, e))
}

/// 用 host gcc 链接若干 .o 并运行, 返回退出码 (链接失败 = -2).
#[cfg(unix)]
pub(crate) fn host_link_objects_and_run(
    exe: &std::path::Path,
    objs: &[&std::path::Path],
    cxx: bool,
) -> i32 {
    let linker = if cxx { "g++" } else { "gcc" };
    let mut cmd = Command::new(linker);
    for o in objs {
        cmd.arg(o);
    }
    cmd.arg("-o").arg(exe);
    let link = cmd
        .output()
        .unwrap_or_else(|e| panic!("run {}: {}", linker, e));
    if !link.status.success() {
        eprintln!("{} link failed: {}", linker, String::from_utf8_lossy(&link.stderr));
        return -2;
    }
    let run = Command::new(exe)
        .output()
        .unwrap_or_else(|e| panic!("run {}: {}", exe.display(), e));
    run.status.code().unwrap_or(-1)
}

// =====================================================================
// C++ 三态路径 (`--cxx-native=off|on|auto`) 集成测试助手.
// =====================================================================
//
// 这些测试覆盖 plain class / free function (端到端) 与
// throw/catch, 锁住 driver 调度的对外契约.
// Step 2 (债务 D1) 之后 native 是**唯一**的 C++ 产物路径, 契约变为:
//
//   - `--cxx-native=off`   : 请求的 legacy 后端已删除 → 硬报 E0505, 不得产出 `.o`
//   - `--cxx-native=on`    : 必须走 native 路径 (dcc 内置 codegen)
//   - `--cxx-native=auto`  : 同样只有 native; native 接不住 → E0500 (不再回落)
//   - verbose 输出应报告每次调度的最终路径与 reason, 便于审计
//
// 这些测试假定机器有 host `cc` (gcc / clang). CI 无 host cc 时整段
// 跳过, 不视为失败.

#[cfg(unix)]
pub(crate) fn host_cc_available() -> bool {
    std::process::Command::new("cc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(unix)]
pub(crate) fn run_cpp_with_mode(
    name: &str,
    source: &str,
    mode: &str,
) -> Option<(std::process::Output, std::path::PathBuf)> {
    let dir = std::env::temp_dir();
    let source_path = dir.join(format!("dcc-cppmode-{name}-{}.cpp", temp_tag()));
    let object_path = dir.join(format!("dcc-cppmode-{name}-{}.o", temp_tag()));
    fs::write(&source_path, source).expect("write cpp fixture");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"))
        .arg("-c")
        .arg(format!("--cxx-native={}", mode))
        .arg("-v")
        .arg("-o")
        .arg(&object_path)
        .arg(&source_path)
        .output()
        .expect("run dcc");
    let _ = fs::remove_file(source_path);
    if output.status.success() {
        Some((output, object_path))
    } else {
        let _ = fs::remove_file(&object_path);
        Some((output, object_path))
    }
}

#[cfg(unix)]
pub(crate) fn path_decision_in(stderr: &[u8]) -> &'static str {
    let s = String::from_utf8_lossy(stderr);
    for line in s.lines() {
        if line.contains("c++ backend decision") {
            // Step 2 (D1): `path=legacy-removed` 里含 "legacy" 子串, 必须先于
            // `path=native` 之外单独判一次, 否则会把"请求了已删除的后端"
            // 误读成一条真实存在的 legacy 路径。
            if line.contains("path=legacy-removed") {
                return "legacy-removed";
            }
            if line.contains("path=native") {
                return "native";
            }
        }
    }
    "unknown"
}

// 以下助手由 `tests/integration/*.rs` 上移（主题子文件里 `^fn` 数必须 ==
// `#[test]` 数 —— 被多条用例共用的助手不属于主题文件）。函数体逐字保持原语义，
// 只把可见性收敛成 `pub(crate)`、并把原先依赖壳 `use std::env` 的写法改成全路径。
// 每个助手的判据类别登记在 `scripts/fixtures/coverage_index.sh` 头部的推断表里。

/// 取某个函数的 asm 函数体（从 `<name>:` 到下一个行首标签或伪指令行）。
///
/// 两条 `seg_qualifier_*` 用例共用这一份：段前缀的断言必须**逐函数**做，全局计数会被
/// 别人的前缀凑数（把无关函数的前缀数进去就看不出某个形状真的没发）。保留 `seg_`
/// 前缀是因为主题子文件被壳以 `include!` 文本级注入同一个 crate，泛用名会互相撞车。
pub(crate) fn seg_asm_body(asm_text: &str, name: &str) -> String {
    let mut out = String::new();
    let mut hit = false;
    for line in asm_text.lines() {
        if line.trim_end() == format!("{}:", name) {
            hit = true;
            continue;
        }
        if !hit {
            continue;
        }
        // 下一个行首标签（助记符行都以空白开头）就是本函数结束。
        let is_label = !line.starts_with(' ')
            && !line.starts_with('\t')
            && !line.starts_with('.')
            && line.trim_end().ends_with(':');
        let is_section = !line.starts_with(' ') && !line.starts_with('\t') && line.starts_with('.');
        if is_label || is_section {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub(crate) fn seg_has_prefix(body: &str) -> bool {
    body.contains("%gs:") || body.contains("%fs:")
}

/// 把降级夹具编译一次, 返回 (stderr, 是否成功, .o 路径, .s 路径)。
///
/// 自 `tests/integration/c_asm.rs` 上移：7 条 `asm_fallback_*` 用例共用这一份编链动作，
/// 本身不跑产物 —— 判据面在调用方（看 stderr / 产物形态）。
pub(crate) fn asm_fallback_compile(
    tag: &str,
    extra: &[&str],
    out_ext: &str,
) -> (String, bool, std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let stem = format!("dcc-asm-fallback-{tag}-{}", temp_tag());
    let obj_path = dir.join(format!("{stem}{out_ext}"));
    let text_path = dir.join(format!("{stem}.s"));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/asm/asm_fallback_gas.c");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-c")
        .arg("-o")
        .arg(&obj_path)
        .args(extra)
        .arg(&fixture);
    let output = cmd.output().expect("run dcc");
    (
        String::from_utf8_lossy(&output.stderr).to_string(),
        output.status.success(),
        obj_path,
        text_path,
    )
}

/// 解析 ELF64 的 `SHT_RELA` 节（24 字节条目），返回 `(r_offset, 符号索引, 类型, 加数)`。
///
/// 为何不走 `readelf -s`/`-r` 的文本：本机 zh_CN.UTF-8 下 readelf 把 `STT_GNU_IFUNC`
/// 打成 `<操作系统专用>：10`（同一个词在 exe 里又打成 `IFUNC`），任何 `grep IFUNC` 的
/// 判据都会随 locale 假红/假绿。`ELF64_R_SYM` 是 r_info 的**高 32 位**、`ELF64_R_TYPE`
/// 是低 32 位（写反了会得到「每个 PC32 都指向 sym 2」这种看起来能自洽的错读数）。
/// （自 `tests/integration/c_attr_builtin.rs` 上移：`c_link_debug.rs` 也在用。）
pub(crate) fn elf64_rela(data: &[u8], section: &str) -> Vec<(u64, u32, u32, i64)> {
    let Some(raw) = elf64_section_data(data, section) else {
        return Vec::new();
    };
    raw.as_chunks::<24>()
        .0
        .iter()
        .map(|e| {
            let info = u64::from_le_bytes(e[8..16].try_into().unwrap());
            (
                u64::from_le_bytes(e[0..8].try_into().unwrap()),
                (info >> 32) as u32,
                (info & 0xffff_ffff) as u32,
                i64::from_le_bytes(e[16..24].try_into().unwrap()),
            )
        })
        .collect()
}

/// 解析 ELF64 节头表，返回下标 = `st_shndx` 的节名向量（下标 0 是 SHT_NULL）。
///
/// 为何需要它：`__dcc_cpu_model` 必须坐在 `.data`（PROGBITS）而不是 `.bss`（NOBITS）——
/// 内置链接器的静态路径把 NOBITS 输出节钺错（`.bss` size=0、RW `PT_LOAD` 全 0，见
/// `codegen/x86_64/ifunc.rs::ensure_cpu_model` 的注释），坐 `.bss` 就写不进内存。
/// 只用 `elf64_sections`（名字→属性）拿不到「符号属于哪个节」，所以这里按节头序取名字。
pub(crate) fn elf64_section_names(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    if data.len() < 64 {
        return out;
    }
    let e_shoff = u64::from_le_bytes(data[40..48].try_into().unwrap()) as usize;
    let e_shentsize = u16::from_le_bytes(data[58..60].try_into().unwrap()) as usize;
    let e_shnum = u16::from_le_bytes(data[60..62].try_into().unwrap()) as usize;
    let e_shstrndx = u16::from_le_bytes(data[62..64].try_into().unwrap()) as usize;
    if e_shentsize < 64 || e_shoff + e_shentsize * e_shnum > data.len() {
        return out;
    }
    let shstr = e_shoff + e_shstrndx * e_shentsize;
    let shstr_off = u64::from_le_bytes(data[shstr + 24..shstr + 32].try_into().unwrap()) as usize;
    for i in 0..e_shnum {
        let off = e_shoff + i * e_shentsize;
        let name_off = u32::from_le_bytes(data[off..off + 4].try_into().unwrap()) as usize;
        out.push(elf64_read_cstr(&data[shstr_off.saturating_add(name_off)..]));
    }
    out
}

/// 按 `sh_type == SHT_SYMTAB(2)` 找符号表，返回 `(名字, bind, stype, shndx, value, size)`。
///
/// 为何需要它（而不是 `harness::elf64_syms`）：内置链接器的静态产物把 `.symtab`/`.strtab`/
/// `.shstrtab` 的节头 `sh_name` 都写成了 0（`src/link/elf_exec.rs` 里那五个 `write_shdr`
/// 调用第一个参数传 0，而 `lookup_sh_name` 只在用户节上用），所以 `readelf -SW` 里这些节
/// **没有名字**，按名字找的 `elf64_syms` 会返回空表。宿主 cc 产的 exe 不受影响。
/// 本助手只按节类型与 `sh_link` 取数，不依赖节名；它同时也是那个缺陷的现场证据。
///
/// `SHT_SYMTAB` 是 **2**，不是 3 —— `3` 是 `SHT_STRTAB`。取错会把字符串表当符号表读，
/// 得到满屏 ASCII 碎片（`val=0x2e00617461646f72` = `"rodata\0."`）这种看着像「解析器坏了」
/// 实则常量写错的红。符号条目大小优先信 `sh_entsize`，只在其为 0 时回落到 24。
pub(crate) fn elf64_syms_by_type(data: &[u8]) -> Vec<Elf64Sym> {
    const SHT_SYMTAB: u32 = 2;
    let mut out = Vec::new();
    if data.len() < 64 {
        return out;
    }
    let e_shoff = u64::from_le_bytes(data[40..48].try_into().unwrap()) as usize;
    let e_shentsize = u16::from_le_bytes(data[58..60].try_into().unwrap()) as usize;
    let e_shnum = u16::from_le_bytes(data[60..62].try_into().unwrap()) as usize;
    if e_shentsize < 64 || e_shoff + e_shentsize * e_shnum > data.len() {
        return out;
    }
    // (sh_type, sh_offset, sh_size, sh_link, sh_entsize)
    let shdr = |i: usize| -> (u32, u64, u64, u32, u64) {
        let o = e_shoff + i * e_shentsize;
        (
            u32::from_le_bytes(data[o + 4..o + 8].try_into().unwrap()),
            u64::from_le_bytes(data[o + 24..o + 32].try_into().unwrap()),
            u64::from_le_bytes(data[o + 32..o + 40].try_into().unwrap()),
            u32::from_le_bytes(data[o + 40..o + 44].try_into().unwrap()),
            u64::from_le_bytes(data[o + 56..o + 64].try_into().unwrap()),
        )
    };
    let Some(sym_idx) = (0..e_shnum).find(|&i| shdr(i).0 == SHT_SYMTAB) else {
        return out;
    };
    let (_, sym_off, sym_size, strtab_idx, sym_ent) = shdr(sym_idx);
    let sym_ent = if sym_ent >= 24 { sym_ent as usize } else { 24 };
    if strtab_idx as usize >= e_shnum || (sym_off as usize) + (sym_size as usize) > data.len() {
        return out;
    }
    let (_, str_off, str_size, _, _) = shdr(strtab_idx as usize);
    if (str_off as usize) + (str_size as usize) > data.len() {
        return out;
    }
    let strtab = &data[str_off as usize..(str_off + str_size) as usize];
    for e in data[sym_off as usize..(sym_off + sym_size) as usize].chunks_exact(sym_ent) {
        let st_name = u32::from_le_bytes(e[0..4].try_into().unwrap()) as usize;
        out.push(Elf64Sym {
            name: if st_name > 0 && st_name < strtab.len() {
                elf64_read_cstr(&strtab[st_name..])
            } else {
                String::new()
            },
            bind: e[4] >> 4,
            stype: e[4] & 0xf,
            shndx: u16::from_le_bytes(e[6..8].try_into().unwrap()),
            value: u64::from_le_bytes(e[8..16].try_into().unwrap()),
            size: u64::from_le_bytes(e[16..24].try_into().unwrap()),
        });
    }
    out
}

/// 汇总一个产物里所有 `.rela*` 节的 RELA 条目。
///
/// 为什么不只看 `.rela.dyn`：irelative 放哪由 `ld` 根据输出类型決定——PIE/DYNAMIC 下
/// 在 `.rela.dyn`，非 PIE 的 ET_EXEC 下在 **`.rela.plt`**（实测：`dcc` 的 clones+printf
/// 产物 `readelf -rW` 里 `R_X86_64_IRELATIVE` 在 `.rela.plt`，gcc 的 PIE 产物在
/// `.rela.dyn`）。只扫 `.rela.dyn` 会在非 PIE 上假红，只扫 `.rela.plt` 则在 PIE 上假红。
pub(crate) fn elf64_all_rela(data: &[u8]) -> Vec<(u64, u32, u32, i64)> {
    let mut v = Vec::new();
    for sec in [".rela.dyn", ".rela.plt", ".rela.iplt"] {
        v.extend(elf64_rela(data, sec));
    }
    v
}

/// 走默认路径（dcc 出 `.o` → 宿主 `cc` 链接）编译源码，返回 `(成功?, stderr, exe 路径)`。
///
/// 不清理临时 exe：调用方要 `file`/`readelf`/运行它。PID 进文件名避免并行用例互踩，
/// 由调用方末尾删。（自 `tests/integration/c_attr_builtin.rs` 上移。）
pub(crate) fn dcc_link_exe(
    tag: &str,
    src: &str,
    flags: &[&str],
) -> (bool, String, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let sf = dir.join(format!("dcc-ifuncdyn-{tag}-{pid}.c"));
    let exe = dir.join(format!("dcc-ifuncdyn-{tag}-{pid}.bin"));
    fs::write(&sf, src).expect("写临时源文件");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-std=gnu23");
    for f in flags {
        cmd.arg(f);
    }
    cmd.args(["-o"]).arg(&exe).arg(&sf);
    let out = cmd.output().expect("运行 dcc");
    let _ = fs::remove_file(&sf);
    (out.status.success(), String::from_utf8_lossy(&out.stderr).to_string(), exe)
}

/// 只编成 `.o` 并把它读回来（`.o` 侧的静态判据用）。
pub(crate) fn dcc_obj_bytes(tag: &str, src: &str, flags: &[&str]) -> Vec<u8> {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let sf = dir.join(format!("dcc-ifuncobj-{tag}-{pid}.c"));
    let obj = dir.join(format!("dcc-ifuncobj-{tag}-{pid}.o"));
    fs::write(&sf, src).expect("写临时源文件");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-std=gnu23").arg("-c");
    for f in flags {
        cmd.arg(f);
    }
    cmd.args(["-o"]).arg(&obj).arg(&sf);
    let out = cmd.output().expect("运行 dcc -c");
    assert!(
        out.status.success(),
        "compile [{}]: {}",
        flags.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_file(&sf);
    let bytes = fs::read(&obj).expect("读回 .o");
    let _ = fs::remove_file(&obj);
    bytes
}

/// 「这个产物是**动态**链接的」：`.interp`（PT_INTERP）+ `DT_NEEDED libc.so.6` +
/// `file` 报 dynamically linked，三项都得成立。
///
/// 三项而不是一项：`.interp` 只证明有解释器，`DT_NEEDED` 只证明有动态段，`file` 只是
/// 外部工具的读数 —— 「静默降级为静态」的缺陷形状是三者同时缺，判据也必须同时收。
pub(crate) fn assert_dynamically_linked(exe: &std::path::Path, who: &str, stderr: &str) {
    let bytes = fs::read(exe).unwrap_or_default();
    let secs = elf64_sections(&bytes);
    assert!(
        secs.contains_key(".interp"),
        "{who}: 产物没有 .interp（= 没有 PT_INTERP）= 静态可执行文件；IFUNC 降级缺陷回来了。stderr:\n{stderr}"
    );
    let need = elf64_dynamic_needed(&bytes);
    assert!(
        need.iter().any(|n| n == "libc.so.6"),
        "{who}: DT_NEEDED 里没有 libc.so.6（读到 {need:?}）；stderr:\n{stderr}"
    );
    let file_out = Command::new("file")
        .arg(exe)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    assert!(
        file_out.contains("dynamically linked"),
        "{who}: `file` 没报 dynamically linked:\n{file_out}"
    );
}

/// 把源码经指定 flags 链成可执行文件，返回 (是否成功, stderr 文本, 产物路径)。
/// 用 PID+stem 造唯一临时名，避免与并行用例互踩。（自 `tests/integration/c_link_debug.rs` 上移。）
#[cfg(unix)]
pub(crate) fn dcc_link_capture_flags(
    c_src: &str,
    stem: &str,
    flags: &[&str],
) -> (bool, String, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let sf = dir.join(format!("dcc-ifunc-snd-{stem}-{tag}.c"));
    let exe = dir.join(format!("dcc-ifunc-snd-{stem}-{tag}.bin"));
    std::fs::write(&sf, c_src).expect("写临时源文件");
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-std=gnu23");
    for f in flags {
        cmd.arg(f);
    }
    cmd.args(["-o"]).arg(&exe).arg(&sf);
    let out = cmd.output().expect("运行 dcc");
    let _ = std::fs::remove_file(&sf);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    (out.status.success(), stderr, exe)
}

/// 逐档与 gcc 对照同一份夹具; 失效形态含 HANG, 故必须走有界运行。
/// （自 `tests/integration/opt_ssa_gate.rs` 上移：`c_lang.rs` 也在用。）
pub(crate) fn assert_all_levels_match_gcc(tag: &str, src: &str, why: &str) {
    if !tool_exists("gcc") {
        return;
    }
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(run_gcc_cross_check_opt(tag, src, &[flag]), 0, "{flag}: {why}");
    }
}

/// 同 [`assert_all_levels_match_gcc`]，但给 dcc 子进程额外传入环境变量
/// （例如 opt-in 的 `DCC_MIR=1` 覆盖，避免用进程级 set_var 污染并行用例）。
pub(crate) fn assert_all_levels_match_gcc_env(
    tag: &str,
    src: &str,
    why: &str,
    envs: &[(&str, &str)],
) {
    if !tool_exists("gcc") {
        return;
    }
    for flag in ["-O0", "-O1", "-O2", "-O3"] {
        assert_eq!(run_gcc_cross_check_opt_env(tag, src, &[flag], envs), 0, "{flag}: {why}");
    }
}

/// 逐字节对照汇编前摘掉 `.file` 行。
///
/// 为什么必须摘：`compile_asm_text_with_env` 把调用方给的 tag 写进源文件名，于是两次
/// 调用的产物**永远**在 `.file` 这一行上差一串字节。不摘的话 `assert_ne!` 会因为文件
/// 名而空跑（看起来绿，其实证明不了任何事），`assert_eq!` 会因为同一个原因无条件失败。
/// 实测这条不是理论问题：本轮新加的反向断言首跑就是被 `.file` 挡红的。
/// （自 `tests/integration/opt_ssa_gate.rs` 上移；只做文本归一，不贡献判据。）
pub(crate) fn asm_body(asm: &str) -> String {
    asm.lines()
        .filter(|l| !l.starts_with("\t.file"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 同一份源码、同一档位，只让软件流水开/关（`DCC_SSA_OFF=pipe`），返回 -O2 汇编。
/// （自 `tests/integration/opt_ssa_gate.rs` 上移；原先依赖壳的 `use std::env`，这里写全路径。）
pub(crate) fn dcc_asm_with_pipe(name: &str, src: &str, ssa_off: Option<&str>) -> String {
    let dir = std::env::temp_dir();
    let sp = dir.join(format!("dcc-{name}-pipe-{}.c", temp_tag()));
    let ap = dir.join(format!("dcc-{name}-pipe-{}.s", temp_tag()));
    fs::write(&sp, src).expect("写夹具");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-O2").args(["-S", "-o"]).arg(&ap).arg(&sp);
    if let Some(v) = ssa_off {
        cmd.env("DCC_SSA_OFF", v);
    }
    let out = cmd.output().expect("跑 dcc");
    assert!(out.status.success(), "编译失败：{}", String::from_utf8_lossy(&out.stderr));
    let text = fs::read_to_string(&ap).unwrap_or_default();
    let _ = fs::remove_file(&sp);
    let _ = fs::remove_file(&ap);
    text
}

// 发射形态断言：问「发射层到底发了哪条指令」时的公共入口
//
// 为什么用 `-S` 文本而不是 objdump：这是**同一个编码器**的记录，`asm_text_parity.sh`
// 已保证它与 `.text` 字节逐条对应；另写一份反汇编解析只多一处会漂移的口径。
// 为什么只按助记符判、不按整行文本判：寄存器家与槽偏移会随 regalloc 调整，
// 钉整行等于把「哪条指令」这个判据绑到跑分无关的分配结果上。

/// 某档位下某个函数的发射文本（`-S` 输出里 `f:` 到 `.size f, .-f` 之间，含标签与 nop 填充）。
pub(crate) fn dcc_fn_body_at(tag: &str, src: &str, opt: &str, func: &str) -> String {
    let (asm, _err) = compile_asm_text_with_env(tag, src, &["-std=gnu23", opt], &[]);
    let body = extract_function_body(&asm, func);
    assert!(!body.is_empty(), "{opt}: 汇编文本里找不到函数 {func}:\n{asm}");
    body
}

/// Legacy-emitter body probe for assertions that pin x86_64 AST-emitter
/// instruction shapes rather than default -O2 MIR output.
pub(crate) fn dcc_legacy_fn_body_at(tag: &str, src: &str, opt: &str, func: &str) -> String {
    let (asm, _err) =
        compile_asm_text_with_env(tag, src, &["-std=gnu23", opt], &[("DCC_MIR", "0")]);
    let body = extract_function_body(&asm, func);
    assert!(!body.is_empty(), "{opt}: 汇编文本里找不到函数 {func}:\n{asm}");
    body
}

/// 逐条摘出助记符。标签（`.L0:`）与指示符（`.size`/`.p2align`）不是指令，略过。
fn mnemonics(body: &str) -> impl Iterator<Item = &str> {
    body.lines().filter_map(|l| {
        let t = l.trim_start();
        if t.is_empty() || t.starts_with('.') {
            return None;
        }
        t.split_whitespace().next()
    })
}

/// 助记符**恰好等于** `mn` 的条数（`mov` 不会把 `movsxd`/`movzbq` 算进来）。
pub(crate) fn count_mnemonic(body: &str, mn: &str) -> usize {
    mnemonics(body).filter(|m| *m == mn).count()
}

/// 助记符以 `prefix` 开头的条数（`set` 取全部 `setcc`）。
pub(crate) fn count_mnemonic_prefix(body: &str, prefix: &str) -> usize {
    mnemonics(body).filter(|m| m.starts_with(prefix)).count()
}

/// 条件跳转条数（`jmp` 是无条件跳转，不算）。
pub(crate) fn count_cond_jump(body: &str) -> usize {
    mnemonics(body)
        .filter(|m| m.starts_with('j') && *m != "jmp")
        .count()
}

/// 除帧指针 `%r13` 之外的押栈/出栈条数。
///
/// 「无帧往返」判据：叶子函数里凡是非 `%r13` 的 push/pop，都是
/// 「先押栈躲 rax 复用、再 pop 回来」那条老形态。callee-saved 走的是
/// `mov %rbx, -16(%r13)` 这类帧槽，不经 push/pop。
pub(crate) fn non_frame_push_pop(body: &str) -> usize {
    body.lines()
        .filter(|l| {
            let t = l.trim_start();
            (t.starts_with("push ") || t.starts_with("pop ")) && !t.contains("%r13")
        })
        .count()
}

/// 「落点就是下一条指令」的 `jmp` 条数（中间隔着的一串标签都指向同一地址，算到下一条）。
///
/// 判据给负结果用：那次删掉 135 条恒定跳转实测反而慢 3.8%（位置移动把热循环
/// 体推离了原有对齐），所以这条形态目前**必须保留**；本函数是它的回归防线。
pub(crate) fn count_jmp_to_next(body: &str) -> usize {
    let lines: Vec<&str> = body.lines().collect();
    let mut n = 0;
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        let Some(target) = t.strip_prefix("jmp ") else {
            continue;
        };
        let target = target.trim();
        // 往后跳过标签，直到第一条真指令；这之前出现的标签都是同一下一条指令的别名。
        let aliases = lines[i + 1..]
            .iter()
            .map(|l2| l2.trim_start())
            .take_while(|t2| t2.starts_with('.') && t2.ends_with(':'))
            .map(|t2| t2.trim_end_matches(':'));
        if aliases.into_iter().any(|a| a == target) {
            n += 1;
        }
    }
    n
}

// 收尾：gdb 实读 dcc `-g` 产物的共享助手（自 tests/integration/dwarf_gdb.rs 搬入）
//
// 搬进来的理由不是「凑过 STRUCT-HELPER」，而是意图：主题子文件应当是一条
// `#[test]` 序列，共享的「怎么编、怎么跑 gdb、怎么读 readelf」属于这里。

/// 故意让「源码序」与「地址序」不同序：`sink` 在**第 1 行**就有原型，而它在 `.text` 里排在
/// `f` 之后。这正是 CU 区间取 `functions.first()/last()` 时会算错、取 min/max 时才对的形状
/// （见 `src/debug.rs::normalize_cu`）。`v`/`t` 两个局部各自走寄存器家与栈槽家。
///
/// `v` 在声明**同一行**（行号不能变：行断点用例按 2/4/5 行钉住）多一句空 asm 操作数引用：
/// GNU C 的 `register asm` 只在 asm 操作数处才是可观察约定（GCC 的 supported use），没有
/// 引用的绑定按普通局部变量处理 —— 与 `gcc.c-torture/compile/asmgoto-5.c` 同一口径。
pub(crate) const DWARF_GDB_SRC: &str = r#"int sink(int);
int f(void) {
    register int v asm("rbx") = 42; __asm__ volatile("" : "+r"(v));
    int t = sink(0);
    return v + t;
}
int sink(int x) { return x + 1; }
int main(void) { return f() - 43; }
"#;

/// 一个 DIE 的若干事实。为什么不自己写 DWARF 解析器：`.debug_abbrev` 是流式的，在本仓库里
/// 再放一份「谁知道属性怎么排」的实现就是第二知道；readelf 已是 DWARF 文本层的既有工具。
#[derive(Debug, Clone, Default)]
pub(crate) struct DwarfDieRow {
    pub(crate) tag: String,
    pub(crate) name: String,
    pub(crate) low: Option<u64>,
    pub(crate) high: Option<u64>,
    pub(crate) decl_line: Option<u64>,
    pub(crate) frame_base: bool,
    /// `DW_AT_location` 那行的原文（readelf 已把字节块反汇编成 `DW_OP_reg12 (r12)` 这种形）。
    /// 不自己解字节块：仓库里再放一份「谁知道位置表达式怎么排」就是第二知道。
    pub(crate) location: String,
}

/// gdb / readelf 是否可用。不可用时调用方跳过而不是失败（与 `host_cc_available` 同策略）。
///
/// 除了「装没装」，还必须**真追一次**：容器/沙箱里 `ptrace` 常被 seccomp 关掉，
/// `gdb -batch` 会在打出 `Breakpoint 1 at ...` 之后刷
/// `warning: Could not trace the inferior process` /
/// `warning: ptrace: Operation not permitted`，然后 `During startup program exited
/// with code 127.`。那是环境，不是被测对象。探测用**宿主 cc** 构的最小程序，
/// 判据与 dcc 无关 —— 否则 dcc 的 DWARF 真坏了也会被洗成「环境不可用」而跳过。
pub(crate) fn dwarf_gdb_unavailable() -> Option<&'static str> {
    static PROBE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PROBE.get_or_init(|| {
        if !tool_exists("gdb") {
            return Some("gdb not found");
        }
        if !host_cc_available() {
            return Some("no host cc");
        }
        gdb_trace_probe()
    })
}

fn gdb_trace_probe() -> Option<&'static str> {
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let src = dir.join(format!("dcc-gdbprobe-{tag}.c"));
    let exe = dir.join(format!("dcc-gdbprobe-{tag}"));
    std::fs::write(&src, "int main(void) { int t = 42; return t - 42; }\n").ok()?;
    let build = Command::new("cc")
        .arg("-g")
        .arg("-o")
        .arg(&exe)
        .arg(&src)
        .output()
        .ok()?;
    let _ = std::fs::remove_file(&src);
    if !build.status.success() {
        return Some("host cc cannot build gdb probe");
    }
    let out = Command::new("gdb")
        .args([
            "-batch",
            "-ex",
            "break main",
            "-ex",
            "run",
            "-ex",
            "next",
            "-ex",
            "print t",
        ])
        .arg(&exe)
        .output()
        .ok()?;
    let _ = std::fs::remove_file(&exe);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if text.contains("ptrace") || text.contains("Could not trace the inferior process") {
        return Some("gdb cannot ptrace in this environment");
    }
    if !out.status.success() || !text.contains("$1 = 42") {
        return Some("gdb cannot read locals in this environment");
    }
    None
}

/// ASan 运行时能否在本机真正启动。
///
/// 沙箱里 `RLIMIT_DATA` 常被压到 16 GiB（硬限制同样锁死，`ulimit -d unlimited`
/// 会 `Operation not permitted`），而 ASan 启动要预留约 15 TiB shadow，于是任何
/// ASan 产物（**包括宿主 gcc 构的**）都在 `main` 之前死于
/// `AddressSanitizer failed to allocate ... ReserveShadowMemoryRange failed ...
/// errno: 12`。那不是被测对象的问题。
///
/// 判据用宿主 cc 构的最小 ASan 程序：用 dcc 构做探测会把「dcc 的 ASan 插桩/链接
/// 坏了」也洗成环境问题，正好藏掉这组用例要守的回归。只有**该对照**因 shadow
/// 预留失败时才算环境不可用；宿主没有 libasan、或其它失败原因一律不跳过，
/// 留给具体用例按原判据报红。
pub(crate) fn asan_runtime_unavailable() -> Option<&'static str> {
    static PROBE: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *PROBE.get_or_init(|| {
        if !host_cc_available() {
            return Some("no host cc");
        }
        let dir = std::env::temp_dir();
        let tag = temp_tag();
        let src = dir.join(format!("dcc-asanprobe-{tag}.c"));
        let exe = dir.join(format!("dcc-asanprobe-{tag}"));
        if std::fs::write(&src, "int main(void) { return 0; }\n").is_err() {
            return Some("cannot write asan probe");
        }
        let build = Command::new("cc")
            .args(["-fsanitize=address", "-o"])
            .arg(&exe)
            .arg(&src)
            .output();
        let _ = std::fs::remove_file(&src);
        match build {
            Ok(o) if o.status.success() => {},
            // 宿主链接不上 libasan 时不是「环境受限」，不跳过：原用例会以链接错误报红。
            _ => return None,
        }
        let run = Command::new(&exe).output();
        let _ = std::fs::remove_file(&exe);
        match run {
            Ok(o) if o.status.success() => None,
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stderr);
                if text.contains("ReserveShadowMemoryRange") || text.contains("failed to allocate")
                {
                    Some("ASan runtime cannot reserve shadow memory here (RLIMIT_DATA)")
                } else {
                    None
                }
            },
            Err(_) => Some("cannot exec asan probe"),
        }
    })
}

/// 把 `DWARF_GDB_SRC` 落成临时 `.c` 并按给定档位编译/链接。**故意不删源文件**：gdb 打印
/// 源码行、以及行断点按文件名解析都要用它。返回 (源路径, 产物路径)。
pub(crate) fn dwarf_gdb_build(
    tag: &str,
    flags: &[&str],
    link: bool,
) -> (std::path::PathBuf, std::path::PathBuf) {
    dwarf_gdb_build_env(tag, DWARF_GDB_SRC, flags, link, &[])
}

/// `dwarf_gdb_build` 的带环境变量版本：`-O2` 那条用例需要同时拿到**并行**与**串行**
/// 两份产物（`DCC_NO_PARALLEL=1` 是 `cli.rs` 里 `opt >= 2` 那条开关的唯一开关），
/// 而两者只能由环境区别。
pub(crate) fn dwarf_gdb_build_env(
    tag: &str,
    src: &str,
    flags: &[&str],
    link: bool,
    envs: &[(&str, &str)],
) -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir();
    let pid = temp_tag();
    let sf = dir.join(format!("dcc-{tag}-{pid}.c"));
    let out = dir.join(format!("dcc-{tag}-{pid}.{}", if link { "bin" } else { "o" }));
    std::fs::write(&sf, src).expect("写临时 C 源");
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.arg("-std=gnu23").args(flags);
    if !link {
        cmd.arg("-c");
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.arg("-o").arg(&out).arg(&sf);
    let res = cmd.output().expect("运行 dcc");
    assert!(
        res.status.success(),
        "dcc 编译 [{}] 失败：{}",
        flags.join(" "),
        String::from_utf8_lossy(&res.stderr)
    );
    (sf, out)
}

/// 跑一次 `gdb -batch` 会话，返回 stdout+stderr 合流（gdb 的诊断走 stderr，警告走 stdout）。
pub(crate) fn gdb_batch(exe: &std::path::Path, cmds: &[&str]) -> String {
    let mut cmd = std::process::Command::new("gdb");
    cmd.arg("-batch")
        .arg("-nx")
        .arg("-iex")
        .arg("set debuginfod enabled off")
        .arg("-ex")
        .arg("set pagination off");
    for c in cmds {
        cmd.arg("-ex").arg(c);
    }
    // readelf/gdb 在本机 zh_CN.UTF-8 下会翻译固定文案，判据靠英文字面串，必须锁 C locale。
    // 宿主环境（IDE/agent）可能注入自带的 libstdc++ 路径；版本不匹配会让系统 gdb
    // 起不来（GLIBCXX_3.4.30 not found），因此清掉它，并移除可能干扰子进程的 LD_PRELOAD。
    cmd.env("LC_ALL", "C")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .arg(exe);
    let out = cmd.output().expect("运行 gdb");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// 从 gdb 会话输出里取 `Breakpoint 1 at 0x....` 的地址（用于「三行绑到不同地址」这条判据）。
/// 取不到就点名是哪一行取的 —— 空串互不相等的假象会让判据假绿，所以这里直接 pan。
pub(crate) fn gdb_bp_addr(out: &str, which: &str) -> String {
    let p = out.find("Breakpoint 1 at 0x").unwrap_or_else(|| {
        panic!("{which} 那次会话里 gdb 没有报出 `Breakpoint 1 at 0x...`：\n{out}")
    });
    let rest = &out[p + "Breakpoint 1 at 0x".len()..];
    rest.split(|c: char| !c.is_ascii_hexdigit())
        .next()
        .unwrap_or("")
        .to_string()
}

/// 取 `DW_AT_<attr> : <value>` 一行的两段。
pub(crate) fn readelf_attr(line: &str) -> Option<(&str, &str)> {
    let idx = line.find("DW_AT_")?;
    let rest = &line[idx + 6..];
    let colon = rest.find(": ")?;
    Some((rest[..colon].trim(), rest[colon + 2..].trim()))
}

/// readelf 打的整数值：`0x401110`、`0x12d`，以及未重定位的 `.o` 里的裸 `0`。
pub(crate) fn readelf_int(v: &str) -> Option<u64> {
    let t = v.trim();
    let body = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    u64::from_str_radix(body, if body == t { 10 } else { 16 }).ok()
}

/// `readelf --debug-dump=info` 的文本。
pub(crate) fn readelf_debug_info_dump(path: &std::path::Path) -> String {
    let out = std::process::Command::new("readelf")
        .env("LC_ALL", "C")
        .arg("--debug-dump=info")
        .arg(path)
        .output()
        .expect("运行 readelf");
    assert!(out.status.success(), "readelf 失败：{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// 把 `readelf --debug-dump=info` 的文本切成 DIE 行（以 `Abbrev Number: N (DW_TAG_...)` 分段）。
pub(crate) fn parse_debug_info(dump: &str) -> Vec<DwarfDieRow> {
    let mut rows: Vec<DwarfDieRow> = Vec::new();
    let mut cur: Option<DwarfDieRow> = None;
    for line in dump.lines() {
        if let Some(p) = line.find("(DW_TAG_") {
            if let Some(prev) = cur.take() {
                rows.push(prev);
            }
            let tail = &line[p + 1..];
            let tag = tail.split(')').next().unwrap_or("").to_string();
            cur = Some(DwarfDieRow {
                tag,
                ..Default::default()
            });
            continue;
        }
        let Some(row) = cur.as_mut() else { continue };
        let Some((attr, value)) = readelf_attr(line) else {
            continue;
        };
        match attr {
            "name" => {
                row.name = value.rsplit(": ").next().unwrap_or(value).to_string();
            },
            "low_pc" => row.low = readelf_int(value),
            "high_pc" => row.high = readelf_int(value),
            "decl_line" => row.decl_line = readelf_int(value),
            "frame_base" => row.frame_base = true,
            "location" => row.location = value.to_string(),
            _ => {},
        }
    }
    if let Some(prev) = cur.take() {
        rows.push(prev);
    }
    rows
}

/// 取某个 `DW_TAG_variable` 的 `DW_AT_location` 原文。名字而不是地址是键：`-O2` 下
/// 谁绑上寄存器是分配器的事，用例只问「这个变量的位置表达式长什么样」。
pub(crate) fn var_location(rows: &[DwarfDieRow], name: &str) -> Option<String> {
    rows.iter()
        .find(|r| r.tag == "DW_TAG_variable" && r.name == name)
        .map(|r| r.location.clone())
        .filter(|s| !s.is_empty())
}

/// 从 `1 byte block: 5c \t(DW_OP_reg12 (r12))` 里取寄存器名（gdb 那边要拿它写
/// `set $r12 = ...`）。取不到就返 `None`，由调用方点名是哪个变量。
pub(crate) fn dwarf_reg_name(loc: &str) -> Option<String> {
    let open = loc.rfind('(')?;
    let close = loc[open..].find(')').map(|i| open + i)?;
    let inner = loc[open + 1..close].trim();
    let last = inner.rsplit([' ', '\t']).next()?;
    if last.starts_with('r') {
        Some(last.to_string())
    } else {
        None
    }
}

/// 某函数体里、**助记符命中白名单**的指令行（`objdump -d`，去掉字节列）。
///
/// 两条发射路径（`-c` 直发对象与 `-S`→GAS）比对时用：只留判据关心的那几条，
/// 帧布局/寄存器家/`nop` 填充的差异不淹掉真问题。
///
/// 也只按「助记符 + 操作数」判，不盯整行字节：寄存器家与槽偏移随 regalloc 变。
/// 自 `tests/integration/c_asm.rs` 上移（现 `cmpxchg16b` 一组也在用）。
pub(crate) fn objdump_insns_of(obj: &std::path::Path, func: &str, watched: &[&str]) -> Vec<String> {
    let out = Command::new("objdump")
        .args(["-d"])
        .arg(obj)
        .output()
        .expect("objdump -d");
    assert!(out.status.success(), "objdump -d failed: {}", obj.display());
    let text = String::from_utf8_lossy(&out.stdout);
    let start = text
        .find(&format!("<{func}>:"))
        .unwrap_or_else(|| panic!("missing {func} in {}:\n{text}", obj.display()));
    let rest = &text[start..];
    let end = rest.find("\n\n").unwrap_or(rest.len());
    let mut lines = Vec::new();
    for line in rest[..end].lines() {
        let Some((_, after_colon)) = line.trim().split_once(':') else {
            continue;
        };
        let after_colon = after_colon.trim_start();
        // 跳过十六进制字节列（两个十六进制字符一段，直到第一个助记符）。
        let mut idx = 0usize;
        for tok in after_colon.split_whitespace() {
            let tok_start = after_colon[idx..].find(tok).map_or(idx, |p| p + idx);
            let tok_end = tok_start + tok.len();
            if tok.len() == 2 && tok.chars().all(|c| c.is_ascii_hexdigit()) {
                idx = tok_end;
                continue;
            }
            idx = tok_start;
            break;
        }
        let inst = after_colon[idx..].trim_start();
        let Some(mnemonic) = inst.split_whitespace().next() else {
            continue;
        };
        if watched.contains(&mnemonic) {
            lines.push(inst.to_string());
        }
    }
    lines
}

/// gcc 在本套件的 `LC_ALL=C` 环境里把诊断消息里的引号打成 ASCII（`'x'`），
/// dcc 始终输出弯引号（`‘x’`）⇒ 两侧逐字对比前先统一成 ASCII。只动引号，
/// 句子文字、行列号不受影响。
pub(crate) fn ascii_quotes(s: &str) -> String {
    s.replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
}

pub(crate) const TOOL_CONTRACT_SCRIPT: &str = "scripts/cpp/native_feature_gap_report.sh";

// ---- 由 tests/integration 主题子文件提升的助手（主题子文件只允许 #[test] fn）----

pub(crate) fn d821_section_bytes(obj: &std::path::Path) -> Vec<u8> {
    let out = obj.with_extension("tdata.bin");
    let ok = Command::new("objcopy")
        .args(["-O", "binary", "--only-section=.tdata"])
        .arg(obj)
        .arg(&out)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        let _ = fs::remove_file(&out);
        panic!("d821: objcopy 读不出 {} 的 .tdata", obj.display());
    }
    let bytes = fs::read(&out).unwrap_or_default();
    let _ = fs::remove_file(&out);
    bytes
}

pub(crate) fn d821_tdata_syms(obj: &std::path::Path) -> Vec<(String, u64, u64)> {
    let idx = {
        let out = Command::new("readelf")
            .args(["-SW", &obj.to_string_lossy()])
            .output()
            .expect("readelf -SW");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find(|l| {
                let (Some(_), Some(b)) = (l.find('['), l.find(']')) else {
                    return false;
                };
                l[b + 1..].trim_start().starts_with(".tdata")
            })
            .map(|l| {
                let (a, b) = (l.find('[').unwrap(), l.find(']').unwrap());
                l[a + 1..b].trim().to_string()
            })
            .unwrap_or_default()
    };
    let out = Command::new("readelf")
        .args(["-sW", &obj.to_string_lossy()])
        .output()
        .expect("readelf -sW");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut syms = Vec::new();
    for l in text.lines().skip(2) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 8 || f[3] != "TLS" || f[6] != idx {
            continue;
        }
        let size: u64 = f[2].parse().unwrap_or(0);
        if size == 0 {
            continue;
        }
        let val = u64::from_str_radix(f[1], 16).unwrap_or(0);
        syms.push((f[7].to_string(), val, size));
    }
    syms
}

pub(crate) fn d822_rela(obj: &std::path::Path, sec: &str) -> Vec<(u64, String, String)> {
    let out = Command::new("readelf")
        .args(["-rW"])
        .arg(obj)
        .output()
        .expect("readelf -rW");
    let txt = String::from_utf8_lossy(&out.stdout).to_string();
    let mut cur = String::new();
    let mut rows = Vec::new();
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("Relocation section '") {
            cur = rest.split('\'').next().unwrap_or("").to_string();
            continue;
        }
        if cur != sec {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 5 || !f[0].chars().all(|c| c.is_ascii_hexdigit()) || f[0].len() < 16 {
            continue;
        }
        rows.push((u64::from_str_radix(f[0], 16).unwrap_or(0), f[2].to_string(), f[4..].join("")));
    }
    rows
}

pub(crate) fn d822_section_len(obj: &std::path::Path, name: &str) -> Option<u64> {
    let out = Command::new("readelf")
        .args(["-SW"])
        .arg(obj)
        .output()
        .expect("readelf -SW");
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if let Some(i) = f.iter().position(|x| *x == name) {
            if f.len() > i + 4 {
                return u64::from_str_radix(f[i + 4], 16).ok();
            }
        }
    }
    None
}

pub(crate) fn d822_sym_kinds(obj: &std::path::Path) -> Vec<(String, String, String)> {
    let out = Command::new("readelf")
        .args(["-sW"])
        .arg(obj)
        .output()
        .expect("readelf -sW");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .skip(2)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 8 || (f[3] != "OBJECT" && f[3] != "TLS") {
                return None;
            }
            Some((f[7].to_string(), f[3].to_string(), f[6].to_string()))
        })
        .collect()
}

pub(crate) fn d823_gcc_first_error(stderr: &str) -> Option<(u32, u32, String)> {
    for line in stderr.lines() {
        if let Some(pos) = line.find(": error: ") {
            let head = &line[..pos];
            let parts: Vec<&str> = head.rsplit(':').collect();
            if parts.len() >= 3 {
                // rsplit 出来的顺序是 [列, 行, 路径]：搞反过一次，整列读空 ⇒ 尺当场自证坏了才好
                let (Ok(col), Ok(lin)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) else {
                    continue;
                };
                return Some((lin, col, ascii_quotes(line[pos + 9..].trim())));
            }
        }
    }
    None
}

pub(crate) fn d823_dcc_first_error(stderr: &str) -> Option<(u32, u32, String)> {
    let lines: Vec<&str> = stderr.lines().collect();
    for i in 0..lines.len() {
        if let Some(msg) = lines[i].strip_prefix("error[E1006]: ") {
            let mut lin = 0u32;
            let mut col = 0u32;
            if i + 1 < lines.len() {
                let nxt = lines[i + 1].trim();
                if let Some(arrow) = nxt.strip_prefix("--> ") {
                    let parts: Vec<&str> = arrow.rsplit(':').collect();
                    if parts.len() >= 3 {
                        lin = parts[1].parse().unwrap_or(0);
                        col = parts[0].parse().unwrap_or(0);
                    }
                }
            }
            return Some((lin, col, ascii_quotes(msg.trim())));
        }
    }
    None
}

pub(crate) fn d827_sym_size(obj: &std::path::Path, name: &str) -> Option<u64> {
    let out = Command::new("readelf")
        .args(["-sW"])
        .arg(obj)
        .output()
        .expect("readelf -sW");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() > 7 && f[7] == name {
                f[2].parse::<u64>().ok()
            } else {
                None
            }
        })
        .next_back()
}

pub(crate) fn d721_dcc_first_error(stderr: &str, code: &str) -> Option<(u32, u32, String)> {
    let lines: Vec<&str> = stderr.lines().collect();
    let head = format!("error[{code}]: ");
    for i in 0..lines.len() {
        if let Some(msg) = lines[i].strip_prefix(head.as_str()) {
            let (mut lin, mut col) = (0u32, 0u32);
            if i + 1 < lines.len() {
                if let Some(arrow) = lines[i + 1].trim().strip_prefix("--> ") {
                    let parts: Vec<&str> = arrow.rsplit(':').collect();
                    if parts.len() >= 3 {
                        lin = parts[1].parse().unwrap_or(0);
                        col = parts[0].parse().unwrap_or(0);
                    }
                }
            }
            return Some((lin, col, ascii_quotes(msg.trim())));
        }
    }
    None
}

pub(crate) fn d838_gcc_diags(stderr: &str) -> Vec<(String, String, u32, u32)> {
    let mut out = vec![];
    for line in stderr.lines() {
        let l = line.trim_end();
        for kind in ["error", "warning", "note", "fatal"] {
            let pat = format!(": {kind}: ");
            if let Some(pos) = l.rfind(&pat) {
                let mut it = l[..pos].rsplit(':');
                let col: u32 = match it.next().and_then(|c| c.parse().ok()) {
                    Some(c) => c,
                    None => continue,
                };
                let lin: u32 = match it.next().and_then(|c| c.parse().ok()) {
                    Some(c) => c,
                    None => continue,
                };
                if it.next().is_none() {
                    continue;
                }
                out.push((kind.to_string(), ascii_quotes(l[pos + pat.len()..].trim()), lin, col));
                break;
            }
        }
    }
    out
}

pub(crate) fn d838_dcc_diags(stderr: &str) -> Vec<(String, String, u32, u32)> {
    let lines: Vec<&str> = stderr.lines().collect();
    let mut out = vec![];
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        let mut hit: Option<(String, String)> = None;
        for sev in ["error", "warning", "note"] {
            let open = format!("{sev}[");
            if let Some(rest) = t.strip_prefix(&open) {
                if let Some(pos) = rest.find("]: ") {
                    hit = Some((sev.to_string(), rest[pos + 3..].trim().to_string()));
                    break;
                }
            }
            if let Some(rest) = t.strip_prefix(&format!("{sev}: ")) {
                hit = Some((sev.to_string(), rest.trim().to_string()));
                break;
            }
        }
        if let Some((kind, msg)) = hit {
            let (lin, col) = match lines.get(i + 1).map(|l| l.trim()) {
                Some(arrow) if arrow.starts_with("--> ") => {
                    let parts: Vec<&str> = arrow[4..].rsplit(':').collect();
                    if parts.len() >= 3 {
                        (parts[1].parse().unwrap_or(0), parts[0].parse().unwrap_or(0))
                    } else {
                        (0, 0)
                    }
                },
                _ => (0, 0),
            };
            out.push((kind, ascii_quotes(&msg), lin, col));
        }
    }
    out
}

pub(crate) fn d851_drop_notes(
    v: Vec<(String, String, u32, u32)>,
) -> Vec<(String, String, u32, u32)> {
    v.into_iter()
        .filter(|(kind, _, _, _)| kind != "note")
        .collect()
}

/// `.text` 原始字节（按节提取）。
pub(crate) fn symmem_text_bytes(obj: &std::path::Path) -> Vec<u8> {
    let bin = obj.with_extension("text.bin");
    let out = Command::new("objcopy")
        .args(["-O", "binary", "-j", ".text"])
        .arg(obj)
        .arg(&bin)
        .output()
        .expect("objcopy");
    assert!(out.status.success(), "objcopy: {:?}", out);
    let bytes = fs::read(&bin).expect("read .text");
    let _ = fs::remove_file(&bin);
    bytes
}

/// `.rela.text` 里 32S 重定位的 `(offset, "sym+addend")` 列表。
pub(crate) fn symmem_abs32_relocs(obj: &std::path::Path) -> Vec<(u64, String)> {
    let out = Command::new("readelf")
        .args(["-rW"])
        .arg(obj)
        .output()
        .expect("readelf -rW");
    assert!(out.status.success(), "readelf: {:?}", out);
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let mut rels = Vec::new();
    for line in text.lines() {
        if !line.contains("R_X86_64_32S") {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        // 形如：`000000000004  00030000000b R_X86_64_32S  0000000000000000 steal_time + 10`
        if cols.len() < 5 {
            continue;
        }
        let Ok(off) = u64::from_str_radix(cols[0], 16) else {
            continue;
        };
        let sym = cols[4].to_string();
        let addend = cols.get(5).copied().unwrap_or("");
        let addend = if addend == "+" {
            cols.get(6).copied().unwrap_or("0")
        } else {
            "0"
        };
        rels.push((off, format!("{sym}+{addend}")));
    }
    rels
}

/// 取 `name:` 到该函数 `ret` 之间的汇编（D336 的逐函数指纹用）。
pub(crate) fn gate_fn_body(asm: &str, name: &str) -> String {
    let mut out = String::new();
    let mut hit = false;
    for line in asm.lines() {
        if !hit {
            hit = line.trim_end() == format!("{name}:");
            continue;
        }
        if line.trim() == "ret" {
            return out;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// 判断函数体里是否存在「同时含 `mnem` 与 `operand` 的一行」。
pub(crate) fn gate_body_has(mnemonic: &str, operand: &str, body: &str) -> bool {
    body.lines()
        .any(|l| l.contains(mnemonic) && l.contains(operand))
}

/// 「取帧内复数带的地址，紧接着从那个地址按分量宽度载入」这一对指令是否存在。
///
/// 为什么不能只查「函数体里有没有 `movsd (%rax), %xmm0`」：物化复数值本身的那次拷贝
/// 也从 `(%rax)` 载入，形态一模一样。实测把 `complex_to_scalar_take_real` 的发载删掉
/// （只留类型改写）后，`decl_int` 里仍然留着 `lea vc(%rip), %rax` + `movsd (%rax), %xmm0`
/// 一对，那种指纹全绿而执行值全红 —— 恒绿的假门禁。取地址→载入这个**相邻关系**才是
/// 「交付点自己重新读了实部」的证据。
pub(crate) fn gate_band_component_load(body: &str, mnemonic: &str) -> bool {
    let mut prev_band_addr = false;
    for l in body.lines() {
        let t = l.trim();
        if prev_band_addr && t.starts_with(mnemonic) && t.contains("(%rax)") {
            return true;
        }
        prev_band_addr = t.starts_with("lea -") && t.ends_with("(%r13), %rax");
    }
    false
}

/// 编译成 `.o`（`-c`），返回对象路径。用例都跑 `-O2`：内联的成本模型与档位闸门
/// 在那之上才生效（`-O0` 只留强制内联的语句展开，测不出矩阵的两档口径）。
pub(crate) fn m37_object(name: &str, src: &str, envs: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir();
    let sp = dir.join(format!("dcc-{name}-{}.c", temp_tag()));
    let op = dir.join(format!("dcc-{name}-{}.o", temp_tag()));
    fs::write(&sp, src).expect("write m37 fixture");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    cmd.args(["-c", "-std=gnu23", "-fno-PIE", "-O2"]);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.arg("-o").arg(&op).arg(&sp).output().expect("run dcc");
    let _ = fs::remove_file(&sp);
    assert!(
        out.status.success(),
        "{name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    op
}

pub(crate) fn m37_nm(obj: &std::path::Path) -> String {
    let out = Command::new("nm").arg(obj).output().expect("nm");
    assert!(out.status.success(), "nm 失败: {}", obj.display());
    String::from_utf8_lossy(&out.stdout).to_string()
}

pub(crate) fn m37_disasm(obj: &std::path::Path) -> String {
    let out = Command::new("objdump")
        .args(["-dr"])
        .arg(obj)
        .output()
        .expect("objdump -dr");
    assert!(out.status.success(), "objdump -dr 失败: {}", obj.display());
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// `nm` 里有没有这个名字的**定义**（`U` 是未定义引用，不算）。
pub(crate) fn m37_defined(nm: &str, sym: &str) -> bool {
    nm.lines().any(|l| {
        let mut it = l.split_whitespace();
        match (it.next(), it.next(), it.next(), it.next()) {
            (Some(_addr), Some(kind), Some(name), None) => {
                name == sym && kind != "U" && kind != "u"
            },
            _ => false,
        }
    })
}

/// `objdump -dr` 里有没有到 `sym` 的调用重定位（`R_X86_64_PC32 sym-0x4` 这一形）。
pub(crate) fn m37_calls(dump: &str, sym: &str) -> bool {
    dump.lines().any(|l| {
        let Some(pos) = l.find("R_X86_64") else {
            return false;
        };
        let target = l[pos..].split_whitespace().last().unwrap_or("");
        let target = target.split(['-', '+']).next().unwrap_or("");
        target == sym
    })
}

/// 单行验收：产物判据 + 运行判据。
pub(crate) fn m37_check(case: &M37Case) -> Result<(), String> {
    let obj = m37_object(case.name, case.src, &[]);
    let nm = m37_nm(&obj);
    let dump = m37_disasm(&obj);
    let has_def = m37_defined(&nm, case.callee);
    let has_call = m37_calls(&dump, case.callee);
    let _ = fs::remove_file(&obj);

    match case.attr {
        M37Attr::Always | M37Attr::Flatten | M37Attr::PlainMustInline => {
            if has_def {
                return Err(format!(
                    "{}: callee `{}` 仍有 out-of-line 定义（属性/通道没生效）\n{nm}",
                    case.name, case.callee
                ));
            }
            if has_call {
                return Err(format!(
                    "{}: 仍有到 `{}` 的调用重定位（调用点没展开）\n{dump}",
                    case.name, case.callee
                ));
            }
        },
        M37Attr::NoInline => {
            if !has_def {
                return Err(format!(
                    "{}: noinline 的 callee `{}` 没有外带定义\n{nm}",
                    case.name, case.callee
                ));
            }
            if !has_call {
                return Err(format!("{}: noinline 的调用点没有被保留\n{dump}", case.name));
            }
        },
        M37Attr::Plain => {},
    }

    // 运行判据：展开了但算错，符号表看不出来。
    let (out, exe) =
        run_compile_and_run_flags(&format!("m37-run-{}", case.name), case.src, &["-O2"]);
    if !out.status.success() {
        let _ = fs::remove_file(&exe);
        return Err(format!(
            "{}: 链接期编译失败\n{}",
            case.name,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    if code != 0 {
        return Err(format!("{}: 运行结果错（exit={code}）", case.name));
    }
    Ok(())
}

pub(crate) fn m37_admission(name: &str, src: &str) {
    let envs: &[(&str, &str)] = &[("DCC_INLINE_EXPR_STATIC", "1")];
    let (out, exe) = run_compile_and_run_env(&format!("m37-admission-{name}"), src, &["-O2"], envs);
    assert!(
        out.status.success(),
        "m37 准入 {name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "m37 准入 {name}: 运行结果错（exit={code}）");
}

/// 单独跑一次「编译+链接+运行」判据（矩阵外的小用例共用）。
pub(crate) fn m37_runs_like(name: &str, src: &str) {
    let (out, exe) = run_compile_and_run_flags(name, src, &["-O2"]);
    assert!(
        out.status.success(),
        "{name}: 编译失败\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let code = run_exe(&exe);
    let _ = fs::remove_file(&exe);
    assert_eq!(code, 0, "{name}: 运行结果错（exit={code}）");
}

pub(crate) fn cpp_symbol_repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

pub(crate) fn cpp_symbol_dcc_bin() -> PathBuf {
    // 与 scripts/cpp/abi_gcc_cross_check.sh 不同: 这里测的是 C++ 产物, debug 构建里
    // native 后端同样可用, 但 release 更接近真实使用, 所以优先 release。
    let rel = cpp_symbol_repo_root().join("target/release/dcc");
    if rel.exists() {
        return rel;
    }
    cpp_symbol_repo_root().join("target/debug/dcc")
}

/// 编译一个夹具并返回它**定义**的外部符号集合（不解译, 因为要比的正是编码本身）。
pub(crate) fn cpp_mangled_defined_symbols(
    compile: &mut Command,
    obj: &Path,
) -> Option<BTreeSet<String>> {
    let status = compile.output().ok()?;
    if !status.status.success() {
        return None;
    }
    let nm = Command::new("nm")
        .args(["--defined-only", "-g"])
        .arg(obj)
        .output()
        .ok()?;
    let mut set = BTreeSet::new();
    for line in String::from_utf8_lossy(&nm.stdout).lines() {
        // 形如 `0000000000000000 T _Z4gfooi` / `                 W _Z...`
        let mut it = line.split_whitespace();
        let (Some(_addr), Some(_kind), Some(name)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        // 跳过编译器自身的辅助符号, 它们不属于 ABI 契约面
        if name.starts_with(".") || name.starts_with("_ZTI") || name.starts_with("_ZTS") {
            continue;
        }
        set.insert(name.to_string());
    }
    Some(set)
}

pub(crate) fn tool_contract_repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

pub(crate) fn tool_contract_work_dir(tag: &str) -> PathBuf {
    // 每个用例一个独立目录: cargo test 默认多线程跑, 共用目录会让用例之间互相
    // 覆盖报告文件 (脚本是 `mv` 落地的), 断言就会读到别人的结果。
    let dir = std::env::temp_dir().join(format!("dcc-cpp-gap-report-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("创建临时目录失败");
    dir
}

/// 伪造一个 dcc 二进制, mtime 设为 now + offset_secs。
pub(crate) fn tool_contract_fake_bin_with_mtime(
    dir: &Path,
    name: &str,
    offset_secs: i64,
) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, "#!/bin/sh\nexit 0\n").expect("写伪造二进制失败");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("系统时间早于 epoch")
        .as_secs() as i64
        + offset_secs;
    let status = Command::new("touch")
        .args(["-d", &format!("@{stamp}")])
        .arg(&p)
        .status()
        .expect("touch 不可用");
    assert!(status.success(), "用 touch 设置伪造二进制 mtime 失败");
    p
}

/// 以 dry-run 跑脚本: 不构建、不探测、不碰 cargo 锁。
/// 返回的 `stdout` 是终端输出, `stderr` 是落地报告正文 (两者分开便于分别断言)。
/// `env_extra` 覆盖默认环境变量 (例如 `SKIP_BUILD=0` 才会打印出构建命令)。
pub(crate) fn tool_contract_run(
    dir: &Path,
    dcc_bin: &Path,
    env_extra: &[(&str, &str)],
    extra: &[&str],
) -> Output {
    let report = dir.join(format!("report-{}.txt", extra.join("_").replace('=', "-")));
    // 注意: 必须 `bash <脚本> <参数>` 而不是 `bash -c <脚本> <参数>` —— 后者会把
    // 参数当成 -c shell 的位置参数, 脚本本身收不到任何 argv。
    let mut cmd = Command::new("bash");
    cmd.arg(TOOL_CONTRACT_SCRIPT)
        .current_dir(tool_contract_repo())
        .env("DCC_BIN", dcc_bin)
        .env("REPORT_OUT", &report)
        // 矩阵与探测产物也指向临时目录, 保证不读也不写仓库里的 .work_tmp
        .env("MATRIX_OUT", dir.join("feature_matrix_report.txt"))
        .env("WORK_DIR", dir.join("probe"))
        .env("SKIP_BUILD", "1")
        .arg("--dry-run")
        .args(extra);
    for (k, v) in env_extra {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("启动脚本失败");
    let mut combined = out.stdout.clone();
    combined.extend_from_slice(&out.stderr);
    let report_text = fs::read_to_string(&report).unwrap_or_default();
    Output {
        status: out.status,
        stdout: combined,
        stderr: report_text.into_bytes(),
    }
}

pub(crate) fn tool_contract_text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}

pub(crate) fn tool_contract_report_text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

/// 矩阵行的属性口径。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum M37Attr {
    /// 属性在 callee 上：必须展开。
    Always,
    /// 属性在 caller 上（`__attribute__((flatten))`）：必须展开。
    Flatten,
    /// 普通 `static inline`：行为正确即可。
    Plain,
    /// 普通 `static inline`，且闸门打开后必须展开（表达式位置 body-splice 通道）。
    PlainMustInline,
    /// `noinline`：必须留在产物里。
    NoInline,
}

pub(crate) struct M37Case {
    name: &'static str,
    callee: &'static str,
    attr: M37Attr,
    src: &'static str,
}

/// 矩阵本体。四维取值都至少出现一次：
///   位置：语句 / 表达式 / 循环条件 / 丢弃值 / asm 操作数 / asm goto 操作数 / 初始化器
///   属性：always_inline / flatten / 普通 static inline / noinline
///   实参：无副作用 / 有副作用 / 取地址（`&p->field`）/ 函数指示符 / 常量
///   体形：直落 return / if / switch / 循环 / asm / VLA / typeof
pub(crate) const M37_CASES: &[M37Case] = &[
    // always_inline
    M37Case {
        name: "m37_stmt_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) { return ai(21) == 42 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_if",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return (ai(5) + ai(-3)) == 13 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_const",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 3; }
int main(void) { return (ai(14) + 1) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_addr_arg",
        callee: "ad",
        attr: M37Attr::Always,
        src: r#"
struct P { int f; };
__attribute__((always_inline)) static inline int ad(int *p) { return *p + 1; }
int main(void) { struct P p; p.f = 41; return (ad(&p.f) + 1) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_always_fndesig_arg",
        callee: "ac",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ac(int (*fn)(int), int x) { return fn(x); }
static int twice(int x) { return 2 * x; }
int main(void) { return (ac(twice, 20) + 3) == 43 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_sideeffect_arg",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) { int x = 3; int r = ai(x++); return (r == 6 && x == 4) ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_loopcond_always_switch",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) {
    switch (x) { case 1: return 1; case 2: return 1; default: return 0; }
}
int main(void) { int s = 0; for (int i = 1; ai(i); i++) s += i; return s == 3 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_discard_always_void",
        callee: "av",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline void av(int *p) { *p += 3; }
int main(void) { int v = 1; av(&v); return v == 4 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_asm_operand_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) {
    int r;
    __asm__ volatile("movl %1, %0" : "=r"(r) : "r"(ai(4)));
    return r == 8 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_asm_goto_operand_always_ret",
        callee: "ai",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int ai(int x) { return x * 2; }
int main(void) {
    int r = 0;
    __asm__ goto("testl %0, %0\n\tjne %l[miss]" : : "r"(ai(0)) : : miss);
    r = 1;
    goto done;
miss:
    r = 2;
done:
    return r == 1 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_init_always_typeof",
        callee: "at",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int at(int x) { typeof(x) y = x + 1; return (int)y; }
int main(void) { int a = at(4); return a == 5 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_loop_body",
        callee: "al",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int al(int n) {
    int s = 0;
    for (int i = 0; i < n; i++) s += i;
    return s;
}
int main(void) { return al(5) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_always_asm_body",
        callee: "aa",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int aa(int x) {
    int r;
    __asm__("leal 1(%1), %0" : "=r"(r) : "r"(x));
    return r;
}
int main(void) { return aa(41) == 42 ? 0 : 1; }
"#,
    },
    // VLA 体只在**语句位置**展开：表达式位置包出来的 `({…})` 没有块出口的
    // `emit_vla_restore`（见 `inline_decision` 的 VlaStmtOnly 判据）。
    M37Case {
        name: "m37_stmt_always_vla_body",
        callee: "avl",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int avl(int n) {
    int v[n];
    for (int i = 0; i < n; i++) v[i] = i * 3;
    return v[n - 1];
}
int main(void) {
    long s = 0;
    for (int k = 1; k < 1000; k++) s += avl((k % 7) + 1);
    return s == 8991 ? 0 : 1; /* 内联后每次求值都要归还动态栈，否则循环里爆栈 */
}
"#,
    },
    // 同一个 VLA 体换成**表达式位置**（初始化器）：`({…})` 出口同样要归还动态栈，
    // 而且必须只归还本表达式那一段（外侧活着的 VLA 不能被一起扔掉）。
    M37Case {
        name: "m37_expr_always_vla_body",
        callee: "avx",
        attr: M37Attr::Always,
        src: r#"
__attribute__((always_inline)) static inline int avx(int n) {
    int v[n];
    for (int i = 0; i < n; i++) v[i] = i * 3;
    return v[n - 1];
}
int main(void) {
    long s = 0;
    for (int k = 1; k < 1000; k++) {
        int t = avx((k % 7) + 1);
        s += t;
    }
    return s == 8991 ? 0 : 1;
}
"#,
    },
    // flatten（属性在 caller 上）
    M37Case {
        name: "m37_expr_flatten_plain_callee",
        callee: "si",
        attr: M37Attr::Flatten,
        src: r#"
static inline int si(int x) { if (x > 0) return 2 * x; return -x; }
__attribute__((flatten)) int caller(int x) { return si(x) + 1; }
int main(void) { return caller(5) == 11 ? 0 : 1; }
"#,
    },
    // noinline
    M37Case {
        name: "m37_stmt_noinline_if",
        callee: "ni",
        attr: M37Attr::NoInline,
        src: r#"
__attribute__((noinline)) static int ni(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return ni(5) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_noinline_ret",
        callee: "ni",
        attr: M37Attr::NoInline,
        src: r#"
__attribute__((noinline)) static int ni(int x) { return x + 5; }
int main(void) { return (ni(37) + 1) == 43 ? 0 : 1; }
"#,
    },
    // 普通 static inline（行为正确；后来两条转正为必须展开）
    M37Case {
        name: "m37_expr_plain_if",
        callee: "pi",
        attr: M37Attr::PlainMustInline,
        src: r#"
static inline int pi(int x) { if (x > 0) return 2 * x; return -x; }
int main(void) { return (pi(5) + 1) == 11 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_expr_plain_init",
        callee: "pt",
        attr: M37Attr::PlainMustInline,
        src: r#"
static inline int pt(int x) { typeof(x) y = x + 1; return (int)y; }
int main(void) { return (pt(4) + 1) == 6 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_stmt_plain_switch",
        callee: "ps",
        attr: M37Attr::Plain,
        src: r#"
static inline int ps(int x) { switch (x) { case 1: return 10; default: return 30; } }
int main(void) { return ps(1) == 10 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_loopcond_plain_loop",
        callee: "pl",
        attr: M37Attr::Plain,
        src: r#"
static inline int pl(int n) { int s = 0; for (int i = 0; i < n; i++) s += i; return s; }
int main(void) {
    int s = 0;
    for (int i = 0; pl(i) < 3; i++) s++;
    return s == 3 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_discard_plain_void",
        callee: "pv",
        attr: M37Attr::Plain,
        src: r#"
static inline void pv(int *p) { *p += 2; }
int main(void) { int v = 0; pv(&v); pv(&v); return v == 4 ? 0 : 1; }
"#,
    },
    M37Case {
        name: "m37_asm_operand_plain_ret",
        callee: "pk",
        attr: M37Attr::Plain,
        src: r#"
static inline int pk(int x) { return x + 1; }
int main(void) {
    int r;
    __asm__ volatile("movl %1, %0" : "=r"(r) : "r"(pk(4)));
    return r == 5 ? 0 : 1;
}
"#,
    },
    M37Case {
        name: "m37_stmt_plain_vla_body",
        callee: "pvl",
        attr: M37Attr::Plain,
        src: r#"
static inline int pvl(int n) { int v[n]; for (int i = 0; i < n; i++) v[i] = i; return v[n - 1]; }
int main(void) { return pvl(4) == 3 ? 0 : 1; }
"#,
    },
];

pub(crate) fn cpp_symbol_fixtures() -> Vec<PathBuf> {
    let dir = cpp_symbol_repo_root().join("tests/fixtures/cpp_mangling");
    let mut out: Vec<PathBuf> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "cpp").unwrap_or(false))
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}
