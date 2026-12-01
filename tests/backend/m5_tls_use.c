/* Milestone M5, the half that uses m5_tls_def.c: thread-local variables
   defined in the other unit, read and written from several threads, and
   the 32-byte-aligned structure passed by value both ways. */
int printf(const char *, ...);
typedef unsigned long pthread_t;
int pthread_create(pthread_t *, const void *, void *(*)(void *), void *);
int pthread_join(pthread_t, void **);

extern _Thread_local int tls_counter;
extern _Thread_local long tls_zero;
extern _Atomic int shared_total;
int bump(int by);
int *counter_address(void);

struct Wide {
    _Alignas(32) long a;
    long b[5];
};
long wide_sum(int pad, struct Wide w, long tail);
long wide_pass(struct Wide w);

static void *worker(void *arg) {
    int by = *(int *)arg;
    int last = 0;
    for (int i = 0; i < 3; i++)
        last = bump(by);
    /* Each thread starts from the initial values and sees only its own. */
    *(int *)arg = last * 1000 + (counter_address() == &tls_counter) + (int)tls_zero * 10;
    return 0;
}

int main(void) {
    pthread_t threads[4];
    int args[4] = {1, 2, 3, 4};
    for (int i = 0; i < 4; i++)
        pthread_create(&threads[i], 0, worker, &args[i]);
    for (int i = 0; i < 4; i++)
        pthread_join(threads[i], 0);
    for (int i = 0; i < 4; i++)
        printf("thread %d: %d\n", i, args[i]);
    printf("main: %d %ld total %d\n", tls_counter, tls_zero, shared_total);
    printf("bump in main: %d\n", bump(7));
    struct Wide w = {1, {2, 3, 4, 5, 6}};
    printf("wide %ld %ld\n", wide_sum(10, w, 20), wide_pass(w));
    return 0;
}
