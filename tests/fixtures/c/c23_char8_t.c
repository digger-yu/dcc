/* Test: C23 char8_t type
 *
 * 🟢 `D800` 回归绿件：这两枚断言原先因断言被降级成警告而「绿」得毫无意义，🟢 `D788` 拆降级后
 * 它们变成明拒（本站折出 4），于是摘进 `c_xfail/` 并立账。本站修好读表那一格之后回归。
 * 修前的实测（`.work_tmp/st_d800/pre_v1.log`）：`sizeof(char8_t)`=4、`_Alignof(char8_t)`=4、
 * `sizeof(char8_t[4])`=16、`sizeof(struct S8)`=8、`offsetof(struct P8, b)`=4、位段那一枚 =4。
 * 座在 `src/parser.rs` 的 `resolve_base`（C23 关键字那一圈少一枚 `Char8` 臂 ⇒ 掉进 `=> Type::Int`），
 * **不是** `src/ir.rs:368` 的 `type_size_align`（那里委托 `Type::size()`，`src/ast.rs:1305`/`:1386` 一直写着 1）。
 * 另一面仍未修：gcc 15.3.0 四档都不认 `char8_t` 这一枚 C 拼法，本站四档一律收 ⇒ 🔴 `D811`（拼法该不该收，
 * 与「尺寸读哪张表」是两问，别并）。 */
char8_t c1 = 'A';

_Static_assert(sizeof(char8_t) == 1, "char8_t is 1 byte");
_Static_assert(_Alignof(char8_t) == 1, "char8_t align is 1");
_Static_assert(sizeof(char8_t[4]) == 4, "char8_t array strides by 1");
_Static_assert(sizeof(char8_t *) == 8, "pointer to char8_t is still an address");

struct S8 {
    char8_t a;
    char8_t b;
};

_Static_assert(sizeof(struct S8) == 2, "two char8_t members pack into 2 bytes");
_Static_assert(__builtin_offsetof(struct S8, b) == 1, "second char8_t member sits at 1");

struct Q8 {
    char8_t a;
    int b;
};

_Static_assert(__builtin_offsetof(struct Q8, b) == 4, "int after char8_t pads to 4");
_Static_assert(sizeof(struct Q8) == 8, "char8_t + padding + int");

struct B8 {
    char8_t f : 3;
    char8_t g : 3;
};

_Static_assert(sizeof(struct B8) == 1, "char8_t bit-fields share one 8-bit storage unit");

/* 邻居一格都不许跟着动（同一张表的其余臂）。 */
_Static_assert(sizeof(char) == 1, "char");
_Static_assert(sizeof(char16_t) == 2, "char16_t");
_Static_assert(sizeof(char32_t) == 4, "char32_t");
_Static_assert(sizeof(short) == 2, "short");
_Static_assert(sizeof(int) == 4, "int");

int main(void) {
    char8_t x = 'Z';
    return (int)x;
}
