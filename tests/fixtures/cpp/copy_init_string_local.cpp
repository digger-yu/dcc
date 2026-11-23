// §5.12 / §4.4 版本化夹具 (原 /tmp/dcctest/str3.cpp)。
//
// `std::string x = "";` 是 copy-initialization。修前 dcc 先造一枚临时量再按字节
// 拷进 x：替身 `std::string` 自己拥有堆缓冲，临时量与 x 的析构于是释放同一指针，
// 运行期 `free(): double free detected in tcache 2`。
//
// 期望: 链接并运行成功，stdout 为 `x=''\n`，退出码 0。

#include <cstdio>
#include <string>

int main ()
{
  std::string x = "";
  printf ("x='%s'\n", x.c_str ());
  return 0;
}
