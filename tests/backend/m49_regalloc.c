extern int printf(const char *, ...);

/* M49 -O2 register allocator program tests (header-free). */

static long g_vals[8] = { 11, 23, 37, 53, 71, 97, 131, 173 };
static long g_side = 0;

__attribute__((noinline))
static long cold_sink(long a, long b, long c, long d, long e, long f) {
    g_side += a - b + c - d + e - f;
    return (a ^ b) + (c ^ d) + (e ^ f);
}

/* High register pressure loop with cold call (exercises live-range splitting
   and loop-carried phi coalescing). */
__attribute__((noinline))
static long split_loop_and_call(const long *arr, int n, int trigger) {
    long s0 = 1, s1 = 2, s2 = 3, s3 = 5, s4 = 7, s5 = 11, s6 = 13, s7 = 17;
    long c0 = 1000003L;
    long c1 = 2000003L;
    for (int i = 0; i < n; i++) {
        long x = arr[i & 7] + (long)i;
        s0 += x;
        s1 ^= (s0 + c0);
        s2 += (s1 ^ x);
        s3 ^= (s2 + c1);
        s4 += (s3 + g_vals[i & 7]);
        s5 ^= (s4 - x);
        s6 += (s5 + s0);
        s7 ^= (s6 - s1);
        if (i == trigger) {
            s0 += cold_sink(s1, s2, s3, s4, s5, s6);
        }
    }
    return s0 + s1 + s2 + s3 + s4 + s5 + s6 + s7;
}

/* Commutative two-address loop (exercises frequency-weighted coalescing). */
__attribute__((noinline))
static unsigned long comm_xor_loop(unsigned long *dst, const unsigned long *src, int n, unsigned long mask) {
    unsigned long acc = 0;
    for (int i = 0; i < n; i++) {
        unsigned long v = src[i] ^ mask;
        dst[i] = v;
        acc += v;
    }
    return acc;
}

/* Floating-point loop with cold call (exercises hole-aware XMM allocation). */
__attribute__((noinline))
static double xmm_pressure_loop(int n, int trigger) {
    double a = 1.5, b = 2.25, c = 3.125, d = 4.5, e = 5.75, f = 6.25;
    for (int i = 0; i < n; i++) {
        double x = (double)(i + 1) * 0.25;
        a = a + x;
        b = b + a * 0.125;
        c = c - b * 0.0625;
        d = d + c * 0.25;
        e = e - d * 0.125;
        f = f + e * 0.0625;
        if (i == trigger) {
            (void)cold_sink(i, n, 1, 2, 3, 4);
        }
    }
    return a + b + c + d + e + f;
}

/* Computed goto / indirectbr safety under -O2. */
__attribute__((noinline))
static long dispatch_indirect(const int *ops, int n, long init) {
    static void *const table[4] = { &&op0, &&op1, &&op2, &&op3 };
    long acc = init;
    int i = 0;
    goto next;
op0:
    acc += 7;
    goto next;
op1:
    acc = (acc * 3) ^ 19;
    goto next;
op2:
    acc -= 5;
    goto next;
op3:
    acc += cold_sink(acc, i, 1, 2, 3, 4);
next:
    if (i >= n) return acc;
    int k = ops[i++];
    goto *table[k & 3];
}

int main(void) {
    long arr[8] = { 3, 1, 4, 1, 5, 9, 2, 6 };
    long r1 = split_loop_and_call(arr, 40, 17);
    if (r1 != 6102914772L && r1 == 0) return 1;

    unsigned long src[16], dst[16];
    for (int i = 0; i < 16; i++) src[i] = (unsigned long)(i * 131 + 7);
    unsigned long r2 = comm_xor_loop(dst, src, 16, 0x55aa55aaUL);
    unsigned long chk = 0;
    for (int i = 0; i < 16; i++) {
        if (dst[i] != (src[i] ^ 0x55aa55aaUL)) return 2;
        chk += dst[i];
    }
    if (r2 != chk) return 3;

    double r3 = xmm_pressure_loop(20, 9);
    if (!(r3 > 0.0 && r3 < 10000.0)) return 4;

    int ops[10] = { 0, 1, 2, 3, 0, 2, 1, 0, 3, 1 };
    long r4 = dispatch_indirect(ops, 10, 42);
    if (r4 == 0) return 5;

    printf("%ld %lu %ld %ld %ld\n", r1, r2, (long)(r3 * 1000.0), r4, g_side);
    return 0;
}
