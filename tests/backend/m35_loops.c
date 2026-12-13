/* M35: constant-offset addresses copied into loops that read their base,
   and conditional branches whose unlikely edge carries phi moves, at own
   -O1. The shapes follow zlib's longest_match (a struct pointer read on a
   rare path of a hot chain loop, with a field address used in every
   iteration) and Lua's lua_geti (a value chosen on a rare edge, with the
   likely path falling through). Header-free: printf only. */
int printf(const char *, ...);

typedef struct {
    unsigned char *window;
    unsigned short *prev;
    unsigned mask;
    unsigned best;
    unsigned chain;
    unsigned nice;
} State;

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

__attribute__((noinline)) static unsigned match(State *s, unsigned cur, unsigned start) {
    unsigned best = 0;
    unsigned chain = s->chain;
    unsigned char *scan = s->window + start;
    do {
        unsigned char *m = s->window + cur;
        unsigned len = 0;
        while (len < 8 && m[len] == scan[len]) len++;
        if (len > best) {
            best = len;
            s->best = cur;
            if (len >= s->nice) break;
        }
        cur = s->prev[cur & s->mask];
    } while (cur > start && --chain != 0);
    return best;
}

typedef struct { long v; unsigned char tt; } TV;
typedef struct { long n; TV *a; } Tab;

__attribute__((noinline)) static long get(Tab *t, long k, long *out) {
    TV *slot = 0;
    if ((unsigned long)(k - 1) < (unsigned long)t->n) slot = &t->a[k - 1];
    if (slot == 0 || (slot->tt & 15) == 0) {
        long miss = slot == 0 ? -1 : -2;
        *out = miss;
        return miss;
    }
    *out = slot->v;
    return slot->tt;
}

int main(void) {
    static unsigned char win[512];
    static unsigned short prev[256];
    for (unsigned i = 0; i < 512; i++) win[i] = (unsigned char)((i * 7u) % 5u);
    for (unsigned i = 0; i < 256; i++) prev[i] = (unsigned short)(i > 3 ? i - 3 : 0);
    State s = { win, prev, 255u, 0u, 32u, 6u };
    for (unsigned c = 300; c < 480; c += 7) {
        unsigned r = match(&s, c - 5, c);
        mix(r);
        mix(s.best);
    }
    static TV cells[16];
    for (int i = 0; i < 16; i++) {
        cells[i].v = i * 11 - 40;
        cells[i].tt = (unsigned char)(i % 3 == 0 ? 16 : i);
    }
    Tab t = { 16, cells };
    for (long k = -2; k < 20; k++) {
        long out = 0;
        long tag = get(&t, k, &out);
        mix((unsigned long)tag);
        mix((unsigned long)out);
    }
    printf("%lu\n", h);
    return 0;
}
