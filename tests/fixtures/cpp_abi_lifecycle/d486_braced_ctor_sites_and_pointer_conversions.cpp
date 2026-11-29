// 缺陷 (D486 / D487 / D489 三站的**收的一侧**，逐行与 g++ 15.3 对照 stdout):
//
//   `D485` 把花括号交进构造实参那一圈之后，仍有两个位点进不到那一圈（都记在 `D486`）：
//     ```
//     G gh ({});   命名作用域   g++=`222 333`  dcc=REJ `unsupported opaque declaration`
//     new G {{}};  表达式       g++=`222 333`  dcc=REJ `no matching function for call to 'G::G()'`
//     ```
//   两根不同：① 圆括号那一形在 **parser** 的「声明 vs 定义」扫描里没把 `InitList` 实参
//   认成实参，整条声明降级成 opaque；② `new G {{}}` 被省略展开多吃一层括号 ⇒ 发出零元调用。
//   两条都在 parser 收口（判据仍是 `D481` 那一份 `brace_temporary`，没有在新位点重写形状识别）。
//
//   `D487` 的 `nullptr` 身份：从前 parser 直接折成 `IntLit(0)`，类型层没有 `nullptr_t`，
//   于是 `int v = nullptr;` 这类形**看起来**走对了（恰好落在 `D471` 的空指针常量豁免上），
//   而「指针目的」那一半（`int *ip = nullptr;`）与本夹具里命名作用域的 `{ nullptr }` 初值
//   都是**没问过判据**的巧合。补身份之后三问各有归属：指针目的收（[conv.ptr]/1）、
//   整型/浮点/`bool` 目的拒、`std::nullptr_t` 形参那一格轮到自己的身份。
//
//   `D489` 的显式宽度轴：`reinterpret_cast`/C 风格那一挡要求目的整型**装得下指针的全部位**
//   ([expr.reinterpret.cast]/4)，`long` 收而 `int` 拒。这一格与隐式圈的 `D478` **口径不同**
//   （隐式一律不存在指针→整型的标准转换），所以是显式圈的第二份判据，不是把隐式那份搬过去。
//   `(char *) v`（`void*` → `char*`）也在显式圈里收 —— 那是 `D488` 的「不同所指互转」在
//   **隐式**圈不许、在**显式**圈合法的对照格。
//
//   本夹具只钉**收的一侧**的取值；拒的一侧（`int v = nullptr` / `bool b = nullptr` /
//   `char *p = (void *) 0` / `int x = (int) p`）由 `cpp_lang.rs` 里与 g++ 同侧的矩阵钉，
//   两边合起来才是这三条的牙。

#include <cstdio>

struct H { int a, b; H () : a (222), b (333) {} };
struct G { G (H h) { printf ("G %d %d\n", h.a, h.b); } };

// `D486` ①：命名作用域的圆括号那一形 —— 静态初始化就要把 `H` 造出来并交进 `G`。
G gh ({});
// 反证：同一问从前写成花括号就好，本站不许把它换红。
G gh2 {{}};

int main () {
    // `D486` ②：`new` 那一格的两形（单括号从前已修，双括号是本站补的那一根）。
    G *p1 = new G ({});
    G *p2 = new G {{}};
    (void) p1;
    (void) p2;
    // `D487`：指针目的收 `nullptr`（[conv.ptr]/1），不是靠「折成 0」的巧合。
    int *ip = nullptr;
    printf ("nullptr %d\n", ip == 0);
    // `D489`：`long` 与指针同宽 ⇒ 显式收；值只钉「非空」，不钉地址本身。
    const char *s = "abc";
    long w = (long) s;
    printf ("width %d\n", w != 0);
    // `D488` 的对照格：`void*` → `char*` 在**显式**圈合法。
    void *v = 0;
    char *cp = (char *) v;
    printf ("explicit %d\n", cp == 0);
    return 0;
}
