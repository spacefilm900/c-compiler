/* M21: register allocation for hot loops at -O1 (regalloc/cost.rs,
   coalesce.rs second chance). Covered: loops with
   more loop-carried values than registers (spill choice by estimated
   frequency), values live across calls in loops (callee-saved homes and
   caller-saved saves), nested loops whose inner body is cold, values
   that share a register by exact liveness and an address folded at a
   use where another value lives in that register, phi swaps and
   rotations on back edges, a longest_match-style search loop, a
   switch interpreter, and computed-goto interpreters (GNU labels as
   values) with many variables, several handlers per opcode, a variable
   whose value is passed unchanged, more variables than registers, and
   calls and floating point in handlers. mem2reg keeps the variables of
   the computed-goto interpreters in memory (they would need phis in
   blocks an indirectbr reaches), so those check that the allocator's
   new choices around them stay correct, not indirectbr phi homes. */
int printf(const char *, ...);

static unsigned long h = 1469598103934665603ul;
static void mix(long v) { h = (h ^ (unsigned long)v) * 1099511628211ul; }

static int calls;
__attribute__((noinline)) static long id(long v) { calls++; return v; }
__attribute__((noinline)) static double fid(double v) { calls++; return v; }

/* Fourteen values carried round one loop. */
static unsigned long pressure(long n) {
  unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, i8 = 8, i9 = 9,
       i10 = 10, i11 = 11, i12 = 12, i13 = 13, i14 = 14;
  for (long i = 0; i < n; i++) {
    a += b ^ (unsigned long)i; b += c; c ^= d + (unsigned long)i; d += e; e -= f; f += g ^ a;
    g += i8; i8 ^= i9; i9 += i10; i10 -= i11 + b; i11 += i12;
    i12 ^= i13 * 3; i13 += i14; i14 += a >> 3;
  }
  return a + b + c + d + e + f + g + i8 + i9 + i10 + i11 + i12 + i13 + i14;
}

/* The same with a call in the loop, so values cross it. */
static unsigned long pressure_calls(long n) {
  unsigned long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, k = 8, m = 9, p = 10;
  for (long i = 0; i < n; i++) {
    a += (unsigned long)id((long)b); b ^= c + (unsigned long)i; c += d; d -= e; e += (unsigned long)id((long)f) ^ g;
    f += g; g ^= k; k += m; m -= p; p += a & 15;
    if (i % 7 == 3) a = (unsigned long)id((long)(a + p));
  }
  return a ^ b ^ c ^ d ^ e ^ f ^ g ^ k ^ m ^ p;
}

/* Floating accumulators across calls in a loop. */
static double fsum(int n) {
  double s = 0, t = 1, u = 0.5;
  for (int i = 0; i < n; i++) {
    s += t * u; t = fid(t * 1.0001); u = u * 0.999 + 0.001 * i;
  }
  return s + t + u;
}

/* A hot outer loop with a cold, deeper inner loop (as in zlib's
   longest_match). */
static int longest(const unsigned char *w, int len, int start, int chain) {
  int best = 2, best_at = -1;
  unsigned char e0 = w[start + best - 1], e1 = w[start + best];
  for (int cur = start - 1; cur >= 0 && chain-- > 0; cur--) {
    if (w[cur + best] != e1 || w[cur + best - 1] != e0 || w[cur] != w[start])
      continue;
    int l = 0;
    while (start + l < len && w[cur + l] == w[start + l] && l < 64) l++;
    if (l > best) {
      best = l; best_at = cur;
      if (start + best < len) { e0 = w[start + best - 1]; e1 = w[start + best]; }
    }
  }
  return best * 1000 + best_at;
}

/* Values rotated and swapped on the back edge. */
static long rotate(int n) {
  long x = 1, y = 2, z = 3, w = 4;
  for (int i = 0; i < n; i++) {
    long t = x; x = y; y = z; z = w; w = t + i;
    if (i & 1) { t = x; x = z; z = t; }
  }
  return x * 1000003 + y * 10007 + z * 101 + w;
}

/* Pointers and indices used by address folds in a loop, with many
   short values around them. */
static long walk(const long *p, const int *ix, int n) {
  long s = 0, q = 0;
  const long *base = p;
  for (int i = 0; i < n; i++) {
    long v = base[ix[i]];
    long u = p[(i * 7) % n];
    s += v * (i | 1);
    q ^= u + s;
    if ((v ^ u) & 1) s -= q >> 2;
  }
  return s ^ q;
}

