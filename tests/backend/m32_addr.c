/* M32: address arithmetic at own -O1. Element sizes that are not 1, 2,
   4 or 8 (3, 5, 6, 9, 10, 12, 16, 18, 20, 24, 36, 40, 72, and 48, which
   has no lea split) indexed with signed and unsigned 8-, 16-, 32- and
   64-bit indices, negative ones included; an index used once by the next
   load and an address used several times; 32-bit index arithmetic that
   wraps before it is widened; constant offsets near the 32-bit
   displacement limits (only compared, never dereferenced). Header-free:
   the result is a checksum printed with printf. */
int printf(const char *, ...);

#define ELEM(N) typedef struct { unsigned char b[N]; } E##N;
ELEM(3) ELEM(5) ELEM(6) ELEM(9) ELEM(10) ELEM(12) ELEM(16) ELEM(18)
ELEM(20) ELEM(24) ELEM(36) ELEM(40) ELEM(48) ELEM(72)

#define ARR(N) static E##N a##N[40];
ARR(3) ARR(5) ARR(6) ARR(9) ARR(10) ARR(12) ARR(16) ARR(18)
ARR(20) ARR(24) ARR(36) ARR(40) ARR(48) ARR(72)

typedef struct { long k; long v; } TV;
static TV stack[64];

static unsigned long mix(unsigned long h, unsigned long x) {
    return (h ^ x) * 1099511628211ul;
}

/* One getter per size and index type: the address is used once, by the
   next load (the folded form). */
#define GET(N, T) \
    __attribute__((noinline)) static unsigned get##N##_##T(E##N *base, T i) { \
        return base[i].b[N - 1]; \
    }
#define GETS(N) GET(N, char) GET(N, short) GET(N, int) GET(N, long) \
    typedef unsigned int uint##N; GET(N, uint##N)
GETS(3) GETS(5) GETS(6) GETS(9) GETS(10) GETS(12) GETS(16) GETS(18)
GETS(20) GETS(24) GETS(36) GETS(40) GETS(48) GETS(72)

/* The address is used several times: a lea, then loads and a store. */
__attribute__((noinline)) static long multi(TV *base, long i, long j) {
    TV *p = &base[i];
    long s = p->k + p->v;
    p->v = s + j;
    return s * 3 + base[j].k + p->k;
}

/* 32-bit index arithmetic wraps before it is widened. */
__attribute__((noinline)) static unsigned wrap(E16 *base, unsigned i) {
    return base[i + 1u].b[0];
}
__attribute__((noinline)) static unsigned wrap_s(E12 *base, int i, int k) {
    return base[i - k].b[11];
}

/* Address arithmetic near the 32-bit displacement limits, done on the
   integer value of the pointer so no out-of-bounds pointer is formed
   (C11 6.5.6p8). */
__attribute__((noinline)) static long disp(char *p, long scale) {
    unsigned long u = (unsigned long)p;
    long r = 0;
    r += (long)((u + 2147483647ul) - u);
    r += (long)(u - (u - 2147483648ul));
    r += (long)((u + 2147483648ul) - u);
    r += (p + 16 * scale) - p;
    return r;
}

/* Folded loads at large but valid displacements: a 16-byte element
   indexed from a base, plus a constant offset into a 256 KiB object. */
static unsigned char big[262144];
__attribute__((noinline)) static unsigned far16(const E16 *base, long i) {
    return ((const unsigned char *)(base + i))[200000];
}
__attribute__((noinline)) static unsigned far_neg(const unsigned char *end, long i) {
    return end[i * 4 - 131072];
}

int main(void) {
    unsigned long h = 1469598103934665603ul;
#define FILL(N) for (int i = 0; i < 40; i++) for (int k = 0; k < N; k++) \
        a##N[i].b[k] = (unsigned char)(i * 7 + k * 13 + N);
    FILL(3) FILL(5) FILL(6) FILL(9) FILL(10) FILL(12) FILL(16) FILL(18)
    FILL(20) FILL(24) FILL(36) FILL(40) FILL(48) FILL(72)
#define USE(N) for (int i = 0; i < 20; i++) { \
        E##N *mid = &a##N[20]; \
        h = mix(h, get##N##_char(mid, (char)(i - 10))); \
        h = mix(h, get##N##_short(mid, (short)(9 - i))); \
        h = mix(h, get##N##_int(mid, i - 20)); \
        h = mix(h, get##N##_long(mid, 19 - i)); \
        h = mix(h, get##N##_uint##N(a##N, (unsigned)(i * 2))); }
    USE(3) USE(5) USE(6) USE(9) USE(10) USE(12) USE(16) USE(18)
    USE(20) USE(24) USE(36) USE(40) USE(48) USE(72)
    for (int i = 0; i < 64; i++) { stack[i].k = i * 5 - 7; stack[i].v = 100 - i; }
    for (long i = 0; i < 32; i++) h = mix(h, (unsigned long)multi(stack, i, 63 - i));
    h = mix(h, wrap((E16 *)a16 + 1, 0xffffffffu));
    h = mix(h, wrap_s(a12 + 30, 5, 9));
    h = mix(h, (unsigned long)disp((char *)a3, 3));
    for (int i = 0; i < 262144; i++) big[i] = (unsigned char)(i * 31 + (i >> 9));
    for (long i = 0; i < 64; i++) {
        h = mix(h, far16((const E16 *)big, i * 3));
        h = mix(h, far_neg(big + 262144, -i));
    }
    printf("%lx\n", h);
    return (int)(h & 63);
}
