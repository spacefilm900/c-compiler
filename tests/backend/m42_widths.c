/* M42: at own -O0 every temporary of 4 bytes or fewer is reloaded from
   its frame slot with a load of its own width (movzbl, movzwl, movl)
   instead of an 8-byte movq. The bits above a narrow value are then zero
   instead of whatever the slot held before, so this program checks every
   place a narrow value meets a wider one: sign and zero extension to 16,
   32 and 64 bits, array indexing with negative narrow indices, narrow
   arguments and results (signext and zeroext), variadic promotion,
   booleans in branches, arithmetic and selects, shifts by narrow
   counts, division and remainder, narrow values merged at a phi (loops
   and ?:), switch on a char, bit-fields, unions, float, double, long
   double and pointers. Values come through volatile reads so that no
   level can fold them away. Header-free: printf only. */
int printf(const char *, ...);

static unsigned long acc = 1469598103934665603ul;
static void mix(unsigned long long x) { acc = (acc ^ x) * 1099511628211ul; }

static volatile signed char vsc[4] = {-1, -128, 127, 5};
static volatile unsigned char vuc[4] = {255, 128, 0, 7};
static volatile short vss[4] = {-1, -32768, 32767, -300};
static volatile unsigned short vus[4] = {65535, 32768, 1, 4000};
static volatile int vsi[4] = {-1, -2147483647 - 1, 2147483647, -77};
static volatile unsigned vui[4] = {4294967295u, 2147483648u, 3u, 123456789u};
static volatile _Bool vb[2] = {1, 0};
static volatile float vf[3] = {-1.5f, 3.25f, 1e-3f};
static volatile double vd[3] = {-2.5, 1e100, 0.1};
static volatile long double vld[2] = {-3.75L, 1e300L};

static long table[600];

__attribute__((noinline)) static signed char ret_sc(int i) { return (signed char)(vsc[i & 3] - 1); }
__attribute__((noinline)) static unsigned char ret_uc(int i) { return (unsigned char)(vuc[i & 3] + 1); }
__attribute__((noinline)) static short ret_ss(int i) { return (short)(vss[i & 3] * 3); }
__attribute__((noinline)) static unsigned short ret_us(int i) { return (unsigned short)(vus[i & 3] << 1); }
__attribute__((noinline)) static _Bool ret_b(int i) { return vsi[i & 3] < 0; }
__attribute__((noinline)) static long take(signed char a, unsigned char b, short c, unsigned short d, _Bool e, int f, unsigned g) {
    return (long)a * 3 + (long)b * 5 + (long)c * 7 + (long)d * 11 + (long)e * 13 + (long)f * 17 + (long)g * 19;
}

static void extensions(void) {
    for (int i = 0; i < 4; i++) {
        signed char sc = vsc[i]; unsigned char uc = vuc[i];
        short ss = vss[i]; unsigned short us = vus[i];
        int si = vsi[i]; unsigned ui = vui[i];
        long l1 = sc, l2 = uc, l3 = ss, l4 = us, l5 = si, l6 = ui;
        unsigned long u1 = (unsigned long)sc, u3 = (unsigned long)ss, u5 = (unsigned long)si;
        short s1 = sc; unsigned short s2 = (unsigned short)sc; int i1 = ss; unsigned i2 = (unsigned)ss;
        mix(l1); mix(l2); mix(l3); mix(l4); mix(l5); mix(l6); mix(u1); mix(u3); mix(u5);
        mix((unsigned long long)(long long)s1); mix(s2); mix((unsigned long long)(long long)i1); mix(i2);
        printf("ext %d: %ld %ld %ld %ld %ld %ld %lu %lu %lu %d %u %d %u\n", i, l1, l2, l3, l4, l5, l6,
               u1, u3, u5, s1, s2, i1, i2);
        /* truncation back down, and wrap-around arithmetic at each width */
        signed char t1 = (signed char)((unsigned)si + 1u); short t2 = (short)(ui * 3u); unsigned char t3 = (unsigned char)(us + 200);
        printf("trunc %d: %d %d %d %d %u\n", i, t1, t2, t3, (signed char)(sc * sc), (unsigned short)((unsigned)us * us));
    }
}

static void indexing(void) {
    long *mid = table + 300;
    for (int i = 0; i < 600; i++) table[i] = i * 7 - 2100;
    for (int i = 0; i < 4; i++) {
        signed char sc = vsc[i]; short ss = (short)(vss[i] % 290); int si = vsi[i] % 299;
        unsigned char uc = vuc[i]; unsigned short us = (unsigned short)(vus[i] % 290);
        long a = mid[sc % 128 > 0 ? sc % 128 : -(sc % 128) - 1] + mid[-(sc & 127)];
        long b = mid[ss] + mid[si] + table[uc] + table[us];
        mix((unsigned long)a); mix((unsigned long)b);
        printf("index %d: %ld %ld %ld\n", i, a, b, (long)(&mid[sc] - &mid[ss]));
    }
}

static void args_and_results(void) {
    for (int i = 0; i < 8; i++) {
        signed char a = ret_sc(i); unsigned char b = ret_uc(i); short c = ret_ss(i);
        unsigned short d = ret_us(i); _Bool e = ret_b(i);
        long r = take(a, b, c, d, e, vsi[i & 3], vui[i & 3]);
        long r2 = take(ret_sc(i + 1), ret_uc(i + 2), ret_ss(i + 3), ret_us(i), ret_b(i + 1), -i, (unsigned)-i);
        mix((unsigned long)r); mix((unsigned long)r2);
        printf("call %d: %d %u %d %u %d %ld %ld\n", i, a, b, c, d, e, r, r2);
    }
}

