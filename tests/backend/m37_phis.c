/* M37: phis whose incoming values are live together, so each phi can
   share a register with only one of them (Lua's str_find_aux/match
   shape: a pointer that either advances or is reset to the subject's
   end). At own -O1 the phi follows its most frequent edge and the
   copies go on the rare ones; the choice never changes the result.
   Header-free: printf only. */
int printf(const char *, ...);

#define unlikely(x) __builtin_expect(!!(x), 0)

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

/* The matched end: p advances while it matches; at the end of the
   subject it becomes e (a value live alongside p). */
__attribute__((noinline)) static const char *span(const char *s, const char *e, char c) {
    const char *p = s;
    while (p < e && *p == c)
        p++;
    const char *r = p == e ? e : p;
    return r;
}

/* Two values live together; the hint makes the second incoming edge the
   frequent one, then the first. */
__attribute__((noinline)) static unsigned long pick(unsigned long a, unsigned long b, int rare) {
    unsigned long x = a * 3u + 1u, y = b * 5u + 2u;
    unsigned long p;
    if (unlikely(rare))
        p = x;
    else
        p = y;
    return p ^ (x + y);
}

__attribute__((noinline)) static unsigned long pick2(unsigned long a, unsigned long b, int common) {
    unsigned long x = a * 7u + 3u, y = b * 11u + 4u;
    unsigned long p;
    if (__builtin_expect(common, 1))
        p = x;
    else
        p = y;
    return p ^ (x - y);
}

/* A loop whose phi has a hot back edge and a rare reset edge. */
__attribute__((noinline)) static unsigned walk(const unsigned char *v, int n, unsigned seed) {
    unsigned st = seed, alt = seed ^ 0x9e37u;
    for (int i = 0; i < n; i++) {
        unsigned c = v[i];
        if (unlikely(c == 0u)) {
            st = alt;
            alt = alt * 33u + 1u;
            continue;
        }
        st = st * 31u + c;
        alt ^= c;
    }
    return st ^ alt;
}

int main(void) {
    static const char text[] = "aaaabaaaaaaaaaaaaaaaaaaaaa";
    const char *e = text + sizeof text - 1;
    for (int i = 0; i < (int)(sizeof text - 1); i++) {
        mix((unsigned long)(span(text + i, e, 'a') - text));
        mix((unsigned long)(span(text + i, e, 'b') - text));
    }
    for (unsigned long k = 0; k < 64; k++) {
        mix(pick(k, k + 9u, (int)(k % 13u == 0u)));
        mix(pick2(k ^ 5u, k, (int)(k % 17u != 0u)));
    }
    unsigned char buf[200];
    for (int i = 0; i < 200; i++)
        buf[i] = (unsigned char)((i * 37) % 23 == 0 ? 0 : i * 7 + 1);
    mix(walk(buf, 200, 17u));
    mix(walk(buf + 3, 150, 2u));
    printf("%lu\n", h);
    return 0;
}
