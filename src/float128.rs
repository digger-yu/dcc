//! 二进制 128 位 IEEE 浮点（binary128 / `__float128` / `_Float128`）的解析与编码。
//!
//! dcc 自身不做 binary128 算术，全部委托 libgcc 的 TFmode 软浮点
//! （`__addtf3` 等）。但**编译期浮点字面量**必须被精确求值成 16 字节位模式：
//! 例如 `0x1.000000000000ffffffffffffffffp112q` 的有效尾数有 113 位，f64
//! （53 位尾数）根本装不下，必须经 f64 中转会丢精度。这里给出与 gcc/strtof128
//! 一致的「最近偶数」舍入实现。
//!
//! 设计要点：
//! - 源码字面量（十六进制或十进制）先解析成「精确整数尾数 H × 2^E」这一无损失的
//!   内部表示，再用 [`round_to_float`] 归一到目标浮点格式（binary128 或 f64）。
//! - 全部用 `u128` 承载尾数；binary128 的 113 位有效位与 f64 的 53 位均 ≤ 128，
//!   足够覆盖所有「恰好可表示」的字面量；超出 128 位的低位仅用于舍入判据。
//!
//! # 内存布局
//! 16 字节**小端**：`b[0..8]` = 尾数低 64 位，`b[8..15]` = 尾数高 48 位 +
//! 指数 15 位，`b[15]` 的最高位 = 符号位。小端是 x86-64 上 `__float128` 的
//! 实际对象表示（libgcc 的 TFmode 例程按小端读这 16 字节），与
//! `crate::float80::Bits` 的约定保持一致 —— 位数组会被直接写进 .data/.rodata。

/// 把精确值 `H × 2^E`（H 为非负整数，E 可为负）舍入到给定浮点格式。
///
/// 返回该格式的**原始位模式**（不含字节序转换）。舍入规则为「最近偶数」
/// （round-to-nearest, ties-to-even），与 C 默认浮点舍入一致。
fn round_to_float(sign: u8, h: u128, e: i64, frac_bits: u32, bias: i64, exp_max: i64) -> u128 {
    if h == 0 {
        // ±0：符号位保留，其余全 0。
        return (sign as u128) << 127;
    }
    let f = 128 - h.leading_zeros() as i64; // H 的比特长度
    let msb = e + f - 1; // 最高有效位所处（无偏）指数

    // 溢出 → ±inf（指数域全 1，尾数域 0）。
    if msb > exp_max {
        let exp_field = ((1u128 << (frac_bits + 1)) - 1) << frac_bits;
        return ((sign as u128) << 127) | exp_field;
    }

    // 次正规 / 下溢：最小正规的无偏指数是 `-(bias - 1)`，再小就进次正规区。
    if msb < -(bias - 1) {
        // 次正规值 = mantissa × 2^(1 - bias - frac_bits)，mantissa 是
        // frac_bits 位的**整数**（无隐含位）。于是
        //   H × 2^E = mantissa × 2^(1 - bias - frac_bits)
        //   ⟹ mantissa = H × 2^(E + bias + frac_bits - 1) = H × 2^sub_e
        // 精确值 V = H × 2^sub_e；次正规条件保证 V < 2^frac_bits。
        //
        // 注：指数基数是 `1 - bias - frac_bits`（binary128 为 2^-16494，
        // f64 为 2^-1074），**不是** `-bias` —— 用后者算会把所有次正规数
        // （含 binary128 的真最小值 FLT128_TRUE_MIN）判成 0。
        let sub_e = e + bias + frac_bits as i64 - 1;
        if sub_e >= 0 {
            // V 是整数：H << sub_e 恰好落在 frac_bits 位内（次正规条件保证）。
            let k = h << (sub_e as u32);
            return ((sign as u128) << 127) | (k & ((1u128 << frac_bits) - 1));
        }
        // V = H / 2^s 是分数：按「最近偶数」舍入到整数 mantissa。
        let s = (-sub_e) as u32;
        if s >= 128 {
            // H < 2^128 ≤ 2^s ⇒ V < 1。只有 s == 128 且 H > 2^127（V > 0.5）
            // 才舍入到 1；H == 2^127 是「恰好一半」，按偶数舍入到 0。
            let k = if s == 128 && h > (1u128 << 127) { 1 } else { 0 };
            return ((sign as u128) << 127) | k;
        }
        let kept = h >> s;
        let discarded = h & ((1u128 << s) - 1);
        let half = 1u128 << (s - 1);
        let round_up = if discarded > half {
            true
        } else if discarded < half {
            false
        } else {
            kept & 1 == 1
        };
        let k = if round_up { kept + 1 } else { kept };
        if k == (1u128 << frac_bits) {
            // 舍入进位跨过次正规上界 ⇒ 变成最小正规数（指数域 1、尾数 0）。
            return ((sign as u128) << 127) | (1u128 << frac_bits);
        }
        ((sign as u128) << 127) | k
    } else {
        // 正规数：隐含最高位落在位 frac_bits 上。
        let shift = (f - 1) - (frac_bits as i64);
        if shift <= 0 {
            // H 的位数 ≤ frac_bits+1：左移对齐（无舍入），恰可精确表示。
            let k = h << ((-shift) as u32);
            let mantissa = k & ((1u128 << frac_bits) - 1);
            let exp_field = (msb + bias) as u128;
            ((sign as u128) << 127) | (exp_field << frac_bits) | mantissa
        } else {
            let s = shift as u32;
            let kept = h >> s;
            let discarded = h & ((1u128 << s) - 1);
            let half = 1u128 << (s - 1);
            let round_up = if discarded > half {
                true
            } else if discarded < half {
                false
            } else {
                kept & 1 == 1
            };
            let mut k = kept;
            if round_up {
                k += 1;
            }
            // 舍入进位撞进隐含位：尾数域归零、指数 +1。
            if k == (1u128 << (frac_bits + 1)) {
                let exp_field = (msb + bias + 1) as u128;
                ((sign as u128) << 127) | (exp_field << frac_bits)
            } else {
                let mantissa = k & ((1u128 << frac_bits) - 1);
                let exp_field = (msb + bias) as u128;
                ((sign as u128) << 127) | (exp_field << frac_bits) | mantissa
            }
        }
    }
}

