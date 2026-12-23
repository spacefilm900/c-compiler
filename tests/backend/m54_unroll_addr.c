/* M54: unrolled indexed displacements (unroll_iv_o2), multi-use PtrOff chains
 * (addr_chain_o2), and short-range TEMP hints (short_temp_hint_o2). */
extern int printf(const char *, ...);

typedef struct {
    int tag;
    int flags;
    long long val;
    long long extra;
} Node;

__attribute__((noinline))
unsigned int unrolled_sum32(const unsigned int *src, unsigned int *dst) {
    unsigned int acc = 0;
    for (long i = 0; i < 64; i++) {
        unsigned int v = src[i] ^ 0x5a5a5a5au;
        dst[i] = v;
        acc += v;
    }
    return acc;
}

__attribute__((noinline))
long long multi_use_ptroff(Node *nodes, int idx) {
    Node *p = &nodes[idx];
    long long sum = 0;
    if (p->tag > 0) {
        sum += p->val + p->extra + (long long)p->flags;
    } else {
        sum -= p->val;
    }
    return sum + (long long)p->tag;
}

__attribute__((noinline))
unsigned int short_temp_shift(const unsigned int *arr, const int *shifts, int n) {
    unsigned int acc = 0;
    for (int i = 0; i < n; i++) {
        unsigned int sh = (unsigned int)(shifts[i] & 31);
        acc ^= (arr[i] >> sh) | (arr[i] << ((32u - sh) & 31u));
    }
    return acc;
}

int main(void) {
    unsigned int src[64], dst[64];
    for (int i = 0; i < 64; i++) {
        src[i] = (unsigned int)(i * 2654435761u);
    }
    unsigned int s = unrolled_sum32(src, dst);

    Node nodes[4] = {
        {1, 10, 100, 1000},
        {0, 20, 200, 2000},
        {3, 30, 300, 3000},
        {-2, 40, 400, 4000}
    };
    long long n0 = multi_use_ptroff(nodes, 0);
    long long n1 = multi_use_ptroff(nodes, 1);
    long long n2 = multi_use_ptroff(nodes, 2);
    long long n3 = multi_use_ptroff(nodes, 3);

    int shifts[8] = {1, 5, 7, 11, 13, 17, 23, 29};
    unsigned int sh_res = short_temp_shift(src, shifts, 8);

    printf("%u %u %lld %lld %lld %lld %u\n", s, dst[63], n0, n1, n2, n3, sh_res);
    return 0;
}
