/* 内核 `_DECLARE_STATIC_KEY_0` 那一形的最小式（`static_key_decl_compiles`）。
   `struct static_key_false` 在真内核里由 `linux/jump_label.h` 定义，这一枚对象才折得出大小 ——
   gcc 对没定义的 tag 声明对象交 `storage size of ‘init_on_alloc’ isn’t known`（`D692` 站实测），
   所以这里必须把定义写上，本件钉的是「那一形不许被拒」，不是「不完整类型可以收」。 */
struct static_key_false { int enabled; };

#define _DECLARE_STATIC_KEY_0(name) struct static_key_false name

_DECLARE_STATIC_KEY_0(init_on_alloc);

int main(void) { return 0; }
