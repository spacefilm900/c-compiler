/* M25: register pressure. Functions where `%rbp` becomes a home and the
   frame pointer goes (locals, arrays and spill slots then addressed from
   `%rsp`, with stack arguments, `byval` structs and struct returns that
   move `%rsp` around calls), next to ones that keep a frame pointer (a
   VLA, `alloca`, varargs); variable shift counts in loops; and values in
   caller-saved homes that cross many calls, defined by instructions, by
   phis and as parameters, whose save slot is written once at the
   definition. */
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

typedef unsigned long ul;

struct big { ul a, b, c, d; };
struct pair { int x, y; };

static int sink;
__attribute__((noinline)) static void touch(ul v) { sink += (int)(v & 7); }
__attribute__((noinline)) static ul id(ul v) { return v; }

__attribute__((noinline)) static ul many(ul a, ul b, ul c, ul d, ul e,
                                           ul f, ul g, ul h, ul i) {
  return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * i;
}

__attribute__((noinline)) static struct big make(ul s) {
  struct big r = { s, s * 2, s * 3, s * 4 };
  return r;
}

__attribute__((noinline)) static ul take(struct big v, struct pair p) {
  return v.a - v.b + v.c * v.d + p.x * p.y;
}

/* Many values live across a loop with calls: the pool and %rbp fill up. */
__attribute__((noinline)) static ul pressure(const ul *v, int n) {
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4], f = v[5], g = v[6];
  ul local[8];
  for (int i = 0; i < 8; i++) local[i] = v[i] * (i + 1);
  ul acc = 0;
  for (int i = 0; i < n; i++) {
    acc += a * i + b - c + (d ^ i) + (e << (i & 3)) + f * g + local[i & 7];
    if ((i & 15) == 3) acc += many(a, b, c, d, e, f, g, acc, i);
    if ((i & 31) == 7) {
      struct big s = make(acc & 0xff);
      struct pair p = { i, (int)(a & 0xff) };
      acc ^= take(s, p);
    }
    local[i & 7] += acc & 3;
    a += 1; g -= 1;
  }
  return acc + a + b + c + d + e + f + g + local[3];
}

/* A variable shift count in a loop. */
__attribute__((noinline)) static unsigned crc(const unsigned char *p, int n,
                                              unsigned k) {
  unsigned h = 0xffffffffu;
  for (int i = 0; i < n; i++) {
    unsigned s = (p[i] + k) & 31;
    h = (h << s | h >> ((32 - s) & 31)) ^ p[i];
    h ^= (unsigned)((long)h >> (s & 7));
  }
  return ~h;
}

/* Caller-saved homes crossing many calls: instruction results, a phi and
   parameters. */
__attribute__((noinline)) static ul crossers(ul x, ul y, int n) {
  ul t = x * 3 + 1, u = y ^ 0x55;
  ul phi = 0;
  for (int i = 0; i < n; i++) {
    phi = (i & 1) ? t + i : u - i;
    touch(phi);
    touch(t);
    touch(u + x);
    phi += id(y) + id(x) + id(t);
    t += phi & 1;
  }
  return phi + t + u + x + y;
}

/* Frame pointer kept: VLA, alloca, varargs. */
__attribute__((noinline)) static ul vla(int n) {
  ul buf[n];
  for (int i = 0; i < n; i++) buf[i] = id(i) * i;
  ul s = 0;
  for (int i = 0; i < n; i++) s += buf[i];
  return s;
}

__attribute__((noinline)) static ul with_alloca(int n) {
  ul *buf = __builtin_alloca(n * sizeof(ul));
  for (int i = 0; i < n; i++) buf[i] = id(i) + 1;
  ul s = 0;
  for (int i = 0; i < n; i++) s = s * 3 + buf[i];
  return s;
}

__attribute__((noinline)) static ul sum(int n, ...) {
  va_list ap;
  va_start(ap, n);
  ul s = 0;
  for (int i = 0; i < n; i++) s += va_arg(ap, ul) * (i + 1);
  va_end(ap);
  return s;
}

/* Recursion with values live across the recursive calls. */
__attribute__((noinline)) static ul rec(ul n, ul a, ul b) {
  if (n <= 1) return a + b;
  ul l = rec(n - 1, a + 1, b * 2 % 1000003);
  ul r = rec(n - 2, b, a);
  return (l ^ r) + n * a - b;
}

int main(void) {
  ul v[8] = { 3, -7, 11, 1 << 20, -5, 9, 13, 2 };
  unsigned char bytes[200];
  for (int i = 0; i < 200; i++) bytes[i] = (unsigned char)(i * 37 + 11);
  printf("pressure %lu\n", pressure(v, 300));
  printf("crc %u %u\n", crc(bytes, 200, 5), crc(bytes, 7, 31));
  printf("crossers %lu\n", crossers(17, -4, 100));
  printf("vla %lu alloca %lu\n", vla(37), with_alloca(21));
  printf("sum %lu\n", sum(5, 1UL, 2UL, 3UL, 4UL, 5UL));
  printf("rec %lu\n", rec(18, 1, 2));
  printf("many %lu\n", many(1, 2, 3, 4, 5, 6, 7, 8, 9));
  printf("sink %d\n", sink);
  return 0;
}
