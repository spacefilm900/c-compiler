/* M52: nested contiguous fills, invariant-branch fills, nested copies,
 * SSE2 movdqu wide fills (1/2/4/8-byte elements), unaligned starts,
 * gapped/strided negative cases, volatile/overlapping negative cases. */

int printf(const char *fmt, ...);

static signed char b2d[12][17];
static short s3d[5][7][13];
static int i3d[4][5][9];
static unsigned long long u4d[3][4][5][7];
static signed char cond3d[6][7][19];
static short cond2d[8][25];
static int same2d[5][13];
static int src2d[6][11];
static int dst2d[6][11];
static unsigned char overlap_buf[256];
static short gapped[8][16];
static volatile int vol_arr[32];

static unsigned long long checksum_bytes(const unsigned char *p, unsigned long n) {
    unsigned long long h = 1469598103934665603ULL;
    for (unsigned long i = 0; i < n; i++) {
        h ^= p[i];
        h *= 1099511628211ULL;
    }
    return h;
}

static void fill_nested_uniform(void) {
    for (unsigned long i = 0; i < 12; i++)
        for (unsigned long j = 0; j < 17; j++)
            b2d[i][j] = (signed char)53;
}

static void fill_nested_short(void) {
    for (unsigned long i = 0; i < 5; i++)
        for (unsigned long j = 0; j < 7; j++)
            for (unsigned long k = 0; k < 13; k++)
                s3d[i][j][k] = (short)-11283;
}

static void fill_nested_int(void) {
    for (unsigned long i = 0; i < 4; i++)
        for (unsigned long j = 0; j < 5; j++)
            for (unsigned long k = 0; k < 9; k++)
                i3d[i][j][k] = 0x12345678;
}

static void fill_nested_u64(void) {
    for (unsigned long a = 0; a < 3; a++)
        for (unsigned long b = 0; b < 4; b++)
            for (unsigned long c = 0; c < 5; c++)
                for (unsigned long d = 0; d < 7; d++)
                    u4d[a][b][c][d] = 0xfeedfacecafebeefULL;
}

static void fill_cond_invariant(void) {
    for (unsigned long i = 0; i < 6; i++)
        for (unsigned long j = 0; j < 7; j++)
            for (unsigned long k = 0; k < 19; k++)
                cond3d[i][j][k] = (j % 2 == 0) ? (signed char)124 : (signed char)-64;
    for (unsigned long i = 0; i < 8; i++)
        for (unsigned long j = 0; j < 25; j++)
            cond2d[i][j] = (i % 2 == 0) ? (short)24017 : (short)-17704;
    for (unsigned long i = 0; i < 5; i++)
        for (unsigned long j = 0; j < 13; j++)
            same2d[i][j] = (j % 2 == 0) ? 42 : 42;
}

static void fill_runtime_val(unsigned short *p, unsigned long n, unsigned short v) {
    for (unsigned long i = 0; i < n; i++)
        p[i] = v;
}

static void copy_nested(void) {
    for (unsigned long i = 0; i < 6; i++)
        for (unsigned long j = 0; j < 11; j++)
            src2d[i][j] = (int)(i * 100 + j * 3 + 1);
    for (unsigned long i = 0; i < 6; i++)
        for (unsigned long j = 0; j < 11; j++)
            dst2d[i][j] = src2d[i][j];
}

static void copy_overlapping(void) {
    for (unsigned long i = 0; i < 256; i++)
        overlap_buf[i] = (unsigned char)(i * 7 + 3);
    /* Forward safe memmove: dst < src */
    for (unsigned long i = 0; i < 120; i++)
        overlap_buf[i] = overlap_buf[i + 13];
    /* Backward overlapping copy (must keep sequential semantics: dst > src) */
    for (unsigned long i = 0; i < 40; i++)
        overlap_buf[140 + i] = overlap_buf[136 + i];
}

static void fill_gapped_and_volatile(void) {
    for (unsigned long i = 0; i < 8; i++)
        for (unsigned long j = 0; j < 16; j++)
            gapped[i][j] = (short)(i * 16 + j);
    /* Gapped inner range (j < 10 out of 16): must NOT collapse into whole 2D fill! */
    for (unsigned long i = 0; i < 8; i++)
        for (unsigned long j = 0; j < 10; j++)
            gapped[i][j] = (short)777;
    /* Volatile: must stay volatile stores */
    for (unsigned long i = 0; i < 32; i++)
        vol_arr[i] = 99;
}

