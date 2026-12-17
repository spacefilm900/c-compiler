/* M44: the front end folds integer constants when it emits IR (the
   arithmetic, bitwise, shift, comparison and conversion instructions whose
   operands are all literals) and leaves out the all-zero getelementptr of
   a member at offset 0. This program checks the folded results at every
   integer width (wrap-around of unsigned and converted values, _Bool,
   __int128), the cases that must stay run-time operations (division by
   zero, INT_MIN / -1 and out-of-range shifts, each only reached when a
   volatile flag says so, which it never does), side effects next to
   constant operands, constant conditions in if, loops, switch, ?:, && and
   ||, constant bit-field stores, and members at offset 0 in unions,
   structs, packed and volatile records and atomic members. UB-free:
   checked with clang -fsanitize=undefined. Header-free: printf only. */
int printf(const char *, ...);

typedef unsigned long ul;
static ul acc = 1469598103934665603ul;
static void mix(ul x) { acc = (acc ^ x) * 1099511628211ul; }
static void mix128(unsigned __int128 x) { mix((ul)x); mix((ul)(x >> 64)); }

static volatile int never; /* always 0 */
static int calls;
static int side(int v) { calls++; return v; }

#define INT_MIN_ (-2147483647 - 1)
#define LONG_MIN_ (-9223372036854775807L - 1)

static void widths(void) {
  unsigned char uc = (unsigned char)(200 + 100);   /* 44 */
  signed char sc = (signed char)(127 + 1);         /* -128, impl-defined */
  unsigned short us = (unsigned short)(65535 + 2); /* 1 */
  short ss = (short)(32767 + 1);                   /* -32768 */
  unsigned ui = 4294967295u + 2u;                  /* 1 */
  unsigned ui2 = 0u - 1u;                          /* UINT_MAX */
  unsigned ui3 = 1u << 31;
  int i1 = 1 << 30;
  long l1 = LONG_MIN_;
  ul ul1 = 0ul - 1ul;
  ul ul2 = (ul)-1 >> 63;
  long l2 = -16L >> 2;                             /* -4, impl-defined */
  int i2 = -7 / 2, i3 = -7 % 2, i4 = 7 % -2;
  unsigned ui4 = (unsigned)INT_MIN_ / 4294967295u;
  long l3 = (long)INT_MIN_ * 2;
  int i5 = ~0, i6 = -(-2147483647), i7 = ~5 ^ 3;
  unsigned ui5 = -0x80000000u;
  printf("%d %d %d %d %u %u %u %d %ld %lu %lu %ld\n", uc, sc, us, ss, ui, ui2,
         ui3, i1, l1, ul1, ul2, l2);
  printf("%d %d %d %u %ld %d %d %d %u\n", i2, i3, i4, ui4, l3, i5, i6, i7, ui5);
  mix(uc); mix((ul)sc); mix(us); mix((ul)ss); mix(ui); mix(ui2); mix(ui3);
  mix((ul)l1); mix(ul1); mix(ul2); mix((ul)l2); mix((ul)l3);

  unsigned __int128 u128 = (unsigned __int128)1 << 100;
  unsigned __int128 m128 = (unsigned __int128)0 - 1;
  __int128 s128 = -(__int128)1;
  __int128 big = ((__int128)1 << 126) + (((__int128)1 << 126) - 1); /* max */
  unsigned __int128 w128 = m128 + 2;               /* 1 */
  mix128(u128); mix128(m128); mix128((unsigned __int128)s128);
  mix128((unsigned __int128)big); mix128(w128);
  mix128((unsigned __int128)(big / -1));
  mix128((unsigned __int128)(s128 >> 127));
  printf("%lu %lu %d\n", (ul)(u128 >> 64), (ul)(m128 >> 64), (int)(s128 < 0));

  _Bool b0 = (_Bool)256, b1 = (_Bool)(1 - 1), b2 = (_Bool)-1, b3 = (_Bool)0.5;
  _Bool b4 = !(3 > 2), b5 = !!7;
  printf("%d %d %d %d %d %d\n", b0, b1, b2, b3, b4, b5);
  mix(b0 + 2 * b1 + 4 * b2 + 8 * b3 + 16 * b4 + 32 * b5);
}

static void comparisons(void) {
  int r = 0;
  r = r * 2 + ((unsigned)-1 > 0);
  r = r * 2 + (-1 < 0u);       /* false: -1 converts to UINT_MAX */
  r = r * 2 + ((long)-1 < 0);
  r = r * 2 + (-1L < 0u);      /* true: 0u converts to long */
  r = r * 2 + (0ul - 1 > 5);
  r = r * 2 + ((signed char)-128 <= (signed char)127);
  r = r * 2 + ((unsigned char)255 == 255);
  r = r * 2 + ((__int128)-1 < 0);
  r = r * 2 + ((unsigned __int128)0 - 1 > 0);
  printf("cmp %d\n", r);
  mix((ul)r);
}