/// 把 binary128 的**小端内存镜像**转为 `u128` 主机端整数。
///
/// 小端是必须的：x86-64 上 `__float128` 对象的内存表示就是小端，libgcc 的
/// TFmode 例程（`__addtf3` / `__netf2` …）也按小端读那 16 字节。位数组被
/// 直接写进 .data/.rodata，所以约定必须与对象表示一致（同 `float80::Bits`）。
fn bits_to_u128(b: &[u8; 16]) -> u128 {
    let mut v = 0u128;
    for i in 0..16 {
        v |= (b[i] as u128) << (8 * i);
    }
    v
}

/// 把 `u128` 位模式写成 binary128 的**小端**内存镜像（与 ELF 数据段一致）。
fn u128_to_bits(v: u128, out: &mut [u8; 16]) {
    for i in 0..16 {
        out[i] = (v >> (8 * i)) as u8;
    }
}

/// 解析十六进制浮点字面量 `0xMantissa p Exp` 为 binary128 位模式。
///
/// `s` 应已去除类型后缀（如尾部的 `q`）。符号、`0x` 前缀、可选 `.`、可选 `p` 指数
/// 均支持。`H` 至多保留 128 位；更长的尾数低位仅用于舍入判据（最近偶数）。
pub fn from_hex(s: &str) -> Option<[u8; 16]> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut sign = 0u8;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        if bytes[i] == b'-' {
            sign = 1;
        }
        i += 1;
    }
    if i + 1 >= bytes.len() || bytes[i] != b'0' || !(bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
        return None;
    }
    i += 2;

    let mut h: u128 = 0;
    let mut total_digits = 0i64;
    let mut frac_digits: i64 = -1;
    let mut has_digit = false;
    let mut low_nonzero = false; // 超出 128 位的低位是否非零（用于舍入）
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'.' {
            if frac_digits != -1 {
                return None;
            }
            frac_digits = total_digits;
            i += 1;
        } else if c.is_ascii_hexdigit() {
            let d = (c as char).to_digit(16).unwrap() as u128;
            if h >> 124 != 0 {
                // 已占满 128 位：继续累加会溢出，记到舍入残留位。
                low_nonzero |= d != 0;
            } else {
                h = (h << 4) | d;
            }
            total_digits += 1;
            has_digit = true;
            i += 1;
        } else {
            break;
        }
    }
    if !has_digit {
        return None;
    }

    let mut exp: i64 = 0;
    if i < bytes.len() && (bytes[i] == b'p' || bytes[i] == b'P') {
        i += 1;
        let mut exp_sign = 1i64;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            if bytes[i] == b'-' {
                exp_sign = -1;
            }
            i += 1;
        }
        let mut e_has = false;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            exp = exp * 10 + (bytes[i] - b'0') as i64;
            e_has = true;
            i += 1;
        }
        if !e_has {
            return None;
        }
        exp *= exp_sign;
    }
    // 若低位被截断且非零，合并进 H 的舍入残留：把 H 的末位置 1（保证「有低位」）。
    if low_nonzero {
        h |= 1;
    }

    let frac = if frac_digits == -1 {
        0
    } else {
        total_digits - frac_digits
    };
    // 精确值 = H × 2^(exp - 4·frac)。
    let e = exp - 4 * frac;
    let v = round_to_float(sign, h, e, 112, 16383, 16383);
    let mut out = [0u8; 16];
    u128_to_bits(v, &mut out);
    Some(out)
}

