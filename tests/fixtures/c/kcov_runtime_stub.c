/* 用户态 KCOV 桩：dcc 只在链接阶段依赖宿主 sanitizer runtime，KCOV 没有
 * 用户态运行时，单独编译本文件（不带 -fsanitize-coverage）供测试链接。 */
void __sanitizer_cov_trace_pc(void)
{
}
