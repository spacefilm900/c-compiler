/* Milestone M5: what is left after the calling convention and floating
   point. Variable-length arrays in a loop (fresh stack each time, given
   back by the scope's stack restore), allocas aligned beyond 16 bytes,
   computed goto through a static table, GNU bit builtins, fabs, the frame
   and return address, operators on _Atomic objects (atomic read-modify-
   write, loads and stores), basic asm with callee-saved clobbers,
   constructors and destructors with priorities, a weak definition, and
   data and code in named sections. The atomic library operations of
   <stdatomic.h> are in the harness (tests/156_atomic.c and others). */
int printf(const char *, ...);
int puts(const char *);
void *memset(void *, int, unsigned long);

static int sum_vla(int n) {
    int total = 0;
    for (int round = 1; round <= 3; round++) {
        int v[n * round];
        for (int i = 0; i < n * round; i++)
            v[i] = i + round;
        for (int i = 0; i < n * round; i++)
            total += v[i];
        char bytes[round];
        memset(bytes, round, sizeof bytes);
        total += bytes[round - 1];
    }
    return total;
}

static int aligned_ok(void) {
    _Alignas(64) char a[3];
    _Alignas(32) int b = 5;
    int n = 4;
    _Alignas(128) char c[n];
    a[0] = 1;
    c[0] = 2;
    return ((unsigned long)a % 64 == 0) + ((unsigned long)&b % 32 == 0) + ((unsigned long)c % 128 == 0) +
           a[0] + c[0] + b;
}

static int interpret(const unsigned char *code) {
    static const void *table[] = {&&push, &&add, &&dup, &&halt};
    int stack[16], sp = 0, pc = 0;
    goto *table[code[pc]];
push:
    stack[sp++] = code[++pc];
    goto *table[code[++pc]];
add:
    sp--;
    stack[sp - 1] += stack[sp];
    goto *table[code[++pc]];
dup:
    stack[sp] = stack[sp - 1];
    sp++;
    goto *table[code[++pc]];
halt:
    return stack[sp - 1];
}

static void bits(void) {
    unsigned x = 0x00f0u;
    unsigned long long y = 0x8000000000000001ull;
    printf("clz %d %d ctz %d %d pop %d %d\n", __builtin_clz(x), __builtin_clzll(y),
           __builtin_ctz(x), __builtin_ctzll(y), __builtin_popcount(x), __builtin_popcountll(~0ull));
    printf("bswap %x %x %llx\n", (unsigned)__builtin_bswap16(0x1234), __builtin_bswap32(0x12345678u),
           (unsigned long long)__builtin_bswap64(0x0102030405060708ull));
    printf("fabs %g %g %Lg\n", __builtin_fabsf(-2.5f), __builtin_fabs(-0.0), __builtin_fabsl(-3.25L));
}

static void atomics(void) {
    _Atomic int a = 10;
    _Atomic long b = 1;
    _Atomic char c = 'a';
    a += 5;
    a -= 3;
    a |= 0x100;
    a &= 0x10f;
    a ^= 1;
    int pre = ++a;
    int post = a--;
    b = b * 42;
    c = 'z';
    printf("atomic %d %d %d %ld %c\n", pre, post, a, b, c);
}

static int asm_clobbers(int x) {
    __asm__ volatile("xorl %%ebx, %%ebx" ::: "rbx", "memory");
    __asm__("nop\n\tnop" ::: "r12", "cc");
    return x + 1;
}

__attribute__((constructor(200))) static void early(void) { puts("constructor 200"); }
__attribute__((constructor)) static void late(void) { puts("constructor"); }
__attribute__((destructor)) static void bye(void) { puts("destructor"); }

int target_value(void) { return 314; }
__attribute__((weak)) int weak_value(void) { return 7; }

__attribute__((section("hcc_m5_data"))) int in_section = 11;
__attribute__((section("hcc_m5_text"))) static int section_fn(void) { return in_section * 2; }
__attribute__((used)) static int kept = 3;

int main(void) {
    printf("vla %d\n", sum_vla(4));
    printf("aligned %d\n", aligned_ok());
    static const unsigned char code[] = {0, 20, 2, 1, 0, 2, 1, 3};
    printf("goto %d\n", interpret(code));
    bits();
    atomics();
    printf("asm %d\n", asm_clobbers(41));
    printf("frame %d %d\n", __builtin_frame_address(0) != 0, __builtin_return_address(0) != 0);
    printf("value %d weak %d section %d kept %d\n", target_value(), weak_value(), section_fn(), kept);
    return 0;
}
