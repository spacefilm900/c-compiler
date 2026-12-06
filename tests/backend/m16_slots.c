/* M16: spilled phis written in place and sharing slots with their incoming values (regalloc/slots.rs), and shrink-wrapped callee-saved saves (regalloc/wrap.rs). */
int printf(const char *, ...);
__attribute__((noinline)) unsigned long ext(unsigned long x) { return x * 2654435761u + 1; }

/* Twenty values carried round a loop with a call in it: most are spilled phis. */
__attribute__((noinline)) unsigned long many(int n) {
  unsigned long a0 = 1, a1 = 2, a2 = 3, a3 = 4, a4 = 5, a5 = 6, a6 = 7, a7 = 8, a8 = 9, a9 = 10;
  unsigned long b0 = 11, b1 = 12, b2 = 13, b3 = 14, b4 = 15, b5 = 16, b6 = 17, b7 = 18, b8 = 19, b9 = 20;
  for (int i = 0; i < n; i++) {
    unsigned long t = a0;
    a0 = a1; a1 = a2; a2 = a3; a3 = a4; a4 = a5; a5 = a6; a6 = a7; a7 = a8; a8 = a9; a9 = b0;
    b0 = b1; b1 = b2; b2 = b3; b3 = b4; b4 = b5; b5 = b6; b6 = b7; b7 = b8; b8 = b9; b9 = t;
    if (i % 3 == 0) a0 = ext(a0 ^ b5);
    if (i % 5 == 1) { unsigned long s = b2; b2 = a7; a7 = s; }
  }
  return a0 + 3 * a1 + 5 * a2 + 7 * a3 + 11 * a4 + 13 * a5 + 17 * a6 + 19 * a7 + 23 * a8 + 29 * a9 +
         31 * b0 + 37 * b1 + 41 * b2 + 43 * b3 + 47 * b4 + 53 * b5 + 59 * b6 + 61 * b7 + 67 * b8 + 71 * b9;
}

/* The old value of a loop phi is used after the loop (the "lost copy"). */
__attribute__((noinline)) unsigned long lost(int n) {
  long x = 0, y = 0, p0 = 1, p1 = 2, p2 = 3, p3 = 4, p4 = 5, p5 = 6, p6 = 7, p7 = 8, p8 = 9, p9 = 10;
  int i = 0;
  do {
    y = x;
    x = x + i + (long)ext((unsigned long)i);
    p0 += p9; p1 ^= p0; p2 += p1; p3 ^= p2; p4 += p3; p5 ^= p4; p6 += p5; p7 ^= p6; p8 += p7; p9 ^= p8;
    i++;
  } while (i < n);
  /* Unsigned from the first operand on, so the checksum cannot overflow. */
  return (unsigned long)y * 7 + x + p0 + p1 + p2 + p3 + p4 + p5 + p6 + p7 + p8 + p9;
}

/* Spilled values swapped and rotated on the same edge. */
__attribute__((noinline)) long swaps(int n) {
  long a = 1, b = 2, c = 3, d = 4, e = 5, f = 6, g = 7, h = 8, k = 9, m = 10, q = 11, r = 12;
  for (int i = 0; i < n; i++) {
    long t = a; a = b; b = t;
    t = c; c = d; d = e; e = t;
    t = f; f = g; g = h; h = k; k = m; m = q; q = r; r = t + (long)ext((unsigned long)i);
  }
  return a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h + 9 * k + 10 * m + 11 * q + 12 * r;
}

/* A compare fused into the branch reads a value after the edge copies. */
__attribute__((noinline)) long fused(long *v, int n) {
  long lo = v[0], hi = v[0], s0 = 0, s1 = 0, s2 = 0, s3 = 0, s4 = 0, s5 = 0, s6 = 0, s7 = 0;
  int i = 0;
  while (1) {
    long x = v[i];
    if (x < lo) lo = x;
    if (x > hi) hi = x;
    s0 += x; s1 ^= s0; s2 += s1; s3 ^= x * 3; s4 += s3; s5 ^= s4; s6 += s5; s7 ^= s6 + (long)ext((unsigned long)x);
    long j = i + 1;
    if (j >= n) break;
    i = (int)j;
  }
  return lo * 3 + hi * 5 + s0 + s1 + s2 + s3 + s4 + s5 + s6 + s7;
}

/* Pointer and integer views of one value (identity casts). */
__attribute__((noinline)) unsigned long casts(char *p, int n) {
  unsigned long acc = 0, k0 = 1, k1 = 2, k2 = 3, k3 = 4, k4 = 5, k5 = 6, k6 = 7, k7 = 8;
  for (int i = 0; i < n; i++) {
    unsigned long u = (unsigned long)(p + i);
    char *q = (char *)u;
    acc += (unsigned long)(q - p) + ext(k0);
    k0 += k7; k1 ^= k0; k2 += k1; k3 ^= k2; k4 += k3; k5 ^= k4; k6 += k5; k7 ^= k6;
  }
  return acc + k0 + k1 + k2 + k3 + k4 + k5 + k6 + k7;
}

/* Early returns before any callee-saved register is needed. */
struct node { struct node *next; long v; };
__attribute__((noinline)) long walk(struct node *n, long limit) {
  if (!n) return -1;
  if (limit <= 0) return -2;
  long s = 0, c = 0;
  while (n) {
    s += (long)ext((unsigned long)n->v);
    c++;
    if (c >= limit) return s;
    n = n->next;
  }
  return s + c;
}
__attribute__((noinline)) long fib(long n) {
  if (n < 2) return n;
  return fib(n - 1) + fib(n - 2);
}
__attribute__((noinline)) long choose(int k, long a, long b) {
  long r;
  if (k == 0) {
    r = a + b;
  } else {
    long x = (long)ext((unsigned long)a);
    long y = (long)ext((unsigned long)b);
    r = x ^ y ^ (long)ext((unsigned long)(x + y));
  }
  return r;
}

int main(void) {
  unsigned long t = 0;
  for (int n = 0; n < 40; n += 3) t = t * 31 + many(n);
  for (int n = 1; n < 30; n += 4) t = t * 31 + lost(n);
  for (int n = 0; n < 30; n += 5) t = t * 31 + (unsigned long)swaps(n);
  long v[17];
  for (int i = 0; i < 17; i++) v[i] = (i * 7919) % 31 - 15;
  for (int n = 1; n <= 17; n += 4) t = t * 31 + (unsigned long)fused(v, n);
  char buf[64];
  t = t * 31 + casts(buf, 50);
  struct node ns[5];
  for (int i = 0; i < 5; i++) { ns[i].v = i * 11; ns[i].next = i < 4 ? &ns[i + 1] : 0; }
  t = t * 31 + (unsigned long)walk(0, 3) + (unsigned long)walk(ns, 0) * 3 + (unsigned long)walk(ns, 2) * 5 + (unsigned long)walk(ns, 9) * 7;
  t = t * 31 + (unsigned long)fib(20);
  t = t * 31 + (unsigned long)choose(0, 5, 6) + (unsigned long)choose(1, 5, 6);
  printf("%lu\n", t);
  return 0;
}
