/* Header-free M51 jump-threading tests: small non-empty join blocks with phis,
 * correlated branch diamonds, and loop-header preservation. */

extern int printf(const char *fmt, ...);

static int thread_join(int flag, int x) {
    int mode;
    int acc;
    if (flag > 0) {
        mode = 1;
        acc = x + 5;
    } else {
        mode = 0;
        acc = x - 3;
    }
    /* Small non-phi body before the correlated branch on `mode`. */
    int t = (acc * 3) ^ 7;
    if (mode != 0) {
        return t + 100;
    }
    return t - 100;
}

static int correlated_branches(int x, int y) {
    int r = 0;
    if (x < 5) {
        r = y + 1;
    } else {
        r = y + 2;
    }
    int z = r * 2;
    if (x < 10) {
        return z + 11;
    }
    return z + 29;
}

/* Loop header must remain reducible and produce exact results. */
static int loop_with_branches(int n) {
    int sum = 0;
    int state = 0;
    for (int i = 0; i < n; i++) {
        if ((i & 3) == 0) {
            state = 1;
        } else {
            state = 0;
        }
        int step = i * 5 + 1;
        if (state != 0) {
            sum += step;
        } else {
            sum -= step / 2;
        }
    }
    return sum;
}

int main(void) {
    int s1 = 0, s2 = 0;
    for (int i = -10; i <= 20; i++) {
        s1 += thread_join(i, i * 2 + 1);
        s2 += correlated_branches(i, i + 7);
    }
    int s3 = loop_with_branches(50);
    printf("%d %d %d\n", s1, s2, s3);
    return 0;
}
