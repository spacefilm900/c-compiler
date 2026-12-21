/* M50 -O2 loop optimisations end-to-end test (header-free).
 * Exercises alias_o2, loop_idiom (zero/byte-splat/wide fill, memcpy/overlap),
 * loop_unroll (full, 4x exact, 4x runtime epilogue), and dse.
 */

int printf(const char *fmt, ...);
void *memset(void *s, int c, unsigned long n);

struct ScreenInfo {
    int width;
    int height;
    int bpp;
    int shift;
};

static struct ScreenInfo s_info;

static void init_screen(int w, int h, int bpp, int sh) {
    memset(&s_info, 0, sizeof(s_info));
    s_info.width = w;
    s_info.height = h;
    s_info.bpp = bpp;
    s_info.shift = sh;
}

static unsigned int render_pixels(unsigned int *dst, int n) {
    unsigned int acc = 0;
    for (int i = 0; i < n; i++) {
        unsigned int v = (unsigned int)((i * s_info.bpp) ^ (s_info.shift + s_info.width));
        dst[i] = v;
        acc = (acc * 16777619u) ^ v;
    }
    return acc;
}

static void fill_zero_32(unsigned int *a, int n) {
    for (int i = 0; i < n; i++) a[i] = 0u;
}

static void fill_splat_32(unsigned int *a, int n) {
    for (int i = 0; i < n; i++) a[i] = 0x5a5a5a5au;
}

static void fill_wide_32(unsigned int *a, int n) {
    for (int i = 0; i < n; i++) a[i] = 0x12345678u;
}

static void fill_wide_16(unsigned short *a, int n) {
    for (int i = 0; i < n; i++) a[i] = 0xabcd;
}

static void fill_wide_const_odd(unsigned int *a) {
    for (int i = 0; i < 37; i++) a[i] = 0xdeadbeefu;
}

static void copy_unknown(unsigned int *dst, unsigned int *src, int n) {
    for (int i = 0; i < n; i++) dst[i] = src[i];
}

static unsigned int sum_small_5(const unsigned int *a) {
    unsigned int s = 0;
    for (int i = 0; i < 5; i++) s += a[i] * (unsigned int)(i + 1);
    return s;
}

static unsigned int sum_exact_64(const unsigned int *a) {
    unsigned int s = 0;
    for (int i = 0; i < 64; i++) s = (s ^ a[i]) * 16777619u;
    return s;
}

static void inc_runtime(unsigned int *a, int n) {
    for (int i = 0; i < n; i++) a[i] = a[i] + (unsigned int)i + 3u;
}

static unsigned int test_dse(unsigned int *p, volatile unsigned int *vp) {
    unsigned int local_buf[16];
    local_buf[0] = 111u;
    local_buf[1] = 222u;
    *p = 10u;
    *p = 20u;
    *vp = 30u;
    *vp = 40u;
    return *p + *vp;
}

static unsigned int checksum32(const unsigned int *a, int n) {
    unsigned int h = 2166136261u;
    for (int i = 0; i < n; i++) h = (h ^ a[i]) * 16777619u;
    return h;
}

static unsigned int checksum16(const unsigned short *a, int n) {
    unsigned int h = 2166136261u;
    for (int i = 0; i < n; i++) h = (h ^ a[i]) * 16777619u;
    return h;
}

int main(void) {
    unsigned int buf[128];
    unsigned short sbuf[128] = {0};

    init_screen(320, 200, 32, 7);
    unsigned int r1 = render_pixels(buf, 64);

    /* Test runtime zero/splat/wide fills across edge lengths 0..17, 64 */
    int lens[10] = {0, 1, 2, 3, 4, 5, 7, 8, 17, 64};
    unsigned int h = r1;
    for (int k = 0; k < 10; k++) {
        int n = lens[k];
        fill_wide_32(buf, 64);
        fill_zero_32(buf, n);
        h ^= checksum32(buf, 64);
        fill_splat_32(buf, n);
        h ^= checksum32(buf, 64);
        fill_wide_32(buf, n);
        h ^= checksum32(buf, 64);
        fill_wide_16(sbuf, n);
        h = h * 31u + checksum16(sbuf, 64);
        inc_runtime(buf, n);
        h ^= checksum32(buf, 64);
    }

    fill_wide_const_odd(buf);
    h ^= checksum32(buf, 64);

    /* Overlapping forward copy (dst = src + 1): must propagate buf[0], NOT memmove! */
    for (int i = 0; i < 32; i++) buf[i] = (unsigned int)(i + 100);
    copy_unknown(buf + 1, buf, 20);
    h ^= checksum32(buf, 32);

    /* Non-aliasing local copy */
    unsigned int local_dst[24];
    for (int i = 0; i < 24; i++) local_dst[i] = buf[i];
    h ^= checksum32(local_dst, 24);

    /* Full unroll & 4x exact unroll */
    h ^= sum_small_5(buf);
    h ^= sum_exact_64(buf);

    /* DSE + volatile */
    unsigned int x = 0;
    volatile unsigned int vx = 0;
    h ^= test_dse(&x, &vx);

    printf("m50=%u\n", h);
    return 0;
}
