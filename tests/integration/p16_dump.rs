// included from tests/integration.rs — not a standalone cargo target

// ===== P16 诊断转储的聚合类型有界性 =====
//
// `ivtv-mailbox.c` 被 OOM killer 杀掉（单进程 10 GiB 分配失败）的根因不是流水计划
// 本身，而是**把聚合类型当树打印**：内核的具名聚合是一张共享 DAG，派生 `Debug`
// 逐层展开字段表，宽度按层数相乘。P16 有两处踩在它上面：
//   * `apply_into` 的「区域未变」判据曾经用 `format!("{:?}", kind)` 逐条比较；
//   * `DCC_PIPE_DUMP` 的计划转储 / `DCC_SSA_IR_DUMP` 的 IR 转储会打印节点类型。
// 前者改为逐变体比较（不分配字符串），后者由 `Type` 的**有界** `Debug` 兜住。
//
// 夹具 `ssa_pipe_agg_dag.c` 是 `ivtv_mailbox_cache_invalidate` 的最小同形缩小：
// trip=256 的循环、成员+下标寻址，而 `struct dev` 通过指针指向一棵 2^16 宽的
// 聚合 DAG。下面两条判据各钉一半：
//   (a) 转储长度只与节点数成正比（旧实现 198 MB，修复后约 10 KB）；
//   (b) 流域仍然正确（逐档与 gcc 对照）。

#[test]
fn p16_dump_bounds_shared_aggregate_types() {
    let src = include_str!("../fixtures/opt/ssa_pipe_agg_dag.c");
    let dir = std::env::temp_dir();
    let tag = temp_tag();
    let src_path = dir.join(format!("dcc-p16-agg-{tag}.c"));
    let asm_path = dir.join(format!("dcc-p16-agg-{tag}.s"));
    let err_path = dir.join(format!("dcc-p16-agg-{tag}.err"));
    fs::write(&src_path, src).expect("write fixture");
    let err_file = fs::File::create(&err_path).expect("create stderr file");

    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_dcc"))
        .args(["-O2", "-std=gnu2x", "-S", "-o"])
        .arg(&asm_path)
        .arg(&src_path)
        .env("DCC_PIPE_DUMP", "1")
        .stderr(Stdio::from(err_file))
        .output()
        .expect("run dcc");
    let elapsed = started.elapsed();
    let dump_len = fs::metadata(&err_path).map(|m| m.len()).unwrap_or(0);
    let dump = fs::read_to_string(&err_path).unwrap_or_default();
    let _ = fs::remove_file(&src_path);
    let _ = fs::remove_file(&asm_path);
    let _ = fs::remove_file(&err_path);

    assert!(
        out.status.success(),
        "夹具编译失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dump.contains("fn invalidate header=for.body"),
        "P16 没有接受该循环（可观测面丢失）：\n{dump}"
    );
    // 关键判据：旧实现把 `struct dev` 展开成 198 MB（2^16 个叶节点）；有界 Debug
    // 只输出 `<N fields>` 摘要，转储应只随节点数增长。
    assert!(
        dump_len < 1 << 20,
        "DCC_PIPE_DUMP 转储 {dump_len} 字节 —— 聚合类型又被逐层展开了（旧实现为 198 MB）"
    );
    assert!(
        dump.contains("Struct(\"dev\", <2 fields>"),
        "聚合应以 `<N fields>` 摘要输出（字段表不展开）：\n{dump}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(20),
        "编译耗时 {elapsed:?}，超出诊断转储的合理量级"
    );
}

#[test]
fn p16_aggregate_dag_fixture_matches_gcc() {
    harness::assert_all_levels_match_gcc(
        "p16-agg-dag",
        include_str!("../fixtures/opt/ssa_pipe_agg_dag.c"),
        "共享聚合 DAG 夹具在流水线上必须逐档与 gcc 一致（转储修复不得改变产物语义）",
    );
}
