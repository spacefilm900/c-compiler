/* M43: at own -O0 a temporary is read from the register that stored it
   when its use comes next, and that store is dropped when it is the only
   use; fixed-size locals are addressed as N(%rbp); and long double
   temporaries are written with one 10-byte fstpt. This program checks the
   places where a register could stop holding the value it stored, or a
   dropped store could still be read: calls between a definition and its
   use, values used in other blocks and at phis (loops, ?:, switch),
   inline asm that clobbers the scratch registers, setjmp/longjmp,
   variadic calls and va_arg, volatile accesses, narrow and wide types,
   address-taken locals, arrays and structs on the stack, and long double
   values copied, passed on the stack, returned, merged at phis and
   stored bit for bit (NaNs and odd encodings included). Header-free:
   printf only. */
int printf(const char *, ...);

typedef unsigned long ul;
typedef struct { long buf[64]; } jmp_buf_t;
int setjmp(void *);
void longjmp(void *, int);

static ul acc = 1469598103934665603ul;
static void mix(ul x) { acc = (acc ^ x) * 1099511628211ul; }

static volatile long vl[4] = {3, -7, 1000000007, -1};
static volatile int vi[4] = {5, -9, 2147483647, 0};
static volatile unsigned char vc[4] = {1, 200, 255, 0};
static volatile long double vld[4] = {1.5L, -2.25L, 1e-4000L, 3.0L};
static long sink;

__attribute__((noinline)) static long id(long v) { sink++; return v; }
__attribute__((noinline)) static long clobber_all(long a) {
  /* Called between a definition and its use: every caller-saved
     register may change. */
  long x = a * 3 + 1;
  __asm__ volatile("xorl %%eax, %%eax\n\txorl %%ecx, %%ecx\n\txorl %%edx, %%edx" ::: "rax", "rcx", "rdx", "r10", "r11");
  return x;
}

static long chains(long a, long b) {
  long t = a + b;            /* one use, next instruction */
  long u = t * 5;
  long v = u - a;            /* a used several times */
  long w = (v ^ b) + (v >> 3);
  int n = (int)w;            /* trunc, then sext */
  long z = (long)n * (long)(short)n;
  unsigned char c = (unsigned char)(z + vc[1]);
  return z + c + (w > 0 ? w : -w);
}

static long across_calls(long a) {
  long t = a * 7;
  long r = clobber_all(t);   /* t used after the call too */
  long s = t + r;
  long q = id(s) + t;
  return q;
}

static long across_blocks(long n) {
  long s = 0, p = 1;
  for (long i = 0; i < n; i++) {
    long t = i * i + vl[i & 3];
    if (t & 1)
      s += t;
    else
      s -= t >> 1;
    p = p * 31 + (t > 0 ? t : 1);
  }
  long k = n > 3 ? s : p;    /* phi */
  switch ((int)(k & 3)) {
  case 0: k += 11; break;
  case 1: k ^= 0x55; break;
  default: k = k * 3;
  }
  return k + s + p;
}

static long with_asm(long a) {
  long t = a + 9;
  __asm__ volatile("movl $7, %%eax\n\tmovl $8, %%ecx" ::: "rax", "rcx", "memory");
  long u = t * 2;            /* t must come from its slot */
  __asm__ volatile("" ::: "memory");
  return u + t;
}

static jmp_buf_t jb;
__attribute__((noinline)) static void thrower(int v) { if (v > 2) longjmp(&jb, v); sink += v; }
__attribute__((noinline)) static long catcher(int n) {
  volatile long got = 0;
  long base = n * 3 + vl[0];
  long scaled = base * 4;
  if (setjmp(&jb) == 0) {
    for (int i = 0; i < n; i++) thrower(i);
    got = -1;
  } else {
    got = scaled + base;
  }
  return got;
}

/* setjmp as an expression statement: the code after it, in the same
   block, runs again after each longjmp and reads locals defined before
   it. Before M43 own -O0 kept the addresses of such locals in a frame
   region that the loop's temporaries reused, so the second pass read a
   clobbered address. */
static jmp_buf_t jb2;
__attribute__((noinline)) static void thrower2(int v) { longjmp(&jb2, v); }
__attribute__((noinline)) static long rejoin(int n) {
  long base = n * 5 + vl[0];
  long scaled = base * 4;
  volatile int round = 0;
  volatile long total = 0;
  setjmp(&jb2);
  round = round + 1;
  long after = scaled + round;
  total = total + after * base;
  if (round < 3) {
    for (int i = 0; i < n + 3; i++)
      sink += (long)i * vl[i & 3];
    thrower2(round);
  }
  return total;
}

/* The same with a variable-length array: its address is a value, not a
   fixed slot, defined before the setjmp and read after it. */
__attribute__((noinline)) static long rejoin_vla(int n) {
  volatile long vla[n + 1];
  volatile int round = 0;
  for (int i = 0; i <= n; i++)
    vla[i] = i * 7 + vl[i & 3];
  setjmp(&jb2);
  round = round + 1;
  vla[n] += round;
  if (round < 3) {
    for (int i = 0; i < n + 3; i++)
      sink += (long)i * vl[i & 3];
    thrower2(round);
  }
  long s = 0;
  for (int i = 0; i <= n; i++)
    s = s * 3 + vla[i];
  return s;
}

