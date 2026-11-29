//! C++ 编译路径控制.
//!
//! 该模块提供三件事:
//!
//! 1. **`PathDecision`**：根据 `--cxx-native=off|on|auto` 与 feature 检测结果,
//!    决定一个 TU 走哪条后端路径, 并产出结构化的 `FallbackReason`
//!    (列明不支持的特性) 供 verbose 诊断输出。Step 2 (债务 D1) 之后 native 是
//!    **唯一**的 C++ 产物路径: `Off` 不再是一条可执行路径, 而是"请求的后端已删除",
//!    由 driver 硬报 E0505。
//!
//! 2. **`PathStats`**：进程级统计, 记录 native / legacy 各走了多少 TU,
//!    以及每个 fallback 原因触发的次数, 便于 `--verbose` summary 与测试断言。
//!    legacy 计数现在只统计"请求了已删除后端"的次数。
//!
//! 3. **`legacy_lower_to_c`**：把 C++ 声明列表降到完整 C 源码字符串。
//!    该入口现在**只**服务 native/legacy 的实体对照测试, 不再是编译产物路径
//!    (借宿主 cc 编译那段已删除)。
//!
//! 本模块严格遵守方案对"路径统计可审计"的要求: 任何请求 legacy 的 TU 都会被
//! `PathStats::record_legacy` 计入, 原因会 `record_fallback` 计入并出现在 verbose 输出中.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cpp::feature_matrix::{CppFeature, CppSupportLevel, CxxNativeMode};

/// 单条 fallback 原因：触发该原因的特性名 + 触发次数
#[derive(Debug, Clone)]
pub struct FallbackReason {
    pub feature: CppFeature,
    pub count: u64,
}

impl FallbackReason {
    pub fn new(feature: CppFeature) -> Self {
        Self { feature, count: 0 }
    }

    pub fn bump(&mut self) {
        self.count += 1;
    }

    pub fn label(&self) -> String {
        format!("{} ({}x)", self.feature.name(), self.count)
    }
}

/// 路径决策结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathDecision {
    /// 强制走 native 路径
    Native,
    /// `--cxx-native=off`: 用户请求 legacy 后端。
    ///
    /// Step 2 (债务 D1) 之后这**不是一条可执行的路径**: legacy 靠宿主 `cc` 编
    /// 降级出的 C 文本, 产物不是 dcc 自己的, 所以借宿主 cc 的落地代码已整体删除。
    /// 该变体的含义是"请求的后端不存在", driver 必须硬报 E0505, 不得静默改用
    /// native (见 `driver::cpp_legacy_backend_removed`)。
    LegacyRequested { reason: &'static str },
    /// Auto 模式：报告能力矩阵的覆盖情况
    Auto {
        /// 是否所有特性都到了 EndToEnd 档
        all_native: bool,
        /// 不支持的特性名列表
        unsupported: Vec<String>,
    },
}

impl PathDecision {
    pub fn path_name(&self) -> &'static str {
        match self {
            // 只有 native 一条后端: Auto 无论矩阵到哪一档都派发 native,
            // `all_native: false` 只表示"矩阵里有缺口", 不再表示"回落 legacy"。
            PathDecision::Native | PathDecision::Auto { .. } => "native",
            PathDecision::LegacyRequested { .. } => "legacy-removed",
        }
    }

    pub fn fallback_reason(&self) -> Option<String> {
        match self {
            PathDecision::LegacyRequested { reason } => Some((*reason).to_string()),
            PathDecision::Auto {
                all_native: false,
                unsupported,
            } => Some(unsupported.join(", ")),
            _ => None,
        }
    }
}

