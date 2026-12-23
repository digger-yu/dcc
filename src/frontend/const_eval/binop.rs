/// 编译期折叠 `__builtin_<math>` (acosh/exp2/erfc/pow/hypot/tgamma/… 及其
/// _FloatN 宽度后缀 f16/f32/f32x/f64/f64x/f128/f128x, 以及无后缀的传统 double 版)。
/// 参数均为常量时用 `libm` 求值, 返回对应精度的浮点常量。
///
/// 修复 gcc-dg torture/floatN-builtin.c: 那些测试把一长串 `__builtin_*` 用在
/// **全局** 初始化器 (`volatile TYPE t = FN(__builtin_acosh)(CST(1.0))`)。GCC 在
/// 编译期把常量参数折叠掉; dcc 既无全局动态初始化器、运行期又转发 libm, 常量场景
/// 会报 "global initializer ... not a supported constant expression" (E1006)。
/// 非常量参数仍走运行期 libm 转发, 不受影响。不匹配返回 Ok(None) 交回外层。
fn eval_math_builtin(name: &str, args: &[Expr]) -> Result<Option<ConstValue>, ConstEvalError> {
    use crate::float80;
    let Some(n) = name.strip_prefix(BUILTIN_PREFIX) else {
        return Ok(None);
    };
    // 精度: 0 = f32, 1 = f64, 2 = long double。长后缀优先。
    let (stem, prec): (&str, u8) = if let Some(r) = n.strip_suffix("f128x") {
        (r, 2)
    } else if let Some(r) = n.strip_suffix("f128") {
        (r, 2)
    } else if let Some(r) = n.strip_suffix("f64x") {
        (r, 2)
    } else if let Some(r) = n.strip_suffix("f32x") {
        (r, 1)
    } else if let Some(r) = n.strip_suffix("f16") {
        (r, 0)
    } else if let Some(r) = n.strip_suffix("f32") {
        (r, 0)
    } else if let Some(r) = n.strip_suffix("f64") {
        (r, 1)
    } else if let Some(mb) = crate::libm_builtins::classify(n) {
        // 传统 f/l 后缀（__builtin_ceilf/truncl/lroundf/...）：classify
        // 已按「整名优先」剥好（ceil 不会被剥成 cei，lround 不会变成
        // long double 的 round），base 是名字表内的静态名。
        match mb.suffix {
            crate::libm_builtins::MathSuffix::Float => (mb.base, 0),
            crate::libm_builtins::MathSuffix::LongDouble => (mb.base, 2),
            crate::libm_builtins::MathSuffix::None => (mb.base, 1),
        }
    } else {
        (n, 1)
    };
    // 第 i 个参数求值为 f64 (浮点常量; 整型常量允许提升)。
    let fa = |i: usize| -> Result<f64, ConstEvalError> {
        match eval_full(&args[i], false)? {
            ConstValue::Float(fc) => Ok(fc.as_f64()),
            ConstValue::Int(v) => Ok(v as f64),
            _ => Err(ConstEvalError::NotConstant),
        }
    };
    // 第 i 个参数求值为 i32 (ldexp/scalbn 的整型指数参数)。
    let ia = |i: usize| -> Result<i32, ConstEvalError> {
        match eval_full(&args[i], false)? {
            ConstValue::Int(v) => Ok(v as i32),
            _ => Err(ConstEvalError::NotConstant),
        }
    };
    let argc = args.len();
    let wrap = |x: f64| -> ConstValue {
        match prec {
            0 => ConstValue::Float(FloatConst::F32(x as f32)),
            2 => ConstValue::Float(FloatConst::LongDouble(float80::from_f64(x))),
            _ => ConstValue::Float(FloatConst::F64(x)),
        }
    };
    // 返回整型的内建 (int / long 语义)。
    match stem {
        "ilogb" if argc == 1 => return Ok(Some(ConstValue::Int(libm::ilogb(fa(0)?) as i128))),
        // llround/lround: 半值**远离零**取整 (== f64::round 的语义)。
        "llround" | "lround" if argc == 1 => {
            return Ok(Some(ConstValue::Int(fa(0)?.round() as i64 as i128)))
        },
        // llrint/lrint: 半值**到偶**取整 (当前舍入模式为 nearest-even)。
        "llrint" | "lrint" if argc == 1 => {
            return Ok(Some(ConstValue::Int(const_rint_i64(fa(0)?) as i128)))
        },
        // isnan: 浮点谓词, 常量实参 (含 NaN/Inf) 折成 0/1。不走 libm 符号
        // (glibc 只导出宏)。torture/builtin-round-roundeven.c 的
        // `!__builtin_isnan(__builtin_roundeven(__builtin_nan("")))` 靠它把
        // 整条条件折成常量, link_error 才不会留在 .o 里。
        "isnan" | "isnanf" | "isnanl" if argc == 1 => {
            return Ok(Some(ConstValue::Int(fa(0)?.is_nan() as i128)))
        },
        // isinf/isinf_sign/isfinite/signbit: 浮点分类谓词, 常量实参直接折。
        // torture/builtin-logb-1.c 的 TESTIT3 用 isinf/isnan 包住
        // logb(±inf)/significand(±inf) 的判据; isinf 不折时整条条件
        // 留到运行期, 内层 logb/significand 调用也跟着残留(libm 引用)。
        // isinf_sign: +Inf→1, -Inf→-1, 其他(含 NaN)→0 (与 codegen 展开同语义)。
        "isinf" | "isinff" | "isinfl" if argc == 1 => {
            return Ok(Some(ConstValue::Int(fa(0)?.is_infinite() as i128)))
        },
        "isinf_sign" | "isinf_signf" | "isinf_signl" if argc == 1 => {
            let x = fa(0)?;
            let v = if x.is_infinite() {
                if x.is_sign_negative() {
                    -1
                } else {
                    1
                }
            } else {
                0
            };
            return Ok(Some(ConstValue::Int(v)));
        },
        "isfinite" | "isfinitef" | "isfinitel" if argc == 1 => {
            return Ok(Some(ConstValue::Int(fa(0)?.is_finite() as i128)))
        },
        "signbit" | "signbitf" | "signbitl" if argc == 1 => {
            return Ok(Some(ConstValue::Int(fa(0)?.is_sign_negative() as i128)))
        },
        // lfloor/llfloor/lceil/llceil: GCC 扩展的「向整型取整」内建
        // (glibc 无同名符号, 常量路径直接折成整数)。
        "lfloor" | "llfloor" if argc == 1 => {
            return Ok(Some(ConstValue::Int(libm::floor(fa(0)?) as i64 as i128)))
        },
        "lceil" | "llceil" if argc == 1 => {
            return Ok(Some(ConstValue::Int(libm::ceil(fa(0)?) as i64 as i128)))
        },
        _ => {},
    }
    // long double 精确通道：ldexp/scalbn/scalbln/exp2 在 80 位域直接算，
    // 不经 f64 —— fa() 的降级路径会把 __LDBL_MIN__(2^-16382) 等折成
    // 0.0，折错值比不折更坏（torture/builtin-ldexp-1.c 的 TESTIT4 拿
    // LDBL_MIN/MAX 与 exp2l 的组合对拍）。实参本身必须能精确进入 80 位
    // 域：LongDouble 直取位型，f32/f64/int 展宽是精确的；binary128 拒绝。
    //
    // binary128 拒绝后**不能整体报错**：`__builtin_ldexpf128` 的 f128
    // 后缀同样命中 prec==2（_Float128 版 floatn-builtin.h 的 t28/t35/
    // t36 全局初始化器），应当回落下面的 f64 通道 —— 基线行为，1.0/2.0
    // 这类可精确表示的值经 f64 中转无损。
    if prec == 2 {
        let ld_bits = |i: usize| -> Result<float80::Bits, ConstEvalError> {
            match eval_full(&args[i], false)? {
                ConstValue::Float(FloatConst::LongDouble(b)) => Ok(b),
                ConstValue::Float(c) if c.is_float128() => Err(ConstEvalError::NotConstant),
                ConstValue::Float(c) => Ok(float80::from_f64(c.as_f64())),
                ConstValue::Int(v) => Ok(float80::from_i128(v)),
                _ => Err(ConstEvalError::NotConstant),
            }
        };
        if let Ok(x0) = ld_bits(0) {
            match stem {
                "ldexp" | "scalbn" | "scalbln" if argc == 2 => {
                    let n = match eval_full(&args[1], false)? {
                        ConstValue::Int(v) => v.clamp(i32::MIN as i128, i32::MAX as i128) as i32,
                        _ => return Err(ConstEvalError::NotConstant),
                    };
                    let r = float80::ldexp(x0, n);
                    return Ok(Some(ConstValue::Float(FloatConst::LongDouble(r))));
                },
                // exp2l：只在指数是整数时折 —— 非整数需要在 80 位域里算 exp，
                // 本模块没有该能力；整数幂（含 __LDBL_MAX__ 缩放用例的 1..123）
                // 由 exp2i 精确构造。实参会先被隐式转换成 long double（
                // Cast 壳），整数值在 FloatConst 里同样接受。
                "exp2" if argc == 1 => {
                    let n = match eval_full(&args[0], false)? {
                        ConstValue::Int(v) => v,
                        ConstValue::Float(fc) => {
                            let x = fc.as_f64();
                            if !x.is_finite() || x.fract() != 0.0 {
                                return Err(ConstEvalError::NotConstant);
                            }
                            x as i128
                        },
                        _ => return Err(ConstEvalError::NotConstant),
                    };
                    let n = i32::try_from(n).map_err(|_| ConstEvalError::NotConstant)?;
                    return Ok(Some(ConstValue::Float(FloatConst::LongDouble(float80::exp2i(n)))));
                },
                _ => {},
            }
        }
    }
    // binary128 精确通道：roundevenf128 必须在 113 位尾数上取整。
    // `0x1p64+0.501f128` 经 f64 中转后与 `0x1p64+0.5f128` 无法区分，
    // ties-to-even 会折错（gcc.dg/torture/builtin-round-roundevenf128.c）。
    if (n.ends_with("f128") || n.ends_with("f128x")) && stem == "roundeven" && argc == 1 {
        if let ConstValue::Float(FloatConst::Float128(b)) = eval_full(&args[0], false)? {
            return Ok(Some(ConstValue::Float(FloatConst::Float128(crate::float128::roundeven(
                &b,
            )))));
        }
    }
    let r: Option<f64> = match stem {
        "sqrt" if argc == 1 => Some(libm::sqrt(fa(0)?)),
        "fabs" if argc == 1 => Some(libm::fabs(fa(0)?)),
        "copysign" if argc == 2 => Some(libm::copysign(fa(0)?, fa(1)?)),
        "ceil" if argc == 1 => Some(libm::ceil(fa(0)?)),
        "floor" if argc == 1 => Some(libm::floor(fa(0)?)),
        "trunc" if argc == 1 => Some(libm::trunc(fa(0)?)),
        "round" if argc == 1 => Some(libm::round(fa(0)?)),
        // C23 roundeven: 半值到偶取整 (roundToIntegralTiesToEven)，
        // NaN/Inf 原样、-0.0 符号保留。gcc.dg/torture/builtin-round-
        // roundeven.c 的实参全是常量，靠这一行折成常量后 link_error 才消。
        "roundeven" if argc == 1 => Some(libm::roundeven(fa(0)?)),
        "rint" if argc == 1 => Some(libm::rint(fa(0)?)),
        // nearbyint 与 rint 仅差在不置 inexact, 取整值相同 (默认舍入模式)。
        "nearbyint" if argc == 1 => Some(libm::rint(fa(0)?)),
        "exp" if argc == 1 => Some(libm::exp(fa(0)?)),
        "exp2" if argc == 1 => Some(libm::exp2(fa(0)?)),
        "expm1" if argc == 1 => Some(libm::expm1(fa(0)?)),
        // exp10/pow10: GNU aliases for 10^x.  GCC folds these at compile time;
        // leaving them as calls would keep the CKSGN guards in
        // torture/builtin-math-3.c from collapsing to constants.
        "exp10" | "pow10" if argc == 1 => Some(libm::pow(10.0, fa(0)?)),
        "log" if argc == 1 => Some(libm::log(fa(0)?)),
        "log2" if argc == 1 => Some(libm::log2(fa(0)?)),
        "log10" if argc == 1 => Some(libm::log10(fa(0)?)),
        "log1p" if argc == 1 => Some(libm::log1p(fa(0)?)),
        "logb" if argc == 1 => Some(const_logb(fa(0)?)),
        // significand(x): x 的尾数（指数归一到 [1,2)，符号保留）。
        // ±0/±Inf/NaN 原样返回。torture/builtin-logb-1.c 的 TESTIT 族靠它。
        "significand" if argc == 1 => Some(const_significand(fa(0)?)),
        // sin 用 hi_float 的 double-double 实现（正确舍入，与 MPFR 位级
        // 一致）：libm crate 的 sin 只有 < 1 ulp 精度，与 GCC 折叠结果
        // 差 1 ulp 时 torture/builtin-sin-mpfr-1.c 的 link_error 会残留。
        "sin" if argc == 1 => Some(crate::hi_float::sin(fa(0)?)),
        "cos" if argc == 1 => Some(libm::cos(fa(0)?)),
        "tan" if argc == 1 => Some(libm::tan(fa(0)?)),
        "asin" if argc == 1 => Some(libm::asin(fa(0)?)),
        "acos" if argc == 1 => Some(libm::acos(fa(0)?)),
        "atan" if argc == 1 => Some(libm::atan(fa(0)?)),
        "sinh" if argc == 1 => Some(libm::sinh(fa(0)?)),
        "cosh" if argc == 1 => Some(libm::cosh(fa(0)?)),
        "tanh" if argc == 1 => Some(libm::tanh(fa(0)?)),
        "asinh" if argc == 1 => Some(libm::asinh(fa(0)?)),
        "acosh" if argc == 1 => Some(libm::acosh(fa(0)?)),
        "atanh" if argc == 1 => Some(libm::atanh(fa(0)?)),
        "cbrt" if argc == 1 => Some(libm::cbrt(fa(0)?)),
        "erf" if argc == 1 => Some(libm::erf(fa(0)?)),
        "erfc" if argc == 1 => Some(libm::erfc(fa(0)?)),
        "tgamma" if argc == 1 => Some(libm::tgamma(fa(0)?)),
        "lgamma" if argc == 1 => Some(libm::lgamma(fa(0)?)),
        "pow" if argc == 2 => Some(libm::pow(fa(0)?, fa(1)?)),
        "atan2" if argc == 2 => Some(libm::atan2(fa(0)?, fa(1)?)),
        "fdim" if argc == 2 => Some(libm::fdim(fa(0)?, fa(1)?)),
        "fmax" if argc == 2 => Some(libm::fmax(fa(0)?, fa(1)?)),
        "fmin" if argc == 2 => Some(libm::fmin(fa(0)?, fa(1)?)),
        "fmod" if argc == 2 => Some(libm::fmod(fa(0)?, fa(1)?)),
        "hypot" if argc == 2 => Some(libm::hypot(fa(0)?, fa(1)?)),
        "nextafter" if argc == 2 => Some(libm::nextafter(fa(0)?, fa(1)?)),
        "remainder" if argc == 2 => Some(libm::remainder(fa(0)?, fa(1)?)),
        "ldexp" if argc == 2 => Some(libm::ldexp(fa(0)?, ia(1)?)),
        "scalbn" if argc == 2 => Some(libm::scalbn(fa(0)?, ia(1)?)),
        // scalbln 与 scalbn 仅指数参数宽度不同 (long vs int), 取整值相同。
        "scalbln" if argc == 2 => Some(libm::scalbn(fa(0)?, ia(1)?)),
        // fma 的溢出/下溢闸门：GCC 的 MPFR 折叠在「结果于目标格式下
        // 溢出成 ±Inf」或「非零值下溢成 ±0」时拒绝折叠（real_from_mpfr
        // 的失败面）。torture/builtin-math-8.c 用 __builtin_constant_p
        // 正验证这条：fma*(MAX,MAX,0) 与 fma*(MIN,MIN,0) 必须判非常量。
        "fma" if argc == 3 => {
            let (a, b, c) = (fa(0)?, fa(1)?, fa(2)?);
            // long double 只折「实参在 f64 中无损」的组合：fmal(LDBL_MAX,…)
            // 的实参 as_f64 已是 Inf（LDBL_MIN 则是 0），f64 通道算不出
            // 目标格式的真实结果。
            if prec == 2 {
                for i in 0..3 {
                    if let Ok(ConstValue::Float(FloatConst::LongDouble(bits))) =
                        eval_full(&args[i], false)
                    {
                        let x = float80::to_f64(&bits);
                        if float80::from_f64(x) != bits {
                            return Ok(None);
                        }
                    }
                }
            }
            let x = libm::fma(a, b, c);
            let lost = match prec {
                0 => {
                    let y = x as f32;
                    (y.is_infinite() && x.is_finite()) || (y == 0.0 && x != 0.0)
                },
                // 输入全有限而结果为 Inf = 溢出；a,b 非零且 c==0 而结果
                // 为 0 = 下溢（数学结果非零）。
                _ => {
                    (x.is_infinite() && a.is_finite() && b.is_finite() && c.is_finite())
                        || (x == 0.0 && a != 0.0 && b != 0.0 && c == 0.0)
                },
            };
            if lost {
                return Ok(None);
            }
            Some(x)
        },
        _ => None,
    };
    match r {
        Some(x) => Ok(Some(wrap(x))),
        None => Ok(None),
    }
}

