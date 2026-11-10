/* dcc builtin <stdfloat.h> — C23 扩展浮点类型 typedefs.
 *
 * 与 GCC/glibc 一样, 这些名字是 _FloatN / _FloatNx 的别名。dcc 把位宽
 * 退化映射到标准浮点类型 (见 parser.rs 的 _FloatN 映射): _Float16/_Float32
 * -> float, _Float32x/_Float64 -> double, _Float64x/_Float128/_Float128x
 * -> long double。bfloat16_t 按 glibc 约定退化成 uint16_t 存储。
 */
#ifndef __STDFLOAT_H
#define __STDFLOAT_H

typedef _Float16 float16_t;
typedef _Float32 float32_t;
typedef _Float64 float64_t;
typedef _Float128 float128_t;
typedef _Float32x float32x_t;
typedef _Float64x float64x_t;
/* 🔴 `D979`：`_Float128x` 在可量的三枚宿主（x86-64 / aarch64 / riscv64 的 gcc 15.3.0）上都是
 * `error: ‘_Float128x’ is not supported on this target` ⇒ 这枚 typedef 按宿主的表**不提供**
 * （glibc/gcc 的 `<stdfloat.h>` 在 x86-64 也没有 `float128x_t`）。目标敏感那一面另登 🔴 `D980`。
 */

typedef unsigned short bfloat16_t;

#endif /* __STDFLOAT_H */