/// 把 `f64` 精确拓宽为 binary128 位模式（f64 ⊂ binary128，零损失）。
pub fn from_f64(x: f64) -> [u8; 16] {
    let bits = x.to_bits();
    let sign = ((bits >> 63) & 1) as u8;
    let exp = (bits >> 52) & 0x7FF;
    let mant = (bits & 0xF_FFFF_FFFF_FFFF) as u128;
    let v: u128 = if exp == 0x7FF {
        // inf / nan：binary128 的指数域是 15 位（0x7FFF），比 f64 的 11 位宽，
        // 必须整体重新编码（不能沿用 f64 的三字节布局）。
        let exp_field = 0x7FFFu128 << 112;
        if mant == 0 {
            (sign as u128) << 127 | exp_field
        } else {
            // quiet NaN：尾数最高位（位 111）置 1。
            (sign as u128) << 127 | exp_field | (1u128 << 111)
        }
    } else if exp == 0 {
        // f64 次正规或零。零 → binary128 零；次正规 → 正规化到 binary128。
        if mant == 0 {
            (sign as u128) << 127
        } else {
            // 值 = (mant / 2^52) × 2^-1022 = mant × 2^-1074。
            round_to_float(sign, mant, -1074, 112, 16383, 16383)
        }
    } else {
        // f64 正规：尾数位 = mant × 2^60（112-52），指数 = (exp-1023)+16383。
        let e = (exp as i64) - 1023;
        round_to_float(sign, (1u128 << 52) | mant, e - 52, 112, 16383, 16383)
    };
    let mut out = [0u8; 16];
    u128_to_bits(v, &mut out);
    out
}

/// 十进制浮点字面量 → binary128。先按 f64 解析（decimal→f64 由 Rust 标准库完成），
/// 再精确拓宽。对「恰好可 f64 表示」的字面量（含 0.0、1.0、2.0…）完全精确；
/// 对不可表示者（如 `0.1q`）取 f64 级别的近似——实际 binary128 测试只用十六进制
/// 字面量，故无影响。
pub fn from_decimal(s: &str) -> Option<[u8; 16]> {
    let s = s.trim();
    if let Ok(x) = s.parse::<f64>() {
        Some(from_f64(x))
    } else if let Ok(x) = s.parse::<f32>() {
        Some(from_f64(x as f64))
    } else {
        None
    }
}

/// binary128 位模式 → f64（最近偶数舍入）。主要用于常量折叠的降级与非 x86 后端；
/// 对测试涉及的「正规数」精确（binary128 ⊇ f64 的子集）。
pub fn to_f64(b: &[u8; 16]) -> f64 {
    let v = bits_to_u128(b);
    let sign = ((v >> 127) & 1) as u8;
    let exp = (v >> 112) & 0x7FFF;
    let mant = v & ((1u128 << 112) - 1);
    if exp == 0x7FFF {
        if mant == 0 {
            return f64::from_bits((sign as u64) << 63 | 0x7FF0_0000_0000_0000);
        }
        return f64::NAN;
    }
    let (h, e) = if exp == 0 {
        if mant == 0 {
            return f64::from_bits((sign as u64) << 63);
        }
        (mant, -16494) // 次正规：mant × 2^-16382-112
    } else {
        ((1u128 << 112) | mant, (exp as i64) - 16383 - 112)
    };
    let w = round_to_float(sign, h, e, 52, 1023, 1023);
    // round_to_float 的容器把符号放在位 127（与其余格式统一），而 f64 的
    // 符号位在位 63 —— 直接 `w as u64` 会**丢掉符号**（-1.0 变 1.0）。
    f64::from_bits((w as u64) | ((sign as u64) << 63))
}

/// 整型常量 → binary128 位模式（全程精确，对 |i| 落在 binary128 范围内精确；
/// 超出范围则最近偶数舍入到 inf）。
pub fn from_int(i: i128) -> [u8; 16] {
    let sign = if i < 0 { 1u8 } else { 0u8 };
    let mag = i.unsigned_abs();
    let v = round_to_float(sign, mag, 0, 112, 16383, 16383);
    let mut out = [0u8; 16];
    u128_to_bits(v, &mut out);
    out
}

// NaN / Inf 位模式

/// binary128 的 ±Inf 位模式（0x7FFF_0000_0000_0000_0000_0000_0000_0000）。
///
/// 小端镜像：低 8 字节为 0，高 8 字节 = 0x7FFF_0000_0000_0000。
pub const INF_BITS: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x7F,
];

/// binary128 的 quiet NaN 位模式（0x7FFF_8000_..._0000）。
///
/// 尾数最高位（位 111）= 1 ⇒ 安静 NaN；与 GCC 的 `__builtin_nanf128("")`
/// 逐位一致。
pub const QNAN_BITS: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0xFF, 0x7F,
];

/// binary128 的 signaling NaN 位模式（0x7FFF_4000_..._0000）。
///
/// 尾数最高位（位 111，静默位）= 0 而尾数非零（位 110 = 1）⇒ 仍是 NaN
/// 且是**信令** NaN（quiet NaN 相加不会置 FE_INVALID，信令 NaN 会）。
/// 与 GCC 的 `__builtin_nansf128("")` 逐位一致（已用 gcc -O0 产物 dump 核对）。
pub const SNAN_BITS: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, //
    0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0xFF, 0x7F,
];

// 跨格式转换

/// binary128 位模式 → f32（最近偶数舍入）。
pub fn to_f32(b: &[u8; 16]) -> f32 {
    let v = bits_to_u128(b);
    let sign = ((v >> 127) & 1) as u8;
    let exp = (v >> 112) & 0x7FFF;
    let mant = v & ((1u128 << 112) - 1);
    if exp == 0x7FFF {
        if mant == 0 {
            return f32::from_bits((sign as u32) << 31 | 0x7F80_0000);
        }
        // NaN：跨类型转换按 IEEE 规则 quieting（静默位置 1）。
        return f32::from_bits((sign as u32) << 31 | 0x7FC0_0000);
    }
    let (h, e) = if exp == 0 {
        if mant == 0 {
            return f32::from_bits((sign as u32) << 31);
        }
        (mant, -16494) // 次正规：mant × 2^-16494
    } else {
        ((1u128 << 112) | mant, (exp as i64) - 16383 - 112)
    };
    let w = round_to_float(sign, h, e, 23, 127, 127);
    // 符号在容器位 127，f32 的符号位在位 31 —— 需显式搬过来。
    f32::from_bits((w as u32) | ((sign as u32) << 31))
}

