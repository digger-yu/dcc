// 缺陷 (libcpp probe: 函数体内 unsized 数组声明 `char e[]=".."` / `int a[]={..}`
// 整条语句降级 `OpaqueStmt`, 覆盖 files.cc / makeucnid.cc 等 TU 的首错):
//
// GCC libcpp `files.cc:295` 的 `static const char extension[] = ".gch";`、
// `makeucnid.cc` 的 `const char *name[] = { ... }` 等, 都在**函数体内**用
// **省略最外层边界**的数组声明 + 拷贝初始化式 (`T name[] = init`), 边界由
// 初始化式长度推出 ([dcl.init]: 字符串推「解码字节数 + 1」含 `\0`, 列表推元素个数)。
//
// 全局路径 (`parse_declarator_after_name`) 早已用通用后缀解析器
// `parse_array_declarator_suffix` 正确处理省略边界; 但**局部路径**
// `src/cpp/parser.rs::parse_init_declarator` 用的是一段**独立简化**的维度循环:
// `[` 之后**无条件** `self.parse_expr()` 再 `fold_int_const_expr` 要求正整数常量。
// 于是 `char e[] = "abc"` 在 `[` 后直接撞 `]` → parse_expr 失败 → 返回 Err →
// 整条 `parse_local_var_decl` 失败 → 语句降级 `OpaqueStmt`。
//
// 修法 (与全局路径同一真源, 最小 blast radius): `parse_init_declarator` 的数组
// 后缀改用通用 `parse_array_declarator_suffix(strict=true)` —— 它已识别省略边界
// (`deduce_outer`)、多维、并保留局部旧的「折不出正整数常量即报错」严格性 (依赖
// 边界/VLA 仍拒绝)。对 `deduce_outer` 的数组, 解析初值后按
// `deduce_array_bound_from_init` 推出边界 (字符串→字节数+1, 列表→元素个数, 推不出
// 记 0 作不完整数组), 插回最外层维度。与旧的定长局部数组一致地**不建模初值**
// (仅消费), 只补出数组层, 使名字在 sema 眼里是真正的数组、`e[i]` 可下标。
//
// 注: 局部数组的 **brace 初值在 native 后端仍未被物化** (读到初值是垃圾), 属
// 与 D22 正交的独立 codegen 缺口 **D23** (`lower_init_list` 只实现数组 temp+
// AddrOf, Decl 对聚合 var 误发指针 `Cast`-store)。本夹具因此刻意用 **`sizeof`
// (编译期由 deduced 边界决定) + 逐元素赋值 (绕过被丢弃的 brace 初值)** 验证
// RC1 的 parser 修复面 (数组边界/可下标性), 其输出与 g++ 逐行一致且不依赖 D23。
#include <cstdio>

int main() {
  // 1) unsized char 数组由字符串字面量推出边界: ".gch" = 4 字节 + '\0' = 5。
  char ext[] = ".gch";
  printf("sz_ext=%zu\n", sizeof(ext)); // 5

  // 2) unsized int 数组由初始化列表推出元素个数 (6), 边界即 6。
  int primes[] = {2, 3, 5, 7, 11, 13};
  size_t n = sizeof(primes) / sizeof(primes[0]);
  printf("n_primes=%zu\n", n); // 6

  // 3) 逐元素赋值 (不依赖被丢弃的 brace 初值) 再读回, 证明 `primes` 是真正
  //    可下标的数组: 0+1+4+9+16+25 = 55。
  for (size_t i = 0; i < n; ++i)
    primes[i] = (int)(i * i);
  long sum = 0;
  for (size_t i = 0; i < n; ++i)
    sum += primes[i];
  printf("sum=%ld\n", sum); // 55

  // 4) 指针数组 (`const char *name[] = {...}`, 复刻 makeucnid.cc 形状)。
  const char *names[] = {"a", "bb", "ccc"};
  printf("n_names=%zu\n", sizeof(names) / sizeof(names[0])); // 3

  // 5) 定长多维数组仍正常 (回归护栏: 修复前的维度循环路径)。
  int grid[2][3] = {{1, 2, 3}, {4, 5, 6}};
  printf("grid_elems=%zu\n", sizeof(grid) / sizeof(grid[0][0])); // 6

  return 0;
}
