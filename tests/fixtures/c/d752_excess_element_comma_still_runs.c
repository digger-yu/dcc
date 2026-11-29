#include <stdio.h>
int arr[2] = { 1, 2, (3, 4) };
struct S { int a; } s = { 1, (2, 3) };
int b[2][1] = { {1}, {2, (3, 4)} };
int plain[3] = { 1, 2, 3 };
char msg[4] = { 'a', 'b', 0, 0 };
enum { E = 3 };
int with_enum[2] = { E, 1 + 2 };
int main(void) {
    printf("%d %d %d\n", arr[0], arr[1], plain[2]);
    printf("%d %d %d %d\n", s.a, b[0][0], b[1][0], with_enum[1]);
    printf("%s\n", msg);
    printf("sum %d\n", arr[0] + plain[2] + with_enum[0]);
    return 0;
}