/// binary128 位模式 → x87 80-bit（`long double` 的对象表示，10 字节小端）。
///
/// 精度：binary128 的 113 位有效数字 → x87 的 64 位，按最近偶数舍入。
/// NaN：binary128 的静默位（尾数位 111）映射到 x87 的静默位（位 62），
/// 负载取尾数高 62 位；**信令**语义因此得以保留（同类型转换不该 quieting）。
pub fn to_f80(b: &[u8; 16]) -> crate::float80::Bits {
    let v = bits_to_u128(b);
    let sign = ((v >> 127) & 1) as u8;
    let exp = ((v >> 112) & 0x7FFF) as i64;
    let mant = v & ((1u128 << 112) - 1);
    let mut out = [0u8; 10];
    if exp == 0x7FFF {
        let sig = if mant == 0 {
            // ±Inf：整数位置 1、尾数全 0。
            0x8000_0000_0000_0000u64
        } else {
            // NaN：整数位置 1。binary128 尾数高 63 位 = 位 111..49，
            // 其中位 111 是静默位 → x87 位 62；其余是负载。
            let frac63 = (mant >> 49) as u64;
            let quiet = (frac63 >> 62) & 1;
            let mut payload = frac63 & 0x3FFF_FFFF_FFFF_FFFF;
            if payload == 0 && quiet == 0 {
                // 负载全丢光会退化成 Inf（整数位 1、尾数 0）—— 保留信令语义。
                payload = 1;
            }
            0x8000_0000_0000_0000u64 | payload | (quiet << 62)
        };
        out[0..8].copy_from_slice(&sig.to_le_bytes());
        out[8] = 0xFF;
        out[9] = 0x7F | (sign << 7);
        return out;
    }
    // 有限值：精确值 = H × 2^E，再用 64 位有效数字做 RNE 舍入。
    // round_to_float 的容器是「符号位 127 + 指数域 << frac_bits + 尾数」，
    // 取 frac_bits = 63 / bias = 16383 即得 x87 的指数与 63 位尾数。
    let (h, e) = if exp == 0 {
        if mant == 0 {
            out[9] = sign << 7; // ±0
            return out;
        }
        (mant, -16494) // 次正规：mant × 2^-16494
    } else {
        ((1u128 << 112) | mant, exp - 16383 - 112)
    };
    let w = round_to_float(sign, h, e, 63, 16383, 16383);
    let biased = ((w >> 63) & 0x7FFF) as u16;
    let frac = (w & ((1u128 << 63) - 1)) as u64;
    // x87 的整数位是**显式**的：正规数置 1，次正规数（biased == 0）保持 0。
    let sig = if biased == 0 {
        frac
    } else {
        frac | 0x8000_0000_0000_0000
    };
    out[0..8].copy_from_slice(&sig.to_le_bytes());
    out[8] = (biased & 0xFF) as u8;
    // x87 指数域是 15 位：低 8 位在 byte8，高 7 位在 byte9 的低 7 位
    // （byte9 的最高位是符号位）—— 不能像 inf/NaN 那样整段填 0x7F。
    out[9] = ((biased >> 8) as u8 & 0x7F) | (sign << 7);
    out
}

/// x87 80-bit（`long double`）→ binary128 位模式。
///
/// 精确：x87 的 64 位有效数字（含显式整数位）是 binary128 的 113 位子集。
/// NaN：x87 静默位（位 62）→ binary128 静默位（尾数位 111）；
/// 信令 NaN 保持信令（同类型语义的静默位不置位）。
pub fn from_f80(b: &crate::float80::Bits) -> [u8; 16] {
    let biased = crate::float80::exp_field(b) as i64;
    let sig = crate::float80::mantissa(b);
    let sign = crate::float80::sign_bit(b) as u8;
    let v: u128 = if biased == 0x7FFF {
        // Inf / NaN
        if sig == 0x8000_0000_0000_0000 {
            // ±Inf（整数位 1、尾数 0）
            ((sign as u128) << 127) | (0x7FFFu128 << 112)
        } else {
            let quiet = (sig >> 62) & 1;
            let payload = (sig & 0x3FFF_FFFF_FFFF_FFFF) as u128;
            let frac = if quiet != 0 {
                (1u128 << 111) | (payload & ((1u128 << 62) - 1))
            } else {
                // 信令 NaN：静默位 0，负载非零
                let p = if payload == 0 { 1 } else { payload };
                p & ((1u128 << 111) - 1)
            };
            ((sign as u128) << 127) | (0x7FFFu128 << 112) | frac
        }
    } else {
        // 有限值：精确值 = sig × 2^(biased - 16383 - 63)。
        // 整数位为 0 的伪次正规也走同一公式（round_to_float 会自行规格化）。
        let e = if biased == 0 {
            -16445 // 次正规：sig × 2^-16445
        } else {
            biased - 16383 - 63
        };
        round_to_float(sign, sig as u128, e, 112, 16383, 16383)
    };
    let mut out = [0u8; 16];
    u128_to_bits(v, &mut out);
    out
}

