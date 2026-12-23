/* M54 review: a chain child folded from its parent's home can fail its
 * emission-time fold retry after the parent folds through the addr_chain_o2
 * exemption. The parent must stay materialised while such a child is cached,
 * and a child whose retry fails must not leave a stale cached operand.
 * Before the fix, chain_fallback_b and chain_fallback_c gave wrong results
 * at -O2 and chain_fallback_a crashed. All byte offsets are multiples of 8,
 * so every long access is aligned and the program has defined behaviour. nodes
 * is an array of struct N, so the struct pointer arithmetic stays in that array. */
extern int printf(const char *, ...);
struct N { long f0; long f1; long f2; long f3; long f4; long f5; };
__attribute__((noinline)) long chain_fallback_a(struct N *nodes, long idx, long k0, long k1, long k2) {
  struct N *p = nodes + idx * 8;
  char *q0 = (char *)p + 8;
  char *q1 = (char *)q0 + 8;
  char *q2 = (char *)q1 + 48;
  char *q3 = (char *)q0 + 32;
  char *q4 = (char *)q0 + 40;
  long v1 = idx * 2 + k1;
  long v2 = idx * 6 + k2;
  long v3 = idx * 4 + k0;
  long v5 = idx * 9 + k2;
  long v6 = idx * 8 + k0;
  long s = 0;
  s += ((long *)q4)[1] * v2;
  s += ((long *)q4)[0] * v5;
  s += ((long *)q3)[6];
  s += ((long *)q2)[5];
  s += ((long *)q2)[2];
  s += ((long *)q1)[6] * v1;
  s += ((long *)q0)[5];
  s += ((long *)q0)[0];
  return s + v1 + v3 + v6;
}
__attribute__((noinline)) long chain_fallback_b(struct N *nodes, long idx, long k0, long k1, long k2) {
  struct N *p = nodes + idx * 4;
  char *q0 = (char *)p + 24;
  char *q1 = (char *)q0 + 40;
  char *q2 = (char *)q0 + 8;
  long v1 = idx * 7 + k1;
  long v2 = idx * 8 + k2;
  long v4 = idx * 3 + k1;
  long v5 = idx * 9 + k2;
  long v6 = idx * 2 + k0;
  long v7 = idx * 4 + k1;
  long s = 0;
  s += ((long *)q2)[5];
  s += ((long *)q2)[0];
  s += ((long *)q1)[2];
  s += ((long *)q1)[2];
  s += ((long *)q0)[5];
  s += ((long *)q0)[4] * v1;
  return s + v1 + v2 + v4 + v5 + v6 + v7;
}
__attribute__((noinline)) long chain_fallback_c(struct N *nodes, long idx, long k0, long k1, long k2) {
  struct N *p = nodes + idx * 1;
  char *q0 = (char *)p + 8;
  char *q1 = (char *)q0 + 40;
  char *q2 = (char *)p + 8;
  char *q3 = (char *)q0 + 32;
  long v0 = idx * 7 + k0;
  long s = 0;
  s += ((long *)q3)[8];
  s += ((long *)q2)[4];
  s += ((long *)q1)[4] * v0;
  s += ((long *)q0)[4];
  s += ((long *)q0)[2];
  s += ((long *)p)[1];
  return s + v0;
}
int main(void) {
  struct N nodes[64 * 10];
  for (int i = 0; i < 64 * 10; i++) ((long *)nodes)[i] = i * 7 + 3;
  long r = 0;
  for (int i = 0; i < 8; i++) {
    r += chain_fallback_a((struct N *)nodes, i, i + 1, i * 3, 5 - i);
    r += chain_fallback_b((struct N *)nodes, i, i + 1, i * 3, 5 - i);
    r += chain_fallback_c((struct N *)nodes, i, i + 1, i * 3, 5 - i);
  }
  printf("%ld\n", r);
  return 0;
}
