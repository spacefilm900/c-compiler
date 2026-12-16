/* sfwd_bench.c: cost of a load that the processor cannot forward from a
 * recent store (M41). Part of tools/prof; see tools/prof/README.md.
 *
 * The own back end's -O0 code often stores a 1-, 2- or 4-byte value to an
 * 8-byte frame slot and reloads the slot with an 8-byte load. The load
 * reads bytes the store did not write, so the stored value cannot be
 * forwarded to it and the load waits until the store has completed. This
 * program times four loops of 100 million iterations on one frame-like
 * buffer:
 *
 *   chain/ok    store 8 bytes, reload 8 bytes, the reload feeds the next store
 *   chain/fail  store 4 bytes, reload 8 bytes, the reload feeds the next store
 *   indep/ok    store 8 bytes of a counter, reload 8 bytes, add to a sum
 *   indep/fail  store 4 bytes of a counter, reload 8 bytes, add to a sum
 *
 * "chain" measures the latency a failed forward adds when the reloaded
 * value is on the critical path (every -O0 reload of a value just computed
 * is); "indep" measures it when the out-of-order core can overlap
 * iterations. The difference between fail and ok in each pair is the
 * penalty per failed forward. Times are process CPU time; the median of
 * --repeat runs is printed, as JSON.
 *
 * Build: clang -O1 -o sfwd_bench tools/prof/sfwd_bench.c
 * Run:   taskset -c 7 ./sfwd_bench [repeat]
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

#define ITERS 100000000L

static double cpu_now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_PROCESS_CPUTIME_ID, &ts);
    return ts.tv_sec + ts.tv_nsec * 1e-9;
}

static uint64_t slot[4] __attribute__((aligned(64)));

static uint64_t chain_ok(long n) {
    uint64_t v = 1;
    for (long i = 0; i < n; i++)
        __asm__ volatile("movq %0, (%1)\n\tmovq (%1), %0\n\taddq $1, %0" : "+r"(v) : "r"(slot) : "memory");
    return v;
}

static uint64_t chain_fail(long n) {
    uint64_t v = 1;
    for (long i = 0; i < n; i++)
        __asm__ volatile("movl %k0, (%1)\n\tmovq (%1), %0\n\taddq $1, %0" : "+r"(v) : "r"(slot) : "memory");
    return v;
}

static uint64_t indep_ok(long n) {
    uint64_t sum = 0, t;
    for (long i = 0; i < n; i++)
        __asm__ volatile("movq %2, (%3)\n\tmovq (%3), %1\n\taddq %1, %0" : "+r"(sum), "=&r"(t) : "r"(i), "r"(slot) : "memory");
    return sum;
}

static uint64_t indep_fail(long n) {
    uint64_t sum = 0, t;
    for (long i = 0; i < n; i++)
        __asm__ volatile("movl %k2, (%3)\n\tmovq (%3), %1\n\taddq %1, %0" : "+r"(sum), "=&r"(t) : "r"(i), "r"(slot) : "memory");
    return sum;
}

static int cmp(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

int main(int argc, char **argv) {
    int repeat = argc > 1 ? atoi(argv[1]) : 5;
    if (repeat < 1 || repeat > 99) repeat = 5;
    uint64_t (*fns[4])(long) = {chain_ok, chain_fail, indep_ok, indep_fail};
    const char *names[4] = {"chain_ok", "chain_fail", "indep_ok", "indep_fail"};
    double t[4][99];
    volatile uint64_t sink = 0;
    for (int r = 0; r < repeat; r++)
        for (int k = 0; k < 4; k++) {
            int f = (k + r) % 4; /* rotate the order from one round to the next */
            double t0 = cpu_now();
            sink += fns[f](ITERS);
            t[f][r] = cpu_now() - t0;
        }
    double med[4];
    for (int f = 0; f < 4; f++) {
        qsort(t[f], repeat, sizeof(double), cmp);
        med[f] = t[f][repeat / 2] / ITERS * 1e9;
    }
    printf("{");
    for (int f = 0; f < 4; f++) printf("\"%s_ns\": %.4f, ", names[f], med[f]);
    printf("\"chain_penalty_ns\": %.4f, \"indep_penalty_ns\": %.4f, \"repeat\": %d}\n",
           med[1] - med[0], med[3] - med[2], repeat);
    return sink == 42; /* keep the results live */
}
