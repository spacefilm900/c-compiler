/* M31: at own -O1 the cold part of a function (blocks that cannot return,
   or are estimated to run rarely) goes to .text.unlikely. The cold paths
   here do run: each is reached in a child process, where `fail` prints
   and exits with its code, which the parent reports (setjmp is avoided:
   the own back end does not yet treat it as returning twice). Jump tables, computed goto, phis and a static function
   cross between the hot and the cold part. */
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

static int failures;

static _Noreturn void fail(const char *why, int code) {
    printf("fail %s %d\n", why, code);
    fflush(stdout);
    _exit(code);
}

/* Run `step` in a child; report how it ended. */
static void expect_fail(void (*step)(void)) {
    fflush(stdout);
    pid_t pid = fork();
    if (pid == 0) {
        step();
        printf("returned\n");
        fflush(stdout);
        _exit(0);
    }
    int st = 0;
    waitpid(pid, &st, 0);
    if (WIFEXITED(st) && WEXITSTATUS(st) != 0)
        failures++;
    printf("child exit %d\n", WIFEXITED(st) ? WEXITSTATUS(st) : -1);
}

static int checked_sum(const int *p, int n) {
    int s = 0;
    if (!p)
        fail("null", 1);
    for (int i = 0; i < n; i++) {
        if (p[i] < 0)
            fail("negative", 100 + i);
        s += p[i];
    }
    return s;
}

/* A switch whose jump table has targets in both parts. */
int classify(int x, int y) {
    switch (x) {
    case 0: return y + 1;
    case 1: return y * 3;
    case 2: fail("case2", 2);
    case 3: return y - 7;
    case 4: fail("case4", 4);
    case 5: return y ^ 5;
    case 6: return y << 2;
    default: return -1;
    }
}

/* Computed goto with a target in the cold part. */
int dispatch(const unsigned char *code) {
    static void *ops[] = {&&op_add, &&op_sub, &&op_bad, &&op_end};
    int acc = 0;
    goto *ops[*code++];
op_add:
    acc += 3;
    goto *ops[*code++];
op_sub:
    acc -= 1;
    goto *ops[*code++];
op_bad:
    fail("bad op", acc);
op_end:
    return acc;
}

/* A phi fed from blocks on both sides of a rarely taken branch. */
long mix(long a, long b) {
    long r;
    if (__builtin_expect(a == 12345, 0)) {
        if (b < 0)
            fail("mix", (int)b & 0x7f);
        r = b * 2;
    } else {
        r = a + b;
    }
    return r * 7;
}

static int good[] = {1, 2, 3, 4, 5};
static int bad[] = {1, 2, -3};
static void s_null(void) { checked_sum(0, 1); }
static void s_neg(void) { checked_sum(bad, 3); }
static void s_case(void) { classify(4, 0); }
static void s_op(void) {
    unsigned char no[] = {0, 2, 3};
    dispatch(no);
}
static void s_mix(void) { mix(12345, -9); }

int main(void) {
    printf("sum %d\n", checked_sum(good, 5));
    for (int x = -1; x < 8; x++)
        if (x != 2 && x != 4)
            printf("classify %d %d\n", x, classify(x, 10));
    unsigned char ok[] = {0, 0, 1, 3};
    printf("dispatch %d\n", dispatch(ok));
    printf("mix %ld %ld\n", mix(1, 2), mix(12345, 4));
    expect_fail(s_null);
    expect_fail(s_neg);
    expect_fail(s_case);
    expect_fail(s_op);
    expect_fail(s_mix);
    printf("failures %d\n", failures);
    return failures == 5 ? 0 : 1;
}