/// `logb` 常量折叠: 返回参数的 (无偏) 二进制指数, 以浮点表示。
/// libm 0.2 未导出顶层 `logb`, 这里按 IEEE-754 位型直接算。
fn const_logb(x: f64) -> f64 {
    if x.is_nan() {
        // NaN 原样返回: logb(-NaN) 必须是 -NaN, 符号丢了会让
        // `copysign(1, logb(-NaN)) != copysign(1, -NaN)` 折成真
        // (torture/builtin-logb-1.c 的 TESTIT3 靠它消 link_error)。
        return x;
    }
    if x.is_infinite() {
        return f64::INFINITY;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let biased = ((bits >> 52) & 0x7FF) as i32;
    if biased != 0 {
        (biased - 1023) as f64
    } else {
        // 次正规数: 值 = 尾数 * 2^-1074, logb = MSB 位号 - 1074。
        let mant = bits & 0xF_FFFF_FFFF_FFFF;
        let msb = 63 - (mant | 1).leading_zeros() as i32;
        (msb - 1074) as f64
    }
}

/// `significand` 常量折叠: 返回 x 的尾数 (指数归一到 [1,2), 符号保留)。
/// ±0/±Inf/NaN 原样返回。用 `libm::ldexp` 按 2 的幂精确缩放，
/// 次正规数也无舍入 (先算 const_logb 得到无偏指数再反缩放)。
fn const_significand(x: f64) -> f64 {
    if x == 0.0 || x.is_nan() || x.is_infinite() {
        return x;
    }
    let e = const_logb(x) as i32;
    libm::ldexp(x, -e)
}

/// 半值**到偶**取整为 i64 (llrint/lrint 语义; libm 0.2 未导出)。
fn const_rint_i64(x: f64) -> i64 {
    if x.is_nan() || x.is_infinite() {
        return x as i64;
    }
    let f = x.floor();
    let diff = x - f;
    let r = if diff < 0.5 {
        f
    } else if diff > 0.5 {
        f + 1.0
    } else if (f as i64) % 2 == 0 {
        f
    } else {
        f + 1.0
    };
    r as i64
}

/// 这条表达式是否就是一个**字符串字面量**（含结尾 NUL）；是则返回它的字节内容。
///
/// 只认字面量（可裹转型）：`__builtin_strcmp(p, "<")` 里 `p` 是变量时**不能**猜，
/// 那只能让调用方保留运行时调用。`ConstValue::Str` 就是 parser 对字面量的表示，
/// 而 `ConstValue::Bytes` 是 `#embed` 的数组（同样有确定字节），两者都给。
fn literal_string_bytes(e: &Expr) -> Result<Option<Vec<u8>>, ConstEvalError> {
    match e {
        Expr::Cast { e: inner, .. } => literal_string_bytes(inner),
        Expr::String { .. } => match eval_full(e, false)? {
            ConstValue::Str { data, .. } | ConstValue::Bytes { data, .. } => Ok(Some(data)),
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

/// C 的 `strcmp`/`strncmp` 在对**常量字符串**求值：按无符号字节比，返回第一个不同处
/// 差（比较到 NUL 就停），与 glibc/gcc 的折叠结果同口径。
fn c_strcmp(a: &[u8], b: &[u8], n: Option<u128>) -> i128 {
    let limit = n.unwrap_or(u128::MAX);
    for i in 0..limit {
        let idx = i as usize;
        // 超出实际长度就是已经跑进结尾 NUL 之后，按 0 参比（两边一致时自然提前终止）。
        let ca = a.get(idx).copied().unwrap_or(0) as u32;
        let cb = b.get(idx).copied().unwrap_or(0) as u32;
        if ca != cb {
            return (ca as i32 - cb as i32) as i128;
        }
        if ca == 0 {
            return 0;
        }
    }
    0
}

// 上游这一份 `eval_intrinsic` 按名字硬编码了 clz/ctz/ffs 的宽度与元数，与 D3
// 「`builtin_symbols::const_fold` 单一真源」重复：整数内建统一由下面公共区那份
// `const_fold` + `apply_fold` 的版本处理。它新带的 strcmp/strncmp 字面量折叠不能丢
// （内核 `vruntime_cmp` 的死 else 臂会留下 `__BUILD_BUG_vruntime_cmp` 未定义引用），
// 已并入 D3 版 `eval_intrinsic`。

/// `D3`: 折叠运算本体，唯一一份。`bits` 来自那张唯一的内置符号表
/// ([`crate::cpp::builtin_symbols::const_fold`]) —— 名字、元数、宽度都不在这里。
fn apply_fold(fold: crate::cpp::builtin_symbols::BuiltinFold, bits: u32, v: i128) -> i128 {
    use crate::cpp::builtin_symbols::BuiltinFold;
    let mask: u128 = if bits >= 128 { u128::MAX } else { (1u128 << bits) - 1 };
    let truncated = (v as u128) & mask;
    match fold {
        BuiltinFold::Clz => {
            if v == 0 || truncated == 0 {
                // GCC 约定: 输入 0 时结果未定义, 取 0
                return 0;
            }
            bits as i128 - (128 - truncated.leading_zeros()) as i128
        },
        BuiltinFold::Ctz => {
            if v == 0 {
                return 0;
            }
            (v as u64).trailing_zeros() as i128
        },
        BuiltinFold::Ffs => {
            if truncated == 0 {
                0
            } else {
                truncated.trailing_zeros() as i128 + 1
            }
        },
        BuiltinFold::Bswap => match bits {
            16 => (v as u16).swap_bytes() as i128,
            32 => (v as u32).swap_bytes() as i128,
            _ => (v as u64).swap_bytes() as i128,
        },
        BuiltinFold::Clrsb => {
            let sign_bit = (truncated >> (bits - 1)) & 1;
            let xored = truncated ^ (if sign_bit == 0 { 0 } else { mask });
            if xored == 0 {
                (bits - 1) as i128
            } else {
                let lz = 128 - xored.leading_zeros();
                (bits - lz) as i128 - 1
            }
        },
        BuiltinFold::Parity => (truncated.count_ones() as i128) & 1,
        BuiltinFold::Popcount => truncated.count_ones() as i128,
        BuiltinFold::Abs => v.wrapping_abs(),
    }
}

/// `D3`: C 前端在**实参是一枚整数字面量**时想当场折掉折叠内建 —— 问的是同一座表，
/// 运算走 [`apply_fold`]。旧写法在 parser 里按名字列了三段（bswap / popcount / abs），
/// 其中 `__builtin_bswap16` 因为把 16 位的量交给 `u64::swap_bytes` 而交出
/// `0x3412_0000_0000_0000`（g++ `13330`）—— 这正是「第二套知识各算各的宽度」的形状。
pub fn fold_int_intrinsic(name: &str, v: i128) -> Option<i128> {
    let (fold, bits) = crate::cpp::builtin_symbols::const_fold(name)?;
    Some(apply_fold(fold, bits, v))
}

/// `__builtin_bswap128`: 表只收 16/32/64, 128 位是表外宽度 —— 算术仍留在求值端
/// (与 [`BuiltinFold::Bswap`] 同一处语义), 前端只吃结果。
pub fn fold_bswap128(v: i128) -> i128 {
    (v as u128).swap_bytes() as i128
}

/// 编译期内建函数求值 (`__builtin_clzll` / `__builtin_popcount` / …)。
/// 仅当参数是常量整数时返回 Some; 否则交回 None 让外层走 NotConstant。
fn eval_intrinsic(name: &str, args: &[Expr]) -> Result<Option<i128>, ConstEvalError> {
    // `__builtin_strcmp` / `__builtin_strncmp` 对**两个字面量**必须折成常量：内核
    // `kernel/sched/fair.c` 的 `vruntime_cmp(A, "<", B)` 用字符串字面量选比较臂，
    // 不折就留下死 else 臂里 `__BUILD_BUG_vruntime_cmp`（故意不存在的函数）的
    // 未定义引用（实测 `kernel/sched/fair.o` 7 条）。字面量以外交回 None 走运行期。
    match name.strip_prefix(BUILTIN_PREFIX) {
        Some("strcmp") if args.len() == 2 => {
            return match (literal_string_bytes(&args[0])?, literal_string_bytes(&args[1])?) {
                (Some(a), Some(b)) => Ok(Some(c_strcmp(&a, &b, None))),
                _ => Ok(None),
            };
        },
        Some("strncmp") if args.len() == 3 => {
            let n = eval(&args[2])? as u64;
            return match (literal_string_bytes(&args[0])?, literal_string_bytes(&args[1])?) {
                (Some(a), Some(b)) => Ok(Some(c_strcmp(&a, &b, Some(n as u128)))),
                _ => Ok(None),
            };
        },
        _ => {},
    }
    // 表里没登记这一位 ⇒ 不是可折叠内建，交回 None 由外层决定。旧写法在这里还有一条
    // 「按 `__builtin_` 前缀响亮地不当常量」的分支，而唯一的调用点 (`eval_full` 的
    // `Expr::Call`) 把 `None` 与 `Err(NotConstant)` 折叠成同一件事 ⇒ 那一支从来不是行为
    // 差异，只是第二份「什么算内建名字」的知识，随本条一并删掉。
    let Some((fold, bits)) = crate::cpp::builtin_symbols::const_fold(name) else {
        return Ok(None);
    };
    if args.len() != 1 {
        return Ok(None);
    }
    let v = eval(&args[0])?;
    Ok(Some(apply_fold(fold, bits, v)))
}

/// 语句表达式 `({ ... })` 编译期求值.
/// 仅当块内所有语句都是常量表达式或声明, 且最后一个语句是
/// 常量表达式时, 才能作为常量返回.
/// 语句表达式 `({ … })` 的常量求值：把它当一段**直线程序**跑一遍。
///
/// 为什么要特意支持 `if`：内核 `__always_inline` 助手被整体搬进调用方后就是这个形状。
/// `include/linux/bitfield.h` 的 `field_multiplier()` 体是
/// ```c
/// if ((field | (field - 1)) & ((field | (field - 1)) + 1))
///         __bad_mask();
/// return field & -field;
/// ```
/// 而 `__bad_mask` / `__field_overflow` / `__bad_udelay` / `____wrong_branch_error` 在头里
/// **只有声明、没有定义**（gcc 靠「永远不发出引用」保证链得上）。旧实现只认「表达式语句 +
/// 带初值的声明」，一遇 `if` 就整体判非常量 ⇒ 外层守卫
/// `if (__builtin_constant_p(v) && (v & ~field_mask(f)))` 折不成常量 ⇒ trap 调用真发进
/// `.text`。实测 localmodconfig 全树因此留下 `__field_overflow` 21 条 / `__bad_mask` 8 条 /
/// `__bad_udelay` 3 条，全在 `LD .tmp_vmlinux1` 报 undefined reference；同配置 gcc 一条没有。
///
/// 每条判据都是「不确定就拒绝」，不做猜测：
///   * 声明：非 static；无初值的声明登记名字但不绑值（读它会因查不到而整体拒绝）；
///   * 表达式语句：形如 `x = E` 且 `x` 是本块自己声明的局部时把 E 的值绑进 env
///     （dcc 的复合赋值在 parser 已脱糖成 `x = x op E`，故无需区分算子），否则求值后丢弃；
///   * `if`：条件必须自己折得出真值，只跑被选中的那支 —— 未选那支里的 trap 调用因此
///     根本不被求值；
///   * 复合语句：进去跑一遍再出来；
///   * `goto`：只允许**向前**跳到本块顶层的标号，并且真的把执行位置改过去（被跳过的
///     赋值/调用因此不生效）。必须认这条：`__always_inline` 的包装器把 callee 体里的
///     `return E;` 发成 `__rv = E; goto __end;` + 末尾 `__end:` + 末表达式 `__rv`，不认
///     `goto` 就等于不认**全部**带提前返回的内联助手；
///   * 后跳（意味着回路）/ `return` / 循环 / `switch` / asm / Duff：拒绝。`return` 尤其
///     关键：`({ … return E … })` 里的 return 返回的是**外层函数**，把 E 当语句表达式的
///     值会造出一个错误的常量。
fn eval_stmt_expr_block(block: &Block) -> Result<ConstValue, ConstEvalError> {
    let items = &block.items;
    if items.is_empty() {
        return Ok(ConstValue::Int(0));
    }
    // Track variable bindings from declarations within the block
    let mut env: HashMap<String, ConstValue> = HashMap::new();
    // 本语句表达式自己声明的局部名：赋值只准落在它们身上（理由见 [`interp_stmt`]）。
    let mut locals: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut steps = 0_usize;
    // 顶层标号表（名字 -> 首次出现的项下标）。`goto` 只往这里查：嵌在子块里的标号
    // 作用域不覆盖本层跳转，查不到即拒绝。
    let mut top_labels: HashMap<String, usize> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if let BlockItem::Stmt(Stmt::Label { name, .. }) = it {
            top_labels.entry(name.name.to_string()).or_insert(i);
        }
    }
    // 语句表达式的值是**末项表达式语句**，但末项不能从执行序列里剥出来单独算：
    // 内联包装器把 `__end:` 放在末表达式**之前**，跳转要正好落在它身上再取值。
    // 所以这里按位置跑，跑到末项就把它当值返回。
    let value_at = items.len() - 1;
    let mut i = 0_usize;
    while i < items.len() {
        if i == value_at {
            return match &items[i] {
                BlockItem::Stmt(Stmt::Expr { e, .. }) => eval_with_env(e, &env, false),
                other => Err(se_reject("末项不是表达式语句", other)),
            };
        }
        let step =
            interp_block_item(&items[i], i, &mut env, &mut locals, &top_labels, false, &mut steps)?;
        i = match step {
            Step::Next => i + 1,
            // 只许前跳：后跳意味着回路，不是直线程序。
            Step::Jump(j) if j > i => j,
            Step::Jump(_) => return Err(se_reject("goto 向后跳（回路）", &items[i])),
        };
    }
    Err(se_reject("末项不可达", &items[value_at]))
}

/// [`interp_block_item`] 的执行去向。
enum Step {
    /// 顺序执行下一项
    Next,
    /// 跳到本块顶层的这个下标（内联包装器的 `goto __end;`）
    Jump(usize),
}

/// 「这条表达式被求值一次不产生任何可观察效果」的**白名单**判据，只给
/// [`interp_block_item`] 的「声明初值算不出常量」那一格用。
///
/// 为什么自己写而不复用 `semantics::expr_has_side_effects`：那边是「已知形状里有没有写
/// 动作」的口径（默认假），这里要的是「剩下的形状一律当有效果」（默认真）：内联汇编、
/// 语句表达式、`__builtin_va_arg`（每读一次推进游标）、复合字面量、`cleanup` 属性一个都不
/// 能放。宁可少放行：判不出来就是拒，代价只少折一个常量条件，不改变正确性。
fn init_is_pure_read(e: &Expr) -> bool {
    // volatile 限定类型的读本身就是可观察效果（C11 6.7.3p6）。
    if crate::ast::type_has_volatile(&e.ty()) {
        return false;
    }
    match e {
        Expr::Int { .. }
        | Expr::Char { .. }
        | Expr::Float { .. }
        | Expr::String { .. }
        | Expr::Ident { .. }
        | Expr::LabelAddr { .. }
        | Expr::SizeofTy { .. }
        | Expr::AlignofTy { .. } => true,
        // `sizeof(expr)` / `_Alignof(expr)` 的操作数不被求值（VLA 维度已经由 `ty()` 上的
        // volatile 检查拦不住，这里直接当有效果处处理）。
        Expr::SizeofExpr { .. } | Expr::AlignofExpr { .. } => false,
        Expr::Cast { e, .. }
        | Expr::Unary { e, .. }
        | Expr::AddrOf { e, .. }
        | Expr::Deref { e, .. }
        | Expr::Real { e, .. }
        | Expr::Imag { e, .. }
        | Expr::Member { expr: e, .. } => init_is_pure_read(e),
        Expr::Binop { l, r, .. } | Expr::Index { arr: l, idx: r, .. } => {
            init_is_pure_read(l) && init_is_pure_read(r)
        },
        _ => false,
    }
}

/// [`interp_stmt`] 的步数上限。
///
/// 存在理由：语句表达式可以嵌在被反复求值的折叠点里（`if` 条件、内建谓词、另一个
/// 语句表达式内部），没有上限时一个畸形大块就能把编译期推成平方级 —— 本项目有过
/// 「优化器按 trip 逐趟实体化导致挂起」的同类记录，这里一次性设闸而不是事后补。
/// 超限按非常量拒绝：语义不变，只是不再折叠。
const INTERP_MAX_STEPS: usize = 4096;

/// 报障用：语句表达式求值**为什么**拒绝。`DCC_SE_TRACE=1` 把拒绝点的形状打到 stderr。
/// 与 `crate::opt` 的 `DCC_CPROP_TRACE` 同一纪律：`OnceLock` 只读一次 env（本路径在每个
/// 折叠点都会被叫，直接 getenv 会把巨型 TU 的编译期搅乱），只读不改判据、不进产物。
fn se_trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DCC_SE_TRACE").is_some())
}

/// 统一的「拒绝并留痕」出口：形状只截前 260 字符，否则一个嵌套块就能刷掉整屏。
fn se_reject(what: &str, node: &dyn std::fmt::Debug) -> ConstEvalError {
    if se_trace_on() {
        let s = format!("{node:?}");
        let cut: String = s.chars().take(260).collect();
        eprintln!("[se-fold] 拒绝于 {what}: {cut}");
    }
    ConstEvalError::NotConstant
}

/// 解释块内的一项（声明或语句）。`at` 是本项在顶层序列里的下标，供 `goto` 判前跳。
fn interp_block_item(
    item: &BlockItem,
    at: usize,
    env: &mut HashMap<String, ConstValue>,
    locals: &mut std::collections::HashSet<String>,
    labels: &HashMap<String, usize>,
    fenv_access: bool,
    steps: &mut usize,
) -> Result<Step, ConstEvalError> {
    match item {
        BlockItem::Decl(Decl::Var(v)) => {
            if v.is_static {
                return Err(se_reject("块内 static 声明", item));
            }
            // 无初值的声明**跳过而不拒绝**：`__always_inline` 助手被整体搬进来时，语句
            // 表达式的第一条就是返回值暂存槽 `u64 __inlexp9$rv;`（随后才有 `__rv = E;`）。
            // 这里不绑值是安全的：真正**读**它的那一步在 env 里查不到名字，会退回
            // [`eval_full`] 把 Ident 判成非常量 ⇒ 整体照样拒绝，不存在「拿脏值当常量」。
            // 但名字必须登记为局部：赋值到它身上才算「写在本块内」。
            // volatile 限定的局部**整块拒绝**：每个读/写都是可观察效果
            // （C11 6.7.3p6），值也不必等于初始化时的常量 —— 最典型的是浮点转换，
            // 结果取决于运行期舍入模式（`fesetround`）。把它当常量折掉会把整条
            // 语句表达式换成常量、连读写一起删掉：实测
            // `tests/fixtures/c/uint64_to_double_rounding.c` 的
            // `static double conv(u64 x){ volatile u64 v = x; return (double)v; }`
            // 在 `-O2` 被折成 2^63，`FE_UPWARD` 下应得 2^63+2048 ⇒ run 返回 3。
            // 限定符在 `VarDecl::quals` 上（标量类型本身不带），两处都要看。
            if v.quals.is_volatile() || crate::ast::type_has_volatile(&v.ty) {
                return Err(se_reject("块内 volatile 局部", item));
            }
            let name = v.name.name.to_string();
            let Some(init) = &v.init else {
                locals.insert(name.to_string());
                return Ok(Step::Next);
            };
            match eval_with_env(init, env, fenv_access) {
                Ok(val) => {
                    env.insert(name.to_string(), val);
                    locals.insert(name.to_string());
                    Ok(Step::Next)
                },
                // 初值算不出来，但它是一次**纯读**（无调用/赋值/自增/内联汇编/语句表达式/
                // volatile）⇒ 这条声明只是往本块一个没人再读的槽里存了个值，丢掉它不改变
                // 可观察行为。安全性靠**不登记这个名字**兜住：后面真读它 ⇒ `eval_with_env`
                // 查不到 ⇒ 退回 `eval_full` 判非常量；真写它 ⇒ 撞「赋值目标不是本块局部」，
                // 两条都还是整块拒绝，所以放行这一格放不进「拿脏值当常量」。
                //
                // 不这样做的代价是实测的：`function_inline` 把被调方形参实体成
                // `unsigned __inl1$_n = n;`（`n` 是**外层**函数的变量，当场算不出值），
                // 于是整条 `({ …; 0; })` 被判非常量 ⇒
                // `pts_feature(&pts, PT_FEAT_DMA_INCOHERENT) && !pt_test_sw_bit_acquire(&pts, …)`
                // 塌不掉 ⇒ `drivers/iommu/generic_pt/fmt/iommu_amdv1.o` 把只有声明、没有
                // 定义的 `__pt_no_sw_bit` 留到链接期（`gcc -O2` 不留）。
                Err(_)
                    if v.cleanup_fn.is_none()
                        && v.register_name.is_none()
                        && init_is_pure_read(init) =>
                {
                    Ok(Step::Next)
                },
                Err(_) => Err(se_reject("声明初值不是常量", item)),
            }
        },
        BlockItem::Decl(_) => Err(se_reject("非变量声明", item)),
        BlockItem::Stmt(s) => interp_stmt(s, at, env, locals, labels, fenv_access, steps),
    }
}

fn interp_stmt(
    s: &Stmt,
    at: usize,
    env: &mut HashMap<String, ConstValue>,
    locals: &mut std::collections::HashSet<String>,
    labels: &HashMap<String, usize>,
    fenv_access: bool,
    steps: &mut usize,
) -> Result<Step, ConstEvalError> {
    *steps += 1;
    if *steps > INTERP_MAX_STEPS {
        return Err(se_reject("超出步数上限", s));
    }
    match s {
        Stmt::Expr { e, .. } => {
            if let Expr::Assign { l, r, ty, .. } = e {
                let val = eval_with_env(r, env, fenv_access)?;
                // 同样按左值类型收口：`_Bool` 局部在语句表达式里绑定的是
                // `(v != 0)`，不是 RHS 原值（C11 6.3.1.2p1）。
                let val = if matches!(ty, Type::Bool) {
                    ConstValue::Int(if truthy_value(&val)? { 1 } else { 0 })
                } else {
                    val
                };
                return match &**l {
                    // 赋值目标必须是**本语句表达式自己声明的局部**。这条不是洁癖而是
                    // 前置条件：`opt::fold_expr` 会把求值成功的语句表达式**整个换成常量**，
                    // 若这里放过写到外层变量上的赋值，那次写就随替换消失了（副作用丢了）。
                    Expr::Ident { name, .. } if locals.contains(name.name.as_str()) => {
                        env.insert(name.name.to_string(), val);
                        Ok(Step::Next)
                    },
                    other => Err(se_reject("赋值目标不是本块局部", other)),
                };
            }
            eval_with_env(e, env, fenv_access)?;
            Ok(Step::Next)
        },
        Stmt::Block { b, .. } => {
            for it in &b.items {
                match interp_block_item(it, at, env, locals, labels, fenv_access, steps)? {
                    // 子块里的 `goto` 命中本块顶层标号时向上传，由调用方改执行位置。
                    Step::Jump(j) => return Ok(Step::Jump(j)),
                    Step::Next => {},
                }
            }
            Ok(Step::Next)
        },
        Stmt::If {
            cond, then_, else_, ..
        } => {
            let t = truthy_value(&eval_with_env(cond, env, fenv_access)?)?;
            if t {
                interp_stmt(then_, at, env, locals, labels, fenv_access, steps)
            } else {
                match else_ {
                    Some(b) => interp_stmt(b, at, env, locals, labels, fenv_access, steps),
                    None => Ok(Step::Next),
                }
            }
        },
        // 标号本身：继续执行它所包的语句（包装器那里通常是空语句）。
        Stmt::Label { stmt, .. } => interp_stmt(stmt, at, env, locals, labels, fenv_access, steps),
        Stmt::Goto { target, .. } => match labels.get(target.name.as_str()) {
            Some(&j) => Ok(Step::Jump(j)),
            None => Err(se_reject("goto 目标不在本块顶层", s)),
        },
        _ => Err(se_reject("不受支持的语句形状", s)),
    }
}

/// 常量值的真假（C 的「非零即真」）。返回 `None` 表示判不出来 —— 调用方必须把它
/// 当「折不动」处理，绝不能当假：当假会选中 `else` 支，当真会留下 trap 调用，
/// 两边都是静默错编。
fn truthy_value(v: &ConstValue) -> Result<bool, ConstEvalError> {
    match v {
        ConstValue::Int(i) => Ok(*i != 0),
        ConstValue::Float(f) => Ok(!f.is_zero()),
        // 地址常量/字符串字面量指向真实体，C 里恒真。
        ConstValue::Addr { .. } | ConstValue::Str { .. } | ConstValue::Bytes { .. } => Ok(true),
    }
}

/// 对一个**已求值**的常量做 C 强制转换（C11 6.3.1.x）。
///
/// 必须是唯一一份：`eval_full` 与 [`eval_with_env`] 都是「求值 → 转换」两段，
/// 转换口径分裂一次，语句表达式解释器就会给出与直接常量求值不同的答案。
/// 旧实现里 `eval_with_env` 的 `Cast` 臂只认 `_Bool`，其余原样返回 —— 于是
/// 内联展开的 `__rv = (double)0x8000000000000001UL;` 被算成**整数**，
/// `opt::fold_expr` 再把它按语句表达式的 `double` 类型重贴标签，发射器只搬了
/// 整数、没发 `cvtsi2sd`（`tests/fixtures/c/uint64_to_double_rounding.c` 在
/// `-O2/-O3` 打印 `0`）。
fn cast_const_value(ty: &Type, v: ConstValue) -> Result<ConstValue, ConstEvalError> {
    // 目标类型是 `_Bool` 时**不是**「截断到 8 位」而是 `(v != 0)`
    // （C11 6.3.1.2p1）。下面 `int_type_bits` 给 Bool 答 8、
    // `is_unsigned_int_ty` 答 true，于是 `(_Bool)0x200` 会被折成
    // `0x200 & 0xFF = 0` —— 与 codegen 截断是同一个错。
    // 地址/字符串常量按「非空指针」判真，与 truthy_value 同口径。
    if matches!(ty, Type::Bool) {
        return Ok(ConstValue::Int(if truthy_value(&v)? { 1 } else { 0 }));
    }
    // 整数类型间: 根据目标类型位宽截断/零扩展/符号扩展
    // (否则 `~0U` 转为 u64 会保持 -1, 与 C 语义不符)
    if let ConstValue::Int(i) = v {
        if let Some(bits) = int_type_bits(ty) {
            if is_unsigned_int_ty(ty) {
                let mask = if bits == 128 { -1i128 } else { (1i128 << bits) - 1 };
                return Ok(ConstValue::Int(i & mask));
            } else {
                // 有符号: 截断到目标位宽再符号扩展
                let mask = if bits == 128 { -1i128 } else { (1i128 << bits) - 1 };
                let truncated = i & mask;
                let sign_bit = 1i128 << (bits - 1);
                let signed = if (truncated & sign_bit) != 0 {
                    truncated | !mask
                } else {
                    truncated
                };
                return Ok(ConstValue::Int(signed));
            }
        }
        // Integer → float/double/long double cast：在目标精度上
        // 精确 RNE（LongDouble 对 |i| < 2^64 完全精确）。
        if matches!(ty, Type::Float | Type::Double | Type::LongDouble) {
            return Ok(ConstValue::Float(FloatConst::from_int(ty, i)));
        }
        return Ok(ConstValue::Int(i));
    }
    // Float → integer cast: convert with saturation (match x86 behavior
    // for out-of-range values: clamp to INT_MAX/INT_MIN).
    if let ConstValue::Float(fc) = v {
        let f = fc.as_f64();
        if let Some(bits) = int_type_bits(ty) {
            let is_signed = !is_unsigned_int_ty(ty);
            let clamped = if is_signed {
                let max_val = ((1u128 << (bits - 1)) - 1) as f64;
                let min_val = -((1i128 << (bits - 1)) as f64);
                if f.is_nan() {
                    0i128
                } else if f >= max_val {
                    max_val as i128
                } else if f <= min_val {
                    min_val as i128
                } else {
                    f as i128
                }
            } else {
                let max_val = if bits >= 128 {
                    u128::MAX as f64
                } else {
                    ((1u128 << bits) - 1) as f64
                };
                if f.is_nan() || f < 0.0 {
                    0i128
                } else if f >= max_val {
                    max_val as i128
                } else {
                    f as i128
                }
            };
            return Ok(ConstValue::Int(clamped));
        }
    }
    // 浮点 / 指针等: 简化处理, 让 codegen 处理位宽
    Ok(v)
}

/// Like eval_full but with a variable environment for looking up
/// identifiers bound within statement expressions.
fn eval_with_env(
    expr: &Expr,
    ctx: &HashMap<String, ConstValue>,
    fenv_access: bool,
) -> Result<ConstValue, ConstEvalError> {
    // Check if this is a simple identifier lookup in the ctx
    if let Expr::Ident { name, .. } = expr {
        if let Some(val) = ctx.get(name.name.as_str()) {
            return Ok(val.clone());
        }
    }
    // For binary/unary ops, recursively evaluate children with env
    // then apply the same operation logic as eval_full
    match expr {
        Expr::Binop { op, l, r, ty, .. } => {
            // `&&` / `||` 必须**短路**，与 [`eval_full`] 的同一条臂一个口径（那里写得很
            // 明白：「不要求两边都是常量」）。原先这里先把两边都求完再判，于是
            //     if (__builtin_constant_p(v) && (v & ~field_mask(field)))
            // 在 `v` 不是常量时因为右边折不动而整条判成非常量；gcc 是右边根本不求值、
            // 直接得 0，死支里的 trap 调用跟着消失。求值器不短路，等于替内核多发一条
            // 永远不可能执行的调用 —— 而那些 trap 函数只有声明没有定义，链接期就爆。
            //
            // 顺带修掉一个真错：旧臂用 `as_int()` 取真假，浮点常量会被**截断成整数**，
            // `0.5 && x` 因此被判成假；现在走 [`truthy_value`]，与非零判定一致。
            if matches!(op, BinOp::AndAnd) {
                let lv = truthy_value(&eval_with_env(l, ctx, fenv_access)?)?;
                return Ok(ConstValue::Int(if lv {
                    truthy_value(&eval_with_env(r, ctx, fenv_access)?)? as i128
                } else {
                    0
                }));
            }
            if matches!(op, BinOp::OrOr) {
                let lv = truthy_value(&eval_with_env(l, ctx, fenv_access)?)?;
                return Ok(ConstValue::Int(if lv {
                    1
                } else {
                    truthy_value(&eval_with_env(r, ctx, fenv_access)?)? as i128
                }));
            }
            let lv = eval_with_env(l, ctx, fenv_access)?;
            let rv = eval_with_env(r, ctx, fenv_access)?;
            // 算术/比较统一走类型感知路径 (与 eval_binop 共用)
            arith_binop_values(*op, ty, l, r, lv, rv, fenv_access)
        },
        Expr::Unary { op, e, .. } => {
            let v = eval_with_env(e, ctx, fenv_access)?;
            match op {
                UnOp::Neg => match v {
                    ConstValue::Int(i) => {
                        let is_unsigned = matches!(
                            &e.ty(),
                            Type::Bool
                                | Type::UChar
                                | Type::UShort
                                | Type::UInt
                                | Type::ULong
                                | Type::ULongLong
                                | Type::UInt128
                        );
                        if is_unsigned {
                            if let Some(bits) = int_type_bits(&e.ty()) {
                                if bits < 128 {
                                    let mask = if bits == 64 {
                                        u64::MAX as i128
                                    } else {
                                        (1i128 << bits) - 1
                                    };
                                    Ok(ConstValue::Int((!i + 1) & mask))
                                } else {
                                    Ok(ConstValue::Int(i.wrapping_neg()))
                                }
                            } else {
                                Ok(ConstValue::Int(i.wrapping_neg()))
                            }
                        } else {
                            i.checked_neg()
                                .map(ConstValue::Int)
                                .ok_or(ConstEvalError::Overflow)
                        }
                    },
                    ConstValue::Float(f) => {
                        if fenv_access {
                            return Err(ConstEvalError::NotConstant);
                        }
                        Ok(ConstValue::Float(f.negate()))
                    },
                    _ => Err(ConstEvalError::NotConstant),
                },
                UnOp::Not => match v {
                    ConstValue::Int(i) => Ok(ConstValue::Int((i == 0) as i128)),
                    // 字符串字面量与链接期地址常量的地址恒非空，`!"x"` / `!&sym`
                    // 都是 0（C11 6.6p4）。内核 `drivers/clk/x86/clk-cgu.h` 的
                    // `.num_parents = !_pname ? 0 : 1` 传入字符串时就卡在这里。
                    ConstValue::Str { .. } | ConstValue::Addr { .. } => Ok(ConstValue::Int(0)),
                    _ => Err(ConstEvalError::NotConstant),
                },
                UnOp::BitNot => match v {
                    ConstValue::Int(i) => {
                        let is_unsigned = matches!(
                            &e.ty(),
                            Type::Bool
                                | Type::UChar
                                | Type::UShort
                                | Type::UInt
                                | Type::ULong
                                | Type::ULongLong
                                | Type::UInt128
                        );
                        let result = if is_unsigned {
                            if let Some(bits) = int_type_bits(&e.ty()) {
                                if bits < 128 {
                                    let mask = if bits == 64 {
                                        u64::MAX as i128
                                    } else {
                                        (1i128 << bits) - 1
                                    };
                                    !i & mask
                                } else {
                                    !i
                                }
                            } else {
                                !i
                            }
                        } else {
                            !i
                        };
                        Ok(ConstValue::Int(result))
                    },
                    _ => Err(ConstEvalError::NotConstant),
                },
                UnOp::Plus => {
                    if matches!(v, ConstValue::Float(_)) && fenv_access {
                        return Err(ConstEvalError::NotConstant);
                    }
                    Ok(v)
                },
            }
        },
        Expr::Cast { ty, e, .. } => {
            let v = eval_with_env(e, ctx, fenv_access)?;
            // 转换口径与 `eval_full` 共用 [`cast_const_value`]：只认 `_Bool` 的旧臂
            // 会把 `(double)整数常量` 原样留成整数（见该函数头注）。
            cast_const_value(ty, v)
        },
        _ => eval_full(expr, fenv_access),
    }
}

/// 返回整数类型的位宽; 非整数类型返回 None。
fn int_type_bits(ty: &Type) -> Option<usize> {
    Some(match ty {
        Type::Bool | Type::Char | Type::SChar | Type::UChar => 8,
        Type::Short | Type::UShort => 16,
        Type::Int | Type::UInt => 32,
        Type::Long | Type::ULong => 64, // x86_64: long 64-bit
        Type::LongLong | Type::ULongLong => 64,
        Type::Int128 | Type::UInt128 => 128,
        _ => return None,
    })
}

/// 是否为无符号整数类型。
fn is_unsigned_int_ty(ty: &Type) -> bool {
    matches!(
        ty,
        Type::Bool
            | Type::UChar
            | Type::UShort
            | Type::UInt
            | Type::ULong
            | Type::ULongLong
            | Type::UInt128
    )
}

/// 表达式的**可能取值区间**（闭区间），供 [`truth_by_int_range`] 用。
///
/// 只对「值不依赖运行期状态」的形状扇出，任何一处给不出就整体放弃：区间一旦算宽了，
/// 就会把该折的比较判成「不定」，方向上是保守的；算窄了则会把活代码判成死代码，
/// 所以宁可少折一条。
fn int_range(e: &Expr) -> Option<(i128, i128)> {
    match e {
        Expr::Int { v, ty, .. } => {
            // 无符号字面量在 AST 里存的是按类型截断后的位模式（`0xffffffffffffffffUL`
            // 是 -1），那种形状给不出「数学值」——放弃而不是猜。
            if is_unsigned_int_ty(ty) && *v < 0 {
                return None;
            }
            Some((*v, *v))
        },
        Expr::Char { v, .. } => Some((*v, *v)),
        Expr::Unary {
            op: UnOp::Plus, e, ..
        } => int_range(e),
        Expr::Unary {
            op: UnOp::Neg, e, ..
        } => {
            let (lo, hi) = int_range(e)?;
            Some((hi.checked_neg()?, lo.checked_neg()?))
        },
        // `(X ? a : b)`：值**必是** a 或 b 之一，取并集就不必知道 X。
        // 这一条是本族的支点：`MAX_PHYSMEM_BITS` 就是
        // `(pgtable_l5_enabled() ? 52 : 46)`，X 内联后是带 `asm goto` 的语句表达式，
        // 常量求值器判不出真值，但两臂的值都定得下来。
        Expr::Cond { then_, else_, .. } => {
            let (al, ah) = int_range(then_)?;
            let (bl, bh) = int_range(else_)?;
            Some((al.min(bl), ah.max(bh)))
        },
        Expr::Binop { op, l, r, .. } => {
            let (ll, lh) = int_range(l)?;
            let (rl, rh) = int_range(r)?;
            match op {
                BinOp::Add => Some((ll.checked_add(rl)?, lh.checked_add(rh)?)),
                BinOp::Sub => Some((ll.checked_sub(rh)?, lh.checked_sub(rl)?)),
                BinOp::Mul => {
                    let cands = [
                        ll.checked_mul(rl)?,
                        ll.checked_mul(rh)?,
                        lh.checked_mul(rl)?,
                        lh.checked_mul(rh)?,
                    ];
                    Some((*cands.iter().min()?, *cands.iter().max()?))
                },
                // 移位只接「移位量单值且在 0..128」的形状：否则两端会跨过位宽边界，
                // 那是 UB 区间，按数学意义算出来的界不再覆盖所有实际取值。
                BinOp::Shl if rl == rh && (0..128).contains(&rl) => {
                    Some((ll.checked_shl(rl as u32)?, lh.checked_shl(rl as u32)?))
                },
                _ => None,
            }
        },
        // `(a, b)` 的值就是 b
        Expr::Comma { r, .. } => int_range(r),
        _ => None,
    }
}

/// 比较运算的「区间判据」：两侧都折不出具体值，但**值域**足以定案时返回结果。
///
/// 为什么需要它（`mm/vmstat.o` 2 条 + `fs/proc/task_mmu.o` 1 条
/// `__compiletime_assert_NNN` 的根因）：
/// ```c
/// /* arch/x86/include/asm/sparsemem.h:29 */
/// #define MAX_PHYSMEM_BITS (pgtable_l5_enabled() ? 52 : 46)
/// /* include/linux/swapops.h:36 */
/// #define SWP_PFN_BITS     (MAX_PHYSMEM_BITS - PAGE_SHIFT)
/// BUILD_BUG_ON(SWP_TYPE_SHIFT < SWP_PFN_BITS)   /* 58 < (X ? 40 : 34) 恒假 */
/// ```
/// `pgtable_l5_enabled()` 是 `__always_inline`，内联后长成带 `asm goto` 的语句表达式，
/// [`eval_full`] 判不出真值 ⇒ 整条比较判不出 ⇒ `if (!(!(...)))` 留在产物里 ⇒
/// 链接期 `undefined reference`。GCC 是按值域消掉的：不需要知道 X。
fn cmp_by_int_range(op: BinOp, l: &Expr, r: &Expr) -> Option<bool> {
    if !matches!(op, BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::EqEq | BinOp::Ne) {
        return None;
    }
    let (ll, lh) = int_range(l)?;
    let (rl, rh) = int_range(r)?;
    // 无符号且区间含负值：i128 的有序性不再对应该类型的序，放弃。
    if (is_unsigned_int_ty(&l.ty()) || is_unsigned_int_ty(&r.ty())) && (ll < 0 || rl < 0) {
        return None;
    }
    match op {
        BinOp::Lt => {
            if lh < rl {
                Some(true)
            } else if ll >= rh {
                Some(false)
            } else {
                None
            }
        },
        BinOp::Le => {
            if lh <= rl {
                Some(true)
            } else if ll > rh {
                Some(false)
            } else {
                None
            }
        },
        BinOp::Gt => {
            if ll > rh {
                Some(true)
            } else if lh <= rl {
                Some(false)
            } else {
                None
            }
        },
        BinOp::Ge => {
            if ll >= rh {
                Some(true)
            } else if lh < rl {
                Some(false)
            } else {
                None
            }
        },
        BinOp::EqEq => {
            if ll == lh && rl == rh {
                Some(ll == rl)
            } else if lh < rl || rh < ll {
                Some(false)
            } else {
                None
            }
        },
        BinOp::Ne => {
            if ll == lh && rl == rh {
                Some(ll != rl)
            } else if lh < rl || rh < ll {
                Some(true)
            } else {
                None
            }
        },
        _ => None,
    }
}