/* A switch interpreter: every arm is equally likely to the estimate. */
static long vm_switch(const unsigned char *code, int len, long n) {
  long acc = 0, r1 = 1, r2 = 2, cnt = n;
  int pc = 0;
  for (;;) {
    switch (code[pc++]) {
    case 0: acc += r1; break;
    case 1: r1 = r1 * 5 % 1009; break;
    case 2: r2 ^= acc; break;
    case 3: if (--cnt > 0) pc = 0; break;
    case 4: acc -= id(r2 & 255); break;
    default: return acc + r1 * 3 + r2 * 7;
    }
    if (pc >= len) pc = 0;
  }
}

/* Computed goto with a replicated dispatch and many variables. */
static long vm_goto(const unsigned char *code, long n) {
  static void *tab[] = {&&inc, &&dec, &&add, &&jnz, &&halt, &&mul, &&swap, &&call, &&flt, &&nop};
  const unsigned char *pc = code;
  long acc = 0, b = 1, c = 3, cnt = n, steps = 0, k1 = 5, k2 = 9, k3 = 11, k4 = 13, k5 = 17;
  double f = 1.0;
#define NEXT goto *tab[*pc++]
  NEXT;
inc: acc++; steps++; k1 += acc & 3; NEXT;
dec: cnt--; steps++; k2 ^= cnt; NEXT;
add: acc += b + c; c ^= acc & 7; steps++; k3 += k1; NEXT;
mul: b = (b * 3) % 1000003; steps++; k4 -= b & 1; NEXT;
swap: { long t = b; b = c; c = t; } steps++; k5 += k2 & 7; NEXT;
call: acc = id(acc) + id(k5 & 3); steps++; NEXT;
flt: f = f * 1.5 + (double)(acc & 7); if (f > 1e6) f = 1.0; steps++; NEXT;
nop: NEXT;
jnz: steps++; if (cnt > 0) pc = code; NEXT;
halt:
  return acc * 31 + b * 7 + c + steps + k1 + k2 * 3 + k3 * 5 + k4 * 7 + k5 * 11 + (long)f;
#undef NEXT
}

/* Computed goto where several labels share a handler and a variable is
   passed through unchanged by most handlers. */
static int vm_goto2(const char *s) {
  static void *tab[] = {&&end, &&digit, &&alpha, &&other};
  int digits = 0, alphas = 0, others = 0, last = -1, i = 0;
  unsigned long hash = 7;
  unsigned char ch;
#define CLS(x) ((x) == 0 ? 0 : ((x) >= '0' && (x) <= '9') ? 1 : \
                (((x) | 32) >= 'a' && ((x) | 32) <= 'z') ? 2 : 3)
#define NEXT2 ch = (unsigned char)s[i++]; goto *tab[CLS(ch)]
  NEXT2;
digit: digits++; hash = hash * 31 + ch; last = 1; NEXT2;
alpha: alphas++; hash = hash * 37 + ch; last = 2; NEXT2;
other: others++; last = 3; NEXT2;
end:
  return (int)(hash % 100003) + digits * 1000000 + alphas * 10000 + others * 100 + last;
#undef NEXT2
#undef CLS
}

int main(void) {
  static unsigned char win[4096];
  static long arr[512];
  static int ix[512];
  unsigned s = 12345;
  for (int i = 0; i < 4096; i++) { s = s * 1103515245u + 12345u; win[i] = (unsigned char)("abcab"[(s >> 16) % 5]); }
  for (int i = 0; i < 512; i++) { arr[i] = (long)i * 2654435761u % 1000; ix[i] = (i * 37) % 512; }
  mix((long)pressure(1000));
  mix((long)pressure(0));
  mix((long)pressure_calls(500));
  mix((long)(fsum(300) * 1000));
  for (int st = 100; st < 4000; st += 397) mix(longest(win, 4096, st, 64));
  mix(rotate(1001));
  mix(walk(arr, ix, 512));
  unsigned char code[] = {0, 1, 2, 4, 0, 3, 9};
  mix(vm_switch(code, 7, 300));
  unsigned char prog[] = {0, 2, 5, 6, 7, 8, 9, 2, 1, 3, 4};
  mix(vm_goto(prog, 1000));
  mix(vm_goto(prog, 1));
  mix(vm_goto2("Hello, World 2026! abc123 xyz"));
  mix(vm_goto2(""));
  printf("%lu %d\n", h, calls);
  return 0;
}
