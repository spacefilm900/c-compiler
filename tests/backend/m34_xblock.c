/* M34: constant-offset addresses used in later blocks, at own -O1.
   Each field address below is computed in one block and read or written
   in later ones: on both arms of a branch, after a call, inside and after
   a loop (loop-carried bases), through a pointer that a phi selects, with
   the base itself redefined on some paths, with many values live at once
   (register pressure), with displacements near the end of a large
   struct (odd-sized 1/2/4/8-byte accesses), and with a base that a loop
   between the address and its later use reads (the copy is allowed) or
   does not read (the copy is refused). Header-free: printf only. */
int printf(const char *, ...);

typedef struct { long v; unsigned char tt; short s; int i; } TV;
typedef struct { long n; TV *a; } Tab;
typedef struct { char pad[100000]; unsigned char b; short h; int w; long q; } Big;

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

__attribute__((noinline)) static void touch(long x) { mix((unsigned long)x); }

__attribute__((noinline)) static long geti(Tab *t, long k, TV *d) {
    if ((unsigned long)(k - 1) < (unsigned long)t->n) {
        TV *s = &t->a[k - 1];
        if ((s->tt & 15) == 0) return 0;
        d->v = s->v;
        d->tt = s->tt;
        d->s = s->s;
        return 1;
    }
    return -1;
}

__attribute__((noinline)) static long arms(TV *p, int c) {
    long r = p->i;
    if (c & 1) {
        r += p->s;
        p->tt = (unsigned char)(p->tt + 1);
    } else if (c & 2) {
        touch(r);
        r -= p->s;
        p->i = (int)r;
    } else {
        r ^= p->v;
    }
    return r + p->tt;
}

__attribute__((noinline)) static long loopy(TV *p, int n) {
    long acc = p->s;
    for (int i = 0; i < n; i++) {
        acc += p[i].i;
        if (acc & 1) p[i].tt ^= 1;
    }
    return acc + p->s;
}

__attribute__((noinline)) static long sel(TV *a, TV *b, int c) {
    long x = a->i;
    TV *p = c ? a : b;
    if (c > 1) x += p->s;
    return x + p->i + a->s;
}

__attribute__((noinline)) static long redef(TV *p, int c) {
    long x = p->s;
    if (c) {
        p = p + 1;
        x += p->s;
    }
    return x + p->i;
}

__attribute__((noinline)) static long pressure(TV *p, long a, long b, long c, long d, long e, int k) {
    long f = a * 3, g = b * 5, m = c * 7, n = d * 11, o = e * 13, q = a ^ e;
    long r = p->v;
    if (k) {
        r += p->i + f + g + m + n + o + q;
        touch(r);
        r += p->s + f - g + m - n + o - q;
    }
    return r + p->tt + a + b + c + d + e + f + g + m + n + o + q;
}

/* The loop reads p, so p is live across it anyway; &p->i is copied after it. */
__attribute__((noinline)) static long inloop(TV *p, int n) {
    long acc = p->i;
    for (int k = 0; k < n; k++) acc += p->v + k;
    p->i = (int)acc;
    return acc + p->v + p->s;
}

/* The loop does not read p: the copy after it is refused. */
__attribute__((noinline)) static long idleloop(TV *p, long *a, int n) {
    long acc = p->i;
    for (int k = 0; k < n; k++) a[k] = acc + k;
    p->i = (int)(acc + n);
    return acc + p->v;
}

static Big big;
__attribute__((noinline)) static long bigoff(Big *p, int c) {
    long x = p->b;
    if (c) {
        p->h = (short)(p->h + 3);
        p->w += 5;
        p->q -= 7;
        x += p->h + p->w;
    }
    return x + p->q + p->b;
}

int main(void) {
    static TV a[16];
    for (int i = 0; i < 16; i++) {
        a[i].v = i * 7 - 3;
        a[i].tt = (unsigned char)(i * 5);
        a[i].s = (short)(i * 100 - 700);
        a[i].i = i * 1000 - 9;
    }
    Tab t = {16, a};
    TV d = {0, 0, 0, 0};
    for (long k = -2; k < 20; k++) {
        /* Sequenced: geti writes d, so its result is stored before d is read. */
        long r = geti(&t, k, &d);
        mix((unsigned long)r + (unsigned long)d.v + d.tt + (unsigned long)d.s);
    }
    for (int c = 0; c < 8; c++) mix((unsigned long)arms(&a[c], c));
    for (int n = 0; n < 16; n++) mix((unsigned long)loopy(a, n));
    for (int c = 0; c < 3; c++) mix((unsigned long)sel(&a[c], &a[c + 3], c));
    for (int c = 0; c < 2; c++) mix((unsigned long)redef(&a[c + 5], c));
    for (int k = 0; k < 2; k++) mix((unsigned long)pressure(&a[k + 2], 1, 2, 3, 4, 5, k));
    static long buf[16];
    for (int n = 0; n < 5; n++) mix((unsigned long)inloop(&a[n + 8], n));
    for (int n = 0; n < 5; n++) mix((unsigned long)idleloop(&a[n + 9], buf, n) + (unsigned long)buf[n]);
    big.b = 200; big.h = -5; big.w = 77; big.q = 1234567;
    for (int c = 0; c < 3; c++) mix((unsigned long)bigoff(&big, c));
    printf("%lu\n", h);
    return 0;
}
