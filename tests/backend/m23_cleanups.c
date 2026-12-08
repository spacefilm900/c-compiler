/* M23: copy and constant clean-ups at own -O1.
   - division and remainder by powers of two (signed and unsigned,
     32 and 64 bits, every shift count) against the general division;
   - identities with a constant (x + 0, x | 0, x * 1, x & -1, ...);
   - 64-bit constants that do not fit a 32-bit immediate, as the second
     operand of add, sub, and, or, xor, mul and compares;
   - sign extensions of values known to be non-negative (array indexes
     from shifts and masks);
   - call results nobody reads, and parameters passed on again after a
     call (the block-local copy propagation). */
#include <stdint.h>
#include <stdio.h>

static uint64_t h = 1469598103934665603ULL;
static void mix(uint64_t x) { h = (h ^ x) * 1099511628211ULL; }

static uint64_t state = 0x9E3779B97F4A7C15ULL;
static uint64_t rnd(void) {
  state ^= state << 13;
  state ^= state >> 7;
  state ^= state << 17;
  return state;
}

/* Divisors are passed through a volatile so these stay general divisions. */
static volatile int32_t vd32;
static volatile int64_t vd64;

#define DIVS(k)                                                                \
  static __attribute__((noinline)) void div##k(int64_t x) {                   \
    int32_t a = (int32_t)x;                                                    \
    uint32_t ua = (uint32_t)x;                                                 \
    uint64_t ux = (uint64_t)x;                                                 \
    vd32 = (int32_t)(k < 32 ? 1u << (k % 32) : 1u);                                          \
    vd64 = (int64_t)(1ull << k);                                               \
    if (k < 31) {                                                              \
      if (a / (int32_t)(1u << k) != a / vd32) printf("sdiv32 %d %d\n", a, k);  \
      if (a % (int32_t)(1u << k) != a % vd32) printf("srem32 %d %d\n", a, k);  \
    }                                                                          \
    if (k < 32) {                                                              \
      if (ua / (1u << k) != ua / (uint32_t)vd32) printf("udiv32 %u %d\n", ua, k); \
      if (ua % (1u << k) != ua % (uint32_t)vd32) printf("urem32 %u %d\n", ua, k); \
    }                                                                          \
    if (k < 63) {                                                              \
      if (x / (int64_t)(1ull << k) != x / vd64) printf("sdiv64 %lld %d\n", (long long)x, k); \
      if (x % (int64_t)(1ull << k) != x % vd64) printf("srem64 %lld %d\n", (long long)x, k); \
    }                                                                          \
    if (ux / (1ull << k) != ux / (uint64_t)vd64) printf("udiv64 %llu %d\n", (unsigned long long)ux, k); \
    if (ux % (1ull << k) != ux % (uint64_t)vd64) printf("urem64 %llu %d\n", (unsigned long long)ux, k); \
    mix((uint64_t)(x / (int64_t)(1ull << (k % 63))) + (ux % (1ull << k)));    \
  }
DIVS(1) DIVS(2) DIVS(3) DIVS(4) DIVS(7) DIVS(8) DIVS(15) DIVS(16) DIVS(30)
DIVS(31) DIVS(32) DIVS(33) DIVS(62) DIVS(63)

static void divisions(void) {
  int64_t edge[] = {0, 1, -1, 2, -2, 3, -3, 7, -7, 8, -8, 9, -9,
                    INT32_MAX, INT32_MIN, (int64_t)INT32_MIN + 1, INT64_MAX,
                    INT64_MIN, INT64_MIN + 1, (int64_t)1 << 40, -((int64_t)1 << 40) - 5};
  for (int i = 0; i < 2000; i++) {
    int64_t x = i < (int)(sizeof edge / sizeof edge[0]) ? edge[i] : (int64_t)rnd();
    if (i % 3 == 0) x >>= (i % 50);
    div1(x); div2(x); div3(x); div4(x); div7(x); div8(x); div15(x); div16(x);
    div30(x); div31(x); div32(x); div33(x); div62(x); div63(x);
  }
  /* Pointer differences divide by the element size. */
  struct s { char c[24]; } arr[9];
  long n = 0;
  for (int i = 0; i < 9; i++)
    for (int j = 0; j < 9; j++) n = n * 3 + (&arr[i] - &arr[j]);
  mix((uint64_t)n);
  printf("divisions %016llx\n", (unsigned long long)h);
}

static __attribute__((noinline)) int64_t identities(int64_t x, int32_t y) {
  int64_t a = (x + 0) | 0;
  a ^= 0;
  a = (a << 0) >> 0;
  a = a * 1;
  a &= -1;
  int32_t b = (y - 0) / 1;
  b = b % 1 + b * 0 + (b & 0) + b;
  return a + b;
}

static __attribute__((noinline)) uint64_t wide(uint64_t x, uint64_t y, int n) {
  uint64_t acc = 0xcbf29ce484222325ULL;
  for (int i = 0; i < n; i++) {
    acc ^= (x >> (i & 7)) & 0xff;
    acc *= 0x100000001b3ULL;
    acc += 0x123456789abcdefULL;
    acc -= 0x7edcba9876543210ULL;
    acc = (acc & 0x1fffffffffffffffULL) | (y & 0xe000000000000000ULL);
    acc ^= 0x5555555555ULL;
    if (acc < 0x8000000000000000ULL) acc += 3;
    if (acc == 0x123456789aULL) acc = 1;
    if ((int64_t)acc > (int64_t)0x40000000000LL) acc -= 0x100000000ULL;
  }
  return acc;
}

static unsigned table[256];

static __attribute__((noinline)) unsigned lookup(const unsigned *code, int n) {
  unsigned s = 0;
  for (int i = 0; i < n; i++) {
    unsigned c = code[i];
    s += table[(c >> 7) & 0xff] + table[(c >> 24)] + table[c % 128] + table[(c & 0x7f)];
    long k = (long)(int)((c >> 16) & 0xff);
    s += table[k];
  }
  return s;
}

static int calls;
static __attribute__((noinline)) int touch(int *p, int v) {
  calls++;
  *p += v;
  return *p;
}
static __attribute__((noinline)) int reuse(int *p, int a, int b) {
  touch(p, a); /* result unused */
  touch(p, b);
  touch(p, a + b);
  return touch(p, 1) + a;
}

int main(void) {
  divisions();
  printf("identities %lld %lld\n", (long long)identities(42, -7),
         (long long)identities(INT64_MIN, INT32_MIN));
  printf("wide %016llx %016llx\n", (unsigned long long)wide(0x1234, 0xffffffffffffffffULL, 1000),
         (unsigned long long)wide(0xdeadbeefcafeULL, 0, 777));
  for (int i = 0; i < 256; i++) table[i] = (unsigned)(i * 2654435761u);
  unsigned code[64];
  for (int i = 0; i < 64; i++) code[i] = (unsigned)rnd();
  printf("lookup %u\n", lookup(code, 64));
  int v = 5;
  int r = reuse(&v, 3, 4);
  printf("reuse %d %d %d\n", r, v, calls);
  return 0;
}
