/// 根据 no_sanitize 属性计算本函数实际启用的 sanitizer 通道。
/// KCOV 的 *值* 语义不受 `no_sanitize` 影响，但 GCC 的 `no_sanitize("coverage")`
/// / `__no_sanitize_coverage__` 确实关掉覆盖率插桩 —— 内核 `noinstr` 就靠它把
/// 中断入口那一段（`preempt_count` 尚未更新）排除在 `trace-pc` 之外。
fn effective_flags(no_sanitize: &[String], flags: SanitizerFlags) -> SanitizerFlags {
    let mut out = flags;
    for tag in no_sanitize {
        match tag.as_str() {
            "address"
            | "kernel-address"
            | "hwaddress"
            | "kernel-hwaddress"
            | "no_sanitize_address"
            | "no_address_safety_analysis" => {
                out.kasan = false;
                out.hwasan = false;
            },
            "undefined" => out.ubsan = false,
            "thread" | "kernel-kcsan" | "no_sanitize_thread" => out.kcsan = false,
            "memory" | "no_sanitize_memory" => out.msan = false,
            "dataflow" => out.dfsan = false,
            "coverage" | "no_sanitize_coverage" => {
                out.kcov = false;
                out.cov_trace_cmp = false;
                out.cov_trace_switch = false;
                out.cov_8bit_counters = false;
            },
            "cfi" | "cfi-icall" => out.cfi_icall = false,
            "cfi-vcall" => out.cfi_vcall = false,
            "cfi-nvcall" => out.cfi_nvcall = false,
            "cfi-derived-cast" => out.cfi_derived_cast = false,
            "cfi-unrelated-cast" => out.cfi_unrelated_cast = false,
            "cfi-mfcall" => out.cfi_mfcall = false,
            "all" => {
                out.kasan = false;
                out.hwasan = false;
                out.ubsan = false;
                out.kcsan = false;
                out.msan = false;
                out.dfsan = false;
                out.cfi_icall = false;
                out.cfi_vcall = false;
                out.cfi_nvcall = false;
                out.cfi_derived_cast = false;
                out.cfi_unrelated_cast = false;
                out.cfi_mfcall = false;
            },
            _ => {},
        }
    }
    out
}

/// `.discard.dcc.san_info` 节载荷。
pub fn sanitizer_metadata(flags: SanitizerFlags) -> Vec<u8> {
    let mut out = b"DCC_SAN\0".to_vec();
    out.push(3); // 格式版本 v3 (新增 MSAN/DFSan/CFI 字段)
    out.push(flags.kasan as u8);
    out.push(flags.hwasan as u8);
    out.push(flags.ubsan as u8);
    out.push(flags.kcsan as u8);
    out.push(flags.kcov as u8);
    out.push(flags.fuzzer as u8);
    out.push(flags.msan as u8);
    out.push(flags.dfsan as u8);
    out.push(flags.cfi_icall as u8);
    out.push(flags.cfi_vcall as u8);
    out.push(flags.cfi_nvcall as u8);
    out.push(flags.cfi_derived_cast as u8);
    out.push(flags.cfi_unrelated_cast as u8);
    out.push(flags.cfi_mfcall as u8);
    out
}
