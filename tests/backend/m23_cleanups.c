/* M23: copy and constant clean-ups at own -O1.
   - division and remainder by powers of two (signed and unsigned,
     32 and 64 bits, shift counts 1-4, 7, 8, 15, 16, 30-33, 62 and 63)
     against the general division;
   - identities with a constant (x + 0, x | 0, x * 1, x & -1, ...);
   - 64-bit constants that do not fit a 32-bit immediate, as the second
     operand of add, sub, and, or, xor, mul and compares;
   - sign extensions of values known to be non-negative (array indexes
     from shifts and masks);
   - call results nobody reads, and parameters passed on again after a
     call (the block-local copy propagation). */
typedef long long i64;
typedef unsigned long long u64;
typedef int i32;
typedef unsigned u32;
int printf(const char *, ...);

static const i64 I64_MAX = 0x7fffffffffffffffLL;
static const i64 I64_MIN = -0x7fffffffffffffffLL - 1;
static const i32 I32_MAX = 0x7fffffff;
static const i32 I32_MIN = -0x7fffffff - 1;

static u64 h = 1469598103934665603ULL;
static void mix(u64 x) { h = (h ^ x) * 1099511628211ULL; }

static u64 state = 0x9E3779B97F4A7C15ULL;
static u64 rnd(void) {
  state ^= state << 13;
  state ^= state >> 7;
  state ^= state << 17;
  return state;
}

/* Divisors are passed through a volatile so the second operand of each
   check stays a general division. */
static volatile i32 vd32;
static volatile i64 vd64;

static void check(const char *what, int k, u64 got, u64 want) {
  if (got != want) printf("%s %d %llx %llx\n", what, k, got, want);
}

/* One function per shift count k, so each divisor is a constant. */

static __attribute__((noinline)) void div1(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 1);
  vd64 = (i64)(1ull << 1);
  check("sdiv32", 1, (u64)(a / (i32)(1u << 1)), (u64)(a / vd32));
  check("srem32", 1, (u64)(a % (i32)(1u << 1)), (u64)(a % vd32));
  check("udiv32", 1, ua / (1u << 1), ua / (u32)vd32);
  check("urem32", 1, ua % (1u << 1), ua % (u32)vd32);
  check("sdiv64", 1, (u64)(x / (i64)(1ull << 1)), (u64)(x / vd64));
  check("srem64", 1, (u64)(x % (i64)(1ull << 1)), (u64)(x % vd64));
  check("udiv64", 1, ux / (1ull << 1), ux / (u64)vd64);
  check("urem64", 1, ux % (1ull << 1), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 1)) + (ux % (1ull << 1)));
}

static __attribute__((noinline)) void div2(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 2);
  vd64 = (i64)(1ull << 2);
  check("sdiv32", 2, (u64)(a / (i32)(1u << 2)), (u64)(a / vd32));
  check("srem32", 2, (u64)(a % (i32)(1u << 2)), (u64)(a % vd32));
  check("udiv32", 2, ua / (1u << 2), ua / (u32)vd32);
  check("urem32", 2, ua % (1u << 2), ua % (u32)vd32);
  check("sdiv64", 2, (u64)(x / (i64)(1ull << 2)), (u64)(x / vd64));
  check("srem64", 2, (u64)(x % (i64)(1ull << 2)), (u64)(x % vd64));
  check("udiv64", 2, ux / (1ull << 2), ux / (u64)vd64);
  check("urem64", 2, ux % (1ull << 2), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 2)) + (ux % (1ull << 2)));
}

static __attribute__((noinline)) void div3(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 3);
  vd64 = (i64)(1ull << 3);
  check("sdiv32", 3, (u64)(a / (i32)(1u << 3)), (u64)(a / vd32));
  check("srem32", 3, (u64)(a % (i32)(1u << 3)), (u64)(a % vd32));
  check("udiv32", 3, ua / (1u << 3), ua / (u32)vd32);
  check("urem32", 3, ua % (1u << 3), ua % (u32)vd32);
  check("sdiv64", 3, (u64)(x / (i64)(1ull << 3)), (u64)(x / vd64));
  check("srem64", 3, (u64)(x % (i64)(1ull << 3)), (u64)(x % vd64));
  check("udiv64", 3, ux / (1ull << 3), ux / (u64)vd64);
  check("urem64", 3, ux % (1ull << 3), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 3)) + (ux % (1ull << 3)));
}

static __attribute__((noinline)) void div4(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 4);
  vd64 = (i64)(1ull << 4);
  check("sdiv32", 4, (u64)(a / (i32)(1u << 4)), (u64)(a / vd32));
  check("srem32", 4, (u64)(a % (i32)(1u << 4)), (u64)(a % vd32));
  check("udiv32", 4, ua / (1u << 4), ua / (u32)vd32);
  check("urem32", 4, ua % (1u << 4), ua % (u32)vd32);
  check("sdiv64", 4, (u64)(x / (i64)(1ull << 4)), (u64)(x / vd64));
  check("srem64", 4, (u64)(x % (i64)(1ull << 4)), (u64)(x % vd64));
  check("udiv64", 4, ux / (1ull << 4), ux / (u64)vd64);
  check("urem64", 4, ux % (1ull << 4), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 4)) + (ux % (1ull << 4)));
}

