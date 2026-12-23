use super::*;

#[test]
fn escape_dep_path_no_special() {
    assert_eq!(escape_dep_path("/usr/include/stdio.h"), "/usr/include/stdio.h");
}

#[test]
fn escape_dep_path_with_space() {
    assert_eq!(escape_dep_path("/my path/file.h"), "/my\\ path/file.h");
}

#[test]
fn escape_dep_path_with_hash() {
    assert_eq!(escape_dep_path("/a#b.h"), "/a\\#b.h");
}

#[test]
fn escape_dep_path_with_colon() {
    assert_eq!(escape_dep_path("/a:b.h"), "/a\\:b.h");
}

#[test]
fn write_dep_file_basic_format() {
    let mut buf = Vec::new();
    write_dep_file(&mut buf, "foo.o", "foo.c", &["bar.h".to_string(), "baz.h".to_string()], false)
        .unwrap();
    let out = String::from_utf8(buf).unwrap();
    // 第一行包含 target: source
    assert!(out.starts_with("foo.o: foo.c"));
    // 包含依赖
    assert!(out.contains("bar.h"));
    assert!(out.contains("baz.h"));
    // 使用 \ 续行符
    assert!(out.contains("\\\n"));
}

#[test]
fn write_dep_file_phony_targets() {
    let mut buf = Vec::new();
    write_dep_file(&mut buf, "foo.o", "foo.c", &["bar.h".to_string()], true).unwrap();
    let out = String::from_utf8(buf).unwrap();
    // -MP: 每个依赖应有空 phony 目标
    assert!(out.contains("\nbar.h:"));
}

#[test]
fn write_dep_file_line_wrapping() {
    let mut buf = Vec::new();
    // 构造足够长的路径使行宽超过 72
    let long_dep = format!("{}{}", "/long/path/", "x".repeat(60));
    write_dep_file(&mut buf, "foo.o", "foo.c", std::slice::from_ref(&long_dep), false).unwrap();
    let out = String::from_utf8(buf).unwrap();
    // 应包含续行符
    assert!(out.contains("\\\n"));
}

#[test]
fn write_dep_file_make_parseable() {
    // 验证输出可被 Make 正确解析: 所有依赖在同一规则中
    let mut buf = Vec::new();
    write_dep_file(
        &mut buf,
        "out.o",
        "src.c",
        &[
            "inc/a.h".to_string(),
            "inc/b.h".to_string(),
            "inc/c.h".to_string(),
        ],
        false,
    )
    .unwrap();
    let out = String::from_utf8(buf).unwrap();
    // 所有依赖应通过 \ 连接, 不应出现裸新行分隔依赖
    let lines: Vec<&str> = out.lines().collect();
    // 除最后一行外, 每行应以 \ 结尾
    for line in &lines[..lines.len().saturating_sub(1)] {
        assert!(line.ends_with('\\'), "non-final line should end with \\: {line:?}");
    }
}

#[test]
fn quote_make_target_dollar_sign() {
    // -MQ: $ 应转义为 $$
    assert_eq!(quote_make_target("foo$bar.o"), "foo$$bar.o");
}

#[test]
fn quote_make_target_no_special() {
    // 无特殊字符时保持不变
    assert_eq!(quote_make_target("foo.o"), "foo.o");
}

#[test]
fn quote_make_target_space_and_colon() {
    // 空格和冒号用 \ 转义
    assert_eq!(quote_make_target("my obj.o"), "my\\ obj.o");
    assert_eq!(quote_make_target("a:b.o"), "a\\:b.o");
}

#[test]
fn quote_make_target_multiple_dollars() {
    // 多个 $ 各自转义
    assert_eq!(quote_make_target("$a$b$"), "$$a$$b$$");
}

#[test]
fn parallel_degree_is_cpu_when_memory_is_unknown() {
    assert_eq!(cap_degree_by_memory(8, None, 512, 80), 8);
}

#[test]
fn parallel_degree_zero_per_job_disables_memory_cap() {
    assert_eq!(cap_degree_by_memory(8, Some(1), 0, 80), 8);
}

#[test]
fn parallel_degree_caps_by_available_memory() {
    // 4 GiB 可用、80% headroom ⇒ 3276 MiB；每 worker 512 MiB ⇒ 6 个。
    let avail_kb = 4 * 1024 * 1024u64;
    assert_eq!(cap_degree_by_memory(16, Some(avail_kb), 512, 80), 6);
}

#[test]
fn parallel_degree_keeps_cpu_when_memory_is_ample() {
    let avail_kb = 64 * 1024 * 1024u64;
    assert_eq!(cap_degree_by_memory(8, Some(avail_kb), 512, 80), 8);
}

#[test]
fn parallel_degree_never_returns_zero() {
    // 内存连一个 worker 都不够时仍串行编译，而不是 0。
    assert_eq!(cap_degree_by_memory(8, Some(100 * 1024), 512, 80), 1);
    assert_eq!(cap_degree_by_memory(8, Some(4 * 1024 * 1024), 512, 0), 1);
}

#[test]
fn parallel_degree_clamps_headroom_to_100_percent() {
    let avail_kb = 2 * 1024 * 1024u64;
    assert_eq!(cap_degree_by_memory(8, Some(avail_kb), 512, 250), 4);
}
