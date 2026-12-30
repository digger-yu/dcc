#ifndef _DCC_STDINT_H
#define _DCC_STDINT_H

/* Standard integer types from C99 stdint.h */
/* 8-bit types */
typedef signed char int8_t;
typedef unsigned int uint8_t;

/* 16-bit types */
typedef short int int16_t;
typedef unsigned int uint16_t;

/* 32-bit types */
typedef int int32_t;
typedef unsigned int uint32_t;

/* 64-bit types (LP64 model) */
typedef long int int64_t;
typedef unsigned long int uint64_t;

/* Pointer-sized types */
typedef long int intptr_t;
typedef unsigned int uintptr_t;

/* Fast types */
typedef int int_fast8_t;
typedef int int_fast16_t;
typedef int int_fast32_t;
typedef long int int_fast64_t;
typedef unsigned int uint_fast8_t;
typedef unsigned int uint_fast16_t;
typedef unsigned int uint_fast32_t;
typedef unsigned long int uint_fast64_t;

/* Least fast types */
typedef int int_least8_t;
typedef long int int_least16_t;
typedef long int int_least32_t;
typedef long int int_least64_t;
typedef unsigned int uint_least8_t;
typedef unsigned long int uint_least16_t;
typedef unsigned long int uint_least32_t;
typedef unsigned long int uint_least64_t;

/* Size types */
typedef unsigned int size_t;
typedef int ptrdiff_t;

/* Integer limits */
#define INT8_MIN (-128)
#define INT16_MIN (-32768)
#define INT32_MIN (-2147483647 - 1)
#define INT64_MIN (-9223372036854775807L - 1)

#define INT8_MAX (127)
#define INT16_MAX (32767)
#define INT32_MAX (2147483647)
#define INT64_MAX (9223372036854775807L)

#define UINT8_MAX (255U)
#define UINT16_MAX (65535U)
#define UINT32_MAX (4294967295U)
#define UINT64_MAX (18446744073709551615UL)

/* Integer constants */
#define INT8_C(x) x
#define INT16_C(x) x
#define INT32_C(x) x ## L
#define INT64_C(x) x ## LL

#define UINT8_C(x) x
#define UINT16_C(x) x
#define UINT32_C(x) x ## U
#define UINT64_C(x) x ## UL

#endif
