/* M60: separate-file / GOT global-variable access patterns at -O2.
 * Header-free C test covering repeated GOT loads, multi-field struct access,
 * read-modify-write, compare-and-branch, and ALU folding on external globals.
 */
extern int putchar(int);

int g_acc = 10;
int g_flag = 1;
unsigned char g_byte = 3;
struct Pair {
    int a;
    int b;
    long c;
};
struct Pair g_pair = { 7, 13, 100 };

__attribute__((noinline))
int step_globals(int x, int n) {
    int sum = 0;
    for (int i = 0; i < n; i++) {
        g_acc += x;
        g_byte ^= (unsigned char)(i & 7);
        if (g_flag != 0) {
            sum += g_acc + g_pair.a + g_pair.b;
            g_pair.a += 1;
            g_pair.b -= 1;
            g_pair.c += (long)x;
        }
    }
    return sum + (int)g_byte + (int)g_pair.c;
}

__attribute__((noinline))
int branch_reuse(int cond, int v) {
    int r = g_acc;
    if (cond) {
        g_acc = r + v;
        r += g_pair.a + g_pair.b;
    } else {
        g_acc = r - v;
        r -= g_pair.a;
    }
    return r + g_acc;
}

int main(void) {
    int a = step_globals(3, 5);
    int b = branch_reuse(1, 4);
    int c = branch_reuse(0, 2);
    int total = a + b + c;
    /* Print deterministic checksum without stdio.h */
    unsigned int u = (unsigned int)total;
    for (int shift = 28; shift >= 0; shift -= 4) {
        unsigned int d = (u >> shift) & 15u;
        putchar((int)(d < 10u ? ('0' + d) : ('a' + (d - 10u))));
    }
    putchar('\n');
    return 0;
}
