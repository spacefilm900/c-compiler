/* Milestone M2 across two translation units: external globals and
   functions, a weak definition, and a weak reference that stays
   undefined. Built together with m2_units_lib.c. */
int printf(const char *format, ...);

extern int shared_count;
extern const char shared_name[];
extern int *shared_ptr;
int bump(int by);
extern int maybe_defined;
extern int never_defined __attribute__((weak));
static int private_count = 5;

int main(void) {
    printf("%s %d %d\n", shared_name, shared_count, *shared_ptr);
    int first = bump(1);
    int second = bump(private_count);
    printf("%d %d\n", first, second);
    *shared_ptr = 1;
    printf("%d %d %d\n", shared_count, maybe_defined, &never_defined == 0);
    return shared_count + private_count;
}
