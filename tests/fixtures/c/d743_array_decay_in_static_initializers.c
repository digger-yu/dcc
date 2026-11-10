// D743 收本：一枚**类型仍然是数组**的表达式出现在文件作用域初值里 ⇒ C 的 decay 就是
// 「取它自己的地址」。gcc 全收且跑值；本站旧形交 `E1006`（过拒把真程序判死）。
// 尺 = 跑值：地址折错不会响，只会指到别处（比过拒更坏），所以这一本必须实测跑值。
#include <stdio.h>

struct S { int a[2][2]; };

int arr[2][2] = {{1, 2}, {3, 4}};
int *p1 = arr[1];                  // 行 decay ⇒ &arr[1][0]
int *p2 = arr[0] + 1;              // decay 之后再做指针算术
int *tbl[2] = { arr[0], arr[1] };  // 列里两枚元素位各是一枚行
struct S s = { { {9, 8}, {7, 6} } };
int *p3 = s.a[1];                   // 成员链上的行 decay（`&s.a[1]` 那一路基址递归）
int arr3[2][2][2] = { { {1, 2}, {3, 4} }, { {5, 6}, {7, 8} } };
int *p4 = arr3[1][0];               // 三维：`arr3[1][0]` 自身类型仍是 int[2]
const int *cp = arr[1];             // 限定指向 const 的指针也吃这一枚地址

int main(void) {
    printf("p1 %d %d\n", p1[0], p1[1]);
    printf("p2 %d\n", p2[0]);
    printf("tbl %d %d %d %d\n", tbl[0][0], tbl[0][1], tbl[1][0], tbl[1][1]);
    printf("p3 %d %d\n", p3[0], p3[1]);
    printf("p4 %d %d\n", p4[0], p4[1]);
    printf("cp %d %d\n", cp[0], cp[1]);
    return 0;
}
