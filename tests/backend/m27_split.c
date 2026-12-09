/* M27: live-range splitting around loops. At -O1 a value defined before a
   loop and spilled by linear scan may live in a register inside the loop
   (loaded once at the end of the preheader) while it stays in its slot
   elsewhere, and a value that holds a register through the loop but is
   barely used there may give it up. This program has loops under heavy
   register pressure with invariants used on hot paths and values used
   only on cold paths, nested and sibling loops, loops with calls (only
   callee-saved registers survive them), loops left by break and return,
   invariants used again after the loop, pointer invariants folded into
   addresses, small integer types, and a chain walk shaped like zlib's
   longest_match. */
int printf(const char *, ...);

typedef unsigned long ul;
typedef unsigned int ui;
typedef unsigned short us;
typedef unsigned char uc;

static int sink;
__attribute__((noinline)) static void touch(ul v) { sink += (int)(v & 7); }
__attribute__((noinline)) static ul id(ul v) { return v; }

struct state {
  uc *window;
  us *prev;
  ui wmask, limit_base, nice, good, chain, strstart;
  ui match_start;
};

/* The shape of longest_match: a chain walk whose hot path uses a few
   invariants, with a cold path (a byte-compare loop) that uses others. */
__attribute__((noinline)) static ui chain_walk(struct state *s, ui cur_match) {
  ui chain_length = s->chain;
  uc *scan = s->window + s->strstart;
  uc *match;
  int len;
  int best_len = 2;
  int nice_match = (int)s->nice;
  ui limit = s->strstart > 40 ? s->strstart - 40 : 0;
  us *prev = s->prev;
  ui wmask = s->wmask;
  uc *strend = s->window + s->strstart + 32;
  uc scan_end1 = scan[best_len - 1];
  uc scan_end = scan[best_len];
  if (s->strstart >= s->good) chain_length >>= 1;
  do {
    match = s->window + cur_match;
    if (match[best_len] != scan_end || match[best_len - 1] != scan_end1 ||
        *match != *scan || *++match != scan[1])
      continue;
    scan += 2, match++;
    do {
    } while (*++scan == *++match && *++scan == *++match && *++scan == *++match &&
             *++scan == *++match && scan < strend);
    len = 32 - (int)(strend - scan);
    scan = strend - 32;
    if (len > best_len) {
      s->match_start = cur_match;
      best_len = len;
      if (len >= nice_match) break;
      scan_end1 = scan[best_len - 1];
      scan_end = scan[best_len];
    }
  } while ((cur_match = prev[cur_match & wmask]) > limit && --chain_length != 0);
  return (ui)best_len + s->match_start * 1000u;
}

/* Many invariants used in a call-free loop, more than there are
   registers; some used again after the loop, some only before it. */
__attribute__((noinline)) static ul invariants(const ul *v, int n) {
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4], f = v[5], g = v[6], h = v[7];
  ul i0 = v[8], i1 = v[9], i2 = v[10], i3 = v[11], i4 = v[12], i5 = v[13];
  ul pre = a * b + c * d + e * f + g * h + i0 * i1 + i2 * i3 + i4 * i5;
  ul acc = pre;
  for (int i = 0; i < n; i++) {
    acc += (a ^ (ul)i) + (b & acc) + c * (ul)i + (d | (ul)i) + e - f;
    acc ^= g + h + i0;
    if ((acc & 15) == 3) acc += i1 + i2;
    if ((acc & 255) == 7) acc -= i3 * i4 + i5;
  }
  return acc + a + i5 * 3 + h;
}

/* Nested and sibling loops; the inner loop calls, so only callee-saved
   registers can carry an invariant across it. */
__attribute__((noinline)) static ul nested(const ul *v, int n, int m) {
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4], f = v[5], g = v[6], h = v[7], k = v[8];
  ul acc = 0;
  for (int i = 0; i < n; i++) {
    for (int j = 0; j < m; j++) {
      acc += a * (ul)j + b + (c ^ acc) + d;
      acc ^= e + f * (ul)i;
    }
    for (int j = 0; j < m; j++) {
      acc += g + h * (ul)j + k;
      if ((acc & 63) == 9) touch(acc);
    }
    acc += id(a + b + c + d + e + f + g + h + k);
  }
  return acc;
}

/* Loops left early by break and by return, with values used after. */
__attribute__((noinline)) static long exits(const int *p, int n, int key, int k2, int k3) {
  int a = p[0], b = p[1], c = p[2], d = p[3], e = p[4], f = p[5], g = p[6];
  long acc = a + b;
  int i = 0;
  for (; i < n; i++) {
    acc += (p[i] ^ key) + a * i + (b & i) + (c | i) + d - e + f * g;
    if (p[i] == k2) break;
    if (p[i] == k3) return acc * 7 + i + a + g;
  }
  for (int j = 0; j < i; j++) {
    acc -= (p[j] & key) + c + e;
    if (acc < -1000000000L) break;
  }
  return acc + i + b + f;
}

/* Small integer and pointer invariants; a table pointer used as a base
   inside the loop (an address fold through the loop's register). */
__attribute__((noinline)) static ui small_types(const uc *t, const us *u, int n, uc m8, us m16, ui m32) {
  const uc *tp = t + 5;
  const us *up = u + 3;
  uc x8 = (uc)(m8 + 1);
  us x16 = (us)(m16 * 3);
  ui acc = m32;
  ul big = (ul)m32 << 20;
  for (int i = 0; i < n; i++) {
    acc += tp[i & 31] ^ x8;
    acc += (ui)(up[i & 15] & x16);
    acc ^= (ui)(big >> (i & 7));
    acc += (ui)(signed char)tp[(i * 7) & 31];
    acc = acc * 2654435761u + m8 + m16;
  }
  return acc ^ x8 ^ x16;
}

