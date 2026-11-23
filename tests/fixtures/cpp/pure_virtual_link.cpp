// 纯虚函数与异常人格 (personality) 让产物引用 libstdc++ / libgcc_s 的运行时符号
// (`__cxa_pure_virtual` / `__gxx_personality_v0` / `_Unwind_Resume`)。
//
// 纯 `.o` 链接 (`dcc -o exe a.o`) 没有扩展名可判语言, g++ 驱动靠「我一定是 C++」
// 自动补 `-lstdc++ -lm -lgcc_s`; dcc 直驱 `ld` 时必须从 `-static-libstdc++`
// 这枚构建系统旗标推出同一件事 —— 否则 GCC 的 generator 链接报一屏
// undefined reference (实测 build/genenums 等 4 个)。
struct base
{
  virtual int value () = 0;
  virtual ~base () {}
};

struct derived : base
{
  int value () override { return 7; }
};

int
main ()
{
  derived d;
  return d.value () == 7 ? 0 : 1;
}
