/* 循环内的短路条件不能把循环尾重复发射：path_stop 在回边上必须取更近的 join。 */
#include <stdio.h>

static int side(void) { return 0; }

static int tail_once(int *a, int n, int skip)
{
    int r = 0;
    for (int i = 0; i < n; i++) {
        int p3 = 0;
        if (a != 0 && side()) continue;
        if (i == skip) continue;
        p3 = (a != 0 && a[i] != 5) ? a[i] : 0;
        r += p3;
        r += 1;
    }
    return r;
}

int main(void)
{
    int a[4] = {1, 2, 3, 4};
    printf("loop_cond_cfg_tail_once: %d %d %d\n",
           tail_once(a, 4, -1), tail_once(a, 4, 2), tail_once(0, 4, -1));
    return 0;
}
