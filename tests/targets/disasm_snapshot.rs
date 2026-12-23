// tests/targets/disasm_snapshot.rs - x86_64 反汇编文本快照
//
// 为什么单独成 target (而不是挂在 integration.rs):
//   本 target 的定位是「独立 oracle」: A/B 批次全部建立在编码器自证闭环上,
//   一旦调用点传错寄存器号 / 颠倒 src/dst, encode() 会高高兴兴产出「合法但语义错」
//   的字节 (回归 #6: `mov %ecx,(%rax)` 被错编成 `mov %eax,(%rdx)`)。
//   只有从字节流反推出反汇编文本、与人工 review 过的快照 diff, 才能发现这类回归。
//   本 target 与编码器实现零依赖, 只依赖外部 dcc 二进制 + 主机 objdump。
//
// 用例布局: tests/disasm_snapshots_x86_64/<case>/
//   input.c     被测 C 源
//   config.toml 可选：只写非默认的 flags/env 覆盖项（默认见 read_config）
//   expected.s  首次人工 review 后冻结的归一化反汇编文本
//
// 归一化规则:
//   1. 行首地址 `   0:` / ` 10:` 一律剥掉 (函数内偏移相对, 无意义)
//   2. 原始字节列 `41 55` 剥掉 (留给 encode 矩阵单测去锁, 文本层只锁语义)
//   3. 函数标题行 `0000000000000000 <name>:` 归一为 `<name>:` (函数名保留,
//      抓「错跳到相邻函数」时函数名是关键证据)
//   4. 行尾注释列 `# 2d <store_d+0x2d>` 剥掉 (纯地址, 不可复现)
//   5. 连续 `nop` (含对齐变体) 折叠成一行 `<nop padding>`
//   6. 保留指令助记符 / 寄存器名 / 内存操作数语义 (参数错位正是要抓的)
//   7. `rep movs/stos` 的隐式段寄存器剥掉: 老 binutils 渲染成
//      `rep movsq %ds:(%rsi),%es:(%rdi)`, binutils 2.46 渲染成 `rep movsq (%rsi),(%rdi)`,
//      两者是同一字节流, 留着就成了跟 objdump 版本过不去的伪回归

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 快照用例根目录 (相对 CARGO_MANIFEST_DIR)。
fn snapshots_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("disasm_snapshots_x86_64")
}

