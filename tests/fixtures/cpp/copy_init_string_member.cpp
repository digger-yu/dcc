// §5.12 / §4.4 版本化夹具 (原 /tmp/dcctest/str1.cpp)。
//
// 两个 `std::string` 成员各带一条默认成员初始化式，结构体用**隐式**析构。
// 修前 lower_ir 用类符号的**源名**拼成员析构调用 (`string_dtor_base`)，
// 而定义侧发的是链接名 (`std_string_dtor_base`) ⇒ 链接期 undefined、
// 运行期 `call 0`。
//
// 期望: 链接并运行成功，stdout 为 `a='' b=''\n`，退出码 0。

#include <cstdio>
#include <string>

struct S
{
  std::string a = "";
  std::string b = "";
};

int main ()
{
  S s;
  printf ("a='%s' b='%s'\n", s.a.c_str (), s.b.c_str ());
  return 0;
}