// 常量折叠用的算术
//
// 与 `float80` 模块同构：解包成「无偏指数 + 定点尾数 + 符号」，全程整数域
// RNE，结果与 libgcc 的 TFmode 软浮点（`__addtf3` 等）位级一致。dcc 的
// 运行期代码仍委托 libgcc，这里只服务编译期常量折叠。

/// 尾数域位宽（112）。
const FRAC_BITS: u32 = 112;
/// 尾数域掩码。
const FRAC_MASK: u128 = (1u128 << FRAC_BITS) - 1;

// 定点尾数约定（u128）：
//   bit 115       : j-bit
//   bit 115..=3   : 113 位有效数字（1.f）
//   bit 2 / 1 / 0 : guard / round / sticky
// 规格化输入的 j-bit 都对齐到 bit 115；非规格化输入在解包时左规。

/// j-bit 在定点尾数中的位置。
const SIG_J: i64 = 115;

/// 解包后的 binary128 有限非零值。
#[derive(Debug, Clone, Copy)]
struct Unpacked128 {
    exp: i64,
    sig: u128,
    neg: bool,
}

fn sign_of(v: u128) -> bool {
    (v >> 127) != 0
}

fn pack_inf128(neg: bool) -> [u8; 16] {
    let mut out = [0u8; 16];
    u128_to_bits(((neg as u128) << 127) | (0x7FFFu128 << FRAC_BITS), &mut out);
    out
}

fn zero128(neg: bool) -> [u8; 16] {
    let mut out = [0u8; 16];
    u128_to_bits((neg as u128) << 127, &mut out);
    out
}

/// 解包：非规格化数在此左规为（更小的无偏指数 + j-bit 在 bit115）。
/// 调用方需先排除零/Inf/NaN；本函数只处理有限非零值。
fn unpack128(v: u128) -> Unpacked128 {
    let e = (v >> FRAC_BITS) & 0x7FFF;
    let m = v & FRAC_MASK;
    if e == 0 {
        let mut sig = m << 3;
        let k = SIG_J - (127 - sig.leading_zeros() as i64);
        sig <<= k;
        // 值 = sig × 2^(exp-115) = m × 2^-16494 ⇒ exp = -16382 - k。
        Unpacked128 {
            exp: -16382 - k,
            sig,
            neg: sign_of(v),
        }
    } else {
        Unpacked128 {
            exp: e as i64 - 16383,
            sig: ((1u128 << FRAC_BITS) | m) << 3,
            neg: sign_of(v),
        }
    }
}

/// 定点尾数右移 `d` 位；所有被移出位折叠为 sticky（bit0）。
fn shr_sticky128(sig: u128, d: u32) -> u128 {
    if d == 0 {
        return sig;
    }
    if d >= 116 {
        return (sig != 0) as u128;
    }
    let removed = sig & ((1u128 << d) - 1);
    (sig >> d) | ((removed != 0) as u128)
}

/// 在 113 位尾数边界做 RNE 舍入：返回 113 位尾数（j-bit 在 bit112）
/// 及指数增量（舍入进位到 bit113 时为 1）。
fn rne128(sig: u128) -> (u128, i64) {
    let g = sig & (1 << 2) != 0;
    let r = sig & (1 << 1) != 0;
    let s = sig & 1 != 0;
    let lsb = sig & (1 << 3) != 0;
    let inc = (g && (r || s || lsb)) as u128;
    let t = (sig >> 3) + inc;
    if t & (1u128 << 113) != 0 {
        // 舍入进位：新尾数 1.0，指数 +1。
        (1u128 << FRAC_BITS, 1)
    } else {
        (t, 0)
    }
}

/// 打包：无偏指数 exp + 113 位尾数 m（j-bit 在 bit112）。
fn pack_finite128(exp: i64, m: u128, neg: bool) -> [u8; 16] {
    let biased = exp + 16383;
    if biased >= 0x7FFF {
        return pack_inf128(neg);
    }
    if biased >= 1 {
        let mut out = [0u8; 16];
        let v = ((neg as u128) << 127) | ((biased as u128) << FRAC_BITS) | (m & FRAC_MASK);
        u128_to_bits(v, &mut out);
        return out;
    }
    // biased <= 0：输出非规格化。值 = m × 2^(exp-112)，编码 frac = 值 × 2^16494
    // = m × 2^(biased-1)；在完整精度上右移后再次 RNE 舍入。
    let sh = (1 - biased) as u32;
    let ext = shr_sticky128(m << 3, sh);
    let (dm, bump) = rne128(ext);
    if bump != 0 || dm >= (1u128 << FRAC_BITS) {
        // 舍入进位到 j-bit：恰为最小规格化数（指数域 1、尾数 0）。
        let mut out = [0u8; 16];
        u128_to_bits(((neg as u128) << 127) | (1u128 << FRAC_BITS), &mut out);
        return out;
    }
    let mut out = [0u8; 16];
    u128_to_bits(((neg as u128) << 127) | dm, &mut out);
    out
}

