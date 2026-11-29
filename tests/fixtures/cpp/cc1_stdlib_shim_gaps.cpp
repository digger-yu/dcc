// 第 18 轮（续 23 / 续 24）：<string> 替身的四枚缺口（cc1 首错，四形同在两处调用点）。
//
// 形一 —— `c/c-decl.cc:6395` 的 `spec.insert (0, "[");`
//   （`get_parm_array_spec`，`std::string spec`）。
//   真源 [string.modifiers]/2: `basic_string& insert(size_type, const CharT*)`。
//   替身原先完全没有 `insert` ⇒ native 后端 `member 'insert' not found`，
//   整份 c-decl.o 丢失。
//
// 形二 —— `c-family/c-attribs.cc:5831` 的 `spec = '+';`（同一函数）。
//   真源 [string.op=]/2: `basic_string& operator=(charT)`。
//   替身原先只有 `operator=(const char*)` / `operator=(const string&)` 两枚，
//   `char` 既不能转指针也不构造 `string` ⇒ native 后端
//   `conversion from 'char' to non-scalar type 'string' in assignment`。
//
// 形三/四（续 24）—— 同一函数的 `spec.resize (specend + len + 1);` 与
//   `sprintf (&spec[specend], "%c%u%s", ...);`。
//   真源 [string.capacity]/4 的 `resize(size_type)` / `resize(size_type, charT)` 与
//   [string.access]/1 的 `charT& operator[](size_type)`；缺 `resize` 时 native
//   后端报 `member 'resize' not found` 并丢掉整份 c-attribs.o。
//
// 本夹具由 host `gcc` 链接（不带 libstdc++，也不带 dcc 的 dccpp 运行时），
// 所以两形都写成 unevaluated 的 `decltype`（与「续 11」的 length 夹具同一手法）：
// 成员缺失时 dcc 在这里就报错，而不产生任何 `std::string` 运行期引用。
// 取链式 `size ()` 的 `sizeof`（两编译器都是 `size_t` = 8）而非直接取返回的
// `string&` —— 两侧 `std::string` 的布局不同（libstdc++ 32 字节 / 替身 8 字节），
// 直接 sizeof 会得到与缺口无关的差异。
//
// 期望输出（两编译器逐字一致）：`8 8 4 4 8`，退出码 0。

#include <string>
#include <stdio.h>

// host `gcc` 链接时不带 libstdc++，而 dcc 对含 `<string>` 的 TU 会发一条
// `DW.ref.__gxx_personality_v0`（.data 里存地址）。这里自备空桩只为让对照夹具
// 保持零运行期依赖；两侧都不会调用它（没有异常被抛出）。
extern "C" void __gxx_personality_v0 () {}

typedef decltype (((std::string *) 0)->insert (0, "[").size ()) ins_sz;
typedef decltype ((((*(std::string *) 0) = '+')).size ()) asg_sz;

// 形三/形四 —— 同一函数 `build_attr_access_from_parms` 的
//   `spec.resize (specend + len + 1);` 与 `sprintf (&spec[specend], ...)`
// 要的是 [string.capacity]/4 的 `resize(size_type)`（及带填充字符那枚）与
// [string.access]/1 的 `charT& operator[](size_type)`。`resize` 真实返回 `void`，
// 所以用逗号表达式取 `int`（`0`）钉住「可调用」；`operator[]` 用取地址钉住
// 「交回的是引用」—— 若退化成按值返回，`&s[0]` 就是非法形。
typedef decltype (((std::string *) 0)->resize (0), 0) rz_sz;
typedef decltype (((std::string *) 0)->resize (0, 'x'), 0) rzc_sz;
typedef decltype (&((*(std::string *) 0)[0])) idx_ptr_sz;

int
main ()
{
  printf ("%d %d %d %d %d\n", (int) sizeof (ins_sz), (int) sizeof (asg_sz),
          (int) sizeof (rz_sz), (int) sizeof (rzc_sz),
          (int) sizeof (idx_ptr_sz));
  return 0;
}
