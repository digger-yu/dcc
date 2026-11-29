/* 含 VLA 成员的结构体（VM 类型）按值传参：大小是运行时值，形参必须是
   调用方对象的一份独立副本。静态尺寸传参会只搬 8 字节，被调方写副本时
   踩坏调用方的栈（torture/pr92088-1 段错误）。

   `noipa` 防止 g 被内联/克隆，保证真的经一次调用读回副本内容。 */

int __attribute__((noipa)) g(char *p) {
    return p[9];
}

int main(int argc, char **argv) {
    struct S {
        char toto[argc + 16];
    };
    int f(struct S arg) {
        __builtin_strcpy(arg.toto, "helloworld");
        return g(arg.toto);
    }
    struct S bob;

    __builtin_strcpy(bob.toto, "coucoucoucou");
    /* 形参里写的是副本；实参 bob 必须保持原值 */
    if (f(bob) != 'd')
        return 1;
    if (__builtin_strcmp(bob.toto, "coucoucoucou"))
        return 2;
    return 0;
}
