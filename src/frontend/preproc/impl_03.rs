impl Preprocessor {
    #[allow(clippy::too_many_arguments)]
    fn save_to_cache(
        &self,
        cache_path: &Path,
        output: &str,
        macros: &FastStrMap<MacroDef>,
        removed: &[String],
        deps: &[(String, u64)],
        counter_delta: u32,
        line_spans: &[(u32, String, u32, u32)],
        identity: &[(String, u64)],
        pack: &PackCacheData,
    ) {
        let mut content = String::from("DCC_CACHE_V9\n");
        content.push_str(&format!("COUNTER_DELTA\t{}\n", counter_delta));
        // 本条输出真读到过的身份宏（名字 + 当时定义指纹），命中时逐项校。
        content.push_str("IDREAD\n");
        for (name, hash) in identity {
            content.push_str(&format!("{}\t{:x}\n", name, hash));
        }
        content.push_str("END_IDREAD\n");
        content.push_str("DEPS\n");
        for (p, h) in deps {
            content.push_str(&format!("{}\t{:x}\n", p, h));
        }
        content.push_str("END_DEPS\n");
        content.push_str("REMOVED\n");
        for name in removed {
            content.push_str(&format!("{}\n", name));
        }
        content.push_str("END_REMOVED\n");
        content.push_str(output);
        content.push_str("END_OUTPUT\n");
        content.push_str("LINESPANS\n");
        for (rel, file, src_start, count) in line_spans {
            content.push_str(&format!("{}\t{}\t{}\t{}\n", rel, file, src_start, count));
        }
        content.push_str("END_LINESPANS\n");
        // PACK 段: 命中时据此重建 pack_history 并恢复 pack 栈深度。
        content.push_str("PACK\n");
        content.push_str(&format!("ENTRY\t{}\n", Self::format_pack_stack(&pack.entry_stack)));
        content.push_str("EVENTS\n");
        for (rel, val) in &pack.events {
            match val {
                Some(n) => content.push_str(&format!("{}\t{}\n", rel, n)),
                None => content.push_str(&format!("{}\t-\n", rel)),
            }
        }
        content.push_str("END_EVENTS\n");
        for val in &pack.exit_stack {
            match val {
                Some(n) => content.push_str(&format!("{}\n", n)),
                None => content.push_str("-\n"),
            }
        }
        content.push_str("END_PACK\n");

        for (name, def) in macros {
            // 格式: NAME\tPARAMS\tVARIADIC\tBODY
            let params_str = match &def.params {
                None => "-".to_string(),
                Some(p) => p.join(","),
            };
            let variadic_str = if def.variadic { "1" } else { "0" };
            content
                .push_str(&format!("{}\t{}\t{}\t{}\n", name, params_str, variadic_str, def.body));
        }

        // 原子写入: 先写**本进程独占**的临时文件再重命名,防止并行编译时缓存文件损坏。
        //
        // tmp 名必须按 pid 唯一化：`-j8` 下多个 dcc 会同时收尾**同一个**头文件的缓存条目
        // （cache key 只看 include 路径），共用一个 `xxx.tmp` 时两边 `fs::write` 会在同一个
        // inode 上交错写 —— rename 之后留下的是两份内容混在一起的条目。后果不是「难看」而是
        // **语义错**：段标记（`END_DEPS`/`END_OUTPUT`）可能成对出现在错位的位置上，
        // `load_from_cache` 解析「成功」却拿到半份宏表，于是某个头文件里的 enum 整个消失。
        // 内核里表现为 `error[E1006]: global initializer … not a supported constant expression`
        // （实测 `drivers/net/wireless/ti/wl12xx/main.c` 的 `wl12xx_conf`，单跑必过、`-j8` 下偶发）
        // 以及 `Bus error (core dumped)`。
        let tmp_path = cache_path.with_extension(format!("tmp.{}", std::process::id()));
        if fs::write(&tmp_path, &content).is_ok() {
            let _ = fs::rename(&tmp_path, cache_path);
        }
    }
}

// include 缓存根的单测注入点。下面两条缓存回归用例要把缓存写到临时目录, 但**不能**
// 用 `std::env::set_var("HOME", ..)` 去做这个隔离:
//   1. libtest 在同一进程里多线程跑用例, `set_var` 与并发 `var` 在 glibc 层就是数据
//      竞争 —— `setenv` 重写 environ 那一格时, 另一线程刚 `getenv` 拿到的指针可能正被
//      覆盖。症状是"偶发一条用例红, 重跑又绿", 且线程数一改一改。
//   2. `HOME` 设了不还: 用例结尾 `remove_dir_all` 之后, 进程里剩下所有用例的缓存根都
//      指向一个不存在的目录, 缓存静默失效 —— 用例之间因此互相可见, 结果取决于交错顺序。
// 与 `tests/common/harness.rs` 里"旋钮一律随子进程下发"是同一条纪律: 进程环境一个字都
// 不改。`preprocess` 不起线程, 所以只对本线程可见的 thread-local 注入足够。
#[cfg(test)]
thread_local! {
    static CACHE_ROOT_OVERRIDE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}
