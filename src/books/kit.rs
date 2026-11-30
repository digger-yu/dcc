//! 册共用读数助手。
//!
//! `(级别, 行, 列, 消息)` 四元组是各册逐字比对的公共形状。原先每个 D 册都各抄一份
//! `dNNN_read` / `dNNN_has`（合并前共 11 份，只有档位开关不同），这里只留一份实现，
//! 档位差异交给 [`Tier`]。

/// 一条诊断的逐字读数：级别（`E` / `W` / `N`）、行、列、消息。
pub(super) type Diag = (char, u32, u32, String);

/// 一次解析的全部逐字读数。
pub(super) type Diags = Vec<Diag>;

/// 解析档位：`-std` 的两张旗、`-fpermissive`，以及是否保留 note 伴句。
#[derive(Clone, Copy)]
pub(super) struct Tier {
    pub c23: bool,
    pub c89: bool,
    pub permissive: bool,
    pub notes: bool,
}

impl Default for Tier {
    fn default() -> Self {
        // 与 `ParseOptions::default()` 同档：非 C23、非 C89、非 permissive，note 全留。
        Tier {
            c23: false,
            c89: false,
            permissive: false,
            notes: true,
        }
    }
}

/// 只分 C23 / 非 C23 两档的册（`is_c23` 一张旗）。
pub(super) fn tier_c23(c23: bool) -> Tier {
    Tier {
        c23,
        ..Tier::default()
    }
}

/// `is_c23` + `c89_mode` 两张旗。
pub(super) fn tier_std(c23: bool, c89: bool) -> Tier {
    Tier {
        c23,
        c89,
        ..Tier::default()
    }
}

/// 四档机读尺的 arm4 档：`c89` 定 `-std`，`permissive` 单列一张旗，note 不参与比对。
pub(super) fn tier_arm4(c89: bool, permissive: bool) -> Tier {
    Tier {
        c23: !c89,
        c89,
        permissive,
        notes: false,
    }
}

/// 解析一段 C 源码（不跑预处理），按 `tier` 收逐字读数。
pub(super) fn read(src: &str, tier: Tier) -> Diags {
    let opts = crate::parser::ParseOptions {
        is_c23: tier.c23,
        c89_mode: tier.c89,
        permissive: tier.permissive,
        ..Default::default()
    };
    let (_program, ds) = crate::parser::parse_with_opts(src.as_bytes(), "t.c", opts);
    ds.iter()
        .map(|d| {
            let kind = match d.sev {
                crate::diagnostics::Severity::Error => 'E',
                crate::diagnostics::Severity::Warning => 'W',
                crate::diagnostics::Severity::Note => 'N',
            };
            (kind, d.span.line, d.span.col, d.msg.clone())
        })
        .filter(|x| tier.notes || x.0 != 'N')
        .collect()
}

/// 读数里有没有哪一句包含 `needle`。
pub(super) fn has(got: &[Diag], needle: &str) -> bool {
    got.iter().any(|x| x.3.contains(needle))
}

/// 读数里有没有哪一句包含 `needles` 中任意一枚。
pub(super) fn has_any(got: &[Diag], needles: &[&str]) -> bool {
    got.iter().any(|x| needles.iter().any(|n| x.3.contains(n)))
}
