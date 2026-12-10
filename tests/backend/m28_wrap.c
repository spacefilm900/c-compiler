/* M28: callee-saved registers used only where they must be. At -O1 a
   value counts as crossing a call only when it is live just after the
   call (a call on the other arm of a branch no longer forces a
   callee-saved register), callee-saved registers whose values cross no
   call move to free caller-saved ones, and a function that no longer uses
   %rbp drops its frame pointer when nothing needs it. This program
   has early exits and fast paths beside slow paths with calls, calls on
   one branch arm with values live on the other, many returns, deep
   recursion, setjmp/longjmp, varargs, alloca and VLAs, calls whose stack
   alignment matters (long double, 16-byte aligned locals), and functions
   that end in calls. */
int printf(const char *, ...);
int snprintf(char *, unsigned long, const char *, ...);

typedef unsigned long ul;
typedef struct { long buf[64]; } jmp_buf_t;
int setjmp(void *);
void longjmp(void *, int);
static int sink;
__attribute__((noinline)) static ul id(ul v) { sink++; return v; }
__attribute__((noinline)) static long slow(long a, long b) { sink += 3; return a * 7 + b; }

struct tbl { long *arr; unsigned size; };
__attribute__((noinline)) static long *lookup_slow(struct tbl *t, long k) {
  static long none = -1;
  sink++;
  return k < 0 ? &none : &t->arr[k % t->size];
}

/* lua_geti's shape: a fast path through the array, a call on the other
   arm, and values live across the merge but not across the call. */
__attribute__((noinline)) static long geti(struct tbl *t, long n, long *out) {
  long *slot;
  long k = n - 1;
  if ((ul)k < t->size)
    slot = &t->arr[k];
  else
    slot = lookup_slow(t, n);
  long v = *slot;
  if (v & 1) { *out = v; return 1; }
  *out = v + n + k;
  return 0;
}

/* luaV_mod's shape: an early error exit, a fast path and a fix-up. */
__attribute__((noinline)) static long lmod(long m, long n) {
  if ((ul)(n + 1) <= 1u) {
    if (n == 0) return slow(m, 0);
    return 0;
  }
  long r = m % n;
  if (r != 0 && (r ^ n) < 0) r += n;
  return r;
}

/* Early exits before a loop with calls: the saves for the loop belong
   only on the path into it. */
__attribute__((noinline)) static long sum_calls(const long *p, int n, long bias) {
  if (n <= 0) return -1;
  if (n == 1) return p[0] + bias;
  long s = bias, t = 0;
  for (int i = 0; i < n; i++) { s += (long)id((ul)p[i]); t ^= s; }
  return s + t;
}

/* Many returns, some after calls and some not. */
__attribute__((noinline)) static int classify(int c, long a, long b) {
  switch (c) {
  case 0: return 0;
  case 1: return (int)a;
  case 2: { long x = slow(a, b); long y = slow(b, a); return (int)(x - y + a); }
  case 3: if (a > b) return 3; return (int)slow(a, b) + (int)b;
  case 4: return (int)(a * b);
  default: { long z = (long)id((ul)a); if (z == b) return 9; return (int)(z + b + c); }
  }
}

/* Recursion with an early exit: the base case touches no saved register. */
__attribute__((noinline)) static long fib(long n) {
  if (n < 2) return n;
  return fib(n - 1) + fib(n - 2);
}

/* A tail path: the function ends in a call on one arm. */
__attribute__((noinline)) static long tail(long a, long b, long c) {
  if (a < 0) return slow(b, c);
  long x = a + b, y = b * c;
  if (x > y) return slow(x, y) + a;
  return x - y;
}

/* setjmp: values must survive the longjmp back. */
static jmp_buf_t jb;
__attribute__((noinline)) static void thrower(int v) { if (v > 2) longjmp(&jb, v); sink += v; }
__attribute__((noinline)) static int catcher(int n) {
  volatile int got = 0;
  int base = n * 3;
  if (n == 0) return -5;
  if (setjmp(&jb) == 0) {
    for (int i = 0; i < n; i++) thrower(i);
    got = -1;
  } else {
    got = base + 1;
  }
  return got;
}

/* varargs with an early exit. */
__attribute__((noinline)) static long vsum(int n, ...) {
  if (n == 0) return 0;
  __builtin_va_list ap;
  __builtin_va_start(ap, n);
  long s = 0;
  for (int i = 0; i < n; i++) s += (long)id((ul)__builtin_va_arg(ap, long));
  __builtin_va_end(ap);
  return s;
}

/* alloca and a VLA behind an early exit. */
__attribute__((noinline)) static long dyn(int n, long seed) {
  if (n <= 0) return seed;
  long *a = __builtin_alloca(sizeof(long) * (unsigned)n);
  long vla[n];
  for (int i = 0; i < n; i++) { a[i] = (long)id((ul)(seed + i)); vla[i] = a[i] * 2; }
  long s = 0;
  for (int i = 0; i < n; i++) s += a[i] + vla[n - 1 - i];
  return s;
}

/* Stack alignment at calls on a wrapped path: a 16-byte aligned local
   and a long double passed through printf-family code. */
__attribute__((noinline)) static int aligned(int n, long double x) {
  if (n < 0) return 1;
  char buf[64];
  _Alignas(16) long q[2] = {n, n * 2};
  snprintf(buf, sizeof buf, "%.3Lf %ld", x * n, q[0] + q[1]);
  unsigned h = 0;
  for (char *p = buf; *p; p++) h = h * 31u + (unsigned char)*p;
  return (int)(h & 0x7fffffffu);
}

int main(void) {
  long arr[8] = {2, 3, 5, 8, 13, 21, 34, 55};
  struct tbl t = {arr, 8};
  ul acc = 0;
  long out;
  for (long n = -3; n < 20; n++) { acc += (ul)geti(&t, n, &out); acc += (ul)out; }
  printf("geti %lu\n", acc);
  acc = 0;
  for (long m = -9; m <= 9; m++)
    for (long n = -4; n <= 4; n++) acc = acc * 3u + (ul)lmod(m, n);
  printf("lmod %lu\n", acc);
  printf("sum %ld %ld %ld\n", sum_calls(arr, 0, 4), sum_calls(arr, 1, 4), sum_calls(arr, 8, 4));
  acc = 0;
  for (int c = 0; c < 8; c++) acc += (ul)classify(c, c * 5 - 3, 7 - c);
  printf("classify %lu\n", acc);
  printf("fib %ld\n", fib(22));
  printf("tail %ld %ld %ld\n", tail(-1, 4, 5), tail(9, 1, 2), tail(1, 3, 4));
  printf("catch %d %d %d\n", catcher(0), catcher(2), catcher(6));
  printf("vsum %ld %ld\n", vsum(0), vsum(4, 1L, 2L, 3L, 4L));
  printf("dyn %ld %ld\n", dyn(0, 5), dyn(7, 5));
  printf("aligned %d %d\n", aligned(-1, 1.5L), aligned(3, 2.25L));
  printf("sink %d\n", sink);
  return 0;
}
