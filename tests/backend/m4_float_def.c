/* Milestone M4: floating point, long double and __int128 across the
   System V calling convention. Linked with m4_float_use.c, each file
   built by the own back end or by the system cc (tests/backend_programs.rs).
   No __int128 here goes on the stack with one register left, where GCC
   and LLVM disagree (STATUS.md, M4). */
#include <stdarg.h>

struct DI { double d; long i; };
struct ID { int i; double d; };
struct F3 { float a, b, c; };
struct DD { double x, y; };
struct LD { long double x; };
struct Q { __int128 q; };

double ten(double a, double b, double c, double d, double e, double f, double g, double h,
           double i, float j, int k) {
    return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i + 10 * j + k;
}

struct DI get_di(double d, long i) { struct DI r = {d * 2, i + 1}; return r; }
double take_di(struct DI v) { return v.d - v.i; }
struct ID get_id(int i, double d) { struct ID r = {i * 3, d / 4}; return r; }
double take_id(struct ID v) { return v.i + v.d; }
struct F3 get_f3(float x) { struct F3 r = {x, x + 1, x + 2}; return r; }
float take_f3(struct F3 v) { return v.a * v.b - v.c; }
struct DD get_dd(double x) { struct DD r = {x, -x}; return r; }
double take_dd(struct DD v, double w) { return v.x * w + v.y; }

long double get_ld(long double a, double b, int c) { return a * b + c; }
struct LD get_lds(long double a) { struct LD r = {a / 3}; return r; }
long double take_lds(struct LD v, long double w) { return v.x - w; }

__int128 mul128(__int128 a, __int128 b) { return a * b; }
unsigned __int128 div128(unsigned __int128 a, unsigned __int128 b, int *rem) {
    *rem = (int)(a % b);
    return a / b;
}
struct Q get_q(__int128 a) { struct Q r = {a << 3}; return r; }
__int128 take_q(struct Q v, long z) { return (v.q >> 2) + z; }

double sum_va(int n, ...) {
    va_list ap, copy;
    va_start(ap, n);
    va_copy(copy, ap);
    double s = 0;
    for (int i = 0; i < n; i++) {
        switch (va_arg(ap, int)) {
        case 0: s += va_arg(ap, double); break;
        case 1: s += va_arg(ap, long double); break;
        case 2: { struct DI v = va_arg(ap, struct DI); s += v.d * v.i; break; }
        case 3: s += (double)va_arg(ap, __int128); break;
        default: s += va_arg(ap, long); break;
        }
    }
    s += va_arg(copy, int);
    va_end(copy);
    va_end(ap);
    return s;
}

/* Comparisons with NaN, conversions at the edges, and frem. */
int classify(double a, double b) {
    return (a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4 |
           (a != b) << 5 | !(a < b) << 6 | !(a >= b) << 7;
}
int classify_ld(long double a, long double b) {
    return (a < b) | (a <= b) << 1 | (a > b) << 2 | (a >= b) << 3 | (a == b) << 4 |
           (a != b) << 5;
}
unsigned long to_u64(double d) { return (unsigned long)d; }
double from_u64(unsigned long u) { return (double)u; }
float from_u64f(unsigned long u) { return (float)u; }
unsigned long ld_to_u64(long double d) { return (unsigned long)d; }
long double u64_to_ld(unsigned long u) { return u; }
int ld_to_int(long double d) { return (int)d; }
double rem(double a, double b) { return __builtin_fmod(a, b); }
float negf(float x) { return -x; }
