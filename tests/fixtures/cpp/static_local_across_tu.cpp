// 同一 TU 里的块作用域 `static` 对象会得到 `__dcc_static_<n>` 链接名, 计数器
// per-TU 从 0 起。若该符号是外部链接, 同一源文件编两次 (模拟两个 TU) 就会在
// 合并时报 `multiple definition of '__dcc_static_0'` —— GCC `make all-gcc` 的
// `errors.o` + `genmodes.o` 相链即此, 整条 generator 链接全断。
// [basic.link]/3: 块作用域 static 对象名没有链接, 落点必须是 STB_LOCAL。
// `static` 函数让同一源文件编两次 (= 两个 TU) 时不撞函数名, 只留
// `__dcc_static_<n>` 这一处被测对象。
static int
tu_static_counter ()
{
  static int v = 3;
  return ++v;
}
