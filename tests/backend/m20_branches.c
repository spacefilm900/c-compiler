/* M20: branches on booleans at -O1. `!`, `&&`, `||` and conditions kept in
   an `int` become compare-and-jump (opt/branch.rs), boolean phis are
   threaded, and loops are rotated so the latch tests the condition
   (peephole.rs). Covered: side effects in every operand position (calls
   counted, `++` in conditions), volatile reads in loop conditions, nested
   and rotated loops with break and continue, irreducible flow from goto
   into a loop, switch inside and around conditions, NaN and signed zero
   in every floating compare with `!` around it, unsigned, pointer, char,
   64-bit and 128-bit compares, and boolean values that are both branched
   on and stored. */
int printf(const char *, ...);

static unsigned h = 2166136261u;
static void mix(long v) { h = (h ^ (unsigned)v) * 16777619u; }

static int calls;
__attribute__((noinline)) static int t(int v) { calls++; return v; }

static int chains(int a, int b, int c) {
  int r = 0;
  if (!(a && b)) r |= 1;
  if (a || b) r |= 2;
  if (!(a || b || c)) r |= 4;
  if (a && (b || c)) r |= 8;
  if ((a && b) || (!b && c)) r |= 16;
  if (!!a) r |= 32;
  if (!(!a || !b)) r |= 64;
  int s = a < b;
  if (s) r |= 128;
  if (!s) r |= 256;
  int u = (a > 1 && b > 2);
  mix(u);
  if (u) r |= 512;
  return r;
}

static int effects(int a, int b) {
  int r = 0;
  calls = 0;
  if (t(a) && t(b)) r += 1;
  if (t(a) || t(b)) r += 2;
  if (!(t(a) && t(b)) || t(a + b)) r += 4;
  int x = a, y = b;
  if (x++ && y++) r += 8;
  if (x-- || y--) r += 16;
  return r * 100 + calls * 10 + x + y;
}

static double fv[] = {0.0, -0.0, 1.0, -1.5, 2.5, 1e300, -1e-300, 0.0};

static int floats(double x, double y) {
  int r = 0;
  if (!(x < y)) r |= 1;
  if (!(x <= y)) r |= 2;
  if (!(x > y)) r |= 4;
  if (!(x >= y)) r |= 8;
  if (!(x == y)) r |= 16;
  if (!(x != y)) r |= 32;
  if (x < y && !(x == y)) r |= 64;
  if (x != x || y != y) r |= 128;
  if (!(x < y) && !(x > y) && !(x == y)) r |= 256;
  float fx = (float)x, fy = (float)y;
  if (!(fx < fy) || fx == fy) r |= 512;
  return r;
}

static volatile int vcount;
static volatile int vflag;

static long loops(int n) {
  long s = 0;
  for (int i = 0; i < n; i++)
    for (int j = i; j < n && j < i + 5; j++) {
      if (j == 3) continue;
      if (i * j > 40) break;
      s += i ^ j;
    }
  int k = 0;
  while (k < n && (k & 7) != 7) k++;
  s += k;
  do { s += k; k -= 3; } while (k > 0 && !(k == 4));
  vcount = n;
  while (vcount--) s += 2;
  vflag = 0;
  while (!vflag) { s++; if (s % 5 == 0) vflag = 1; }
  for (unsigned u = 10; u-- > 0;) s += u;
  return s;
}

static int irreducible(int n, int enter) {
  int s = 0, i = 0;
  if (enter) goto mid;
  while (i < n) {
    s += 3;
  mid:
    s += i;
    i++;
    if (s > 1000 && !(i & 1)) goto out;
  }
out:
  return s;
}

static int switches(int v, int w) {
  int r = 0;
  for (int i = 0; i < 6; i++) {
    switch (v + i) {
    case 0:
      if (w > 0 && i < 3) r += 1;
      break;
    case 1:
    case 2:
      if (!(w & 1) || i == 4) r += 10;
      else continue;
      break;
    case 5:
      r += (w > 3 || i > 2) ? 100 : 1000;
      break;
    default:
      if (v == w) goto done;
      r += 7;
    }
    r += 2;
  }
done:
  switch (!(v < w)) {
  case 0: r += 5; break;
  case 1: r += 9; break;
  }
  switch ((v > 0) && (w > 0)) {
  case 1: r *= 2; break;
  default: break;
  }
  return r;
}

static int widths(unsigned a, unsigned b, long long c, unsigned char d, char *p, char *q, __int128 e) {
  int r = 0;
  if (!(a < b)) r |= 1;
  if (a > 100u || b <= 3u) r |= 2;
  if (!(c < 0) && c != 5) r |= 4;
  if (!(d == 200) || d < 10) r |= 8;
  if (p && !(p < q)) r |= 16;
  if (!p || *p == 'x') r |= 32;
  if (!(e > (__int128)c * 1000000007) || e == 0) r |= 64;
  return r;
}

int main(void) {
  for (int a = -1; a <= 3; a++)
    for (int b = -1; b <= 3; b++)
      for (int c = 0; c <= 1; c++) mix(chains(a, b, c));
  for (int a = 0; a <= 2; a++)
    for (int b = 0; b <= 2; b++) mix(effects(a, b));
  double nan = __builtin_nan("");
  for (int i = 0; i < 8; i++)
    for (int j = 0; j < 8; j++) {
      double x = i == 7 ? nan : fv[i], y = j == 7 ? nan : fv[j];
      mix(floats(x, y));
    }
  for (int n = 0; n < 12; n++) mix(loops(n));
  for (int n = 0; n < 40; n += 7) {
    mix(irreducible(n, 0));
    mix(irreducible(n, 1));
  }
  for (int v = -1; v < 7; v++)
    for (int w = 0; w < 5; w++) mix(switches(v, w));
  char buf[4] = "xyz";
  unsigned uv[] = {0, 3, 4, 101, 0xffffffffu};
  for (int i = 0; i < 5; i++)
    for (int j = 0; j < 5; j++)
      mix(widths(uv[i], uv[j], (long long)i * 3 - 6 + j, (unsigned char)(i * 50 + j),
                 i ? buf + (i & 1) : 0, buf + (j & 1), (__int128)(i - 2) * ((__int128)1 << (j * 20))));
  printf("%u\n", h);
  return 0;
}
