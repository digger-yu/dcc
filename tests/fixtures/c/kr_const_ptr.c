/* D(cc1-configure) / §7.2: K&R 定义的参数类型表必须保留 `const` 所指.
 *
 * zlib 的 adler32.c / crc32.c 全是这一形:
 *   extern uLong adler32_z (uLong, const Bytef *, uLong);
 *   uLong adler32_z (adler, buf, len)
 *        uLong adler; const Bytef *buf; uLong len; { … }
 * 旧实现逐层剥指针时只取 `.base`, 把 `const Bytef` 的 const 丢了, 定义得到的
 * 函数类型与原型冲突 (E0007 conflicting types), zlib 全族编不过.
 *
 * 期望: 编译并运行成功, 退出码 0.
 */

typedef unsigned char Bytef;
typedef unsigned long uLong;

extern uLong adler32_z (uLong adler, const Bytef *buf, uLong len);

uLong
adler32_z (adler, buf, len)
     uLong adler;
     const Bytef *buf;
     uLong len;
{
  return adler + len + (buf ? buf[0] : 0);
}

int
main (void)
{
  return adler32_z (1, (const Bytef *) "A", 2) == 68 ? 0 : 1;
}
