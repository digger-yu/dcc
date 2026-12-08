/* E1212: 聚合与标量之间、不同 struct 之间的赋值 —— 修前 rc=0 落产物 */
struct A { int x; };
struct B { int y; };
int main(void)
{
    struct A a;
    struct B b;
    int i = a;
    a = b;
    return i;
}
