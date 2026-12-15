/* M39: products by a constant written straight into their register,
   small local structs split into scalars, and loads of a value already
   in a register reused.
   At own -O1, hash (awk's string hash) multiplies the running value by 31
   without copying it first and reads each character once per iteration
   (M38 read it in the loop test and again in the body). In shade (DOOM's
   cmap_to_fb), the struct copied out of the palette is split into
   registers instead of living in a stack slot that each field reload
   read, and the static config field tested twice is loaded once. The
   other functions check that the reuse stops where memory may change:
   a store through a pointer that may point at a global, a call, a
   volatile, and a struct copy whose source changes afterwards. press
   checks that 32-bit values spilled with 4-byte stores are reloaded
   with 4-byte loads.
   Header-free: printf only. */
int printf(const char *, ...);

static unsigned long h = 1469598103934665603ul;
static void mix(unsigned long x) { h = (h ^ x) * 1099511628211ul; }

__attribute__((noinline)) unsigned hash(const char *s, int n) {
    unsigned v;
    for (v = 0; *s != '\0'; s++)
        v = (*s + 31 * v);
    return v % n;
}

struct color { unsigned char b, g, r, a; };
static struct color pal[256];
static struct { int bits, roff, goff, boff; } cfg;

__attribute__((noinline)) void shade(unsigned *out, const unsigned char *in, int n) {
    for (int i = 0; i < n; i++) {
        struct color c = pal[in[i]];
        if (cfg.bits == 16)
            out[i] = ((c.r & 0xF8u) << 8) | ((c.g & 0xFCu) << 3) | (c.b >> 3);
        else if (cfg.bits == 32)
            out[i] = ((unsigned)c.r << cfg.roff) | ((unsigned)c.g << cfg.goff) | ((unsigned)c.b << cfg.boff);
        else
            out[i] = 0;
    }
}

int shared = 5;

/* p may point at shared: the second load must see the store. */
__attribute__((noinline)) int through(int *p) {
    int a = shared;
    *p = a + 1;
    return a * 10 + shared;
}

static int counter;
__attribute__((noinline)) void bump(void) { counter += 3; }

/* The call writes counter: the second load must see it. */
__attribute__((noinline)) int across_call(void) {
    int a = counter;
    bump();
    return a * 100 + counter;
}

/* Every volatile read happens. */
__attribute__((noinline)) int vol(volatile int *p) { return *p + *p; }

struct pair { int x, y; };

/* The copy is taken before the source changes. */
__attribute__((noinline)) int copy_then_change(struct pair *src) {
    struct pair c = *src;
    src->x = 1000;
    struct pair d = c;
    d.y += 7;
    return c.x * 3 + d.y + src->x;
}

/* press: sixteen 32-bit values live round a loop, more than the
   registers, so some are spilled with 4-byte stores; reading them back
   with 8-byte loads would stall on every iteration. */
unsigned press(const unsigned *a, unsigned n) {
    unsigned s0 = a[0], s1 = a[1], s2 = a[2], s3 = a[3], s4 = a[4], s5 = a[5], s6 = a[6], s7 = a[7];
    unsigned s8 = a[8], s9 = a[9], s10 = a[10], s11 = a[11], s12 = a[12], s13 = a[13], s14 = a[14], s15 = a[15];
    for (unsigned i = 0; i < n; i++) {
        unsigned t = s0;
        s0 = s1 + i; s1 = s2 ^ t; s2 = s3 + s15; s3 = s4 * 3u; s4 = s5 + s0; s5 = s6 ^ s1; s6 = s7 + 7u; s7 = s8 + s2;
        s8 = s9 ^ s3; s9 = s10 + s4; s10 = s11 + s5; s11 = s12 ^ s6; s12 = s13 + s7; s13 = s14 + s8; s14 = s15 ^ s9; s15 = t + s10;
    }
    return s0 ^ s1 ^ s2 ^ s3 ^ s4 ^ s5 ^ s6 ^ s7 ^ s8 ^ s9 ^ s10 ^ s11 ^ s12 ^ s13 ^ s14 ^ s15;
}

int main(void) {
    static const char *words[] = {"alpha", "beta", "", "gamma delta", "z"};
    for (int i = 0; i < 5; i++)
        mix(hash(words[i], 50 + i));
    for (int i = 0; i < 256; i++) {
        pal[i].b = (unsigned char)(i * 7);
        pal[i].g = (unsigned char)(i * 13 + 1);
        pal[i].r = (unsigned char)(i * 29 + 3);
        pal[i].a = 255;
    }
    unsigned char in[64];
    unsigned out[64];
    for (int i = 0; i < 64; i++)
        in[i] = (unsigned char)(i * 37 + 11);
    int modes[] = {16, 32, 24};
    for (int m = 0; m < 3; m++) {
        cfg.bits = modes[m];
        cfg.roff = 16;
        cfg.goff = 8;
        cfg.boff = m;
        shade(out, in, 64);
        for (int i = 0; i < 64; i++)
            mix(out[i]);
    }
    int other = 0;
    mix((unsigned long)through(&other));
    mix((unsigned long)through(&shared));
    mix((unsigned long)shared);
    mix((unsigned long)across_call());
    volatile int v = 21;
    mix((unsigned long)vol(&v));
    struct pair p = {4, 9};
    mix((unsigned long)copy_then_change(&p));
    mix((unsigned long)p.x);
    unsigned seeds[16];
    for (int i = 0; i < 16; i++)
        seeds[i] = (unsigned)(i * 2654435761u);
    mix((unsigned long)press(seeds, 1000));
    printf("%lu\n", h);
    return 0;
}
