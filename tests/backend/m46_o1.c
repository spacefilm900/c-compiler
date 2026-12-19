/* M46 (-O1 speed work) end-to-end regression test (header-free).
 * Exercises:
 * 1. Hot/loop helper inlining, single-site internal inlining, and small {i64,i64} helpers.
 * 2. Memory-operand cmp/test (including load+and+cmp) and computed-goto jmp *table(,%idx,8).
 * 3. Loop-invariant global load & 64-bit FNV constant hoisting + zext32 across labels.
 * 4. Induction-variable strength reduction on nested array row strides.
 * 5. Mixed-type {i64,i64} aggregate SRA (JSValue-like union) & block-local slot forwarding.
 */

typedef unsigned long long u64;
typedef unsigned int u32;
typedef unsigned char u8;

/* 1 & 5: JSValue-like 16-byte tagged union */
typedef union {
    int i32;
    double f64;
    int *ptr;
    u64 bits;
} ValU;

typedef struct {
    ValU u;
    long long tag;
} Val16;

static Val16 make_int(int x) {
    Val16 v;
    v.u.bits = 0;
    v.u.i32 = x;
    v.tag = 0;
    return v;
}

static Val16 dup_val(Val16 v) {
    if (v.tag >= 10) {
        (*v.u.ptr) += 1;
    }
    return v;
}

/* 1: hot loop helper */
static u64 hash_step(u64 h, u64 v) {
    h ^= v + 0x9e3779b9ULL + (h << 6) + (h >> 2);
    return h;
}

/* 2: computed-goto dispatch + memory cmp/test */
struct Node {
    u64 payload;
    u8 flags;
    int tag;
};

static u64 run_vm(const int *ops, int n, struct Node *nodes) {
    u64 acc = 0;
    for (int pc = 0; pc < n; pc++) {
        switch (ops[pc]) {
        case 0:
            if (nodes[pc].tag == 7) {
                acc += nodes[pc].payload;
            }
            break;
        case 1:
            if (nodes[pc].flags & 4) {
                acc ^= nodes[pc].payload;
            }
            break;
        case 2:
            if ((nodes[pc].flags & 15) != 0) {
                acc += (u64)nodes[pc].flags;
            }
            break;
        default:
            return acc;
        }
    }
    return acc;
}

/* 3: loop-invariant global load & 64-bit constant (FNV-1a) */
u32 g_pixels[16] = {
    1, 2, 3, 4, 5, 6, 7, 8,
    0x11223344u, 0x55667788u, 0x99aabbccu, 0xddeeff00u,
    13, 14, 15, 16
};
u32 *g_buf = g_pixels;

static u64 fnv_checksum(int n) {
    u64 h = 14695981039346656037ULL;
    for (int i = 0; i < n; i++) {
        u32 px = g_buf[i];
        h ^= (u64)px;
        h *= 1099511628211ULL;
    }
    return h;
}

/* 4: nested 3D array IVSR */
static u64 arr3[5][7][3];

static void init_arr3(void) {
    for (u64 i = 0; i < 5; i++) {
        for (u64 j = 0; j < 7; j++) {
            for (u64 k = 0; k < 3; k++) {
                arr3[i][j][k] = i * 100 + j * 10 + k + 1;
            }
        }
    }
}

static u64 sum_arr3(void) {
    u64 s = 0;
    for (u64 i = 0; i < 5; i++) {
        for (u64 j = 0; j < 7; j++) {
            for (u64 k = 0; k < 3; k++) {
                s = hash_step(s, arr3[i][j][k]);
            }
        }
    }
    return s;
}

int main(void) {
    int rc = 10;
    Val16 a = make_int(42);
    Val16 b;
    b.u.ptr = &rc;
    b.tag = 12;
    Val16 a2 = dup_val(a);
    Val16 b2 = dup_val(b);
    if (a2.u.i32 != 42 || a2.tag != 0 || rc != 11 || b2.u.ptr != &rc) {
        return 1;
    }

    int ops[5] = { 0, 1, 2, 0, 3 };
    struct Node nodes[5] = {
        { 100, 1, 7 },
        { 0x55, 4, 0 },
        { 0, 9, 0 },
        { 200, 0, 7 },
        { 0, 0, 0 }
    };
    u64 vm = run_vm(ops, 5, nodes);
    /* 100 ^ 0x55 = 49, + 9 = 58, + 200 = 258 */
    if (vm != 258) {
        return 2;
    }

    u64 ck = fnv_checksum(16);
    if (ck == 0) {
        return 3;
    }

    init_arr3();
    u64 s3 = sum_arr3();
    if (s3 == 0) {
        return 4;
    }

    /* Fold all results into a deterministic exit code 0..255 check */
    u64 expected_ck = 14695981039346656037ULL;
    for (int i = 0; i < 16; i++) {
        volatile u32 px = g_pixels[i];
        expected_ck ^= (u64)px;
        expected_ck *= 1099511628211ULL;
    }
    if (ck != expected_ck) {
        return 5;
    }
    return 0;
}
