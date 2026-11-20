/* __builtin_object_size FORTIFY 模式：数组/结构体成员
 * （与 gcc 13 -O2 实测一致：数组 mode 1 是整数组；结构体成员 mode 0 是整个结构体） */
struct pkt {
	char data[8];
	int len;
};

int main(void) {
	struct pkt p;
	char buf[16];
	if (__builtin_object_size(buf, 1) != 16) {
		return 1;
	}
	if (__builtin_object_size(buf, 0) != 16) {
		return 2;
	}
	if (__builtin_object_size(p.data, 0) != 12) {
		return 3;
	}
	if (__builtin_object_size(p.data, 1) != 8) {
		return 5;
	}
	if (__builtin_object_size(&p.len, 0) != 4) {
		return 4;
	}
	return 0;
}