/* A first loop with many accumulators keeps the invariants in memory;
   the second loop, with few values of its own, has registers to spare
   for them (and a cheap value used only on its cold path). */
__attribute__((noinline)) static ul two_phases(const ul *v, int n, int rare) {
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4], f = v[5], g = v[6], h = v[7];
  ul s0 = 1, s1 = 2, s2 = 3, s3 = 4, s4 = 5, s5 = 6, s6 = 7, s7 = 8, s8 = 9, s9 = 10;
  for (int i = 0; i < n; i++) {
    s0 += s1 * 3; s1 ^= s2 + (ul)i; s2 += s3 >> 1; s3 = s3 * 5 + s4; s4 ^= s5;
    s5 += s6 | 1; s6 = s6 * 7 + s7; s7 ^= s8 + 3; s8 += s9; s9 = s9 * 9 + s0;
  }
  ul cold = id(s0 + s9);
  ul acc = s0 ^ s1 ^ s2 ^ s3 ^ s4 ^ s5 ^ s6 ^ s7 ^ s8 ^ s9;
  for (int i = 0; i < n; i++) {
    acc += (a ^ (ul)i) + (b & acc) + c * (ul)i + (d | acc) + e - f + (g ^ h);
    if (i == rare) acc += cold;
  }
  ul *w = (ul *)v + 8;
  for (int i = 0; i < n; i++) {
    acc += w[i & 7] * a + w[(i + 1) & 7] + b;
    if ((acc & 7) == 1) acc ^= c;
  }
  return acc;
}

/* The same in a loop that calls: only callee-saved registers can carry
   the invariants across the call. */
__attribute__((noinline)) static ul two_phases_call(const ul *v, int n) {
  ul a = v[0], b = v[1], c = v[2], d = v[3], e = v[4];
  ul s0 = 1, s1 = 2, s2 = 3, s3 = 4, s4 = 5, s5 = 6, s6 = 7, s7 = 8, s8 = 9, s9 = 10;
  for (int i = 0; i < n; i++) {
    s0 += s1 * 3; s1 ^= s2 + (ul)i; s2 += s3 >> 1; s3 = s3 * 5 + s4; s4 ^= s5;
    s5 += s6 | 1; s6 = s6 * 7 + s7; s7 ^= s8 + 3; s8 += s9; s9 = s9 * 9 + s0;
  }
  ul acc = s0 ^ s1 ^ s2 ^ s3 ^ s4 ^ s5 ^ s6 ^ s7 ^ s8 ^ s9;
  for (int i = 0; i < n; i++) {
    acc += (a ^ (ul)i) + (b & acc) + c * (ul)i + d + e;
    acc = id(acc);
  }
  return acc + a;
}

/* A loop whose preheader is the entry block, values live across it from
   parameters, and an invariant passed to a call inside the loop. */
__attribute__((noinline)) static ul params(ul a, ul b, ul c, ul d, ul e, ul f) {
  ul acc = 0;
  for (ul i = 0; i < 200; i++) {
    acc += a * i + b + (c ^ i) + d * e + f;
    if ((i & 31) == 0) acc += id(a + f);
  }
  return acc + a + f;
}

int main(void) {
  static uc window[8192];
  static us prevt[4096];
  for (int i = 0; i < 4096; i++) {
    window[i] = (uc)((i * 7 + i / 13) & 3);
    prevt[i] = (us)(i > 3 ? (i * 5 + 1) % i : 0);
  }
  struct state s = { window, prevt, 4095, 0, 30, 8, 64, 2000, 0 };
  ui r = 0;
  for (ui st = 100; st < 3000; st += 97) {
    s.strstart = st;
    r = r * 31 + chain_walk(&s, st - 1 - (st % 50));
  }
  printf("chain %u\n", r);
  ul v[16];
  for (int i = 0; i < 16; i++) v[i] = (ul)i * 0x9e3779b97f4a7c15ul + 11;
  printf("invariants %lu %lu\n", invariants(v, 1000), invariants(v + 1, 0));
  printf("nested %lu %lu\n", nested(v, 30, 17), nested(v + 2, 0, 5));
  int p[64];
  for (int i = 0; i < 64; i++) p[i] = (i * 37) % 23 - 5;
  printf("exits %ld %ld %ld\n", exits(p, 64, 3, 999, 999), exits(p, 64, 5, p[20], 999),
         exits(p, 64, 7, 999, p[33]));
  uc t[64];
  us u[32];
  for (int i = 0; i < 64; i++) t[i] = (uc)(i * 29 + 3);
  for (int i = 0; i < 32; i++) u[i] = (us)(i * 1001 + 7);
  printf("small %u %u\n", small_types(t, u, 500, 200, 60000, 0xdeadbeef), small_types(t, u, 0, 1, 2, 3));
  printf("params %lu\n", params(3, 5, 7, 11, 13, 17));
  printf("phases %lu %lu %lu\n", two_phases(v, 100, 37), two_phases(v, 100, -1), two_phases(v, 0, 0));
  printf("phases_call %lu %lu\n", two_phases_call(v, 50), two_phases_call(v + 3, 1));
  printf("sink %d\n", sink);
  return 0;
}