static void booleans(void) {
    int n = 0;
    for (int i = 0; i < 4; i++) {
        _Bool p = vsi[i] < 0, q = vuc[i] > 100, r = vb[i & 1];
        _Bool s = p && !q, t = p ^ r, u = (vss[i] == -1) | (vus[i] == 1);
        int sel = p ? vsc[i] : vss[i];
        long wide = q ? (long)vsi[i] : (long)vui[i];
        if (s) n += 1;
        if (!t) n += 10;
        if (u && r) n += 100;
        n += p + q + r + s + t + u;
        mix((unsigned long)sel); mix((unsigned long)wide);
        printf("bool %d: %d %d %d %d %d %d %d %ld %d\n", i, p, q, r, s, t, u, sel, wide, n);
    }
}

static void arithmetic(void) {
    for (int i = 0; i < 4; i++) {
        signed char a = vsc[i]; unsigned char b = vuc[i]; short c = vss[i]; unsigned short d = vus[i];
        int e = vsi[i]; unsigned f = vui[i];
        int sh = vuc[(i + 3) & 3] & 15;
        int x1 = a >> 1, x2 = b >> (sh & 7), x3 = c >> 3, x4 = d >> (sh & 15);
        int x5 = e >> (sh & 31); unsigned x6 = f >> (sh & 31);
        long x7 = (long)e * (1L << (sh & 31)), x8 = (long)a * (long)c, x9 = (long)f * (long)d;
        int q1 = c / (a | 1), r1 = c % (a | 1), q2 = (int)(d / (unsigned)(b | 1));
        int q3 = e / 7, r3 = e % -7; unsigned q4 = f / 10u, r4 = f % 10u;
        int cmp = (a < c) + 2 * (b < d) + 4 * (e < (int)f) + 8 * (a == -1) + 16 * (d > 40000);
        mix((unsigned long)x7); mix((unsigned long)x8); mix(x9);
        printf("arith %d: %d %d %d %d %d %u %ld %ld %lu %d %d %d %d %d %u %u %d\n", i, x1, x2, x3, x4, x5,
               x6, x7, x8, x9, q1, r1, q2, q3, r3, q4, r4, cmp);
    }
}

static void phis(void) {
    signed char c = 0; short s = 0; int n = 0; unsigned char u = 250; unsigned short w = 0;
    for (int i = 0; i < 300; i++) {
        c = (signed char)(c + vsc[i & 3]);
        s = (short)(s - vss[i & 3] + c);
        u = (unsigned char)(u + 3);
        w = (unsigned short)(w * 31 + u);
        n += c < 0 ? c : -s;
    }
    long m = (long)c + (long)s + (long)u + (long)w + n;
    mix((unsigned long)m);
    printf("phi: %d %d %u %u %d %ld\n", c, s, u, w, n, m);
}

static int classify(char ch) {
    switch (ch) {
    case -1: return 1;
    case 'a': return 2;
    case (char)200: return 3;
    case 0: return 4;
    default: return ch < 0 ? 5 : 6;
    }
}

struct bits { signed int a : 3; unsigned int b : 5; signed int c : 13; unsigned int d : 11; };
union pun { unsigned u; float f; unsigned char by[4]; short h[2]; };

static void misc(void) {
    int sum = 0;
    for (int i = 0; i < 4; i++) sum = sum * 10 + classify((char)vsc[i]) + classify((char)vuc[i]);
    struct bits bf = {(signed char)vsc[0], vuc[3], vss[3], vus[3]};
    bf.a += 2; bf.c -= 5000; bf.b ^= 31;
    long bl = (long)bf.a + (long)bf.b + (long)bf.c + (long)bf.d;
    union pun p; p.f = vf[0];
    long ul = (long)p.h[1] + (long)(signed char)p.by[3] + (long)p.by[0];
    mix((unsigned long)bl); mix((unsigned long)ul);
    printf("misc: %d %d %u %d %u %ld %ld %08x\n", sum, bf.a, bf.b, bf.c, bf.d, bl, ul, p.u);
}

static void floats(void) {
    float f = vf[0], g = vf[1], h = vf[2];
    double d = vd[0], e = vd[1], k = vd[2];
    long double x = vld[0], y = vld[1];
    float fs = f * g + h; double ds = d * k + (double)f; long double xs = x * (long double)d + (long double)g;
    int fi = (int)fs; long di = (long)ds; signed char fc = (signed char)f; unsigned short fu = (unsigned short)g;
    float back = (float)vsc[0] + (float)vuc[0] + (float)vss[1] + (float)vus[0];
    double back2 = (double)vsi[1] + (double)vui[0];
    _Bool fb = f < g, db = e > k, xb = x < y;
    mix((unsigned long)fi); mix((unsigned long)di); mix((unsigned long)fc); mix(fu);
    printf("float: %.6f %.6f %.6Lf %d %ld %d %u %.1f %.1f %d %d %d %.3g\n", fs, ds, xs, fi, di, fc, fu,
           back, back2, fb, db, xb, (double)y);
}

static void pointers(void) {
    long *p = &table[vuc[3]], *q = &table[vuc[3] + 50];
    char *cp = (char *)p;
    long diff = q - p; long bytes = (char *)q - cp;
    _Bool before = p < q;
    mix((unsigned long)diff); mix((unsigned long)bytes);
    printf("ptr: %ld %ld %d %ld\n", diff, bytes, before, *(p + (signed char)vsc[3]));
}

int main(void) {
    extensions();
    indexing();
    args_and_results();
    booleans();
    arithmetic();
    phis();
    misc();
    floats();
    pointers();
    printf("hash %016lx\n", acc);
    return (int)(acc & 0x3f);
}
