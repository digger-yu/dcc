// 缺陷 (D200: 数组边界里的 `sizeof` 需要**布局**才知道值, 而常量折叠在布局之前):
//
// D197 把「显式边界折不出」从静默排小改成硬诊断之后, 两类**真实**写法立刻编不过:
//   1. `int fds[1024 / (8 * (int) sizeof (__fd_mask))]` —— glibc
//      `bits/types/struct_fd_set.h`, 经 `gcc/libcpp/system.h` 进入**每一个** GCC TU。
//      `__fd_mask` 是 typedef, parser 没有别名表, 它落进 `MangleType::Class(name)`,
//      而 `cpp_const_eval` 的 sizeof 表只认内建关键字 ⇒ 折不出;
//   2. `int code_names[ARRAY_SIZE (defs)]` (`gcc/gengenrtl.cc:40`) ——
//      `ARRAY_SIZE(a) = sizeof (a) / sizeof ((a)[0])`, 元素是**类**, 尺寸真源是
//      `ClassAbi::size`, 而布局要等 native 的 `build_class_abis`, **晚于**
//      `Sema::convert_type`。
// 另外 GNU 零长度数组扩展 (`unsigned char f_handle[0]`, `bits/fcntl-linux.h` 的
// `struct file_handle`) 也被 D197 那条「边界必须是正整数」顺手打死 —— 验收口径是
// 「与 g++ 逐条一致」, 所以按扩展接受。
//
// 修法 (一条事实一处真源, **没有第二张宽度表**):
//   - 别名穿透走 `Sema::resolve_type_symbol_by_name` (Class / TypeAlias / Enum 唯一真源);
//   - 数字走 `IrLowerer::size_of_cxx_type` / `offset_of_class_member` —— 运行期
//     `HirExprKind::SizeOf`、栈槽分配、`&o.f` 寻址用的是同一条算式;
//   - 类尺寸走 `Sema::layout_probe_map`: 按需调用 native **同一个** `build_class_abis`
//     的布局快照 (版本键 = 符号表长度; 完整类的布局只依赖它自己那棵已完整的子树);
//   - 形状闸门 `size_queryable_shape` 拒绝未定边界数组 (IR 降级会退化成指针 8 字节)、
//     函数类型、`Dependent`/`Alias`, 外加「`sizeof` 正在定义的包围类」—— 一律如实
//     折不出, 绝不猜。
// 下面每条观测量都是「折不出 ⇒ 编不过」的形态, 且都给出**对象尺寸**证据而不只是
// `sizeof` 数字: 边界错一个, 尾元素读写就落到对象外。

#include <cstdio>

// (1) typedef → 内建类型: glibc `__fd_mask` 的原形状。
typedef unsigned int fd_mask_t;
fd_mask_t fds[1024 / (8 * (int)sizeof(fd_mask_t))];

// (2)(3)(4) 元素是类的数组 + `ARRAY_SIZE` 宏: gengenrtl 的原形状。
struct Rec {
    const char* name;
    int format;
};
const Rec recs[] = {{"set", 1}, {"reg", 2}, {"mem", 3}};
#define ARRAY_SIZE(a) (sizeof(a) / sizeof((a)[0]))
int cnt[ARRAY_SIZE(recs)];
int per_elem[24 / sizeof(Rec)];
int via_subscript[24 / sizeof(recs[0])];
int via_parens[24 / sizeof((recs)[0])];

// (5) `__builtin_offsetof` 作边界 (同一个布局快照的另一条出路)。
int via_offset[16 / __builtin_offsetof(Rec, format)];

// (6) GNU 零长度数组: `struct file_handle` 的原形状。
struct FileHandle {
    unsigned int handle_bytes;
    int handle_type;
    unsigned char f_handle[0];
};
FileHandle fh;
int fh_probe[32 / sizeof(FileHandle)];

// (7) 成员里的 `sizeof(另一个完整类)`: 布局快照要在**类体处理中**就够得着别的类。
struct Holder {
    int n[sizeof(Rec) / 4];
    int m[ARRAY_SIZE(recs)];
};

int main() {
    printf("fds=%zu cnt=%zu per_elem=%zu via_subscript=%zu via_parens=%zu\n",
           sizeof(fds), sizeof(cnt), sizeof(per_elem), sizeof(via_subscript),
           sizeof(via_parens));
    printf("via_offset=%zu fh=%zu fh_probe=%zu\n",
           sizeof(via_offset), sizeof(FileHandle), sizeof(fh_probe));
    printf("holder=%zu\n", sizeof(Holder));
    // 尾元素读写 (**只用合法下标** —— 越界写是 UB, 两个编译器可以任意给出不同结果,
    // 那种差分没有意义): 边界算小就会落到对象外。
    cnt[ARRAY_SIZE(recs) - 1] = 41;
    via_offset[16 / __builtin_offsetof(Rec, format) - 1] = 43;
    fh_probe[32 / sizeof(FileHandle) - 1] = 44;
    per_elem[0] = 45;
    via_subscript[0] = 46;
    via_parens[0] = 47;
    printf("tail=%d %d %d head=%d %d %d\n",
           cnt[2], via_offset[1], fh_probe[3], per_elem[0], via_subscript[0], via_parens[0]);
    // 零长度数组不贡献尺寸, 也不改变前面的偏移。
    printf("fh_bytes=%u fh_type_off=%zu\n",
           fh.handle_bytes, (size_t)__builtin_offsetof(FileHandle, handle_type));
    return 0;
}
