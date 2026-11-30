/* The second unit of m2_units_main.c: definitions the main unit reaches
   through the GOT and the PLT. */
int shared_count = 40;
const char shared_name[] = "library";
int *shared_ptr = &shared_count;
static int private_count = 2;

int bump(int by) {
    shared_count += by + private_count;
    return shared_count;
}

__attribute__((weak)) int maybe_defined = 9;
