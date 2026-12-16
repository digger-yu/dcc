/* Regression for rhs-in-rcx comparison hand-off losing last_cmp across pop.
 * The nested ternary is evaluated while the left operand is parked in a frame
 * slot and the comparison result is consumed by an outer conditional. */
#include <stdio.h>

int main(void) {
    int k = 3, bBulk = 0, leafData = 0;
    int szNew[5] = {959, 961, 411, 0, 0};
    int cntNew[5] = {7, 15, 19, 0, 0};
    int szCell[32];
    for (int i = 0; i < 32; i++) szCell[i] = 135;
    for (int i = k - 1; i > 0; i--) {
        int szRight = szNew[i];
        int szLeft = szNew[i - 1];
        int r = cntNew[i - 1] - 1;
        int d = r + 1 - leafData;
        do {
            int szR = szCell[r];
            int szD = szCell[d];
            if (szRight != 0
                && (bBulk || szRight + szD + 2 >
                                 szLeft - (szR + (i == k - 1 ? 0 : 2)))) {
                break;
            }
            szRight += szD + 2;
            szLeft -= szR + 2;
            cntNew[i - 1] = r;
            r--;
            d--;
        } while (r >= 0);
        szNew[i] = szRight;
        szNew[i - 1] = szLeft;
    }
    printf("conditional_rhs_rcx_flags: %d %d %d %d %d %d\n",
           szNew[0], szNew[1], szNew[2], cntNew[0], cntNew[1], cntNew[2]);
    return 0;
}
