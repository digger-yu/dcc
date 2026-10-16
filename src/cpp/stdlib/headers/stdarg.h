#pragma once
// <stdarg.h> - dcc++ 最小 C 可变参数头
// 形状对齐 GCC 自带的 gcc/ginclude/stdarg.h (libstdc++ 的 <cstdarg> 与
// GCC 自身源码的 libcpp/*.cc 都靠它).
//
// 为什么这里只有 typedef 与宏转发, 没有任何实现:
//   `struct __dcc_sysv_va_list` / `__builtin_va_list` / `__gnuc_va_list` 以及
//   `__builtin_va_start` / `__builtin_va_end` / `__builtin_va_copy` 都是 dcc 的
//   **编译器内建知识**, 已由 src/cpp/builtin_decls_prelude.rs 的 prelude_source()
//   自动前导进每个 native TU. 本头**绝不**重复定义它们 —— C++ 里同名 typedef
//   重定义会与内建前导直接冲突.
//   本头只补前导没有提供的用户可见名字: `va_list` 与 5 个标准宏.
//
// 宏是纯拼写转发 (与 GCC 一致): 因此 `va_arg(ap, T)` 的第二个实参在语法上是
// **类型**而不是表达式, 由 C++ 前端在调用点 (识别 __builtin_va_arg) 特殊处理.

#ifndef _STDARG_H
#define _STDARG_H

// GCC 用它标记 "__gnuc_va_list 已经 typedef 过". typedef 本身在内建前导里,
// 这里只保留宏名, 免得真实系统头 (glibc <stdio.h> 等) 的重复包含判断跑偏.
#ifndef __GNUC_VA_LIST
#define __GNUC_VA_LIST
#endif

// SysV AMD64 下 __builtin_va_list 是单元素数组 typedef, 数组类型在形参位置
// 退化成的正是 ABI 要求的指针; 这里原样转发, 不额外加星号.
typedef __builtin_va_list va_list;

#define va_start(ap, last) __builtin_va_start(ap, last)
#define va_end(ap) __builtin_va_end(ap)
#define va_arg(ap, T) __builtin_va_arg(ap, T)
#define va_copy(dst, src) __builtin_va_copy(dst, src)
// GNU 扩展的老名字, GCC 的 <stdarg.h> 同样提供.
#define __va_copy(dst, src) __builtin_va_copy(dst, src)

// BSD/SystemV 的重复定义挡板 (照抄 GCC 原文, 语义只是"va_list 已定义").
#define _VA_LIST_
#define _VA_LIST_DEFINED

#endif // _STDARG_H
