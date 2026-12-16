/* M43: check that the x87 instructions own -O0 uses to copy and negate a
   long double keep every 80-bit pattern: fldt then fstpt must store the
   10 bytes unchanged, and fldt, fchs, fstpt must change only the sign bit,
   with no x87 exception flag raised. Covers all 65,536 sign-and-exponent
   values with 13 mantissas each (special and random) and 20 million random
   patterns. Build with any C compiler for x86-64 that accepts GNU inline
   asm, for example:
       clang -O1 -o x87_copy_check tools/prof/x87_copy_check.c && ./x87_copy_check
   Exit status 0 and "changed 0" for both lines means every pattern passed. */
#include <stdio.h>
#include <string.h>
#include <stdint.h>

static uint64_t s = 88172645463325252ull;
static uint64_t rnd(void) { s ^= s << 13; s ^= s >> 7; s ^= s << 17; return s; }

static int copy_changes(const unsigned char *in) {
    unsigned char out[16];
    memset(out, 0xAA, sizeof out);
    __asm__ volatile("fldt %1\n\tfstpt %0" : "=m"(*(unsigned char (*)[10])out)
                     : "m"(*(const unsigned char (*)[10])in) : "st");
    return memcmp(in, out, 10) != 0;
}

static int negate_changes(const unsigned char *in) {
    unsigned char out[16];
    memset(out, 0xAA, sizeof out);
    __asm__ volatile("fldt %1\n\tfchs\n\tfstpt %0" : "=m"(*(unsigned char (*)[10])out)
                     : "m"(*(const unsigned char (*)[10])in) : "st");
    return memcmp(in, out, 9) != 0 || out[9] != (in[9] ^ 0x80);
}

static long run(int (*check)(const unsigned char *), long *n) {
    static const uint64_t mants[] = {0, 1, 0x7fffffffffffffffull, 0x8000000000000000ull,
                                     0x8000000000000001ull, 0xc000000000000000ull,
                                     0x4000000000000000ull, 0xffffffffffffffffull,
                                     0x0000000100000000ull};
    unsigned char b[16] = {0};
    long bad = 0;
    *n = 0;
    for (unsigned e = 0; e < 0x10000; e++)
        for (unsigned m = 0; m < sizeof mants / sizeof *mants + 4; m++) {
            uint64_t mant = m < sizeof mants / sizeof *mants ? mants[m] : rnd();
            memcpy(b, &mant, 8);
            b[8] = e & 0xff;
            b[9] = e >> 8;
            bad += check(b);
            ++*n;
        }
    for (long i = 0; i < 20000000; i++) {
        uint64_t a = rnd(), c = rnd();
        memcpy(b, &a, 8);
        memcpy(b + 8, &c, 2);
        bad += check(b);
        ++*n;
    }
    return bad;
}

int main(void) {
    long n, bad = 0, k;
    unsigned short sw;
    __asm__ volatile("fnclex");
    k = run(copy_changes, &n);
    printf("fldt/fstpt: patterns %ld, changed %ld\n", n, k);
    bad += k;
    k = run(negate_changes, &n);
    printf("fldt/fchs/fstpt: patterns %ld, changed %ld\n", n, k);
    bad += k;
    __asm__ volatile("fnstsw %0" : "=m"(sw));
    printf("x87 status word %04x\n", sw);
    return bad != 0 || (sw & 0x3f) != 0;
}
