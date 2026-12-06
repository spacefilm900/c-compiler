/* zlib workload for profiling: deflate (level 6) and inflate a generated
   text-like buffer, a few rounds. Deterministic. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "zlib.h"

static unsigned long long seed = 12345;
static unsigned rnd(void) { seed = seed * 6364136223846793005ULL + 1442695040888963407ULL; return (unsigned)(seed >> 33); }

int main(int argc, char **argv) {
    int rounds = argc > 1 ? atoi(argv[1]) : 6;
    size_t n = 4u << 20;
    unsigned char *src = malloc(n);
    static const char *words[] = {"the", "compiler", "register", "memory", "loop", "branch", "value", "of", "and", "a",
                                  "function", "block", "return", "store", "load", "inline", "alpha", "beta", "gamma", "delta"};
    size_t p = 0;
    while (p + 16 < n) {
        const char *w = words[rnd() % 20];
        size_t l = strlen(w);
        memcpy(src + p, w, l);
        p += l;
        src[p++] = (rnd() % 11 == 0) ? '\n' : ' ';
        if (rnd() % 50 == 0) { src[p++] = (unsigned char)(rnd() & 0xff); }
    }
    n = p;
    uLongf cap = compressBound(n);
    unsigned char *cmp = malloc(cap), *back = malloc(n);
    unsigned long sum = 0;
    for (int r = 0; r < rounds; r++) {
        uLongf cl = cap;
        if (compress2(cmp, &cl, src, n, 6 + (r % 3) * 3 - 3) != Z_OK) return 1; /* levels 3, 6, 9 */
        uLongf bl = n;
        if (uncompress(back, &bl, cmp, cl) != Z_OK || bl != n || memcmp(back, src, n)) return 2;
        sum += cl + adler32(0, back, bl) + crc32(0, back, bl);
    }
    printf("rounds %d size %zu checksum %lu\n", rounds, n, sum);
    return 0;
}
