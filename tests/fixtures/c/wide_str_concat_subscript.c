/* 字符串字面量下标必须按**元素**跨度折常量。
 *
 * `L"a" "b"` 拼接后是宽字符串，`[1]` 是第二个 wchar_t（L'b'）。若按字节下标
 * 折叠，取到的是首个 wchar_t 的第 2 个字节（0），比较恒为真。
 * 回归自 gcc-torture execute/20010325-1.c。 */

int main(void) {
    if (L"a" "b"[1] != L'b')
        return 1;
    if (L"ab"[1] != L'b')
        return 2;
    if ((L"a" "b")[1] != 98)
        return 3;
    /* 窄字面量维持原口径（字节）。 */
    if ("ab"[1] != 'b')
        return 4;
    return 0;
}
