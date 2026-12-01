#include <stdio.h>

struct DI { double d; long i; };
struct ID { int i; double d; };
struct F3 { float a, b, c; };
struct DD { double x, y; };
struct LD { long double x; };
struct Q { __int128 q; };

double ten(double, double, double, double, double, double, double, double, double, float, int);
struct DI get_di(double, long);
double take_di(struct DI);
struct ID get_id(int, double);
double take_id(struct ID);
struct F3 get_f3(float);
float take_f3(struct F3);
struct DD get_dd(double);
double take_dd(struct DD, double);
long double get_ld(long double, double, int);
struct LD get_lds(long double);
long double take_lds(struct LD, long double);
__int128 mul128(__int128, __int128);
unsigned __int128 div128(unsigned __int128, unsigned __int128, int *);
struct Q get_q(__int128);
__int128 take_q(struct Q, long);
double sum_va(int, ...);
int classify(double, double);
int classify_ld(long double, long double);
unsigned long to_u64(double);
double from_u64(unsigned long);
float from_u64f(unsigned long);
unsigned long ld_to_u64(long double);
long double u64_to_ld(unsigned long);
int ld_to_int(long double);
double rem(double, double);
float negf(float);

static void p128(const char *what, unsigned __int128 v) {
    printf("%s %016llx%016llx\n", what, (unsigned long long)(v >> 64), (unsigned long long)v);
}

int main(void) {
    printf("ten %.17g\n", ten(1, 2, 3, 4, 5, 6, 7, 8, 9.5, 0.25f, 11));
    struct DI di = get_di(1.5, 41);
    printf("di %g %ld %g\n", di.d, di.i, take_di(di));
    struct ID id = get_id(5, 3.0);
    printf("id %d %g %g\n", id.i, id.d, take_id(id));
    struct F3 f3 = get_f3(1.5f);
    printf("f3 %g %g %g %g\n", f3.a, f3.b, f3.c, take_f3(f3));
    struct DD dd = get_dd(2.5);
    printf("dd %g %g %g\n", dd.x, dd.y, take_dd(dd, 4));
    printf("ld %.21Lg\n", get_ld(1.0L / 3, 3.0, 2));
    struct LD lds = get_lds(10);
    printf("lds %.21Lg %.21Lg\n", lds.x, take_lds(lds, 1));
    p128("mul", mul128(-((__int128)1 << 70) - 5, 12345));
    int r;
    unsigned __int128 big = ((unsigned __int128)0xfedcba9876543210ull << 64) | 0x0123456789abcdefull;
    p128("div", div128(big, 1000003, &r));
    printf("rem %d\n", r);
    p128("q", get_q(-3).q);
    p128("tq", take_q(get_q(1000), -9));
    struct DI v = {0.5, 6};
    printf("va %.17g\n", sum_va(6, 0, 1.25, 1, 2.5L, 2, v, 3, (__int128)1 << 80, 4, 7L, 0, -0.5));
    /* Small values only, so an error in any one argument shows. */
    printf("va small %.17g\n", sum_va(6, 0, 1.25, 1, 2.5L, 2, v, 3, (__int128)-5, 4, 7L, 0, -0.5));
    double nan = __builtin_nan("");
    printf("cmp %d %d %d %d\n", classify(1, 2), classify(2, 2), classify(nan, 1), classify(1, nan));
    printf("cmpld %d %d %d\n", classify_ld(1, 2), classify_ld(2, 2), classify_ld(nan, 1));
    printf("u64 %lu %lu %lu\n", to_u64(1e19), to_u64(9.2e18), to_u64(3.75));
    printf("f64 %.17g %.17g %.9g\n", from_u64(18446744073709551615ull), from_u64(12345),
           (double)from_u64f(18446744073709551557ull));
    printf("ldu %lu %lu %.21Lg\n", ld_to_u64(1.5e19L), ld_to_u64(42.9L), u64_to_ld(18446744073709551615ull));
    printf("ldi %d %d\n", ld_to_int(-7.9L), ld_to_int(123456.99L));
    printf("fmod %g %g\n", rem(10.5, 3), negf(0.0f));
    return 0;
}
