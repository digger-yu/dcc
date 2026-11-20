/*
 * -fsanitize=shift 的守卫式插桩夹具。
 *
 * 每个表达式都是「左操作数运行期值 + 右操作数运行期值」：
 *   - 合法移位路径必须走到真正的 shl/sar；
 *   - 越界路径只在 `rhs < 0 || rhs >= bitwidth(lhs)` 为真时才调用
 *     __ubsan_handle_shift_out_of_bounds，且第一个实参是真实元数据对象
 *     （不是常量 0）。
 */
unsigned int ubsan_shift_runtime(unsigned int x, unsigned int n)
{
	return x << n;
}

int ubsan_shift_signed(int x, int n)
{
	return x >> n;
}

/* 右操作数是常量且在位宽内：合法移位，产物中不应出现 handler 调用。 */
unsigned int ubsan_shift_valid(unsigned int x)
{
	return x << 3;
}
