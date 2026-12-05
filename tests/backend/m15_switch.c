/* M15: switch as a jump table or a compare tree at -O1 (switch.rs): every width, negative and wide cases, phi moves on the edges. */
int printf(const char *, ...);
__attribute__((noinline)) int dense(int x) {
  switch (x) { case 3: return 30; case 4: return 41; case 5: return 52; case 6: return 63; case 8: return 85; case 9: return 96; default: return -1; }
}
__attribute__((noinline)) int dense_neg(int x) {
  int r = 0;
  switch (x) { case -3: r = 1; break; case -2: r = 2; break; case -1: r = 3; break; case 0: r = 4; break; case 1: r = 5; break; case 2: r = 6; break; }
  return r * 10 + x;
}
__attribute__((noinline)) int sparse(long x) {
  switch (x) { case 1: return 1; case 100: return 2; case 1000: return 3; case 10000: return 4; case 100000: return 5; case 1000000: return 6;
    case -7: return 7; case 0x7fffffffffffL: return 8; case -0x7fffffffffffL: return 9; case 55: return 10; default: return 0; }
}
__attribute__((noinline)) int chr(unsigned char c) {
  switch (c) { case 'a': return 1; case 'b': return 2; case 'c': return 3; case 'd': return 4; case 'e': return 5; case 255: return 6; case 0: return 7; default: return 8; }
}
__attribute__((noinline)) int sch(signed char c) {
  switch (c) { case -128: return 1; case -1: return 2; case 0: return 3; case 1: return 4; case 127: return 5; case 2: return 6; case 3: return 7; default: return 8; }
}
__attribute__((noinline)) int sh(short c) {
  switch (c) { case -2: return 1; case -1: return 2; case 0: return 3; case 1: return 4; case 2: return 5; default: return 9; }
}
__attribute__((noinline)) unsigned long u64(unsigned long x) {
  switch (x) { case 0xfffffffffffffff0UL: return 1; case 0xfffffffffffffff1UL: return 2; case 0xfffffffffffffff2UL: return 3; case 0xfffffffffffffff5UL: return 4; default: return 5; }
}
__attribute__((noinline)) unsigned long loopsw(int n) {
  unsigned long a = 1, b = 2, c = 3;
  for (int i = 0; i < n; i++) {
    switch (i % 7) { case 0: a += b; break; case 1: b ^= a; break; case 2: c += a * 3; break; case 3: a = c - b; break; case 4: b += 7; break; case 5: c ^= 0x55; break; default: a += c; }
  }
  return a * 1000003 + b * 101 + c;
}
int main(void) {
  unsigned long t = 0;
  for (int x = -20; x < 20; x++) t = t * 31 + dense(x) + dense_neg(x) * 7;
  long ls[] = {1, 100, 1000, 10000, 100000, 1000000, -7, 0x7fffffffffffL, -0x7fffffffffffL, 55, 0, 2, 999, -1, 0x7ffffffffffeL};
  for (int i = 0; i < 15; i++) t = t * 31 + sparse(ls[i]);
  for (int c = 0; c < 256; c++) t = t * 31 + chr(c) + sch((signed char)c) * 3;
  for (int c = -40000; c < 40000; c += 7) t = t * 31 + sh(c);
  for (int c = -5; c < 5; c++) t = t * 31 + sh(c);
  unsigned long us[] = {0xfffffffffffffff0UL, 0xfffffffffffffff1UL, 0xfffffffffffffff2UL, 0xfffffffffffffff3UL, 0xfffffffffffffff5UL, 0, 16, 0xffffffffUL};
  for (int i = 0; i < 8; i++) t = t * 31 + u64(us[i]);
  printf("%lu %lu\n", t, loopsw(1000));
  return 0;
}
