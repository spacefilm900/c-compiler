/* Milestone M5, the half that defines: thread-local variables (one
   initialized, in .tdata; one zero, in .tbss; one static), an atomic
   counter, and functions taking and returning a structure aligned to 32
   bytes by value (the caller aligns its argument area). Built by the own
   back end and by cc, linked with m5_tls_use.c all four ways. */
#include <stdatomic.h>

_Thread_local int tls_counter = 100;
_Thread_local long tls_zero;
static _Thread_local int tls_hidden = 5;
_Atomic int shared_total;

struct Wide {
    _Alignas(32) long a;
    long b[5];
};

int bump(int by) {
    tls_counter += by;
    tls_zero += 1;
    tls_hidden *= 2;
    atomic_fetch_add(&shared_total, by);
    return tls_counter + (int)tls_zero + tls_hidden;
}

int *counter_address(void) { return &tls_counter; }

long wide_sum(int pad, struct Wide w, long tail) {
    long total = pad + tail + (long)((unsigned long)&w % 32);
    total += w.a;
    for (int i = 0; i < 5; i++)
        total += w.b[i] * (i + 1);
    return total;
}

long wide_pass(struct Wide w) { return wide_sum(1, w, 2); }
