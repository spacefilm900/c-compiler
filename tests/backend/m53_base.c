/* M53: computed-goto interpreter dispatch table hoisting, indexed local
 * tables in loops, invariant global loads, and loops that modify a global
 * (base_hoist_o2).
 * Header-free by repository convention.
 */

extern int printf(const char *, ...);

static const int lut[16] = {
    3, 7, 11, 13, 17, 19, 23, 29,
    31, 37, 41, 43, 47, 53, 59, 61
};

static const int const_scale = 5;
static int mut_global = 10;

__attribute__((noinline))
static void bump_global(int delta) {
    mut_global += delta;
}

/* Interpreter with 10 opcodes using GNU computed goto over a static dispatch table. */
__attribute__((noinline))
int run_vm(const unsigned char *code, int init_acc) {
    static const void *const disptab[10] = {
        &&op_halt, &&op_add1, &&op_add3, &&op_sub1, &&op_mul2,
        &&op_xor7, &&op_lut,  &&op_shr1, &&op_add5, &&op_neg
    };
    int acc = init_acc;
    const unsigned char *pc = code;
    goto *disptab[*pc++];

op_add1:
    acc += 1;
    goto *disptab[*pc++];
op_add3:
    acc += 3;
    goto *disptab[*pc++];
op_sub1:
    acc -= 1;
    goto *disptab[*pc++];
op_mul2:
    acc *= 2;
    goto *disptab[*pc++];
op_xor7:
    acc ^= 7;
    goto *disptab[*pc++];
op_lut:
    acc += lut[acc & 15];
    goto *disptab[*pc++];
op_shr1:
    acc >>= 1;
    goto *disptab[*pc++];
op_add5:
    acc += const_scale;
    goto *disptab[*pc++];
op_neg:
    acc = -acc;
    goto *disptab[*pc++];
op_halt:
    return acc;
}

/* Loop reading an indexed local table and a const global across a call. */
__attribute__((noinline))
int sum_lut_with_mut(const unsigned char *idx, int n) {
    int total = 0;
    int i;
    for (i = 0; i < n; i++) {
        total += lut[idx[i] & 15] * const_scale + mut_global;
        if ((i & 3) == 3) {
            bump_global(2);
        }
    }
    return total;
}

/* Loop directly modifying mut_global: must reload mut_global each iteration. */
__attribute__((noinline))
int direct_mut_loop(int n) {
    int s = 0;
    int i;
    for (i = 0; i < n; i++) {
        s += mut_global;
        mut_global += i;
    }
    return s;
}

int main(void) {
    const unsigned char prog[] = {
        1, 2, 4, 6, 5, 8, 7, 3, 6, 9, 9, 1, 6, 0
    };
    int r1 = run_vm(prog, 4);
    /* Trace:
     * 4 -> +1=5 -> +3=8 -> *2=16 -> +lut[0](3)=19 -> ^7=20 -> +5=25
     * -> >>1=12 -> -1=11 -> +lut[11](43)=54 -> neg=-54 -> neg=54
     * -> +1=55 -> +lut[7](29)=84 -> halt=84
     */
    if (r1 != 84) {
        return 1;
    }

    const unsigned char idx[8] = { 0, 1, 2, 3, 4, 5, 6, 7 };
    mut_global = 10;
    int r2 = sum_lut_with_mut(idx, 8);
    /* lut[0..7] = 3+7+11+13+17+19+23+29 = 122; *5 = 610.
     * mut_global: i=0..3 -> 10*4=40, bump->12; i=4..7 -> 12*4=48, bump->14.
     * total = 610 + 40 + 48 = 698.
     */
    if (r2 != 698 || mut_global != 14) {
        return 2;
    }

    mut_global = 1;
    int r3 = direct_mut_loop(5);
    /* i=0: s+=1(1), g=1; i=1: s+=1(2), g=2; i=2: s+=2(4), g=4;
     * i=3: s+=4(8), g=7; i=4: s+=7(15), g=11.
     */
    if (r3 != 15 || mut_global != 11) {
        return 3;
    }

    printf("ok %d %d %d %d\n", r1, r2, r3, mut_global);
    return 0;
}
