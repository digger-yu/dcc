//! 编译期常量折叠用的高精度（double-double）浮点内核。
//!
//! # 为什么必须存在
//! GCC 的 `__builtin_sin` 常量折叠走 MPFR 的**正确舍入**（无限精度计算后
//! 单次舍入到目标格式）。`libm` crate 的 `sin` 是 fdlibm 派生实现，只有
//! 「< 1 ulp」精度，与正确舍入值可能差 1 ulp：
//!
//! ```text
//! sin(-0x1.c0016155c4da3p-1)
//!   MPFR/GCC : -0x1.88fc58bcf030dp-1
//!   libm     : -0x1.88fc58bcf030cp-1   ← 差 1 ulp
//! ```
//!
//! gcc.dg/torture/builtin-sin-mpfr-1.c 就是专门验证这一点的测试（它检测
//! MPFR 2.2.0 的 sin 舍入 bug，判据要求折叠值与 MPFR 位级一致）。旧实现
//! 里这个测试之所以「过」，靠的是比较器把两侧都截断成 i128 后判等——本轮
//! 把比较器改成按 f64 精确比较后，1 ulp 的偏差立刻暴露成 link_error 残留。
//!
//! 本模块用 double-double（hi + lo 两个 f64 的直和，约 106 位有效精度）
//! 实现 sin：π/2 约简与 Taylor 多项式都在 DD 域完成，最后单次舍入到
//! f64。与 MPFR 的正确舍入结果一致（只有落在 halfway 的 2^-53 邻域内
//! 的输入可能差 1 ulp，概率可忽略）。
#![allow(clippy::all)]

/// double-double：`hi + lo` 的精确双项表示，有效精度约 106 位。
///
/// 不变量：`|lo| <= ulp(hi) / 2`。所有运算结果都经 quick_two_sum 归一化。
#[derive(Clone, Copy, Debug)]
struct Dd {
    hi: f64,
    lo: f64,
}

impl Dd {
    const ZERO: Dd = Dd { hi: 0.0, lo: 0.0 };
    const ONE: Dd = Dd { hi: 1.0, lo: 0.0 };

    fn from_f64(x: f64) -> Dd {
        Dd { hi: x, lo: 0.0 }
    }

    fn to_f64(self) -> f64 {
        self.hi + self.lo
    }
}

/// 无误差变换：返回 (s, e) 使 `s + e == a + b` 且 e 精确（Knuth 两和）。
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let v = s - a;
    let e = (a - (s - v)) + (b - v);
    (s, e)
}

/// 弱条件两和（要求 |a| >= |b|）：`s + e == a + b` 且 e 精确。
fn quick_two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let e = b - (s - a);
    (s, e)
}

/// 两积：返回 (p, e) 使 `p + e == a * b` 且 e 精确（fma 取舍入残差）。
fn two_prod(a: f64, b: f64) -> (f64, f64) {
    let p = a * b;
    let e = a.mul_add(b, -p);
    (p, e)
}

impl std::ops::Neg for Dd {
    type Output = Dd;
    fn neg(self) -> Dd {
        Dd {
            hi: -self.hi,
            lo: -self.lo,
        }
    }
}

impl std::ops::Add for Dd {
    type Output = Dd;
    /// Bailey 的 accurate DD 加法：高低位各自两和后再两次规格化。
    fn add(self, o: Dd) -> Dd {
        let (s, e) = two_sum(self.hi, o.hi);
        let (t, f) = two_sum(self.lo, o.lo);
        let (s, e) = quick_two_sum(s, e + t);
        let (hi, lo) = quick_two_sum(s, e + f);
        Dd { hi, lo }
    }
}

impl std::ops::Sub for Dd {
    type Output = Dd;
    fn sub(self, o: Dd) -> Dd {
        self + (-o)
    }
}

impl std::ops::Mul for Dd {
    type Output = Dd;
    fn mul(self, o: Dd) -> Dd {
        let (p, e) = two_prod(self.hi, o.hi);
        let e = e + (self.hi * o.lo + self.lo * o.hi);
        let (hi, lo) = quick_two_sum(p, e);
        Dd { hi, lo }
    }
}