/// 给定 `--cxx-native` 模式与 feature 集合, 计算路径决策
///
/// 决策依据 (多档支持矩阵):
///
/// - `Off` → 请求 legacy; legacy 已随 Step 2 (D1) 删除, driver 报 E0505
/// - `On`  → 强制 native; native 接不住由 driver 报 E0500
/// - `Auto`→ 同样只有 native。能力矩阵在这里只作**诊断信息**列出缺口
///   (`unsupported`), 不再作为"提前判死这份 TU"的依据 —— 真正的判据是
///   native lowering 自己接不接得住, 用静态矩阵回退只会掩盖 native 的真实覆盖率。
pub fn decide(mode: CxxNativeMode, features: &[CppFeature]) -> PathDecision {
    match mode {
        CxxNativeMode::Off => PathDecision::LegacyRequested {
            reason: "--cxx-native=off requests the removed C++ legacy backend",
        },
        CxxNativeMode::On => PathDecision::Native,
        CxxNativeMode::Auto => {
            let mut unsupported: Vec<(String, CppSupportLevel)> = features
                .iter()
                .filter(|f| f.level() < CppSupportLevel::EndToEnd)
                .map(|f| (f.name().to_string(), f.level()))
                .collect();
            // 让输出稳定 (按特性名升序)
            unsupported.sort_by(|a, b| a.0.cmp(&b.0));
            PathDecision::Auto {
                all_native: unsupported.is_empty(),
                unsupported: unsupported
                    .into_iter()
                    .map(|(n, l)| format!("{n}@{}", l.name()))
                    .collect(),
            }
        },
    }
}

/// 进程级路径统计
///
/// 使用 `AtomicU64` 计数器, 允许跨 TU 并行编译时安全累加.
#[derive(Debug, Default)]
pub struct PathStats {
    native_tus: AtomicU64,
    legacy_tus: AtomicU64,
    fallback_reasons: std::sync::Mutex<HashMap<String, u64>>,
}

impl PathStats {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一个 TU 走 native 路径
    pub fn record_native(&self) {
        self.native_tus.fetch_add(1, Ordering::Relaxed);
    }

    /// 记录一个 TU 走 legacy 路径
    pub fn record_legacy(&self) {
        self.legacy_tus.fetch_add(1, Ordering::Relaxed);
    }

    /// 记录一次 fallback 原因
    pub fn record_fallback(&self, reason: &str) {
        if let Ok(mut map) = self.fallback_reasons.lock() {
            *map.entry(reason.to_string()).or_insert(0) += 1;
        }
    }

    /// 记录一次不支持的特性 (按 `feature@level` 聚合, 形如
    /// `FunctionTemplate@EndToEnd` / `Concept@Parsed`)。与 [`Self::record_fallback`]
    /// 共用底层 map, 调用方按"是不是 feature"二选一。
    ///
    /// `level` 通常取自 [`crate::cpp::feature_matrix::CppSupportLevel::name`],
    /// 让 verbose 一眼看出"该特性在矩阵中处于哪一档"。
    pub fn record_unsupported_feature(
        &self,
        feature: crate::cpp::feature_matrix::CppFeature,
        level: crate::cpp::feature_matrix::CppSupportLevel,
    ) {
        let key = format!("{}@{}", feature.variant_name(), level.name());
        if let Ok(mut map) = self.fallback_reasons.lock() {
            *map.entry(key).or_insert(0) += 1;
        }
    }

    pub fn native_count(&self) -> u64 {
        self.native_tus.load(Ordering::Relaxed)
    }

    pub fn legacy_count(&self) -> u64 {
        self.legacy_tus.load(Ordering::Relaxed)
    }

    pub fn fallback_counts(&self) -> Vec<(String, u64)> {
        self.fallback_reasons
            .lock()
            .map(|m| {
                let mut v: Vec<(String, u64)> = m.iter().map(|(k, v)| (k.clone(), *v)).collect();
                v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                v
            })
            .unwrap_or_default()
    }

    /// 进程级 summary, 供 verbose / summary 输出使用
    pub fn summary(&self) -> String {
        let n = self.native_count();
        let l = self.legacy_count();
        let mut s = format!("native={} legacy={}", n, l);
        let fb = self.fallback_counts();
        if !fb.is_empty() {
            s.push_str(" fallback[");
            let parts: Vec<String> = fb
                .into_iter()
                .map(|(k, v)| format!("{}: {}", k, v))
                .collect();
            s.push_str(&parts.join(", "));
            s.push(']');
        }
        s
    }
}

/// 进程级全局 `PathStats`, 通过 `track()` / `summary()` API 访问.
///
/// dcc 通常以单进程串行方式编译, 这里使用全局静态即可; 跨 TU 并行
/// (multi-file `-j`) 时, 累加是线程安全的 (`AtomicU64` + `Mutex`).
pub fn global_stats() -> &'static PathStats {
    use std::sync::OnceLock;
    static STATS: OnceLock<PathStats> = OnceLock::new();
    STATS.get_or_init(PathStats::new)
}