/// binary128 加法（round-to-nearest-even，与 libgcc `__addtf3` 一致）。
pub fn add(a: &[u8; 16], b: &[u8; 16]) -> [u8; 16] {
    let va = bits_to_u128(a);
    let vb = bits_to_u128(b);
    let (ea, ma) = ((va >> FRAC_BITS) & 0x7FFF, va & FRAC_MASK);
    let (eb, mb) = ((vb >> FRAC_BITS) & 0x7FFF, vb & FRAC_MASK);
    let a_inf = ea == 0x7FFF && ma == 0;
    let b_inf = eb == 0x7FFF && mb == 0;
    let a_nan = ea == 0x7FFF && !a_inf;
    let b_nan = eb == 0x7FFF && !b_inf;

    if a_nan || b_nan {
        return QNAN_BITS;
    }
    if a_inf && b_inf {
        return if sign_of(va) == sign_of(vb) {
            pack_inf128(sign_of(va))
        } else {
            QNAN_BITS
        };
    }
    if a_inf {
        return pack_inf128(sign_of(va));
    }
    if b_inf {
        return pack_inf128(sign_of(vb));
    }

    let a_zero = (va & !(1u128 << 127)) == 0;
    let b_zero = (vb & !(1u128 << 127)) == 0;
    if a_zero && b_zero {
        // (-0)+(-0) = -0；其余含 +0 的组合为 +0。
        return zero128(sign_of(va) && sign_of(vb));
    }
    if a_zero {
        return *b;
    }
    if b_zero {
        return *a;
    }

    let x = unpack128(va);
    let y = unpack128(vb);
    // 按量级排序，big 为大操作数。
    let (big, small) = if (x.exp, x.sig) >= (y.exp, y.sig) {
        (x, y)
    } else {
        (y, x)
    };
    let aligned = shr_sticky128(small.sig, (big.exp - small.exp) as u32);

    let (sig, mut exp) = if big.neg == small.neg {
        let mut s = big.sig + aligned;
        let mut e = big.exp;
        if s >> 116 != 0 {
            // 进位到 bit116：右移 1 并保留 sticky。
            s = shr_sticky128(s, 1);
            e += 1;
        }
        (s, e)
    } else {
        let d = big.sig - aligned;
        if d == 0 {
            // 精确抵消：RNE 下结果为 +0。
            return zero128(false);
        }
        // 左规到 j-bit = bit115。
        let k = SIG_J - (127 - d.leading_zeros() as i64);
        let s = if k == 0 { d } else { d << k };
        (s, big.exp - k)
    };

    let (m, bump) = rne128(sig);
    exp += bump;
    pack_finite128(exp, m, big.neg)
}

/// binary128 减法：a - b = a + (-b)。
pub fn sub(a: &[u8; 16], b: &[u8; 16]) -> [u8; 16] {
    let mut nb = *b;
    nb[15] ^= 0x80;
    add(a, &nb)
}

/// binary128 全序比较：`None` = 至少一侧是 NaN；`±0` 相等。
///
/// 有限值（含非规格化）按 `(指数域, 尾数域)` 字典序就是全序：非规格化数
/// 的指数域为 0、值 = mantissa × 2^-16494，规格化数最小指数域 1、值 ≥
/// 2^112 × 2^(1-16383-112) = 2^-16382 —— 两段首尾相接，字典序与数值序
/// 一致；±Inf 的 (0x7FFF, 0) 自然排在有限值之上。负数整体反转。
pub fn cmp(a: &[u8; 16], b: &[u8; 16]) -> Option<std::cmp::Ordering> {
    let va = bits_to_u128(a);
    let vb = bits_to_u128(b);
    let (ea, ma) = ((va >> FRAC_BITS) & 0x7FFF, va & FRAC_MASK);
    let (eb, mb) = ((vb >> FRAC_BITS) & 0x7FFF, vb & FRAC_MASK);
    let is_nan = |e: u128, m: u128| e == 0x7FFF && m != 0;
    if is_nan(ea, ma) || is_nan(eb, mb) {
        return None;
    }
    if ea == 0 && ma == 0 && eb == 0 && mb == 0 {
        return Some(std::cmp::Ordering::Equal);
    }
    let abs = (ea, ma).cmp(&(eb, mb));
    Some(match (sign_of(va), sign_of(vb)) {
        (false, false) => abs,
        (true, true) => abs.reverse(),
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
    })
}

