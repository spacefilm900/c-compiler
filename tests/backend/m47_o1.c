/* M47: -O1 register-allocation regression test (header-free, strict C11).
 * Exercises:
 * 1. Explicit call-boundary / hot-stretch live-range splitting around calls.
 * 2. 16-byte struct copy / insertvalue-extractvalue round-trips.
 * 3. Multi-preheader loop splitting and switch dispatch loop.
 * 4. Width-conversion chains (unsigned char / unsigned short -> int / long).
 */

int printf(const char *fmt, ...);

static long sink = 0;

static long helper_call(long x) {
    sink += x & 7;
    return (x * 3) ^ (x >> 2);
}

/* Item 1: spilled values across calls used repeatedly in a call-free stretch. */
static long test_call_split(long a, long b, long c, long d, long e, long f, long g) {
    long v0 = a + 1;
    long v1 = b + 2;
    long v2 = c + 3;
    long v3 = d + 4;
    long v4 = e + 5;
    long v5 = f + 6;
    long v6 = g + 7;
    long r = helper_call(v0);
    r += helper_call(r + v1);
    r += helper_call(r + v2);
    r += helper_call(r + v3);
    r += helper_call(r + v4);
    /* Hot stretch using v0..v6 with no calls. */
    long acc = r;
    for (int i = 0; i < 4; i++) {
        acc += (v0 ^ v1) + (v2 ^ v3) + (v4 ^ v5) + v6;
        acc ^= (v6 * 5) + v6 - (v6 >> 1);
    }
    return acc + v6 + v5 + v4 + v3 + v2 + v1 + v0;
}

/* Item 2: 16-byte struct construction, copy, and field extraction. */
typedef struct {
    long lo;
    long hi;
} Pair16;

static Pair16 make_pair(long a, long b) {
    Pair16 p;
    p.lo = a;
    p.hi = b;
    return p;
}

static long test_struct16(long n) {
    Pair16 buf[4];
    long sum = 0;
    for (long i = 0; i < n; i++) {
        Pair16 p = make_pair(i * 7 + 1, (i & 3) + 10);
        buf[i & 3] = p;
        Pair16 q = buf[i & 3];
        sum += q.lo * 3 + q.hi;
    }
    return sum;
}

/* Item 3: multi-preheader loop + switch dispatch loop. */
static long test_dispatch_and_multi_pre(const unsigned char *ops, int n, int mode, long inv) {
    long acc = 0;
    int pc = 0;
    if (mode) {
        acc = 11;
        goto loop;
    } else {
        acc = 29;
        goto loop;
    }
loop:
    if (pc >= n)
        return acc;
    switch (ops[pc++] & 3) {
    case 0:
        acc += inv + 1;
        goto loop;
    case 1:
        acc ^= inv + 3;
        goto loop;
    case 2:
        acc += (inv * 2) - 5;
        goto loop;
    default:
        acc = (acc >> 1) + inv;
        goto loop;
    }
}

/* Item 4: width-conversion chains (u8 / u16 -> u32 -> u64). */
static unsigned long test_width_chains(const unsigned char *b, const unsigned short *w, int n) {
    unsigned long acc = 0;
    for (int i = 0; i < n; i++) {
        unsigned char c = b[i];
        unsigned int ci = (unsigned int)c;
        unsigned long cl = (unsigned long)ci;
        unsigned short s = w[i];
        unsigned int si = (unsigned int)s;
        unsigned long sl = (unsigned long)si;
        acc += cl * 13 + sl;
    }
    return acc;
}

int main(void) {
    long r1 = test_call_split(3, 5, 7, 11, 13, 17, 19);
    long r2 = test_struct16(32);
    unsigned char ops[16] = { 0, 1, 2, 3, 2, 0, 3, 1, 0, 2, 1, 3, 3, 2, 1, 0 };
    long r3 = test_dispatch_and_multi_pre(ops, 16, 0, 41)
            + test_dispatch_and_multi_pre(ops, 16, 1, 41);
    unsigned char bs[8] = { 0, 1, 127, 128, 200, 250, 254, 255 };
    unsigned short ws[8] = { 0, 1, 255, 256, 32767, 32768, 65000, 65535 };
    unsigned long r4 = test_width_chains(bs, ws, 8);
    printf("%ld %ld %ld %lu %ld\n", r1, r2, r3, r4, sink);
    return 0;
}
