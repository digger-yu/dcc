#ifndef _DCC_STDDEF_H
#define _DCC_STDDEF_H

/* Standard typedefs from C99 stddef.h */
typedef unsigned int size_t;
typedef int ptrdiff_t;
typedef long int intptr_t;
typedef unsigned int uintptr_t;
typedef long int intmax_t;
typedef unsigned int uintmax_t;
typedef signed char int8_t;
typedef short int int16_t;
typedef int int32_t;
typedef long int int64_t;
typedef unsigned int uint8_t;
typedef unsigned int uint16_t;
typedef unsigned int uint32_t;
typedef unsigned long int uint64_t;

/* Standard macros */
#define NULL ((void*)0)
#define offsetof(t, m) __builtin_offsetof(t, m)

#endif
