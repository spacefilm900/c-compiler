/* M19: `byval` argument copies and aggregate zero stores of every size
   class near the inline limit (memops.rs AGGREGATE_MAX = 128) are moves at
   -O1, `rep movsb` / `rep stosb` beyond it or when volatile. Every size
   from 1 to 17 and the edges around 16, 32, 64 and 128 are passed by value
   with live integer arguments in %rdi, %rsi, %rcx, %rax-adjacent homes, built
   from a struct, an array element, a heap block and a global; zeroed over
   garbage with canaries on both sides; returned by value (registers, and
   `sret` memory) and passed straight on; the volatile forms and the
   overlapping-tail sizes (7, 11, 13, 14, 15, 23, 31) are covered too. */
int printf(const char *, ...);
void *malloc(unsigned long);
void free(void *);

#define SIZES(X)                                                               \
  X(1) X(2) X(3) X(4) X(5) X(6) X(7) X(8) X(9) X(10) X(11) X(12) X(13) X(14)   \
  X(15) X(16) X(17) X(23) X(24) X(25) X(31) X(32) X(33) X(40) X(48) X(56)      \
  X(63) X(64) X(65) X(100) X(120) X(127) X(128) X(129) X(130) X(136) X(200)

static unsigned mix(unsigned h, unsigned v) { return (h ^ v) * 16777619u + (h >> 13); }

#define DEF(N)                                                                 \
  struct B##N { unsigned char b[N]; };                                         \
  struct G##N { unsigned char pre[8]; struct B##N o; unsigned char post[8]; }; \
  static struct B##N glob##N;                                                  \
  /* The integer arguments die at the call, in the registers the old       */  \
  /* `rep movsb` overwrote. */                                                 \
  __attribute__((noinline)) static unsigned take##N(int a, int b, struct B##N s, \
                                                    int c, long d, int e) {    \
    unsigned h = (unsigned)(a * 3 + b * 5 + c * 7 + d * 11 + e * 13);          \
    for (int i = 0; i < N; i++) h = mix(h, s.b[i]);                            \
    return h;                                                                  \
  }                                                                            \
  __attribute__((noinline)) static struct B##N make##N(unsigned seed) {        \
    struct B##N r;                                                             \
    for (int i = 0; i < N; i++) r.b[i] = (unsigned char)(seed * 31 + i * 7 + 1); \
    return r;                                                                  \
  }                                                                            \
  /* Zero over garbage, canaries either side must survive. */                  \
  __attribute__((noinline)) static unsigned zero##N(unsigned char fill) {      \
    struct G##N w;                                                             \
    volatile unsigned char *raw = (volatile unsigned char *)&w;                \
    for (unsigned i = 0; i < sizeof w; i++) raw[i] = fill;                     \
    struct B##N z = {{0}};                                                     \
    w.o = z;                                                                   \
    unsigned h = 0;                                                            \
    for (unsigned i = 0; i < sizeof w; i++) h = mix(h, ((unsigned char *)&w)[i]); \
    return h;                                                                  \
  }                                                                            \
  __attribute__((noinline)) static unsigned zeroptr##N(struct B##N *p) {       \
    *p = (struct B##N){{0}};                                                   \
    unsigned h = 0;                                                            \
    for (int i = 0; i < N; i++) h = mix(h, p->b[i]);                           \
    return h;                                                                  \
  }                                                                            \
  __attribute__((noinline)) static unsigned zerovol##N(void) {                 \
    volatile struct B##N v;                                                    \
    for (int i = 0; i < N; i++) v.b[i] = 0x5a;                                 \
    v = (volatile struct B##N){{0}};                                           \
    unsigned h = 0;                                                            \
    for (int i = 0; i < N; i++) h = mix(h, v.b[i]);                            \
    return h;                                                                  \
  }                                                                            \
  __attribute__((noinline)) static unsigned run##N(volatile int x) {           \
    struct G##N a;                                                             \
    for (unsigned i = 0; i < sizeof a; i++) ((unsigned char *)&a)[i] = (unsigned char)(i * 3 + x); \
    struct B##N *heap = malloc(sizeof *heap);                                  \
    for (int i = 0; i < N; i++) heap->b[i] = (unsigned char)(i * 5 + 2 + x);   \
    for (int i = 0; i < N; i++) glob##N.b[i] = (unsigned char)(i * 9 + 4 + x); \
    struct B##N arr[2] = {make##N(1), make##N(2)};                             \
    unsigned h = 17;                                                           \
    h = mix(h, take##N(x, x + 1, a.o, x + 2, x + 3, x + 4));                   \
    h = mix(h, take##N(x + 1, x, *heap, x + 5, x + 6, x + 7));                 \
    h = mix(h, take##N(1, 2, glob##N, 3, 4, 5));                               \
    h = mix(h, take##N(x, x, arr[x & 1], x, x, x));                            \
    h = mix(h, take##N(x, x, make##N(x + 9), x, x, x));                        \
    h = mix(h, zero##N((unsigned char)(0x80 + x)));                            \
    h = mix(h, zeroptr##N(heap));                                              \
    h = mix(h, zerovol##N());                                                  \
    /* Every source and destination alignment, across cache lines. */          \
    unsigned char raw[N + 80];                                                 \
    for (int off = 0; off < 65; off++) {                                       \
      for (unsigned i = 0; i < sizeof raw; i++) raw[i] = (unsigned char)(i * 11 + off + 1); \
      h = mix(h, take##N(off, 2, *(struct B##N *)(raw + off), 3, 4, 5));       \
      h = mix(h, zeroptr##N((struct B##N *)(raw + off)));                      \
      for (unsigned i = 0; i < sizeof raw; i++) h = mix(h, raw[i]);            \
    }                                                                          \
    free(heap);                                                                \
    return h;                                                                  \
  }
SIZES(DEF)

/* Two byval arguments and a struct in registers, in one call. */
struct Two { long a, b; };
struct Mid { long a, b, c; int d; };
__attribute__((noinline)) static long both(int a, struct Mid m, struct Two t, struct Mid n, int z) {
  return a + m.a * 2 + m.b * 3 + m.c * 5 + m.d * 7 + t.a * 11 + t.b * 13 + n.a * 17 + n.b * 19 +
         n.c * 23 + n.d * 29 + z;
}
__attribute__((noinline)) static long call_both(struct Mid *p, struct Two *q, int z) {
  return both(z, *p, *q, *p, z + 1);
}

int main(void) {
  unsigned total = 0;
  volatile int x = 3;
#define SHOW(N)                                                                \
  {                                                                            \
    unsigned h = run##N(x);                                                    \
    printf("%d:%u ", N, h);                                                    \
    total = mix(total, h);                                                     \
  }
  SIZES(SHOW)
  printf("\n");
  struct Mid m = {1, 2, 3, 4};
  struct Two t = {5, 6};
  printf("%ld %u\n", call_both(&m, &t, 7), total);
  return 0;
}
