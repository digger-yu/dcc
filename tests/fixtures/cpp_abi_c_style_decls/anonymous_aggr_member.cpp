// 缺陷 (libcpp probe top-1: `member 'out' not found`, 2/16 TU `directives traditional`):
//
// GCC libcpp `internal.h:592-599` 的 `struct cpp_reader` 里
//     struct {
//       unsigned char *base;
//       unsigned char *limit;
//       unsigned char *cur;
//       location_t first_line;
//     } out;
// —— 一个**匿名聚合体** (无 tag) 在类内**内联定义**，闭合 `}` 之后紧跟成员声明符
// `out;`。`directives.cc` / `traditional.cc` 经 `pfile->out.base` / `pfile->out.cur`
// / `pfile->out.limit` 大量使用它。
//
// 这是 D20 (具 tag 内联定义 `union Tag {..} val;`) 的**匿名兄弟形状**。词法层
// `parse_aggr_decl_impl` 对匿名 + 实例走 `(None, Some(inst))` 分支返回
// `CppDecl::AnonAggr { name: out, members }` (一体发射), 但 `src/cpp/sema.rs::
// build_class_member` **没有** `AnonAggr` 分支 —— 它被末尾那条 no-op catch-all
// (`| CppDecl::AnonAggr { .. } => Ok(())`) 静默吞掉, 于是嵌套类型与成员变量
// 两部分全部丢失 → `out` 成员从不存在 → `member 'out' not found`。
//
// 修法 (与顶层 `build_decl` 的 AnonAggr 分支同构, [dcl.type.anon]): 给
// `build_class_member` 补一条 `AnonAggr` 分支——合成一个唯一具名类
// (`__dcc_anon_aggr_<var>`) 并登记为**嵌套类** (标完整), 再登记一个类型为该
// 类的**成员变量** `out`。两条子声明都在本类的 class 作用域里走既有
// `build_class_member` 通道, 复用全部布局/发射机制。`build_class_members`
// 把 `AnonAggr` 归入**第 1 遍 (数据成员遍)** 而非第 3 遍, 使 `out` 按声明序
// 落在其字段布局位置 (第 3 遍跳过)。
//
// 本夹具覆盖已修形状 (类内匿名 struct + 尾随成员声明符，经 `x.out.field`
// 读写；含指针字段差值)，与 g++ 逐行一致。
#include <cstdio>

struct cpp_reader {
  int flags;
  // 匿名聚合体内联定义 + 尾随成员声明符 `out;` (D20 匿名兄弟形状)。
  struct {
    unsigned char *base;
    unsigned char *limit;
    unsigned char *cur;
    int first_line;
  } out;
  int tail;
};

// 匿名 **union** + 尾随声明符走同一条分支 (is_union 区分)。
struct punner {
  union {
    int i;
    char b[4];
  } payload;
};

int main() {
  cpp_reader r;
  unsigned char buf[8];
  r.out.base = buf;
  r.out.limit = buf + 8;
  r.out.cur = buf + 2;
  r.out.first_line = 7;
  r.flags = 1;
  r.tail = 9;
  printf("diff=%ld line=%d flags=%d tail=%d\n", (long)(r.out.cur - r.out.base),
         r.out.first_line, r.flags, r.tail); // 2 7 1 9

  punner p;
  // 只读写入过的同一个 union 成员 (跨成员 type-punning 读布局/字节序相关、
  // 非可移植, 不进交叉验证)。
  p.payload.i = 0x01020304;
  printf("i=%d\n", p.payload.i);
  return 0;
}