/* Never executed: these must stay run-time operations. */
static void undefined_if_reached(void) {
  if (never) {
    int z = 0;
    mix((ul)(1 / z));
    mix((ul)(7 / 0));
    mix((ul)(7 % 0));
    mix((ul)(7u / 0u));
    mix((ul)(INT_MIN_ / -1));
    mix((ul)(INT_MIN_ % -1));
    mix((ul)(LONG_MIN_ / -1L));
    mix((ul)(1 << 32));
    mix((ul)(1 << -1));
    mix((ul)(1L >> 64));
    mix((ul)((unsigned __int128)1 << 128));
  }
}

static int side_effects(void) {
  int before = calls;
  int a = (side(1), 3) + 4;           /* side is called; a == 7 */
  int b = sizeof(side(2)) * 2;        /* side is not called */
  int c = 0 && side(3);               /* not called */
  int d = 1 || side(4);               /* not called */
  int e = 1 && side(5);               /* called */
  int f = 0 || side(0);               /* called */
  int g = 1 ? side(6) : side(7);      /* side(6) only */
  int h = (side(8), 1) ? 2 : side(9); /* side(8) only */
  int k = -(side(2), 5) + ~(side(3), 0);
  printf("side %d %d %d %d %d %d %d %d %d calls %d\n", a, b, c, d, e, f, g, h, k,
         calls - before);
  mix((ul)(a + b + c + d + e + f + g + h + k + calls - before));
  return calls - before;
}

static void constant_control(void) {
  int n = 0;
  if (1) n += 1;
  if (0) n += 100;
  if (2 > 3) n += 1000; else n += 2;
  while (0) n += 10000;
  for (;;) { n += 4; if (n > 6) break; }
  do n += 8; while (0);
  switch (3) {
  case 1: n += 16; break;
  case 3: n += 32; /* fall through */
  case 4: n += 64; break;
  default: n += 128;
  }
  switch (1 + 1) { case 2: n += 256; }
  n += (1 < 2) ? 512 : 1024;
  for (int i = 0; i < (3 << 2); i += 1 + 1) n++;
  printf("ctl %d\n", n);
  mix((ul)n);
}

struct bits { unsigned u : 5; signed s : 3; unsigned long w : 40; _Bool b : 1; };

static void bitfields(void) {
  struct bits x = {0};
  x.u = 31; x.s = -3; x.w = 0xFFFFFFFFFFul; x.b = 2;
  int r1 = (x.u = 33);         /* stores 1 */
  int r2 = (x.s = 3);
  printf("bf %u %d %lu %d %d %d\n", x.u, x.s, (ul)x.w, x.b, r1, r2);
  mix(x.u); mix((ul)x.s); mix(x.w); mix(x.b);
}

union u { int i; float f; unsigned char c[4]; };
struct first { long a; int b; };
struct outer { struct first in; char tail; };
struct __attribute__((packed)) packed { char c; int i; };
struct __attribute__((packed)) packed0 { int i; char c; };
struct atom { _Atomic int a; int b; };
struct vol { volatile int v; int w; };

struct first gfirst = {5, 6};
long *gfirst_a = &gfirst.a;          /* constant initialiser */
int *gfirst_b = &gfirst.b;

static void members(void) {
  union u un;
  un.i = 0x01020304;
  int lo = un.c[0];
  struct outer o = {{7, 8}, 'x'};
  struct outer *po = &o;
  po->in.a += 10;
  struct packed p = {1, 2};
  struct packed0 p0 = {3, 'y'};
  struct packed0 *pp0 = &p0;
  pp0->i += 4;
  p.i += 5;
  struct atom at = {1, 2};
  at.a += 3;
  struct atom *pat = &at;
  pat->a++;
  struct vol vv = {9, 10};
  vv.v = vv.v * 2;
  printf("mem %d %ld %d %d %d %d %d %ld %d\n", lo, o.in.a, p.i, p0.i, (int)at.a,
         vv.v, vv.w, *gfirst_a, *gfirst_b);
  mix((ul)lo); mix((ul)o.in.a); mix((ul)p.i); mix((ul)p0.i); mix((ul)at.a);
  mix((ul)vv.v);
}

static void pointers(void) {
  int arr[8] = {0, 1, 2, 3, 4, 5, 6, 7};
  int *p = arr + 6;
  p = p - 2;
  p -= 1;
  p += -1;
  int *q = &arr[1 + 1];
  printf("ptr %d %d %ld\n", *p, *q, (long)(q - p));
  mix((ul)*p); mix((ul)*q);
}

int main(void) {
  widths();
  comparisons();
  undefined_if_reached();
  side_effects();
  constant_control();
  bitfields();
  members();
  pointers();
  printf("acc %lu\n", acc);
  return 0;
}