static __attribute__((noinline)) void div7(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 7);
  vd64 = (i64)(1ull << 7);
  check("sdiv32", 7, (u64)(a / (i32)(1u << 7)), (u64)(a / vd32));
  check("srem32", 7, (u64)(a % (i32)(1u << 7)), (u64)(a % vd32));
  check("udiv32", 7, ua / (1u << 7), ua / (u32)vd32);
  check("urem32", 7, ua % (1u << 7), ua % (u32)vd32);
  check("sdiv64", 7, (u64)(x / (i64)(1ull << 7)), (u64)(x / vd64));
  check("srem64", 7, (u64)(x % (i64)(1ull << 7)), (u64)(x % vd64));
  check("udiv64", 7, ux / (1ull << 7), ux / (u64)vd64);
  check("urem64", 7, ux % (1ull << 7), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 7)) + (ux % (1ull << 7)));
}

static __attribute__((noinline)) void div8(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 8);
  vd64 = (i64)(1ull << 8);
  check("sdiv32", 8, (u64)(a / (i32)(1u << 8)), (u64)(a / vd32));
  check("srem32", 8, (u64)(a % (i32)(1u << 8)), (u64)(a % vd32));
  check("udiv32", 8, ua / (1u << 8), ua / (u32)vd32);
  check("urem32", 8, ua % (1u << 8), ua % (u32)vd32);
  check("sdiv64", 8, (u64)(x / (i64)(1ull << 8)), (u64)(x / vd64));
  check("srem64", 8, (u64)(x % (i64)(1ull << 8)), (u64)(x % vd64));
  check("udiv64", 8, ux / (1ull << 8), ux / (u64)vd64);
  check("urem64", 8, ux % (1ull << 8), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 8)) + (ux % (1ull << 8)));
}

static __attribute__((noinline)) void div15(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 15);
  vd64 = (i64)(1ull << 15);
  check("sdiv32", 15, (u64)(a / (i32)(1u << 15)), (u64)(a / vd32));
  check("srem32", 15, (u64)(a % (i32)(1u << 15)), (u64)(a % vd32));
  check("udiv32", 15, ua / (1u << 15), ua / (u32)vd32);
  check("urem32", 15, ua % (1u << 15), ua % (u32)vd32);
  check("sdiv64", 15, (u64)(x / (i64)(1ull << 15)), (u64)(x / vd64));
  check("srem64", 15, (u64)(x % (i64)(1ull << 15)), (u64)(x % vd64));
  check("udiv64", 15, ux / (1ull << 15), ux / (u64)vd64);
  check("urem64", 15, ux % (1ull << 15), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 15)) + (ux % (1ull << 15)));
}

static __attribute__((noinline)) void div16(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 16);
  vd64 = (i64)(1ull << 16);
  check("sdiv32", 16, (u64)(a / (i32)(1u << 16)), (u64)(a / vd32));
  check("srem32", 16, (u64)(a % (i32)(1u << 16)), (u64)(a % vd32));
  check("udiv32", 16, ua / (1u << 16), ua / (u32)vd32);
  check("urem32", 16, ua % (1u << 16), ua % (u32)vd32);
  check("sdiv64", 16, (u64)(x / (i64)(1ull << 16)), (u64)(x / vd64));
  check("srem64", 16, (u64)(x % (i64)(1ull << 16)), (u64)(x % vd64));
  check("udiv64", 16, ux / (1ull << 16), ux / (u64)vd64);
  check("urem64", 16, ux % (1ull << 16), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 16)) + (ux % (1ull << 16)));
}

static __attribute__((noinline)) void div30(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 30);
  vd64 = (i64)(1ull << 30);
  check("sdiv32", 30, (u64)(a / (i32)(1u << 30)), (u64)(a / vd32));
  check("srem32", 30, (u64)(a % (i32)(1u << 30)), (u64)(a % vd32));
  check("udiv32", 30, ua / (1u << 30), ua / (u32)vd32);
  check("urem32", 30, ua % (1u << 30), ua % (u32)vd32);
  check("sdiv64", 30, (u64)(x / (i64)(1ull << 30)), (u64)(x / vd64));
  check("srem64", 30, (u64)(x % (i64)(1ull << 30)), (u64)(x % vd64));
  check("udiv64", 30, ux / (1ull << 30), ux / (u64)vd64);
  check("urem64", 30, ux % (1ull << 30), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 30)) + (ux % (1ull << 30)));
}

