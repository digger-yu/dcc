// Regression: a loop-invariant value defined on two branches and copied into a
// temporary inside the loop must stay intact across iterations.  Folding the
// multi-def copy into the temporary's destination used to rewrite the loop
// temporary into the carried value, so the ALU consumer clobbered it after the
// first iteration.
__attribute__((noinline)) static unsigned long loop_copy(unsigned long x, int n) {
    unsigned long tab;
    if (n) {
        tab = x | 1ul;
    } else {
        tab = x | 2ul;
    }
    unsigned long out = 0;
    for (int i = 3; i >= 1; i--) {
        if ((tab & (1ul << i)) != 0) continue;
        out += (unsigned long)i;
    }
    return out;
}

int main(void) {
    if (loop_copy(0x10ul, 0) != 5) return 1;
    if (loop_copy(0x10ul, 1) != 6) return 2;
    return 0;
}
