/* Milestone M3: the callee half of a calling-convention test. Built by
   the own back end or by the system cc and linked with either build of
   m3_abi_use.c; every combination must print the same. */
#include <stdarg.h>
int printf(const char *format, ...);

struct small { char c[3]; };                 /* one INTEGER eightbyte (i24) */
struct pair { long a; int b; };              /* two eightbytes: %rax, %rdx */
struct odd { int a; short b; char c[3]; };   /* 9 bytes: i64 + i8 */
struct big { long v[5]; };                   /* MEMORY: byval and sret */
struct aligned { _Alignas(16) long a; long b; char c; };   /* MEMORY, 16-aligned */
struct empty_tail { long a; char b[6]; };    /* i64 + i48 */

long many(char a, short b, int c, long d, unsigned char e, unsigned short f,
          signed char g, short h, unsigned i, long j) {
    printf("many %d %d %d %ld %u %u %d %d %u %ld\n", a, b, c, d, e, f, g, h, i, j);
    return a + b + c + d + e + f + g + h + i + j;
}

struct small get_small(int k) {
    struct small s = { { (char)k, (char)(k + 1), (char)(k + 2) } };
    return s;
}

int take_small(struct small s, int x) { return s.c[0] * 100 + s.c[2] + x; }

struct pair get_pair(long a, int b) {
    struct pair p = { a * 2, b - 1 };
    return p;
}

long take_pair(int x, struct pair p, int y) { return p.a + p.b + x * y; }

struct odd get_odd(void) {
    struct odd o = { 7, -2, { 'x', 'y', 'z' } };
    return o;
}

int take_odd(struct odd o) { return o.a + o.b + o.c[0] + o.c[2]; }

struct empty_tail get_tail(long a) {
    struct empty_tail t = { a, { 1, 2, 3, 4, 5, 6 } };
    return t;
}

long take_tail(struct empty_tail t) { return t.a + t.b[0] + t.b[5] * 10; }

struct big get_big(long seed) {
    struct big b;
    for (int i = 0; i < 5; i++)
        b.v[i] = seed + i * i;
    return b;
}

long take_big(int a, struct big b, int c, struct aligned al, int d, int e, int f, int g, int h) {
    long sum = a + c + d + e + f + g + h + al.a * 3 + al.b + al.c;
    for (int i = 0; i < 5; i++)
        sum += b.v[i] * (i + 1);
    return sum;
}

/* Integer and struct arguments read with va_arg, past the registers. */
long sum_va(int n, ...) {
    va_list ap, copy;
    va_start(ap, n);
    va_copy(copy, ap);
    long total = 0;
    for (int i = 0; i < n; i++) {
        switch (i % 4) {
        case 0: total += va_arg(ap, int); break;
        case 1: total += va_arg(ap, long) * 2; break;
        case 2: { struct pair p = va_arg(ap, struct pair); total += p.a - p.b; break; }
        default: { struct big b = va_arg(ap, struct big); total += b.v[0] + b.v[4]; break; }
        }
    }
    va_end(ap);
    long first = va_arg(copy, int);
    va_end(copy);
    return total * 10 + first;
}

int (*pick(int k))(struct small, int) { return k ? take_small : 0; }
