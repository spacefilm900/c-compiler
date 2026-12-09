/* M24: computed-goto dispatch with interpreter state live across many
   handlers (the shared dispatch block and its phis), a handler with no
   own `goto *` that falls into another, a second dispatch list in the
   same function, and loops over external globals whose GOT addresses are
   hoisted, with a cold call in the loop and a hot one. */
#include <stdio.h>
#include <string.h>

enum { OP_PUSH, OP_ADD, OP_SUB, OP_MUL, OP_DUP, OP_SWAP, OP_JNZ, OP_DEC,
       OP_XOR, OP_SHL, OP_LOAD, OP_STORE, OP_HALT };

unsigned long memory[16];
long acc_global;
int scale_global = 3;
unsigned char pixels[4096];
unsigned palette[256];
unsigned frame[4096];
int calls;

static unsigned long run(const int *code, unsigned long seed) {
  static void *labels[] = { &&push, &&add, &&sub, &&mul, &&dup, &&swap, &&jnz,
                            &&dec, &&xor, &&shl, &&load, &&store, &&halt };
  unsigned long stack[64];
  unsigned long *sp = stack;
  const int *pc = code;
  unsigned long steps = 0, mix = seed;
  double f = 1.0;
#define NEXT do { steps++; goto *labels[*pc++]; } while (0)
  NEXT;
push: *sp++ = *pc++; mix ^= sp[-1]; NEXT;
add: sp--; sp[-1] += sp[0]; NEXT;
sub: sp--; sp[-1] -= sp[0]; f *= 1.0001; NEXT;
mul: sp--; sp[-1] *= sp[0]; NEXT;
dup: *sp = sp[-1]; sp++; NEXT;
swap: { unsigned long t = sp[-1]; sp[-1] = sp[-2]; sp[-2] = t; } NEXT;
jnz: { int target = *pc++; if (*--sp) pc = code + target; } NEXT;
dec: sp[-1]--; goto shared;
xor: sp[-1] ^= mix & 0xff;
shared: mix = mix * 31 + sp[-1]; NEXT;
shl: sp[-1] <<= 1; NEXT;
load: *sp++ = memory[*pc++ & 15]; NEXT;
store: memory[*pc++ & 15] = *--sp; NEXT;
halt:
  return steps * 1000003 + mix + (unsigned long)(sp - stack) + (unsigned long)(f * 1000);
}

/* Two separate computed-goto lists in one function. */
static unsigned two_lists(int n) {
  static void *a[] = { &&a0, &&a1 };
  static void *b[] = { &&b0, &&b1 };
  int i = 0;
  unsigned s = 0;
again:
  if (i >= n) return s;
  goto *a[i & 1];
a0: s += 3; goto *b[(i >> 1) & 1];
a1: s *= 2; goto *b[(i >> 2) & 1];
b0: s -= 1; i++; goto again;
b1: s ^= (unsigned)i; i++; goto again;
}

__attribute__((noinline)) static void complain(int x) {
  calls++;
  printf("bad %d\n", x);
}

__attribute__((noinline)) static void tick(void) { calls++; }

static void convert(int n) {
  for (int i = 0; i < n; i++) {
    unsigned c = palette[pixels[i]];
    if (scale_global == 3)
      frame[i] = c * 3 + (unsigned)acc_global;
    else
      complain(scale_global);
  }
}

static unsigned long with_calls(int n) {
  unsigned long s = 0;
  for (int i = 0; i < n; i++) {
    s += memory[i & 15] + palette[i & 255];
    tick();
  }
  return s;
}

int main(void) {
  for (int i = 0; i < 256; i++) palette[i] = (unsigned)i * 2654435761u;
  for (int i = 0; i < 4096; i++) pixels[i] = (unsigned char)(i * 7 + 3);
  acc_global = 12345;
  int code[] = { OP_PUSH, 100000, OP_PUSH, 7, OP_STORE, 3,
                 OP_DUP, OP_LOAD, 3, OP_ADD, OP_XOR, OP_SHL, OP_PUSH, 1,
                 OP_SUB, OP_STORE, 4, OP_DEC, OP_DUP, OP_JNZ, 6,
                 OP_PUSH, 2, OP_PUSH, 5, OP_SWAP, OP_MUL, OP_HALT };
  unsigned long r = run(code, 1);
  printf("run %lu %lu\n", r, memory[4]);
  printf("two %u %u\n", two_lists(10), two_lists(1001));
  convert(4096);
  unsigned h = 2166136261u;
  for (int i = 0; i < 4096; i++) h = (h ^ frame[i]) * 16777619u;
  printf("frame %08x\n", h);
  scale_global = 2;
  convert(2);
  unsigned long w = with_calls(1000);
  printf("calls %lu %d\n", w, calls);
  return 0;
}