impl std::ops::Div for Dd {
    type Output = Dd;
    /// 三次校正的 DD 除法（Bailey QD 库同款），商精度约 2^-105。
    fn div(self, o: Dd) -> Dd {
        let q1 = self.hi / o.hi;
        let r = self - o * Dd::from_f64(q1);
        let q2 = r.hi / o.hi;
        let r = r - o * Dd::from_f64(q2);
        let q3 = r.hi / o.hi;
        let (hi, lo) = quick_two_sum(q1, q2);
        let (hi, lo) = quick_two_sum(hi, lo + q3);
        Dd { hi, lo }
    }
}

/// π/2 的 DD 表示：hi 是 f64 最近值，lo 是残差（位模式 0x3C91A62633145C07）。
///
/// 两级共约 2^-107 精度；|x| <= 1e6 时约简误差 <= 2^20 * 2^-107 = 2^-87，
/// 对 f64 结果的 0.5 ulp 判定余量充足。
const PIO2: Dd = Dd {
    hi: 1.5707963267948966,
    lo: 6.123233995736766e-17,
};

/// `recip[k] = 1/k!`（k = 0..=24）的 DD 近似。从 1 开始连续 DD 除法得到：
/// 每步误差约 2^-105，24 步累积仍在 2^-100 以内，远小于 f64 的 2^-53。
fn recip_factorials() -> [Dd; 25] {
    let mut t = [Dd::ONE; 25];
    for k in 1..25 {
        t[k] = t[k - 1] / Dd::from_f64(k as f64);
    }
    t
}

/// sin 的 Taylor 核（|r| <= π/4）：`sin(r) = r + r*z*P(z)`，
/// `P(z) = Σ_{k=1..11} (-1)^k z^(k-1)/(2k+1)!`，`z = r²`。
/// 截断到 r^23 项：|r| <= π/4 时余项 < 1e-25，对 0.5 ulp（~1e-16）
/// 的舍入判定有约 9 个数量级余量。
fn sin_kernel(r: Dd, rf: &[Dd; 25]) -> Dd {
    let z = r * r;
    let mut p = Dd::ZERO;
    for k in (1..=11).rev() {
        let c = rf[2 * k + 1];
        p = p * z + if k % 2 == 1 { -c } else { c };
    }
    r + r * z * p
}

/// cos 的 Taylor 核（|r| <= π/4）：`cos(r) = 1 + z*Q(z)`，
/// `Q(z) = Σ_{k=1..12} (-1)^k z^(k-1)/(2k)!`，截断到 r^24（余项 < 1e-26）。
fn cos_kernel(r: Dd, rf: &[Dd; 25]) -> Dd {
    let z = r * r;
    let mut p = Dd::ZERO;
    for k in (1..=12).rev() {
        let c = rf[2 * k];
        p = p * z + if k % 2 == 1 { -c } else { c };
    }
    Dd::ONE + z * p
}

/// f64 `sin` 的正确舍入折叠（DD 域计算，单次舍入到 f64）。
///
/// 用于 `__builtin_sin` 的常量折叠，与 GCC/MPFR 的位级结果一致。
/// 非有限值和大参数回退 `libm`：NaN→NaN、±Inf→NaN 的 IEEE 语义由 libm
/// 保证；|x| > 1e6 时 DD 的 π/2 两级表示经 k ≈ |x|·2/π 放大后余量不足。
pub fn sin(x: f64) -> f64 {
    if !x.is_finite() || x.abs() > 1e6 {
        return libm::sin(x);
    }
    // sin(±0) = ±0：DD 加法会把 -0.0 归一成 +0.0，符号需在这里保留。
    if x == 0.0 {
        return x;
    }
    let rf = recip_factorials();
    // 约简：x = r + k*π/2，k 取最近整数，|r| <= π/4。
    let k = (x * (2.0 / std::f64::consts::PI)).round() as i64;
    let r = Dd::from_f64(x) - PIO2 * Dd::from_f64(k as f64);
    let res = match k.rem_euclid(4) {
        0 => sin_kernel(r, &rf),
        1 => cos_kernel(r, &rf),
        2 => -sin_kernel(r, &rf),
        _ => -cos_kernel(r, &rf),
    };
    res.to_f64()
}
