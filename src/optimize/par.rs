//! 逐函数 AST pass 的并行执行工具。
//!
//! 纯函数 pass 之间只通过 `Decl::Func` 的自身子树产生结果，按 `decls` 的互不重叠
//! 切片分给 worker 即可保持语义与产物顺序不变。`DCC_NO_PARALLEL=1` 关闭该并行
//! （与 codegen 并行的 A/B 门同名），`DCC_OPT_THREADS=N` 可压缩线程数。
use crate::ast::Decl;
use std::sync::OnceLock;

pub(crate) fn opt_workers(n_items: usize) -> usize {
    static CAP: OnceLock<usize> = OnceLock::new();
    let cap = *CAP.get_or_init(|| {
        if std::env::var_os("DCC_NO_PARALLEL").is_some() {
            return 1;
        }
        if std::env::var("DCC_OPT_PARALLEL").as_deref() == Ok("0") {
            return 1;
        }
        std::env::var("DCC_OPT_THREADS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|p| p.get())
                    .unwrap_or(4)
            })
    });
    if n_items < 8 || cap <= 1 {
        return 1;
    }
    cap.min(n_items).max(1)
}

/// 对顶层声明切片做并行 `for_each`；同一函数只被一个 worker 修改。
pub(crate) fn par_for_decls(decls: &mut [Decl], f: impl Fn(&mut Decl) + Sync) {
    let workers = opt_workers(decls.len());
    par_for_decls_with(decls, workers, f);
}

/// 指定 worker 数的版本（1 = 串行；诊断环境可强制单线程以保持输出顺序）。
pub(crate) fn par_for_decls_with(decls: &mut [Decl], workers: usize, f: impl Fn(&mut Decl) + Sync) {
    let workers = workers.max(1).min(decls.len().max(1));
    if workers <= 1 {
        for d in decls {
            f(d);
        }
        return;
    }
    let chunk = decls.len().div_ceil(workers);
    let fref = &f;
    std::thread::scope(|scope| {
        for chunk in decls.chunks_mut(chunk) {
            scope.spawn(move || {
                for d in chunk {
                    fref(d);
                }
            });
        }
    });
}