__attribute__((noinline)) static long vsum(int n, ...) {
  __builtin_va_list ap;
  __builtin_va_start(ap, n);
  long s = 0;
  for (int i = 0; i < n; i++) {
    long x = __builtin_va_arg(ap, long);
    long double d = __builtin_va_arg(ap, long double);
    s += x * 3 + (long)(d * 2);
  }
  __builtin_va_end(ap);
  return s;
}

static long volatiles(void) {
  long a = vl[1];
  long b = a + vl[2];        /* two volatile loads, in order */
  vl[3] = b;                 /* volatile store of a carried value */
  long c = vl[3] + vi[2];
  vi[3] = (int)c;
  return c + vi[3];
}

struct pt { int x; short y; char tag[5]; long double w; };
static long locals(int k) {
  int arr[8];
  struct pt p;
  long double ld[3];
  long sum = 0;
  int *q = &arr[0];
  for (int i = 0; i < 8; i++) arr[i] = i * k - 3;
  p.x = arr[3] + arr[5];
  p.y = (short)(p.x * 1000);
  for (int i = 0; i < 5; i++) p.tag[i] = (char)('a' + i + k);
  p.w = vld[0] * k;
  ld[0] = p.w;
  ld[1] = ld[0] + vld[1];
  ld[2] = ld[1] * ld[0];
  q[7] += p.y;
  for (int i = 0; i < 8; i++) sum = sum * 3 + arr[i];
  sum += p.tag[4] + p.y + (long)ld[2];
  return sum;
}

__attribute__((noinline)) static long double ld_mid(int a, long double x, double d, long double y, int b) {
  long double t = x + y;
  long double u = t * (long double)d;
  return u - (long double)(a - b);
}

static long double ld_loop(int n) {
  long double s = 0, p = 1;
  for (int i = 0; i < n; i++) {
    long double v = vld[i & 3];
    s = s + v;                 /* phi of long double */
    p = i & 1 ? p * 1.5L : p - v;
  }
  return n & 1 ? s : p;
}

static void ld_bits(void) {
  /* Copies must keep all 80 bits of any encoding. */
  static const unsigned char pats[][10] = {
    {0, 0, 0, 0, 0, 0, 0, 0xc0, 0xff, 0x7f},       /* quiet NaN */
    {1, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x7f},       /* signalling NaN */
    {0, 0, 0, 0, 0, 0, 0, 0x40, 0xff, 0x7f},       /* pseudo-NaN */
    {0, 0, 0, 0, 0, 0, 0, 0x00, 0xff, 0x7f},       /* pseudo-infinity */
    {5, 0, 0, 0, 0, 0, 0, 0x00, 0x34, 0x12},       /* unnormal */
    {0, 0, 0, 0, 0, 0, 0, 0x80, 0x00, 0x00},       /* pseudo-denormal */
    {1, 2, 3, 4, 5, 6, 7, 0x08, 0x01, 0x80},       /* tiny, negative */
  };
  for (unsigned i = 0; i < sizeof pats / sizeof pats[0]; i++) {
    union { long double d; unsigned char b[16]; } a, b, c;
    for (int j = 0; j < 16; j++) a.b[j] = j < 10 ? pats[i][j] : 0;
    long double t = a.d;       /* load, then store */
    b.d = t;
    long double u = b.d;
    c.d = u;
    ul h = 0;
    for (int j = 0; j < 10; j++) h = h * 131 + b.b[j] + 7 * c.b[j];
    int same = 1;
    for (int j = 0; j < 10; j++) same &= b.b[j] == pats[i][j] && c.b[j] == pats[i][j];
    printf("bits %u %d %lx\n", i, same, h);
    mix(h);
  }
}

int main(void) {
  for (int i = 0; i < 4; i++) {
    long a = vl[i], b = vi[i];
    long r = chains(a, b);
    printf("chains %d %ld\n", i, r);
    mix((ul)r);
  }
  for (int i = 0; i < 4; i++) {
    long r = across_calls(vl[i]);
    printf("calls %d %ld\n", i, r);
    mix((ul)r);
  }
  for (int n = 0; n < 9; n += 2) {
    long r = across_blocks(n);
    printf("blocks %d %ld\n", n, r);
    mix((ul)r);
  }
  printf("asm %ld %ld\n", with_asm(vl[0]), with_asm(vl[2]));
  printf("setjmp %ld %ld %ld\n", catcher(5), catcher(2), catcher(4));
  printf("rejoin %ld %ld\n", rejoin(2), rejoin(6));
  printf("rejoin_vla %ld %ld\n", rejoin_vla(1), rejoin_vla(5));
  printf("va %ld\n", vsum(3, 1L, vld[0], -2L, vld[1], 40L, vld[3]));
  printf("vol %ld\n", volatiles());
  printf("locals %ld %ld\n", locals(1), locals(-3));
  long double m = ld_mid(7, vld[0], 0.5, vld[3], 2);
  printf("ld_mid %.20Lg\n", m);
  printf("ld_loop %.20Lg %.20Lg\n", ld_loop(7), ld_loop(10));
  printf("ld_tiny %.6Lg\n", vld[2] * 1e10L);
  ld_bits();
  printf("acc %lx sink %ld\n", acc, sink);
  return 0;
}
