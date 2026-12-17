/* Own -O1 setjmp fix: a function that calls setjmp must not keep
   block-local temporaries in a frame region shared between blocks, at
   -O1 (and -O2) as at -O0 since M43. Here f has a variable-length array
   and calls setjmp as an expression statement; the code after it runs
   again after each longjmp. Before the fix, own -O1 kept the VLA's
   address in the shared region, the loop in the other branch overwrote
   it, and the next pass read a clobbered address (a crash).
   Every local changed between setjmp and longjmp is volatile
   (C11 7.13.2.1p3). Header-free: printf only. */
int printf(const char *, ...);

typedef struct {
  long buf[64];
} jmp_buf_t;
int setjmp(void *);
void longjmp(void *, int);

static jmp_buf_t jb;
static volatile long sink;

__attribute__((noinline)) static void thrower(int v) { longjmp(&jb, v); }

__attribute__((noinline)) static long f(int n) {
  volatile long vla[n + 1];
  volatile int round = 0;
  vla[0] = 100;
  vla[1] = 200;
  setjmp(&jb);
  round = round + 1;
  long x = vla[0] + vla[1] + round;
  if (round < 3) {
    for (int i = 0; i < n + 3; i++)
      sink += (long)i * 7 + 1;
    thrower(round);
  }
  return x;
}

int main(void) {
  /* Sequenced: sink is read after f returns (argument order is unspecified). */
  long r = f(5);
  printf("%ld %ld\n", r, sink);
  return 0;
}
