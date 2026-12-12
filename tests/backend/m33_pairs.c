/* M33: small structs returned in two registers (two integers, integer and
   double, narrow fields, a pointer and a long) and read back field by
   field, at own -O1, where each field goes straight to its frame slot.
   Header-free: printf only. */
int printf(const char *, ...);

typedef struct { long a; long b; } LL;
typedef struct { int a; double d; } ID;
typedef struct { char c; short s; int i; long l; } N;
typedef struct { const char *p; long n; } PL;
typedef struct { unsigned char a, b, c; } B3;

__attribute__((noinline)) static LL mk_ll(long x) { LL r = { x * 3, -x }; return r; }
__attribute__((noinline)) static ID mk_id(int x) { ID r = { x + 1, x * 0.5 }; return r; }
__attribute__((noinline)) static N mk_n(int x) { N r = { (char)x, (short)(x * 300), x * 70000, (long)x << 40 }; return r; }
__attribute__((noinline)) static PL mk_pl(const char *s, long n) { PL r = { s + n, n }; return r; }
__attribute__((noinline)) static B3 mk_b3(int x) { B3 r = { (unsigned char)x, (unsigned char)(x + 1), (unsigned char)(x * 5) }; return r; }

static unsigned long mix(unsigned long h, unsigned long x) {
    return (h ^ x) * 1099511628211ul;
}

int main(void) {
    unsigned long h = 1469598103934665603ul;
    static const char text[] = "abcdefghijklmnopqrstuvwxyz";
    for (int i = -40; i < 40; i++) {
        LL a = mk_ll(i);
        if (a.b == 3) h = mix(h, 1);
        h = mix(h, (unsigned long)(a.a + a.b));
        ID b = mk_id(i);
        h = mix(h, (unsigned long)b.a);
        h = mix(h, (unsigned long)(long)(b.d * 4));
        N c = mk_n(i);
        h = mix(h, (unsigned long)c.c); h = mix(h, (unsigned long)c.s);
        h = mix(h, (unsigned long)c.i); h = mix(h, (unsigned long)c.l);
        PL d = mk_pl(text, i < 0 ? -i % 26 : i % 26);
        h = mix(h, (unsigned long)*d.p); h = mix(h, (unsigned long)d.n);
        B3 e = mk_b3(i);
        h = mix(h, e.a); h = mix(h, e.b); h = mix(h, e.c);
    }
    printf("%lu\n", h);
    return 0;
}