static short rt_short[64][13];
static unsigned char rt_byte[64][26];
static unsigned char rt_zero[64][24];
static volatile unsigned int vn = 37;
static volatile short vv = 0x3a7c;

static void fill_runtime_outer_rows(unsigned int n, short v) {
    for (unsigned int i = 0; i < n; i++)
        for (unsigned int k = 0; k < 13; k++)
            rt_short[i][k] = v;
}

static void fill_runtime_outer_bytes(unsigned int n, unsigned char v) {
    for (unsigned int i = 0; i < n; i++)
        for (unsigned int k = 0; k < 26; k++)
            rt_byte[i][k] = v;
}

static void fill_runtime_outer_zero(unsigned int n) {
    for (unsigned int i = 0; i < n; i++)
        for (unsigned int k = 0; k < 24; k++)
            rt_zero[i][k] = 0;
}

int main(void) {
    fill_nested_uniform();
    fill_nested_short();
    fill_nested_int();
    fill_nested_u64();
    fill_cond_invariant();
    copy_nested();
    copy_overlapping();
    fill_gapped_and_volatile();

    /* Unaligned start + medium sizes */
    /* 16-byte-aligned short storage; start at element 1 so the fill starts
     * 2 bytes past a 16-byte boundary without misaligned short accesses. */
    _Alignas(16) unsigned short raws[160];
    unsigned char *raw = (unsigned char *)raws;
    for (unsigned long i = 0; i < sizeof(raws); i++)
        raw[i] = (unsigned char)(i ^ 0x5a);
    fill_runtime_val(raws + 1, 25, 0x3a7c);
    fill_runtime_val(raws + 1 + 27, 80, 0x1b2c);

    /* Runtime outer counts with non-power-of-two row lengths. */
    for (unsigned long i = 0; i < 64; i++) {
        for (unsigned long k = 0; k < 13; k++)
            rt_short[i][k] = 1;
        for (unsigned long k = 0; k < 26; k++)
            rt_byte[i][k] = 1;
        for (unsigned long k = 0; k < 24; k++)
            rt_zero[i][k] = 1;
    }
    fill_runtime_outer_rows(vn, vv);
    fill_runtime_outer_bytes(vn, (unsigned char)vv);
    fill_runtime_outer_zero(vn);

    int vsum = 0;
    for (int i = 0; i < 32; i++)
        vsum += vol_arr[i];

    printf("b2d=%llu\n", checksum_bytes((const unsigned char *)b2d, sizeof(b2d)));
    printf("s3d=%llu\n", checksum_bytes((const unsigned char *)s3d, sizeof(s3d)));
    printf("i3d=%llu\n", checksum_bytes((const unsigned char *)i3d, sizeof(i3d)));
    printf("u4d=%llu\n", checksum_bytes((const unsigned char *)u4d, sizeof(u4d)));
    printf("cond3d=%llu\n", checksum_bytes((const unsigned char *)cond3d, sizeof(cond3d)));
    printf("cond2d=%llu\n", checksum_bytes((const unsigned char *)cond2d, sizeof(cond2d)));
    printf("same2d=%llu\n", checksum_bytes((const unsigned char *)same2d, sizeof(same2d)));
    printf("dst2d=%llu\n", checksum_bytes((const unsigned char *)dst2d, sizeof(dst2d)));
    printf("ov=%llu\n", checksum_bytes(overlap_buf, sizeof(overlap_buf)));
    printf("gap=%llu\n", checksum_bytes((const unsigned char *)gapped, sizeof(gapped)));
    printf("raw=%llu\n", checksum_bytes(raw, sizeof(raws)));
    printf("vol=%d\n", vsum);
    printf("rt=%llu %llu %llu\n",
           checksum_bytes((const unsigned char *)rt_short, sizeof(rt_short)),
           checksum_bytes((const unsigned char *)rt_byte, sizeof(rt_byte)),
           checksum_bytes((const unsigned char *)rt_zero, sizeof(rt_zero)));
    return 0;
}
