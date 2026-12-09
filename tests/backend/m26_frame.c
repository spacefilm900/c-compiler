/* M26: frame layout. At -O1 the frame is laid out again by access weight
   (hot slots next to %rsp or %rbp) and spilled values whose live ranges
   are disjoint share a slot. This program has big frames with hot loop
   spills next to large and over-aligned locals, one-past-the-end pointers
   into local arrays (an address at the boundary of two frame objects),
   16-byte values (`__int128`, `long double`), floating-point conversions
   (the x87 scratch area), a thread-local, a variadic function (register
   save area), many returns restoring callee-saved registers, and phases
   of many short-lived values that stay in memory. */
int printf(const char *, ...);

typedef unsigned long ul;

static int sink;
static _Thread_local ul tls_count;
__attribute__((noinline)) static void touch(ul v) { sink += (int)(v & 7); }
__attribute__((noinline)) static ul id(ul v) { return v; }
__attribute__((noinline)) static void fill(ul *p, int n, ul s) {
  for (int i = 0; i < n; i++) p[i] = s * (ul)(i + 3) ^ (ul)i;
}

struct rec { ul a, b, c; int k; };

/* A big array, an over-aligned local and many values live in a loop that
   calls: the loop's spill slots become the hot objects. */
__attribute__((noinline)) static ul big_frame(const ul *v, int n) {
  ul buf[300];
  _Alignas(32) ul wide[4] = { 1, 2, 3, 4 };
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4], f = v[5], g = v[6], h = v[7];
  fill(buf, 300, a);
  ul acc = 0;
  for (int i = 0; i < n; i++) {
    acc += buf[i % 300] * a + b;
    a = a * 3 + c; b ^= d + (ul)i; c += e; d = d * 5 + f; e ^= g; f += h; g = g * 7 + 1;
    h ^= acc;
    touch(acc);
    wide[i & 3] += acc;
  }
  /* One-past-the-end pointers into the local arrays. */
  ul s = 0;
  for (ul *p = buf, *end = buf + 300; p < end; p++) s += *p;
  for (ul *p = wide, *end = wide + 4; p != end; p++) s ^= *p;
  return acc + s + a + b + c + d + e + f + g + h + ((ul)wide & 31);
}

/* Two phases of many values: those of the first are dead before the
   second starts, so they can share slots. */
__attribute__((noinline)) static ul phases(const ul *v) {
  ul x0 = v[0] + 1, x1 = v[1] + 2, x2 = v[2] + 3, x3 = v[3] + 4, x4 = v[4] + 5,
     x5 = v[5] + 6, x6 = v[6] + 7, x7 = v[7] + 8, x8 = v[8] + 9, x9 = v[9] + 10;
  touch(x0); touch(x1);
  ul r1 = x0 * x1 + x2 * x3 + x4 * x5 + x6 * x7 + x8 * x9;
  touch(r1);
  r1 += id(x0 ^ x9) + id(x1 ^ x8) + id(x2 ^ x7) + id(x3 ^ x6) + id(x4 ^ x5);
  ul y0 = id(r1) + 11, y1 = id(r1 >> 1) + 12, y2 = id(r1 >> 2) + 13, y3 = id(r1 >> 3) + 14,
     y4 = id(r1 >> 4) + 15, y5 = id(r1 >> 5) + 16, y6 = id(r1 >> 6) + 17,
     y7 = id(r1 >> 7) + 18, y8 = id(r1 >> 8) + 19, y9 = id(r1 >> 9) + 20;
  touch(y9);
  ul r2 = y0 * y9 + y1 * y8 + y2 * y7 + y3 * y6 + y4 * y5;
  r2 += id(y0) + id(y1) + id(y2) + id(y3) + id(y4) + id(y5) + id(y6) + id(y7) + id(y8);
  return r1 ^ r2;
}

/* 16-byte values, conversions through the x87 scratch area, and a
   thread-local, in a function with a frame of its own. */
__attribute__((noinline)) static long double wide_values(const ul *v, int n) {
  /* Unsigned, so the recurrence wraps in a defined way. */
  unsigned __int128 big = (unsigned __int128)v[0] << 64 | v[1];
  long double ld = 1.0L;
  double dsum = 0;
  ul local[40];
  fill(local, 40, v[2]);
  for (int i = 0; i < n; i++) {
    big = big * 3 + (__int128)local[i % 40];
    ld = ld * 1.0001L + (long double)(local[(i * 7) % 40] & 255);
    dsum += (double)(ul)((big >> 70) & 0xffff) + (double)i;
    tls_count += (ul)dsum & 1;
    touch((ul)big);
  }
  return ld + (long double)dsum + (long double)(ul)(big >> 3) + (long double)tls_count;
}

/* Many returns, each restoring the callee-saved registers. */
__attribute__((noinline)) static ul many_returns(const ul *v, int k) {
  ul a = id(v[0]), b = id(v[1]), c = id(v[2]), d = id(v[3]), e = id(v[4]), f = id(v[5]);
  switch (k % 7) {
  case 0: return a + id(b);
  case 1: return b * id(c) + a;
  case 2: return c ^ id(d) ^ b;
  case 3: return d + id(e) + c;
  case 4: return e - id(f) + d;
  case 5: return f * id(a) + e;
  default: break;
  }
  struct rec r = { a, b, c, (int)d };
  touch(r.a + r.b);
  return r.c + (ul)r.k + e + f;
}

/* A variadic function keeps its frame pointer and its register save
   area. */
__attribute__((noinline)) static ul vsum(int n, ...) {
  __builtin_va_list ap;
  ul hot[6] = { 0 };
  __builtin_va_start(ap, n);
  for (int i = 0; i < n; i++) hot[i % 6] += __builtin_va_arg(ap, ul) * (ul)(i + 1);
  __builtin_va_end(ap);
  return hot[0] + hot[1] * 3 + hot[2] * 5 + hot[3] * 7 + hot[4] * 11 + hot[5] * 13;
}

int main(void) {
  ul v[16];
  for (int i = 0; i < 16; i++) v[i] = (ul)(i * 2654435761u) ^ 0x9e3779b9ul;
  printf("big_frame %lu\n", big_frame(v, 2000));
  printf("phases %lu\n", phases(v));
  long double w = wide_values(v, 500);
  printf("wide_values %.6Le\n", w);
  ul m = 0;
  for (int k = 0; k < 14; k++) m = m * 31 + many_returns(v + (k & 3), k);
  printf("many_returns %lu\n", m);
  printf("vsum %lu\n", vsum(9, 1ul, 2ul, 3ul, 4ul, 5ul, 6ul, 7ul, 8ul, 9ul));
  printf("sink %d tls %lu\n", sink, tls_count);
  return 0;
}
