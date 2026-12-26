/* M58 -O2 regression & codegen test: use_def_slots_o2 and spec_licm_o2.
 * Header-free by project convention.
 */
int printf(const char *, ...);

struct Rec24 {
    long a;
    long b;
    long c;
};

__attribute__((noinline))
long guarded_stride24(const struct Rec24 *arr, int row, long a, long b, long n, int flag) {
    if (n <= 0) return 0;
    long sum = 0;
    long i = 0;
    do {
        if (flag) {
            long prod = a * b;
            sum += arr[row].a + arr[row].c + prod + i;
        }
        i++;
    } while (i < n);
    return sum;
}

__attribute__((noinline))
long dying_operand_chains(const unsigned int *p, long x, long y, long z, int cond) {
    const unsigned int *q = p + 3;
    unsigned long v0 = (unsigned long)(*q);
    unsigned long v1 = (unsigned long)(*(q + 1));
    long d = x - (long)v0;
    long s = cond ? (d + y) : (z - (long)v1);
    long t = (long)(int)(s ^ (x * 5));
    return t + (long)(unsigned short)d;
}

__attribute__((noinline))
long loop_backedge_coalesce(const long *buf, long n, long acc) {
    const long *cur = buf;
    for (long i = 0; i < n; i++) {
        long v = *cur;
        cur = cur + 1;
        acc = (acc * 3 + v) ^ (acc >> 2);
    }
    return acc;
}

int main(void) {
    struct Rec24 recs[4] = {
        { 10, 20, 30 },
        { 100, 200, 300 },
        { 1000, 2000, 3000 },
        { -5, -10, -15 },
    };

    long r1 = guarded_stride24(recs, 2, 7, 11, 5, 1);
    long r2 = guarded_stride24(recs, 3, 123456789L, 987654321L, 5, 0);
    long r3 = guarded_stride24(recs, 1, 9, 8, 0, 1);

    unsigned int uarr[6] = { 1, 2, 3, 40, 55, 60 };
    long d1 = dying_operand_chains(uarr, 100, 25, 90, 1);
    long d2 = dying_operand_chains(uarr, 100, 25, 90, 0);

    long larr[5] = { 3, 7, 11, 13, 17 };
    long c1 = loop_backedge_coalesce(larr, 5, 1);

    printf("r=%ld,%ld,%ld d=%ld,%ld c=%ld\n", r1, r2, r3, d1, d2, c1);
    if (r1 != 20395 || r2 != 0 || r3 != 0 || d1 != 493 || d2 != 531) return 1;
    return 0;
}