/// 判断 token 是否是「原始字节列」的一段: 1-2 位 hex。
fn is_hex_byte(tok: &str) -> bool {
    tok.len() <= 2 && tok.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 老 binutils 把 `rep movs/stos` 的隐式段寄存器打印出来 (`%ds:(%rsi),%es:(%rdi)`),
/// binutils 2.46 不打印。同一字节流的两种渲染, 两侧都要归一, 否则锁在老 objdump 上的
/// expected.s 会伪装成 codegen 回归。
fn strip_rep_segments(line: &str) -> String {
    if !["rep ", "repe ", "repz ", "repne ", "repnz "]
        .iter()
        .any(|p| line.starts_with(p))
    {
        return line.to_string();
    }
    line.replace("%ds:", "")
        .replace("%es:", "")
        .replace("  ", " ")
        .trim_end()
        .to_string()
}

/// 把 objdump -d 的原始输出归一化成快照文本。
///
/// 只吃 `.text` 段内的指令行; 文件头 / 节标题 / 其他段一律过滤。
pub(crate) fn normalize_objdump(raw: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut in_text = false;
    let mut nop_run = 0usize;

    let flush_nop = |out: &mut Vec<String>, run: &mut usize| {
        if *run > 0 {
            out.push("<nop padding>".to_string());
            *run = 0;
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim_end();
        if trimmed.starts_with("Disassembly of section") {
            in_text = trimmed.contains(".text") && !trimmed.contains(".text.");
            continue;
        }
        if !in_text {
            continue;
        }
        // 空行: 不切换 in_text (objdump 节标题后也有空行); 只折叠当前 nop 串
        if trimmed.is_empty() {
            flush_nop(&mut out, &mut nop_run);
            continue;
        }
        // 函数标题行: `0000000000000000 <name>:`
        // objdump 输出行首没有前导空格, 且以 `:` 结尾; 也能匹配到
        // `0000000000000000 <store_d>:` 这类形态。
        if trimmed.ends_with(':') && !trimmed.starts_with(' ') {
            flush_nop(&mut out, &mut nop_run);
            let body = trimmed.trim_start();
            // 剥掉前导 hex 地址 (如 `0000000000000000 `)
            let body = body.trim_start_matches(|c: char| c.is_ascii_hexdigit());
            let body = body.trim_start();
            if let Some(angle) = body.strip_prefix('<') {
                // `<name>:` -> 剥掉尾部 `>` 再剥 `:`
                let name = angle
                    .trim_end_matches(':')
                    .trim_end_matches('>')
                    .trim_end_matches(':');
                out.push(format!("{name}:"));
            } else {
                out.push(trimmed.to_string());
            }
            continue;
        }
        // 指令行: 形如 "   0:\t41 55                   push   r13"
        let Some((_, after_colon)) = trimmed.split_once(':') else {
            continue;
        };
        let after = after_colon.trim_start();
        // 吃掉前导 hex 字节 token, 剩下的就是助记符 + 操作数
        let mut tokens = after.split_whitespace();
        let mut mnemonic: Option<&str> = None;
        let mut rest: Vec<&str> = Vec::new();
        for tok in &mut tokens {
            if mnemonic.is_none() && is_hex_byte(tok) {
                continue;
            }
            if mnemonic.is_none() {
                mnemonic = Some(tok);
            }
            rest.push(tok);
        }
        let Some(mn) = mnemonic else {
            continue;
        };
        let instr = rest.join(" ");
        // 剥掉行尾注释列 (objdump 用 `# 2d <store_d+0x2d>` 标注 RIP-relative)
        let instr = match instr.find(" #") {
            Some(hash) => instr[..hash].trim_end().to_string(),
            None => instr,
        };
        // `rep movs/stos` 的隐式段寄存器是 objdump 版本口径, 不是字节差异
        let instr = strip_rep_segments(&instr);
        // 归一化跳转目标: `jne 67 <u128_eq+0x67>` -> `jne <u128_eq>`
        // 相对偏移在不同编译间会漂移, 函数名才是可比对的锚点。
        let instr = if mn.starts_with('j') || mn == "call" || mn == "ret" {
            // 形如 `jne 67 <name+0xNN>` 或 `callq 0x0 <foo>`
            if let Some(angle_pos) = instr.find('<') {
                let after_angle = &instr[angle_pos + 1..];
                let end_angle = after_angle.find('>').unwrap_or(after_angle.len());
                let sym = &after_angle[..end_angle];
                // 剥掉 `+0x..` 后缀
                let sym = sym.split('+').next().unwrap_or(sym);
                format!("{} <{}>", mn, sym)
            } else {
                instr
            }
        } else {
            instr
        };

        // 折叠连续 nop。`nopl` 是「多字节 nop」的 objdump 叫法（`0F 1F /0`）——
        // 本后端把补丁掉的 callee-saved 保存位涂成**一条 4 字节 nop**（同样占坑、
        // 但只解码一次），它和 4 个 0x90 是同一件事：都是不执行的填充。
        if mn == "nop" || mn == "nopw" || mn == "nopl" {
            nop_run += 1;
            continue;
        }
        flush_nop(&mut out, &mut nop_run);
        out.push(instr);
    }
    flush_nop(&mut out, &mut nop_run);
    out.join("\n")
}

/// 读取一个用例目录的可选 config.toml，返回 (flags, envs)。
/// 默认值集中在这里：`-O2 -std=gnu11` 且强制 `DCC_MIR=1`（保证 O2 默认档与
/// MIR 快照口径一致，不依赖运行者环境）；用例只在需要偏离默认时保留覆盖行。
fn read_config(case_dir: &Path) -> (String, Vec<(String, String)>) {
    let cfg = case_dir.join("config.toml");
    let default_flags = "-O2 -std=gnu11".to_string();
    let mut envs: Vec<(String, String)> = vec![("DCC_MIR".to_string(), "1".to_string())];
    let Ok(text) = fs::read_to_string(&cfg) else {
        return (default_flags, envs);
    };
    let mut flags = default_flags;
    for line in text.lines() {
        let line = line.trim();
        // `env = "DCC_LEA_MUL=1,DCC_ALU_IDENT=1"`：逐个开关的 A/B 用例需要把
        // 「本条快照是在哪个开关下录的」写进用例本身，而不是靠运行者的环境变量。
        // 否则默认关时快照必红，默认翻过来之后又必红一次 —— 两头都是伪回归。
        if let Some(rest) = line.strip_prefix("env") {
            if let Some(eq) = rest.trim_start().strip_prefix('=').map(|s| s.trim()) {
                let unquoted = eq.trim_matches('"').trim_matches('\'');
                for pair in unquoted.split(',') {
                    let pair = pair.trim();
                    if pair.is_empty() {
                        continue;
                    }
                    let (k, v) = match pair.split_once('=') {
                        Some((k, v)) => (k.trim(), v.trim()),
                        None => (pair, "1"),
                    };
                    if let Some(slot) = envs.iter_mut().find(|(ek, _)| ek == k) {
                        slot.1 = v.to_string();
                    } else {
                        envs.push((k.to_string(), v.to_string()));
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("flags") {
            // `flags = "..."` 的 `=` 前允许有空格；不 trim 就匹配不上 `=`，
            // 会静默回落到缺省旗标，新增用例的额外旗标会被吞掉。
            if let Some(eq) = rest.trim_start().strip_prefix('=').map(|s| s.trim()) {
                let unquoted = eq.trim_matches('"').trim_matches('\'');
                flags = unquoted.to_string();
            }
        }
    }
    (flags, envs)
}

/// 跑单个用例: 编译 -> objdump -> 归一化 -> 与 expected.s 对比。
fn run_case(name: &str) -> Result<(), String> {
    let case_dir = snapshots_root().join(name);
    let src = case_dir.join("input.c");
    let expected = case_dir.join("expected.s");

    if !src.exists() {
        return Err(format!("{name}: missing input.c"));
    }
    // 重录模式（`DCC_UPDATE_DISASM_SNAPSHOTS`）就是「快照生成器」本身：新增用例在
    // 第一次生成时还没有 expected.s，这条存在性检查不能挡在生成器前面。
    let updating = std::env::var_os("DCC_UPDATE_DISASM_SNAPSHOTS").is_some();
    if !updating && !expected.exists() {
        return Err(format!("{name}: missing expected.s (run snapshot generator)"));
    }

    let tmp = std::env::temp_dir().join(format!("dcc-snap-{name}-{}.o", std::process::id()));
    let (flags, envs) = read_config(&case_dir);

    // 快照必须是**密闭**的：环境变量是进程级的，整跑
    // `DCC_LEA_MUL=1 cargo test` 时若让子进程继承，会把「默认档录的文本锁」
    // 全判成红 —— 那不是回归，是口径混了。所以先清掉所有继承来的 `DCC_*`，
    // 再按用例自己的 `env = "..."` 行逐个设回去。
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dcc"));
    for (k, _) in std::env::vars() {
        if k.starts_with("DCC_") {
            cmd.env_remove(&k);
        }
    }
    // Snapshot cases compile at -O2 with DCC_MIR=1; rejected functions
    // deliberately fall back to the legacy emitter, so opt in explicitly.
    cmd.env("DCC_MIR_FALLBACK", "1");
    let compile = cmd
        .args(flags.split_whitespace())
        .envs(envs)
        .arg("-c")
        .arg("-o")
        .arg(&tmp)
        .arg(&src)
        .output()
        .map_err(|e| format!("{name}: spawn dcc failed: {e}"))?;
    if !compile.status.success() {
        return Err(format!(
            "{name}: dcc compile failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        ));
    }

    let dump = Command::new("objdump")
        .arg("-d")
        .arg(&tmp)
        .output()
        .map_err(|e| format!("{name}: spawn objdump failed: {e}"))?;
    let _ = fs::remove_file(&tmp);
    if !dump.status.success() {
        return Err(format!("{name}: objdump failed: {}", String::from_utf8_lossy(&dump.stderr)));
    }

    let got = normalize_objdump(&String::from_utf8_lossy(&dump.stdout));
    if updating {
        // 冻结新快照: 与 `scripts/fixtures/update_error_snapshots.sh` (DCC_UPDATE_SNAPSHOTS)
        // 同一政策 —— 先人工 review `git diff` 里这段反汇编确实是对目标机语义,
        // 再提交。快照是「独立 oracle」, 从误编译输出冻结下来就再也抓不到它。
        fs::write(&expected, format!("{got}\n"))
            .map_err(|e| format!("{name}: write expected.s failed: {e}"))?;
        return Ok(());
    }
    let want_raw = fs::read_to_string(&expected)
        .map_err(|e| format!("{name}: read expected.s failed: {e}"))?;
    let want = want_raw
        .lines()
        .map(strip_rep_segments)
        .collect::<Vec<_>>()
        .join("\n");
    let want = want.trim_end();
    let got = got.trim_end();

    if got == want {
        Ok(())
    } else {
        Err(format!(
            "{name}: snapshot mismatch\n--- expected ({expected:?})\n+++ actual\n{got}\n--- diff (expected vs actual) ---\n{}",
            unified_diff(want, got)
        ))
    }
}

/// 极简行级 diff: 按行对齐, 输出「< expected / > actual」格式。
fn unified_diff(want: &str, got: &str) -> String {
    let w: Vec<&str> = want.lines().collect();
    let g: Vec<&str> = got.lines().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < w.len() || j < g.len() {
        if i < w.len() && j < g.len() && w[i] == g[j] {
            i += 1;
            j += 1;
            continue;
        }
        // 找下一个对齐点 (最多向前看 4 行)
        let mut found = None;
        'outer: for di in 0..=4 {
            for dj in 0..=4 {
                if di == 0 && dj == 0 {
                    continue;
                }
                if i + di < w.len() && j + dj < g.len() && w[i + di] == g[j + dj] {
                    found = Some((di, dj));
                    break 'outer;
                }
            }
        }
        match found {
            Some((di, dj)) => {
                for k in 0..di {
                    out.push_str(&format!("< {}\n", w[i + k]));
                }
                for k in 0..dj {
                    out.push_str(&format!("> {}\n", g[j + k]));
                }
                i += di;
                j += dj;
            },
            None => {
                if i < w.len() {
                    out.push_str(&format!("< {}\n", w[i]));
                    i += 1;
                }
                if j < g.len() {
                    out.push_str(&format!("> {}\n", g[j]));
                    j += 1;
                }
            },
        }
    }
    out
}

/// 用例清单: 与 tests/disasm_snapshots_x86_64/<name>/ 一一对应。
///
/// 新增用例时: (1) 建目录 + input.c (+ 可选 config.toml 覆盖非默认 flags/env);
///             (2) 用当前 HEAD 的 dcc 编译, 归一化后写入 expected.s;
///             (3) 人工 review 后把名字加进下面列表。
const CASES: &[&str] = &[
    // 已修复回归现场 (7 个)
    "movsd_store",
    "bitfield_shl",
    "movd_int_xmm",
    "simd_mov_sib",
    "bitfield_shr",
    "bitfield_inc",
    "uint128_eq",
    // 日常热点 (13 个)
    "func_prologue",
    "arithmetic_basic",
    "memory_load",
    "if_else_loop",
    "float_basic",
    "struct_passing",
    "global_riprelative",
    "va_arg_simple",
    "nested_func",
    "simd_128",
    "long_double",
    "atomic_basic",
    "func_ptr_call",
    // 真实 torture 回归现场 (独立 oracle)
    "loop-8",
    "cmpsf-1",
    "bitfld-3",
    "pr55750",
    "20040705-1",
    "20040629-1",
    "pr105613",
    "pr28982a",
    "pr28982b",
    "pr70460",
    // 条件直生分支的形状锁
    // 白名单内一条 cmp/test + 一条 jcc；白名单外（浮点/位域/值语境）必须仍是
    // setcc + movzbq + test 材料化。本用例是那条放行判据的唯一产物级证据。
    "direct_cond_branch",
    // 控制/调试寄存器 mov 的 ModRM 口径锁 (0F 20/21/22/23)
    // reg 字段 = CRn/DRn, r/m 字段 = GPR。写反时 `mov %cr4,%rax` 变成
    // `mov %cr0,%rsp`, 执行层只在寄存器被硬件约束时才暴露 (内核 PVH 启动即
    // triple fault), 因此必须由反汇编文本层独立盯住。
    "ctrl_regs",
    // 栈保护插桩的两条口径锁
    // stackprot_strong: `-fstack-protector-strong` 的逐函数判据 (GCC 语义)。
    // 只有数组局部 / 取过局部地址的函数有 canary, 纯标量函数一条都没有 ——
    // 内核 native_write_cr4() 属于后者, 无条件插桩会在 GS 基址尚未建立的
    // 早期启动窗口里读线性地址 0x28 (#PF -> #DF, PVH triple fault)。
    "stackprot_strong",
    // stackprot_guard_gs: 内核 x86_64 的真实旗标组合, canary 寻址必须是
    // `mov %gs:sym(%rip)` / `xor %gs:sym(%rip),%r11` (链接期解析到 .data 的
    // __stack_chk_guard), 不能退化成绝对偏移 `%gs:0x28`。
    "stackprot_guard_gs",
    // lea_mul: 常量乘法三档表（`DCC_LEA_MUL=1`，用例自带 env 行）。
    // `x*3` 后退回「mov $3,%r8d + imul」时这张文本必红。
    "lea_mul",
    // alu_ident: 恒等 ALU 抑制（`DCC_ALU_IDENT=1`）。循环增量里再冒出
    // `add $0x0` 时这张文本必红。
    "alu_ident",
    // const_disp_load: 常量下标偏移折进 load 的 disp（`DCC_CONST_DISP_LOAD=1`）。
    // `a[3]` 退回 `add $0xc,%rax` + `movslq (%rax),%rax` 时这张文本必红。
    "const_disp_load",
    // O0/O1/O3 各一枚最小形态锁：档位对齐后「同一源码四档各不同」必须有文本证据。
    "o0_basic",
    "o1_basic",
    "o3_basic",
];

#[test]
fn snapshot_cases_all_pass() {
    let root = snapshots_root();
    let mut failures = Vec::new();
    for name in CASES {
        match run_case(name) {
            Ok(()) => {},
            Err(e) => failures.push(e),
        }
    }
    let on_disk = fs::read_dir(&root)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .count()
        })
        .unwrap_or(0);
    assert!(
        on_disk >= CASES.len(),
        "snapshot dir {root:?} has only {on_disk} cases, CASES lists {}",
        CASES.len()
    );
    if !failures.is_empty() {
        panic!("{} snapshot case(s) failed:\n{}", failures.len(), failures.join("\n"));
    }
}
