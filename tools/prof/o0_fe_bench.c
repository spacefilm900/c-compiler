/* o0_fe_bench.c: what two front-end habits cost in the own back end's -O0
 * code (M41). Part of tools/prof; see tools/prof/README.md.
 *
 * hcc's IR keeps two things Clang's -O0 IR does not: arithmetic on
 * constants (a macro such as POS + SIZE becomes "add i32 7, 8") and
 * getelementptr with all-zero indices (every access to a union member).
 * The LLVM back end hides most of that cost; the own back end at -O0 turns
 * each such IR instruction into instructions and a frame slot. This
 * program times two pairs of loops that differ only in that:
 *
 *   const/folded     (x >> 15) & 255u
 *   const/unfolded   (x >> (POS + SIZE)) & ~(~0u << SIZE): four 32-bit
 *                    constant operations per iteration in hcc's IR
 *   gep/plain        a load through a long *
 *   gep/union        the same load through a union member: one zero GEP
 *
 * Build it with the compiler to study, for example
 *   build/hcc -std=gnu11 --backend=own -O0 -c tools/prof/o0_fe_bench.c -o b.o && clang b.o -o b
 *   clang -O0 tools/prof/o0_fe_bench.c -o c
 * and run it pinned: taskset -c 7 ./b [repeat]. It prints JSON: the median
 * CPU nanoseconds per iteration of each loop over --repeat rounds (the order
 * rotates every round) and the differences per iteration.
 */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define POS 7
#define SIZE 8
#define N 1024
#define ITERS 20000000L

union word { long a; double d; };

static unsigned table[N];
static long plain[N];
static union word words[N];

static double cpu_now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return ts.tv_sec + ts.tv_nsec * 1e-9;
}

static long const_folded(long n) {
    unsigned s = 0;
    for (long i = 0; i < n; i++)
        s += (table[i & (N - 1)] >> 15) & 255u;
    return s;
}

static long const_unfolded(long n) {
    unsigned s = 0;
    for (long i = 0; i < n; i++)
        s += (table[i & (N - 1)] >> (POS + SIZE)) & ~(~0u << SIZE);
    return s;
}

static long gep_plain(long n) {
    long s = 0;
    for (long i = 0; i < n; i++)
        s += plain[i & (N - 1)];
    return s;
}

static long gep_union(long n) {
    long s = 0;
    for (long i = 0; i < n; i++)
        s += words[i & (N - 1)].a;
    return s;
}

static int cmp(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

int main(int argc, char **argv) {
    int repeat = argc > 1 ? atoi(argv[1]) : 5;
    if (repeat < 1 || repeat > 99)
        repeat = 5;
    for (int i = 0; i < N; i++) {
        table[i] = (unsigned)i * 2654435761u;
        plain[i] = i;
        words[i].a = i;
    }
    long (*fns[4])(long) = {const_folded, const_unfolded, gep_plain, gep_union};
    const char *names[4] = {"const_folded", "const_unfolded", "gep_plain", "gep_union"};
    double t[4][99];
    long check[4] = {0, 0, 0, 0};
    for (int r = 0; r < repeat; r++)
        for (int k = 0; k < 4; k++) {
            int f = (k + r) % 4;
            double t0 = cpu_now();
            check[f] = fns[f](ITERS);
            t[f][r] = cpu_now() - t0;
        }
    if (check[0] != check[1] || check[2] != check[3]) {
        fprintf(stderr, "o0_fe_bench: results differ\n");
        return 1;
    }
    double med[4];
    for (int f = 0; f < 4; f++) {
        qsort(t[f], repeat, sizeof(double), cmp);
        med[f] = t[f][repeat / 2] / ITERS * 1e9;
    }
    printf("{");
    for (int f = 0; f < 4; f++)
        printf("\"%s_ns\": %.4f, ", names[f], med[f]);
    printf("\"const_cost_ns\": %.4f, \"gep_cost_ns\": %.4f, \"repeat\": %d}\n", med[1] - med[0], med[3] - med[2],
           repeat);
    return 0;
}
