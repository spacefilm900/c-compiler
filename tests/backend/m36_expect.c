/* M36: branches hinted with __builtin_expect (as Lua's luai_likely and
   QuickJS's likely/unlikely macros write them), where the unlikely edge
   carries phi moves, at own -O1. The hints only change the block order
   and where edge moves go, never the result. Header-free: printf only. */
int printf(const char *, ...);

#define likely(x) __builtin_expect(((x) != 0), 1)
#define unlikely(x) __builtin_expect(!!(x), 0)

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

__attribute__((noinline)) static long sum(const long *v, int n, long bad) {
    long s = 0;
    for (int i = 0; i < n; i++) {
        long x = v[i];
        if (unlikely(x < 0)) {
            s = bad + x;
            continue;
        }
        s += x;
    }
    return s;
}

__attribute__((noinline)) static unsigned scan(const unsigned char *p, int n) {
    unsigned st = 0, run = 0;
    int i = 0;
    while (likely(i < n)) {
        unsigned c = p[i++];
        if (likely(c != 255u)) {
            st = st * 31u + c;
            run++;
        } else {
            run = st & 7u;
            st = run;
        }
    }
    return !__builtin_expect(n, 0) ? 7u : st ^ run;
}

int main(void) {
    long v[64];
    unsigned char b[200];
    for (int i = 0; i < 64; i++) v[i] = (i % 17 == 5) ? -i : i * 3;
    for (int i = 0; i < 200; i++) b[i] = (unsigned char)(i % 41 == 0 ? 255 : i * 7);
    for (int r = 0; r < 50; r++) {
        mix((unsigned long)sum(v, 64 - r % 9, r));
        mix(scan(b, 200 - r * 3));
        mix(scan(b, 0));
    }
    printf("%lu\n", h);
    return 0;
}