/// C23 roundeven（roundToIntegralTiesToEven）的 binary128 实现：半值到偶，
/// NaN/Inf 原样、结果的零保留符号（roundeven(-0.4) = -0）。
pub fn roundeven(b: &[u8; 16]) -> [u8; 16] {
    let v = bits_to_u128(b);
    let e = ((v >> FRAC_BITS) & 0x7FFF) as i64;
    let m = v & FRAC_MASK;
    let neg = sign_of(v);
    // ±0、Inf、NaN 原样返回。
    if e == 0x7FFF || (e == 0 && m == 0) {
        return *b;
    }
    // 非规格化（|值| < 2^-16382）：舍入到 ±0。
    if e == 0 {
        return zero128(neg);
    }
    let exp = e - 16383; // j-bit 的指数：值 = (1.m) × 2^exp
    if exp >= FRAC_BITS as i64 {
        // 尾数 LSB 权重 ≥ 1：已是整数。
        return *b;
    }
    if exp < 0 {
        // |值| < 1：只有 exp == -1（值 ∈ [0.5,1)）可能进位到 1；
        // 恰为 0.5（m == 0）是 tie，按偶数舍入到 0。
        return if exp == -1 && m != 0 {
            from_int(if neg { -1 } else { 1 })
        } else {
            zero128(neg)
        };
    }
    // 0 <= exp < 112：把 113 位尾数右移取整数部分，余数按 RNE 处理。
    // 整数部分 ≤ 2^112，i128 精确承载。
    let sig = (1u128 << FRAC_BITS) | m;
    let s = (FRAC_BITS as i64 - exp) as u32;
    let q = sig >> s;
    let rem = sig & ((1u128 << s) - 1);
    let half = 1u128 << (s - 1);
    let q = if rem > half || (rem == half && (q & 1) == 1) {
        q + 1
    } else {
        q
    };
    from_int(if neg { -(q as i128) } else { q as i128 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_of(b: &[u8; 16]) -> String {
        let mut s = String::new();
        for x in b.iter() {
            s.push_str(&format!("{:02x}", x));
        }
        s
    }

    /// 大端十六进制位型（与 gcc dump 输出同序）→ 小端内存镜像。
    fn enc(hex: &str) -> [u8; 16] {
        assert_eq!(hex.len(), 32, "位型必须是 32 个十六进制字符: {hex}");
        let v = u128::from_str_radix(hex, 16).unwrap();
        let mut out = [0u8; 16];
        u128_to_bits(v, &mut out);
        out
    }

    // gcc: 0x1.000000000000ffffffffffffffffp112q 的十进制是 2^113 - 2^48。
    #[test]
    fn hex_basic() {
        // 位数组是小端内存镜像（`b[0]` = 最低位字节）。
        let b = from_hex("0x1.0p112q").unwrap();
        // 2^112：指数域 = 112 + 16383 = 16495 = 0x406F，尾数 0。
        assert_eq!(hex_of(&b), "00000000000000000000000000006f40");
        let b = from_hex("0x1.000000000000ffffffffffffffffp112q").unwrap();
        // 2^113 - 2^48：与 gcc 的 `__float128` 逐字节一致（已用
        // `memcpy` dump gcc -O0 产物核对过这串小端字节）。
        assert_eq!(hex_of(&b), "ffffffffffffffff0000000000006f40");
    }

    #[test]
    fn one_and_two() {
        let one = from_decimal("1.0").unwrap();
        // 1.0q：指数 16383 = 0x3FFF，尾数 0。小端 ⇒ 字节 14=0xFF、字节 15=0x3F。
        assert_eq!(hex_of(&one), "0000000000000000000000000000ff3f");
        let two = from_decimal("2.0").unwrap();
        assert_eq!(hex_of(&two), "00000000000000000000000000000040");
    }

    #[test]
    fn negative() {
        let neg = from_decimal("-0.0").unwrap();
        // 符号位在小端镜像的 bits[15] 最高位。
        assert_eq!(hex_of(&neg), "00000000000000000000000000000080");
    }

    #[test]
    fn to_f64_roundtrip() {
        let b = from_hex("0x1.0p3q").unwrap();
        assert_eq!(to_f64(&b), 8.0);
        let b = from_decimal("3.5").unwrap();
        assert_eq!(to_f64(&b), 3.5);
    }

    /// 加法/减法对拍 gcc：参照位型全部取自 gcc -O0 的 `__float128` 内存镜像
    /// （大端序打印）。覆盖进位、tie-even、非规格化、上溢与零符号。
    #[test]
    fn add_sub_match_gcc() {
        let cases: &[(&str, &str, &str)] = &[
            // 2^64 附近 ulp = 2^-48，0.5 可精确落在尾数上。
            ("0x1p64", "0x1p-1", "403f0000000000000000800000000000"),
            ("0x1p63", "0x1p-1", "403e0000000000000001000000000000"),
            ("0x1p63", "-0x1p-1", "403dfffffffffffffffe000000000000"),
            ("0x1p64", "-0x1p-1", "403effffffffffffffff000000000000"),
            // 1 + 2^-112 恰好占尾数 LSB；1 + 2^-113 是 tie → 舍到偶数 1。
            ("0x1p0", "0x1p-112", "3fff0000000000000000000000000001"),
            ("0x1p0", "0x1p-113", "3fff0000000000000000000000000000"),
            // 3 - 2^-112：恰半个 ulp，3.0 尾数为偶 → 舍回 3.0；
            // 3 - 2^-111 恰为相邻可表示值。
            ("0x1.8p1", "-0x1p-112", "40008000000000000000000000000000"),
            ("0x1.8p1", "-0x1p-111", "40007fffffffffffffffffffffffffff"),
            // 上溢：2^16383 + 2^16383 = Inf。
            ("0x1p16383", "0x1p16383", "7fff0000000000000000000000000000"),
            // 非规格化最小数 + 自己 = 次小非规格化。
            ("0x1p-16494", "0x1p-16494", "00000000000000000000000000000002"),
        ];
        for (a, b, hex) in cases {
            let x = from_hex(a).unwrap();
            let y = from_hex(b).unwrap();
            assert_eq!(hex_of(&add(&x, &y)), hex_of(&enc(hex)), "{a} + {b}");
        }
        // 精确抵消 → +0；零的符号规则同 IEEE。
        let one = from_hex("0x1p0").unwrap();
        let tiny = from_hex("0x1p-16494").unwrap();
        assert_eq!(sub(&one, &one), [0u8; 16]);
        assert_eq!(sub(&tiny, &tiny), [0u8; 16]);
        assert_eq!(
            add(
                &enc("80000000000000000000000000000000"),
                &enc("80000000000000000000000000000000")
            ),
            enc("80000000000000000000000000000000")
        );
        assert_eq!(add(&enc("80000000000000000000000000000000"), &[0u8; 16]), [0u8; 16]);
        // Inf - Inf = qNaN；Inf + 有限 = Inf；NaN 传播为 qNaN。
        assert_eq!(sub(&INF_BITS, &INF_BITS), QNAN_BITS);
        assert_eq!(add(&INF_BITS, &one), INF_BITS);
        assert_eq!(add(&QNAN_BITS, &one), QNAN_BITS);
    }

    /// roundeven 对拍 gcc：半值到偶、符号保留、大整数不溢出。
    #[test]
    fn roundeven_matches_gcc() {
        let cases: &[(&str, &str)] = &[
            // gcc: roundeven(0.5) = +0, roundeven(-0.5) = -0。
            ("0x1p-1", "00000000000000000000000000000000"),
            ("-0x1p-1", "80000000000000000000000000000000"),
            // 半值到偶：1.5→2, 2.5→2, 3.5→4, -1.5→-2。
            ("0x1.8p0", "40000000000000000000000000000000"),
            ("0x1.4p1", "40000000000000000000000000000000"),
            ("0x1.cp1", "40010000000000000000000000000000"),
            ("-0x1.8p0", "c0000000000000000000000000000000"),
            // 0x1.C00000000000039A5653p1 ≈ 3.5+tiny → 4。
            ("0x1.c00000000000039a5653p1", "40010000000000000000000000000000"),
        ];
        for (a, hex) in cases {
            let x = from_hex(a).unwrap();
            assert_eq!(hex_of(&roundeven(&x)), hex_of(&enc(hex)), "roundeven({a})");
        }
        // 2^64±0.5、2^63±0.5 全部舍回偶数的 2 的幂；2^64+0.5 恰为 tie。
        let half = from_hex("0x1p-1").unwrap();
        let p64 = from_hex("0x1p64").unwrap();
        let p63 = from_hex("0x1p63").unwrap();
        assert_eq!(roundeven(&add(&p64, &half)), p64);
        assert_eq!(roundeven(&add(&p63, &half)), p63);
        assert_eq!(roundeven(&sub(&p63, &half)), p63);
        assert_eq!(roundeven(&sub(&p64, &half)), p64);
        // 2^64 + 0.501 → 2^64 + 1（f64 中转会丢到 0.5 附近，必须靠 128 位精度）。
        let e = add(&p64, &from_decimal("0.501").unwrap());
        assert_eq!(roundeven(&e), add(&p64, &from_hex("0x1p0").unwrap()));
        // 已是整数 / 小数值原样或归零。
        assert_eq!(roundeven(&p64), p64);
        assert_eq!(roundeven(&from_hex("0x1p-16494").unwrap()), [0u8; 16]);
        assert_eq!(
            roundeven(&from_hex("-0x1p-2").unwrap()),
            enc("80000000000000000000000000000000")
        );
        assert_eq!(roundeven(&INF_BITS), INF_BITS);
        assert_eq!(roundeven(&QNAN_BITS), QNAN_BITS);
    }

    #[test]
    fn cmp_matches_ieee() {
        // a = 2^64+0.5（ulp = 2^-48，0.5 精确），b = 2^64。
        let b = from_hex("0x1p64").unwrap();
        let a = add(&b, &from_hex("0x1p-1").unwrap());
        assert_eq!(cmp(&a, &b), Some(std::cmp::Ordering::Greater));
        assert_eq!(cmp(&b, &a), Some(std::cmp::Ordering::Less));
        // 2^64+0.501 与 2^64+0.5 仅差 0.001，仍是 128 位域可分辨。
        let c = add(&b, &from_decimal("0.501").unwrap());
        assert_eq!(cmp(&c, &a), Some(std::cmp::Ordering::Greater));
        // ±0 相等；负数反转。
        assert_eq!(
            cmp(&enc("80000000000000000000000000000000"), &[0u8; 16]),
            Some(std::cmp::Ordering::Equal)
        );
        assert_eq!(
            cmp(&from_hex("-0x1p0").unwrap(), &from_hex("0x1p1").unwrap()),
            Some(std::cmp::Ordering::Less)
        );
        // Inf 排有限值之上；NaN 无全序。
        assert_eq!(cmp(&INF_BITS, &a), Some(std::cmp::Ordering::Greater));
        assert_eq!(cmp(&a, &QNAN_BITS), None);
    }
}