/// 实际执行 legacy lowering: 完整 C 源码字符串.
///
/// Step 2 (D1) 之后这**不是编译路径**: 产物文本不再交给任何编译器, 只有
/// native/legacy 实体对照测试 (`tests/common/harness/cpp_frontend.rs`) 会调它,
/// 用来检查"native 认下的实体集合"与"legacy 文本里的实体集合"是否一致。
///
/// - 接受完整 C++ AST (`Vec<CppDecl>`), 转发给 `cpp::legacy::lower_to_c`
/// - 要求 legacy 边界只通过 `cpp::legacy` 入口, 本函数是薄转发
/// - 错误情况返回 `Err(String)` 而非 panic, 让调用方可以给出可读的对照失败
pub fn legacy_lower_to_c(
    decls: &[crate::cpp::parser::CppDecl],
    constexpr_fns: std::collections::HashMap<String, crate::cpp::cpp_const_eval::ConstexprFunction>,
) -> Result<String, String> {
    crate::cpp::legacy::lower_to_c(decls, constexpr_fns)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpp::feature_matrix::{CppFeature, CxxNativeMode};

    #[test]
    fn decide_off_reports_removed_legacy_backend() {
        // Step 2 (D1): Off 不再是"走 legacy", 而是"请求了一条已删除的路径"。
        // path_name 必须与 native 区分开, 否则 verbose 会把硬失败的 TU 报成
        // "path=native", 掩盖真实原因。
        let d = decide(CxxNativeMode::Off, &[]);
        assert_eq!(d.path_name(), "legacy-removed");
        assert_ne!(d.path_name(), "native");
        assert!(d.fallback_reason().unwrap().contains("--cxx-native=off"));
    }

    #[test]
    fn decide_on_forces_native() {
        let d = decide(CxxNativeMode::On, &[]);
        assert_eq!(d.path_name(), "native");
        assert!(d.fallback_reason().is_none());
    }

    #[test]
    fn decide_auto_all_supported_native() {
        let d = decide(CxxNativeMode::Auto, &[CppFeature::FreeFunction]);
        assert_eq!(d.path_name(), "native");
        assert!(d.fallback_reason().is_none());
    }

    #[test]
    fn decide_auto_matrix_gaps_stay_on_native() {
        // 能力矩阵的缺口在 Step 2 之后只是**诊断信息**: 矩阵说"没到 EndToEnd"
        // 不再等于"回落 legacy" (没有别的后端可回落), 所以路径必须是 native,
        // 同时 unsupported 列表要完整保留供 verbose 审计。
        // 不得在测试里硬编码"某个特性不支持", 因此从全量矩阵里取真实缺口;
        // 若矩阵已把所有特性升到 EndToEnd, 则验证这一事实本身.
        let unsupported: Vec<CppFeature> = CppFeature::ALL_FEATURES
            .iter()
            .copied()
            .filter(|f| !f.end_to_end_supported())
            .collect();
        if unsupported.is_empty() {
            let d = decide(CxxNativeMode::Auto, CppFeature::ALL_FEATURES);
            assert_eq!(d.path_name(), "native");
            assert!(d.fallback_reason().is_none());
            return;
        }
        let probe = unsupported[0];
        let d = decide(CxxNativeMode::Auto, &[CppFeature::FreeFunction, probe]);
        assert_eq!(d.path_name(), "native", "已无 legacy 可回落");
        assert!(!d.path_name().starts_with("legacy"));
        let r = d.fallback_reason().unwrap();
        assert!(r.contains(probe.name()), "got: {}", r);
        // 多档: 原因里要带当前档位 (parsed/sema/lowered/...) 以便审计.
        assert!(r.contains("@"), "got: {}", r);
    }

    #[test]
    fn decide_auto_lists_unsupported_reasons_sorted() {
        // verbose 诊断依赖“列出全部原因且按特性名升序”: 反序传入全量矩阵,
        // 输出的 unsupported 列表必须是有序的。
        let mut matrix: Vec<CppFeature> = CppFeature::ALL_FEATURES.to_vec();
        assert!(matrix.len() >= 2);
        matrix.reverse();
        let d = decide(CxxNativeMode::Auto, &matrix);
        match d {
            PathDecision::Auto { unsupported, .. } => {
                let mut sorted = unsupported.clone();
                sorted.sort();
                assert_eq!(unsupported, sorted, "unsupported list not sorted");
            },
            other => panic!("expected Auto decision, got {other:?}"),
        }
    }

    #[test]
    fn decide_auto_end_to_end_features_stay_native() {
        let d = decide(
            CxxNativeMode::Auto,
            &[
                CppFeature::FreeFunction,
                CppFeature::PlainClass,
                CppFeature::MemberFunction,
                CppFeature::CtorDtor,
                CppFeature::ReferenceType,
                CppFeature::Exception,
            ],
        );
        assert_eq!(d.path_name(), "native");
        assert!(d.fallback_reason().is_none());
    }

    #[test]
    fn path_stats_tracks_native_and_legacy() {
        let s = PathStats::new();
        s.record_native();
        s.record_native();
        s.record_legacy();
        s.record_fallback("foo");
        s.record_fallback("foo");
        s.record_fallback("bar");
        assert_eq!(s.native_count(), 2);
        assert_eq!(s.legacy_count(), 1);
        let counts = s.fallback_counts();
        assert_eq!(counts[0], ("foo".to_string(), 2));
        assert_eq!(counts[1], ("bar".to_string(), 1));
        let sum = s.summary();
        assert!(sum.contains("native=2"));
        assert!(sum.contains("legacy=1"));
        assert!(sum.contains("foo: 2"));
    }

    #[test]
    fn record_unsupported_feature_aggregates_by_feature_name_and_level() {
        // 必须按 `feature@level` 聚合 (Concept@Parsed 等),
        // 与 `record_fallback` 同入口, 但 key 形式不同. summary 文本要把
        // 两个特性独立成两条 (而不是合并到一个计数)。
        use crate::cpp::feature_matrix::CppSupportLevel;
        let s = PathStats::new();
        s.record_native();
        s.record_native();
        s.record_legacy();
        s.record_unsupported_feature(CppFeature::Concept, CppSupportLevel::Parsed);
        s.record_unsupported_feature(CppFeature::Concept, CppSupportLevel::Parsed);
        s.record_unsupported_feature(CppFeature::PartialSpecialization, CppSupportLevel::Parsed);
        s.record_unsupported_feature(CppFeature::PartialSpecialization, CppSupportLevel::Parsed);
        s.record_unsupported_feature(CppFeature::PartialSpecialization, CppSupportLevel::Parsed);
        let sum = s.summary();
        // 排序按计数降序: PartialSpecialization (3) 先, Concept (2) 后
        assert!(
            sum.contains("PartialSpecialization@Parsed: 3"),
            "summary 缺 PartialSpecialization 行: {}",
            sum
        );
        assert!(sum.contains("Concept@Parsed: 2"), "summary 缺 Concept 行: {}", sum);
        // 前缀 native/legacy 不变
        assert!(sum.contains("native=2 legacy=1"));
    }

    #[test]
    fn record_unsupported_feature_key_format() {
        // 验收: key 形式 `feature_name@level_name`, 不能漏 `@`
        use crate::cpp::feature_matrix::CppSupportLevel;
        let s = PathStats::new();
        s.record_unsupported_feature(CppFeature::FunctionTemplate, CppSupportLevel::EndToEnd);
        let counts = s.fallback_counts();
        assert_eq!(
            counts,
            vec![("FunctionTemplate@EndToEnd".to_string(), 1)],
            "key 必须含 `@` 与 level name, 不能合并到 fallback_counts 的字符串维度"
        );
    }

    #[test]
    fn legacy_lower_to_c_produces_c_for_plain_class() {
        let src = b"class Counter { public: Counter() { } };";
        let mut p = crate::cpp::parser::CppParser::new(src, "test.cpp");
        let decls = p.parse_top_level().unwrap();
        let constexpr_fns = p.into_constexpr_fns();
        let c = legacy_lower_to_c(&decls, constexpr_fns).unwrap();
        assert!(c.contains("struct Counter"));
        assert!(c.contains("_ZN7CounterC1Ev"));
    }

    #[test]
    fn global_stats_returns_same_instance() {
        let a = global_stats();
        let b = global_stats();
        assert!(std::ptr::eq(a, b));
    }
}
