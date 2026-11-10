// src/main.rs - DCC 入口
// 第一性原理:编译器入口只做一件事:把参数翻译成配置,然后驱动 driver。
// 不在此处做任何"工作"——所有工作放在 driver::run。

use std::env;
use std::process::ExitCode;

// 报障用的大分配追踪器（`DCC_BIG_ALLOC_TRACE=<字节数>`，默认不装）挂在 lib 的
// `ReportingAllocator` 上（见 `dcc::diagnostics`）：一个 crate 只能有一个
// `#[global_allocator]`，bin 不再单独装一份，否则链接期冲突。
fn main() -> ExitCode {
    // 必须在任何大分配之前：它的阈值**不能在 GlobalAlloc 里读**（env 读取自己要
    // 分配，重入 `OnceLock` 会死锁）。未设 `DCC_BIG_ALLOC_TRACE` 时这一步只是一次
    // 环境变量查询 + 一次 store。
    dcc::bigalloc::init();
    // 使用大栈线程运行编译器,避免深度嵌套声明 (如 limits-declparen.c 的
    // 10000 层括号) 导致栈溢出. 256MB 足以处理极端嵌套场景.
    let stack_size = 256 * 1024 * 1024; // 256 MB
    let builder = std::thread::Builder::new().stack_size(stack_size);
    let handler = builder.spawn(main_inner).unwrap();
    match handler.join() {
        Ok(code) => code,
        Err(_) => ExitCode::from(1),
    }
}

fn main_inner() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cfg = match dcc::cli::parse(&args) {
        Ok(c) => c,
        Err(e) => {
            e.print();
            return ExitCode::from(2);
        },
    };
    // 拿到 cfg 之后再构造诊断配置,这样 driver 路径与 main 路径
    // (cli 错误 / driver 错误) 都尊重 -fdiagnostics-* 选项
    let dcfg = dcc::diagnostics::DiagnosticsConfig {
        color: cfg.diag_color,
        format: cfg.diag_format,
        show_template_tree: cfg.diag_show_template_tree,
    };
    // D321: 登记「正在编哪一枚输入文件」。分配失败的处理装在 `diagnostics` 的
    // `#[global_allocator]` 里 (进程级, 不需要显式 install), 但**现场**要在这里就开始
    // 记: 失控可能发生在第一条声明上, 那时如果还没有任何登记, 现场就又只剩一句
    // `memory allocation of N bytes failed` (D321 的原证据正是这样)。
    let input_desc = match cfg.inputs.first() {
        Some(p) => p.display().to_string(),
        None => "<no input file>".to_string(),
    };
    dcc::diagnostics::note_current_work(&format!("compiling `{input_desc}`"));
    match dcc::driver::run(cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(es) => {
            // 统一由 main.rs 兜底打印所有错误诊断;
            // 正常路径下 driver 不再 emit,避免重复输出.
            dcc::diagnostics::print_all(&es, &dcfg);
            ExitCode::from(1)
        },
    }
}
