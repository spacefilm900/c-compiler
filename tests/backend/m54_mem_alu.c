/* M54: load-ALU / load-PtrIndex folding and byte/word mask zero-extension (mem_alu_o2). */
extern int printf(const char *, ...);

typedef struct {
    unsigned long long tag;
    unsigned long long val;
} Slot16;

typedef struct {
    unsigned long long a, b, c, d;
} Slot32;

typedef struct {
    Slot16 *arr16;
    Slot32 *arr32;
    int len;
} Table;

__attribute__((noinline))
int fold_alu_ops(const int *p, int x) {
    int a = x + p[0];
    int b = a & p[1];
    int c = b | p[2];
    int d = c ^ p[3];
    int e = d - p[4];
    int f = p[5] - e;
    return f;
}

__attribute__((noinline))
long long fold_alu64(const long long *p, long long x) {
    long long r = x + p[0];
    r = r ^ p[1];
    r = r - p[2];
    return p[3] - r;
}

__attribute__((noinline))
int volatile_no_fold(const volatile int *p, int x) {
    int v = *p;
    return x + v;
}

__attribute__((noinline))
int store_blocks_fold(int *p, int *q, int x) {
    int v = *p;
    *q = x + 7;
    return x + v;
}

__attribute__((noinline))
unsigned long long ptr_index_scale16(const Table *t, int idx) {
    Slot16 *s = &t->arr16[idx];
    return s->tag + s->val;
}

__attribute__((noinline))
unsigned long long ptr_index_scale32(const Table *t, int idx) {
    Slot32 *s = &t->arr32[idx];
    return s->a + s->b + s->c + s->d;
}

__attribute__((noinline))
unsigned int mask_byte_word(unsigned int x, unsigned long long y) {
    unsigned int b = x & 0xffu;
    unsigned int w = x & 0xffffu;
    unsigned long long b64 = y & 0xffull;
    unsigned long long w64 = y & 0xffffull;
    return b + w + (unsigned int)b64 + (unsigned int)w64;
}

int main(void) {
    int arr[6] = {10, 0x3f, 0x100, 0x55, 7, 1000};
    long long arr64[4] = {100000000000ll, 0x12345678ll, 999ll, 500000000000ll};
    volatile int vol = 42;
    int shared = 13;

    Slot16 s16[4] = {
        {1, 10}, {2, 20}, {3, 30}, {4, 40}
    };
    Slot32 s32[4] = {
        {1, 2, 3, 4},
        {5, 6, 7, 8},
        {9, 10, 11, 12},
        {13, 14, 15, 16}
    };
    Table tbl = {s16, s32, 4};

    int r1 = fold_alu_ops(arr, 25);
    long long r2 = fold_alu64(arr64, 77);
    int r3 = volatile_no_fold(&vol, 8);
    int r4 = store_blocks_fold(&shared, &shared, 5);
    unsigned long long r5 = ptr_index_scale16(&tbl, 2) + ptr_index_scale32(&tbl, 3);
    unsigned int r6 = mask_byte_word(0x12345678u, 0xdeadbeefcafebabeull);

    printf("%d %lld %d %d %d %llu %u\n", r1, r2, r3, r4, shared, r5, r6);
    return 0;
}
