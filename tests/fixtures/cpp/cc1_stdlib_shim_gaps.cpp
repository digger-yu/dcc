// 第 18 轮（续 23）：<string> 替身的两枚缺口（cc1 首错，两形同在一只函数里）。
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
// 本夹具由 host `gcc` 链接（不带 libstdc++，也不带 dcc 的 dccpp 运行时），
// 所以两形都写成 unevaluated 的 `decltype`（与「续 11」的 length 夹具同一手法）：
// 成员缺失时 dcc 在这里就报错，而不产生任何 `std::string` 运行期引用。
// 取链式 `size ()` 的 `sizeof`（两编译器都是 `size_t` = 8）而非直接取返回的
// `string&` —— 两侧 `std::string` 的布局不同（libstdc++ 32 字节 / 替身 8 字节），
// 直接 sizeof 会得到与缺口无关的差异。
//
// 期望输出（两编译器逐字一致）：`8 8`，退出码 0。

#include <string>
#include <stdio.h>

// host `gcc` 链接时不带 libstdc++，而 dcc 对含 `<string>` 的 TU 会发一条
// `DW.ref.__gxx_personality_v0`（.data 里存地址）。这里自备空桩只为让对照夹具
// 保持零运行期依赖；两侧都不会调用它（没有异常被抛出）。
extern "C" void __gxx_personality_v0 () {}

typedef decltype (((std::string *) 0)->insert (0, "[").size ()) ins_sz;
typedef decltype ((((*(std::string *) 0) = '+')).size ()) asg_sz;

int
main ()
{
  printf ("%d %d\n", (int) sizeof (ins_sz), (int) sizeof (asg_sz));
  return 0;
}
