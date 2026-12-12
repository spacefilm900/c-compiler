/* M33: stores through an address used only by that store, at own -O1.
   Element sizes 1-72 (lea-split scales and 48, which takes imul) indexed
   with signed and unsigned 8-, 16-, 32- and 64-bit indices, negative ones
   included; stored values in a register, a small immediate, a 64-bit
   immediate, the index itself, a value that must come from the stack
   (many live values force spills), and a global array as the base (a
   RIP-relative symbol, which cannot take an index register). Each element
   is read back with a checksum. Header-free: printf only. */
int printf(const char *, ...);

#define ELEM(N) typedef struct { unsigned char b[N]; long pad; } E##N;
ELEM(1) ELEM(3) ELEM(5) ELEM(8) ELEM(9) ELEM(16) ELEM(24) ELEM(40) ELEM(64)

#define ARR(N) static E##N a##N[40];
ARR(1) ARR(3) ARR(5) ARR(8) ARR(9) ARR(16) ARR(24) ARR(40) ARR(64)

typedef struct { long k; int v; short s; char c; } TV;
static TV tv[64];
static long gl[64];
static short gs[64];
static unsigned char gc[64];

static unsigned long mix(unsigned long h, unsigned long x) {
    return (h ^ x) * 1099511628211ul;
}

/* One setter per size and index type: the address is used once, by the
   store right after it. */
#define SET(N, T) \
    __attribute__((noinline)) static void set##N##_##T(E##N *base, T i, unsigned char v) { \
        base[i].b[N - 1] = v; \
    } \
    __attribute__((noinline)) static void setp##N##_##T(E##N *base, T i, long v) { \
        base[i].pad = v; \
    }
#define SETS(N) SET(N, char) SET(N, short) SET(N, int) SET(N, long) \
    typedef unsigned int uint##N; SET(N, uint##N)
SETS(1) SETS(3) SETS(5) SETS(8) SETS(9) SETS(16) SETS(24) SETS(40) SETS(64)

/* Immediates, small and 64-bit, and the index as the stored value. */
__attribute__((noinline)) static void imm(TV *p, long i) {
    p[i].k = 0x123456789abcdefl;
    p[i].v = -7;
    p[i].s = 300;
    p[i].c = 'x';
}
__attribute__((noinline)) static void self_index(long *p, long i) { p[i] = i; }
__attribute__((noinline)) static void self_index32(int i) { gl[i] = i; gs[i] = (short)i; }
__attribute__((noinline)) static void wide_global(int i) { gl[i] = 0x7edcba9876543210l; }
__attribute__((noinline)) static void wide_global64(long i) { gl[i] = -0x7edcba9876543210l; }
__attribute__((noinline)) static void byte_global(unsigned char i, unsigned char v) { gc[i] = v; }

/* Many values live at once, so some stored values live in stack slots. */
__attribute__((noinline)) static void pressure(TV *p, long *q, int n) {
    long a = q[0], b = q[1], c = q[2], d = q[3], e = q[4], f = q[5], g = q[6];
    long h = q[7], k = q[8], l = q[9], m = q[10], o = q[11], r = q[12], s = q[13];
    for (int i = 0; i < n; i++) {
        p[i].k = a; p[i + 1].v = (int)b; p[i + 2].s = (short)c; p[i + 3].c = (char)d;
        gl[i] = e; gl[i + 1] = f; gs[i] = (short)g; gc[i] = (unsigned char)h;
        q[i + 14] = k + l + m + o + r + s;
        a += b; b += c; c += d; d += e; e += f; f += g; g += h; h += k;
        k += l; l += m; m += o; o += r; r += s; s += a;
    }
}

/* A store and a load of the same element, and 32-bit index arithmetic
   that wraps before the index is widened. */
__attribute__((noinline)) static long rmw(long *p, long i) {
    long x = p[i + 1];
    p[i + 1] = x + 1;
    return x;
}
__attribute__((noinline)) static void wrap32(TV *p, int i) {
    unsigned u = (unsigned)i + 4294967295u; /* i - 1 modulo 2^32 */
    p[(int)u].v = 99;
}

#define SUM(N) \
    for (int i = 0; i < 40; i++) { \
        for (int j = 0; j < N; j++) h = mix(h, a##N[i].b[j]); \
        h = mix(h, (unsigned long)a##N[i].pad); \
    }

int main(void) {
    unsigned long h = 1469598103934665603ul;
#define RUN(N) \
    set##N##_char(a##N + 20, (char)-3, 1); set##N##_short(a##N + 20, (short)7, 2); \
    set##N##_int(a##N + 20, -20, 3); set##N##_long(a##N, 39, 4); \
    set##N##_uint##N(a##N, 11u, 5); \
    setp##N##_char(a##N + 20, (char)-5, -1); setp##N##_int(a##N, 30, 0x1122334455l); \
    setp##N##_long(a##N + 39, -39, 77); setp##N##_uint##N(a##N, 12u, 8);
    RUN(1) RUN(3) RUN(5) RUN(8) RUN(9) RUN(16) RUN(24) RUN(40) RUN(64)
    SUM(1) SUM(3) SUM(5) SUM(8) SUM(9) SUM(16) SUM(24) SUM(40) SUM(64)
    for (long i = 0; i < 8; i++) imm(tv, i);
    for (long i = 0; i < 64; i++) self_index(gl, i);
    for (int i = 0; i < 64; i++) self_index32(i);
    wide_global(5); wide_global64(6);
    for (int i = 0; i < 64; i++) byte_global((unsigned char)i, (unsigned char)(i * 7));
    long q[64];
    for (int i = 0; i < 64; i++) q[i] = i * 3 + 1;
    pressure(tv + 8, q, 20);
    for (int i = 0; i < 64; i++) h = mix(h, (unsigned long)q[i]);
    for (int i = 0; i < 10; i++) h = mix(h, (unsigned long)rmw(gl, i));
    wrap32(tv + 40, 3);
    for (int i = 0; i < 64; i++) {
        h = mix(h, (unsigned long)tv[i].k); h = mix(h, (unsigned long)tv[i].v);
        h = mix(h, (unsigned long)tv[i].s); h = mix(h, (unsigned long)tv[i].c);
        h = mix(h, (unsigned long)gl[i]); h = mix(h, (unsigned long)gs[i]);
        h = mix(h, gc[i]);
    }
    printf("%lu\n", h);
    return 0;
}
