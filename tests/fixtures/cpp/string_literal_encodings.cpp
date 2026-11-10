// D65/D66: 宽 / Unicode 字符串字面量与 char16_t / char32_t 关键字类型。
// 每一格用不同的退出码点名一条判据, 0 表示与 g++ 逐项一致。

int main() {
    // 1) 字符字面量的类型随前缀走 ([lex.ccon]): C++11 起裸 'a' 是 char。
    if (sizeof('a') != 1) return 1;
    if (sizeof(u8'a') != 1) return 2;
    if (sizeof(u'a') != 2) return 3;
    if (sizeof(U'a') != 4) return 4;
    if (sizeof(L'a') != 4) return 5;

    // 2) 宽 / Unicode 字面量的值按**码点**解码, 转义不再按字节折叠。
    if (u'\u00e9' != 0x00e9) return 6;
    if (U'\U0001F600' != 0x1F600) return 7;
    if ((unsigned long)L'\u00e9' != 0x00e9UL) return 8;
    if ('\x41' != 65 || '\101' != 65) return 9;

    // 3) 字符串字面量作为 sizeof 的操作数时不衰减 ([expr.sizeof]/1)。
    if (sizeof("ab") != 3) return 10;
    if (sizeof(u8"ab") != 3) return 11;
    if (sizeof(u"ab") != 6) return 12;
    if (sizeof(U"ab") != 12) return 13;
    if (sizeof(L"ab") != 12) return 14;
    if (sizeof(R"(ab)") != 3) return 15;

    // 4) \u 转义: 窄字面量落 UTF-8 字节, 宽字面量落一枚码点。
    if (sizeof("\u00e9") != 3) return 16;
    if (sizeof(L"\u00e9") != 8) return 17;
    if ((unsigned char)"\u00e9"[0] != 0xC3) return 18;
    if ((unsigned char)"\u00e9"[1] != 0xA9) return 19;
    if (L"\u00e9"[0] != 0x00e9) return 20;

    // 5) 空边界数组由字面量推导, 元素类型与宽度随编码。
    wchar_t w[] = L"ab";
    char16_t u16[] = u"ab";
    char32_t u32[] = U"ab";
    if (sizeof w != 12 || sizeof u16 != 6 || sizeof u32 != 12) return 21;
    if (w[0] != 'a' || w[2] != 0) return 22;
    if (u16[1] != 'b' || u16[2] != 0) return 23;
    if (u32[0] != 'a' || u32[2] != 0) return 24;

    // 6) 固定边界 + 字符串初值: 余下的元素补零。
    wchar_t wf[4] = L"xy";
    char16_t uf[4] = u"xy";
    char32_t uf32[4] = U"xy";
    if (wf[0] != 'x' || wf[1] != 'y' || wf[2] != 0 || wf[3] != 0) return 25;
    if (uf[0] != 'x' || uf[1] != 'y' || uf[2] != 0 || uf[3] != 0) return 26;
    if (uf32[0] != 'x' || uf32[1] != 'y' || uf32[2] != 0 || uf32[3] != 0) return 27;

    // 7) 相邻同前缀字面量拼接后再衰减成指针。
    const wchar_t *wp = L"a" L"b";
    const char16_t *up = u"a" u"b";
    const char32_t *up32 = U"a" U"b";
    if (wp[0] != 'a' || wp[1] != 'b' || wp[2] != 0) return 28;
    if (up[1] != 'b' || up[2] != 0) return 29;
    if (up32[1] != 'b' || up32[2] != 0) return 30;

    // 8) raw string: 内容逐字节原样, 自定义定界符内可出现落单 `)"`。
    const char *r = R"(a\nb)";
    if (r[0] != 'a' || r[1] != '\\' || r[2] != 'n' || r[3] != 'b' || r[4] != 0) return 31;
    const char *r2 = R"d(a)"b)d";
    if (r2[0] != 'a' || r2[1] != ')' || r2[2] != '"' || r2[3] != 'b' || r2[4] != 0) return 32;
    const wchar_t *wr = LR"(hi)";
    if (wr[0] != 'h' || wr[1] != 'i' || wr[2] != 0) return 33;

    // 9) char16_t / char32_t 是真关键字类型, 可取址写法与尺寸都对。
    char16_t c16 = u'A';
    char32_t c32 = U'B';
    if (c16 != 65 || c32 != 66) return 34;
    if (sizeof(char16_t) != 2 || sizeof(char32_t) != 4) return 35;
    char16_t *p16 = &c16;
    *p16 = u'Z';
    if (c16 != 90) return 36;

    // 10) 辅助平面字符在 char16_t 字符串里展开成代理对 ([lex.string])。
    if (sizeof(u"\U0001F600") != 6) return 37;
    const char16_t *smile = u"\U0001F600";
    if (smile[0] != 0xD83D || smile[1] != 0xDE00 || smile[2] != 0) return 38;

    // 11) 宽字符字面量作字符字面量可用, 值取最后一位 (GCC 口径, 有告警)。
    if (L'ab' != 'b') return 39;

    // 12) [lex.string]/13: 无前缀字面量被带前缀字面量吸收 —— 前缀在**前**
    //     (`L"a" "b"`) 与在**后** (`"a" L"b"`) 两个方向都成立, 中间夹多个
    //     无前缀字面量同样吸收。`u8` 在 C++17 是独立前缀, 只能与无前缀或
    //     同为 u8 的相邻 (与 L/u/U 混拼的拒绝见负向用例)。
    const wchar_t *mw = "a" L"b";
    const char16_t *mu = "a" u"b";
    const char32_t *mU = "a" U"b";
    const char *m8 = "a" u8"b";
    if (mw[0] != 'a' || mw[1] != 'b' || mw[2] != 0) return 40;
    if (mu[0] != 'a' || mu[1] != 'b' || mu[2] != 0) return 41;
    if (mU[0] != 'a' || mU[1] != 'b' || mU[2] != 0) return 42;
    if (m8[0] != 'a' || m8[1] != 'b' || m8[2] != 0) return 43;
    const wchar_t *mw2 = L"a" "b" "c";
    if (mw2[0] != 'a' || mw2[2] != 'c' || mw2[3] != 0) return 44;
    const char *m88 = u8"a" u8"b";
    if (m88[1] != 'b' || sizeof(u8"a" u8"b") != 3) return 45;

    // 13) u8 raw 字面量: 词法层与 u8 前缀同一 (U8StringLit), 内容逐字节原样。
    const char *u8r = u8R"(a\nb)";
    if (u8r[0] != 'a' || u8r[1] != '\\' || u8r[3] != 'b' || u8r[4] != 0) return 46;

    return 0;
}