static __attribute__((noinline)) void div31(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = (i32)(1u << 31);
  vd64 = (i64)(1ull << 31);
  check("udiv32", 31, ua / (1u << 31), ua / (u32)vd32);
  check("urem32", 31, ua % (1u << 31), ua % (u32)vd32);
  check("sdiv64", 31, (u64)(x / (i64)(1ull << 31)), (u64)(x / vd64));
  check("srem64", 31, (u64)(x % (i64)(1ull << 31)), (u64)(x % vd64));
  check("udiv64", 31, ux / (1ull << 31), ux / (u64)vd64);
  check("urem64", 31, ux % (1ull << 31), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 31)) + (ux % (1ull << 31)));
}

static __attribute__((noinline)) void div32(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = 1;
  vd64 = (i64)(1ull << 32);
  check("sdiv64", 32, (u64)(x / (i64)(1ull << 32)), (u64)(x / vd64));
  check("srem64", 32, (u64)(x % (i64)(1ull << 32)), (u64)(x % vd64));
  check("udiv64", 32, ux / (1ull << 32), ux / (u64)vd64);
  check("urem64", 32, ux % (1ull << 32), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 32)) + (ux % (1ull << 32)));
}

static __attribute__((noinline)) void div33(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = 1;
  vd64 = (i64)(1ull << 33);
  check("sdiv64", 33, (u64)(x / (i64)(1ull << 33)), (u64)(x / vd64));
  check("srem64", 33, (u64)(x % (i64)(1ull << 33)), (u64)(x % vd64));
  check("udiv64", 33, ux / (1ull << 33), ux / (u64)vd64);
  check("urem64", 33, ux % (1ull << 33), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 33)) + (ux % (1ull << 33)));
}

static __attribute__((noinline)) void div62(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = 1;
  vd64 = (i64)(1ull << 62);
  check("sdiv64", 62, (u64)(x / (i64)(1ull << 62)), (u64)(x / vd64));
  check("srem64", 62, (u64)(x % (i64)(1ull << 62)), (u64)(x % vd64));
  check("udiv64", 62, ux / (1ull << 62), ux / (u64)vd64);
  check("urem64", 62, ux % (1ull << 62), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 62)) + (ux % (1ull << 62)));
}

static __attribute__((noinline)) void div63(i64 x) {
  i32 a = (i32)x;
  u32 ua = (u32)x;
  u64 ux = (u64)x;
  vd32 = 1;
  vd64 = (i64)(1ull << 63);
  check("udiv64", 63, ux / (1ull << 63), ux / (u64)vd64);
  check("urem64", 63, ux % (1ull << 63), ux % (u64)vd64);
  mix((u64)(x / (i64)(1ull << 0)) + (ux % (1ull << 63)));
}


static void divisions(void) {
  i64 edge[] = {0, 1, -1, 2, -2, 3, -3, 7, -7, 8, -8, 9, -9,
                    I32_MAX, I32_MIN, (i64)I32_MIN + 1, I64_MAX,
                    I64_MIN, I64_MIN + 1, (i64)1 << 40, -((i64)1 << 40) - 5};
  for (int i = 0; i < 2000; i++) {
    i64 x = i < (int)(sizeof edge / sizeof edge[0]) ? edge[i] : (i64)rnd();
    if (i % 3 == 0) x >>= (i % 50);
    div1(x); div2(x); div3(x); div4(x); div7(x); div8(x); div15(x); div16(x);
    div30(x); div31(x); div32(x); div33(x); div62(x); div63(x);
  }
  /* Pointer differences divide by the element size. */
  struct s { char c[24]; } arr[9];
  u64 n = 0;
  for (int i = 0; i < 9; i++)
    for (int j = 0; j < 9; j++) n = n * 3 + (u64)(&arr[i] - &arr[j]);
  mix(n);
  printf("divisions %016llx\n", h);
}

static __attribute__((noinline)) i64 identities(i64 x, i32 y) {
  i64 a = (x + 0) | 0;
  a ^= 0;
  a = (i64)(((u64)a << 0) >> 0);
  a = a >> 0;
  a = a * 1;
  a &= -1;
  i32 b = (y - 0) / 1;
  b = b % 1 + b * 0 + (b & 0) + b;
  return a + b;
}

static __attribute__((noinline)) u64 wide(u64 x, u64 y, int n) {
  u64 acc = 0xcbf29ce484222325ULL;
  for (int i = 0; i < n; i++) {
    acc ^= (x >> (i & 7)) & 0xff;
    acc *= 0x100000001b3ULL;
    acc += 0x123456789abcdefULL;
    acc -= 0x7edcba9876543210ULL;
    acc = (acc & 0x1fffffffffffffffULL) | (y & 0xe000000000000000ULL);
    acc ^= 0x5555555555ULL;
    if (acc < 0x8000000000000000ULL) acc += 3;
    if (acc == 0x123456789aULL) acc = 1;
    if ((i64)acc > (i64)0x40000000000LL) acc -= 0x100000000ULL;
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
  i64 id1 = identities(42, -7);
  i64 id2 = identities(I64_MIN, 0);
  i64 id3 = identities(0, I32_MIN);
  printf("identities %lld %lld %lld\n", id1, id2, id3);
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
