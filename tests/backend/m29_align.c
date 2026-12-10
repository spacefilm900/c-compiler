/* M29: code alignment. At -O1 hcc asks the assembler to keep jumps from
   crossing or ending on a 32-byte boundary, which pads between
   instructions. The program has many short loops and branches, a switch
   jump table, computed gotos, calls in loops and tail positions, so that
   padding lands inside loops, before jump targets and in jump tables;
   its output must not change. */
#include <stdio.h>
#include <string.h>

static unsigned mix(unsigned h, unsigned v) { return (h ^ v) * 16777619u; }

static int tiny(const unsigned char *p, int n) {
    int s = 0;
    for (int i = 0; i < n; i++)
        s += p[i];
    return s;
}

static int nested(int n) {
    int s = 0;
    for (int i = 0; i < n; i++)
        for (int j = i; j < n; j++)
            if ((i ^ j) & 1)
                s += i * j;
            else
                s -= j;
    return s;
}

static int classify(int x) {
    switch (x & 15) {
    case 0: return 3;
    case 1: return x + 1;
    case 2: return x * 2;
    case 3: return x - 7;
    case 5: return x >> 1;
    case 8: return ~x;
    case 9: return x % 5;
    case 12: return x / 3;
    default: return 0;
    }
}

static int interp(const unsigned char *code, int n) {
    static void *ops[] = {&&add, &&sub, &&dbl, &&end};
    int acc = 1, pc = 0;
    goto *ops[code[pc] & 3];
add: acc += 3; if (++pc >= n) return acc; goto *ops[code[pc] & 3];
sub: acc -= 1; if (++pc >= n) return acc; goto *ops[code[pc] & 3];
dbl: acc = acc * 2 % 100003; if (++pc >= n) return acc; goto *ops[code[pc] & 3];
end: return acc;
}

static int collatz(unsigned x) {
    int steps = 0;
    while (x != 1) {
        x = (x & 1) ? 3 * x + 1 : x / 2;
        steps++;
    }
    return steps;
}

static int find(const int *a, int n, int key) {
    int lo = 0, hi = n - 1;
    while (lo <= hi) {
        int mid = lo + (hi - lo) / 2;
        if (a[mid] == key) return mid;
        if (a[mid] < key) lo = mid + 1; else hi = mid - 1;
    }
    return -1;
}

static int sumto(int n, int acc) { return n == 0 ? acc : sumto(n - 1, acc + n); }

int main(void) {
    unsigned char buf[300];
    int sorted[200];
    unsigned h = 2166136261u;
    for (int i = 0; i < 300; i++) buf[i] = (unsigned char)(i * 37 + 11);
    for (int i = 0; i < 200; i++) sorted[i] = i * 3 + 1;
    for (int n = 0; n < 300; n += 7) h = mix(h, (unsigned)tiny(buf, n));
    for (int n = 1; n < 60; n += 5) h = mix(h, (unsigned)nested(n));
    for (int x = -40; x < 40; x++) h = mix(h, (unsigned)classify(x));
    for (int n = 1; n < 300; n += 13) h = mix(h, (unsigned)interp(buf, n));
    for (unsigned x = 1; x < 500; x += 3) h = mix(h, (unsigned)collatz(x));
    for (int k = -5; k < 620; k += 4) h = mix(h, (unsigned)find(sorted, 200, k));
    h = mix(h, (unsigned)sumto(1000, 0));
    char text[64];
    memset(text, 'a', sizeof text - 1);
    text[sizeof text - 1] = 0;
    h = mix(h, (unsigned)strlen(text));
    printf("%08x\n", h);
    return (int)(h & 63);
}
