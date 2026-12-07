/* M22: medium-size inlining at -O1 (src/backend/opt/inline.rs). Callees
   that call others, keep local arrays and structs (their allocas move to
   the caller's entry block, also from inside loops), return small structs,
   doubles and long doubles from several returns (joined field by field),
   chains inlined bottom-up, a single-site static function, and the cases
   that must stay calls: recursion (direct and mutual), setjmp inside the
   callee, variadic and noinline functions, computed goto, a dynamic
   alloca (VLA), unprototyped calls, and a static function whose address
   is also taken. Every result is printed and checked against the
   oracle. */
int printf(const char *, ...);
void *memset(void *, int, unsigned long);
void *memcpy(void *, const void *, unsigned long);
unsigned long strlen(const char *);
typedef struct { long buf[64]; } jmp_buf_t;
int setjmp(void *);
void longjmp(void *, int);

typedef struct { long tag; union { long i; double d; void *p; } u; } Val;
typedef struct { double x, y; } Pt;

static unsigned mix(unsigned h, unsigned v) { return (h ^ v) * 16777619u + (h >> 13); }

static int calls;
static void note(int k) { calls += k; }

/* Medium, non-leaf, several returns of a struct. */
static Val make(long kind, long v) {
  note(1);
  Val r;
  if (kind == 0) { r.tag = 0; r.u.i = v; return r; }
  if (kind == 1) { r.tag = 1; r.u.d = (double)v * 0.5; return r; }
  if (kind == 2) { r.tag = 2; r.u.p = (void *)&calls; return r; }
  r.tag = -1;
  r.u.i = v ^ 0x5a5a;
  return r;
}

static long val_hash(Val v) {
  switch (v.tag) {
  case 0: return v.u.i * 3;
  case 1: return (long)(v.u.d * 4.0);
  case 2: return v.u.p == (void *)&calls ? 77 : 78;
  default: return v.u.i + 1;
  }
}

/* A local buffer: its alloca must get a fixed slot in each caller. */
static unsigned buf_sum(int n, unsigned seed) {
  unsigned char b[32];
  for (int i = 0; i < 32; i++) b[i] = (unsigned char)(seed + i * n);
  unsigned h = 0;
  for (int i = 0; i < 32; i++) h = mix(h, b[i]);
  note(1);
  return h;
}

/* Struct parameter and local struct copies. */
static Pt mid(Pt a, Pt b) {
  Pt m;
  m.x = (a.x + b.x) / 2;
  m.y = (a.y + b.y) / 2;
  if (m.x > 100) { m.x -= 100; return m; }
  return m;
}

static double clampd(double v, double lo, double hi) {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

static long double halve(long double v, int k) {
  if (k & 1) return v / 2;
  if (k & 2) return v * 3;
  return v - 1;
}

/* A chain: c into b into a, bottom-up. */
static int ch_c(int x) { note(1); return x * 7 + 1; }
static int ch_b(int x) { int y = ch_c(x); return y > 50 ? y - 50 : y + ch_c(y); }
static int ch_a(int x) { return ch_b(x) + ch_b(x + 1); }

/* Arguments reassigned inside the callee. */
static int countdown(int n, int step) {
  int s = 0;
  while (n > 0) { s += n; n -= step; }
  note(1);
  return s;
}

/* Must stay calls. */
static int fib(int n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
static int is_odd(int n);
static int is_even(int n) { return n == 0 ? 1 : is_odd(n - 1); }
static int is_odd(int n) { return n == 0 ? 0 : is_even(n - 1); }

static jmp_buf_t jb;
static void jump_back(int v) {
  if (v > 3) longjmp(&jb, v);
}
static int guarded(int v) {
  volatile int tries = 0;
  switch (setjmp(&jb)) {
  case 0:
    tries++;
    jump_back(v);
    note(1);
    return v;
  default:
    return v + 1000 + tries;
  }
}

static int sum_va(int n, ...) {
  __builtin_va_list ap;
  __builtin_va_start(ap, n);
  int s = 0;
  for (int i = 0; i < n; i++) s += __builtin_va_arg(ap, int);
  __builtin_va_end(ap);
  return s;
}

__attribute__((noinline)) static int kept(int x) { return x * 11; }

static int dispatch(const unsigned char *code) {
  static void *ops[] = {&&inc, &&dbl, &&end};
  int acc = 1;
  goto *ops[*code++];
inc:
  acc++;
  goto *ops[*code++];
dbl:
  acc *= 2;
  goto *ops[*code++];
end:
  return acc;
}

static int vla_sum(int n) {
  int a[n];
  for (int i = 0; i < n; i++) a[i] = i * i;
  int s = 0;
  for (int i = 0; i < n; i++) s += a[i];
  return s;
}

static int old_style();
static int old_style(a, b) int a; int b; { return a * 100 + b; }

static int twice(int x) { return 2 * x + calls % 3; }
static int (*twice_ptr)(int) = twice;

/* Single call site, larger than the medium limit. */
static unsigned once(unsigned s) {
  unsigned h = s;
  for (int r = 0; r < 4; r++) {
    h = mix(h, r);
    h = mix(h, h >> 3);
    h = mix(h, h << 5);
    h = mix(h, (h & 255) * 3);
    h = mix(h, h ^ 0x1234);
    h = mix(h, h + 17);
    h = mix(h, h * 5);
    h = mix(h, h - 9);
  }
  if (h & 1) h ^= 0xdeadbeefu;
  if (h & 2) h += 0x10203u;
  if (h & 4) h = mix(h, 99);
  if (h & 8) h = mix(h, 98);
  if (h & 16) h = mix(h, 97);
  note(1);
  return h;
}

__attribute__((always_inline)) static inline int forced(int x) {
  int s = 0;
  for (int i = 0; i < 8; i++) s += (x >> i) & 1;
  return s + countdown(x & 15, 3);
}

int main(void) {
  unsigned h = 0;
  long vh = 0;
  for (int i = 0; i < 40; i++) {
    Val v = make(i % 4, i);
    vh += val_hash(v);
    h = mix(h, buf_sum(i, (unsigned)i * 3));
    h = mix(h, (unsigned)ch_a(i));
    h = mix(h, (unsigned)countdown(i, (i % 3) + 1));
    h = mix(h, (unsigned)forced(i * 37));
  }
  printf("vals %ld h %u calls %d\n", vh, h, calls);

  Pt p = {1, 2}, q = {300, 4};
  for (int i = 0; i < 5; i++) {
    p = mid(p, q);
    printf("pt %.3f %.3f %.3f\n", p.x, p.y, clampd(p.x * i, 10.0, 120.0));
  }
  long double ld = 9.0L;
  for (int k = 0; k < 6; k++) ld = halve(ld, k);
  printf("ld %.6Lf\n", ld);

  printf("fib %d even %d odd %d\n", fib(15), is_even(10), is_odd(7));
  printf("setjmp %d %d\n", guarded(5), guarded(2));
  printf("va %d kept %d\n", sum_va(4, 1, 2, 3, 4), kept(6));
  static const unsigned char code[] = {0, 1, 0, 1, 1, 2};
  printf("goto %d vla %d old %d\n", dispatch(code), vla_sum(9), old_style(3, 4));
  printf("twice %d %d\n", twice(20), twice_ptr(21));
  unsigned o = once(12345u);
  printf("once %u calls %d\n", o, calls);
  char s[16];
  memset(s, 0, sizeof s);
  memcpy(s, "inline", 6);
  printf("%s %lu\n", s, strlen(s));
  return 0;
}
