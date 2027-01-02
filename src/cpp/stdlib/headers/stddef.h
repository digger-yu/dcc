#ifndef _DCC_STDDEF_H
#define _DCC_STDDEF_H

/* Standard typedefs from C99 stddef.h
 *
 * LP64 (x86_64-linux-gnu) 数据模型, 与 glibc <stddef.h> 逐字对齐:
 *   size_t/uintptr_t/uintmax_t = unsigned long (8 字节)
 *   ptrdiff_t/intptr_t/intmax_t = long (8 字节)
 * 旧值 (unsigned int/int) 是 ILP32 的形状, C++ 替身路径抢先命中本头后
 * sizeof(size_t)=4 而宿主 g++ 是 8 —— size_t 形参的函数两个编译器
 * mangle 成不同名字 (j vs m), 模板成员定义凭空丢链接符号 (D-stddef-lp64).
 */
typedef long unsigned int size_t;
typedef long int ptrdiff_t;
typedef long int intptr_t;
typedef long unsigned int uintptr_t;
typedef long int intmax_t;
typedef long unsigned int uintmax_t;
typedef signed char int8_t;
typedef short int int16_t;
typedef int int32_t;
typedef long int int64_t;
typedef unsigned char uint8_t;
typedef unsigned short int uint16_t;
typedef unsigned int uint32_t;
typedef long unsigned int uint64_t;

/* Standard macros */
#define NULL ((void*)0)
#define offsetof(t, m) __builtin_offsetof(t, m)

#endif
