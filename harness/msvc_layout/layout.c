/* Prints the layout of each type in unions.h. MIT licence. */
#include <unions.h>
int printf(const char *, ...);
#define OFF(t, m) ((int)((char *)&l_##t.m - (char *)&l_##t))
only1 l_only1;
only2 l_only2;
only4 l_only4;
only8 l_only8;
mixed1 l_mixed1;
mixed2 l_mixed2;
outer8 l_outer8;
outer1 l_outer1;
outer4 l_outer4;
gap8 l_gap8;
outer4 copy_source = {7};
int main(void) {
    outer4 copy = copy_source;
    l_outer4 = copy;
    printf("only1 %d %d\n", (int)sizeof(only1), (int)_Alignof(only1));
    printf("only2 %d %d\n", (int)sizeof(only2), (int)_Alignof(only2));
    printf("only4 %d %d\n", (int)sizeof(only4), (int)_Alignof(only4));
    printf("only8 %d %d\n", (int)sizeof(only8), (int)_Alignof(only8));
    printf("mixed1 %d %d\n", (int)sizeof(mixed1), (int)_Alignof(mixed1));
    printf("mixed2 %d %d\n", (int)sizeof(mixed2), (int)_Alignof(mixed2));
    printf("outer8 %d %d\n", (int)sizeof(outer8), (int)_Alignof(outer8));
    printf("outer1 %d %d\n", (int)sizeof(outer1), (int)_Alignof(outer1));
    printf("outer4 %d %d\n", (int)sizeof(outer4), (int)_Alignof(outer4));
    printf("gap8 %d %d\n", (int)sizeof(gap8), (int)_Alignof(gap8));
    printf("outer8.b %d\n", OFF(outer8, b));
    printf("outer1.a %d\n", OFF(outer1, a));
    printf("outer4.inner %d\n", OFF(outer4, inner));
    printf("gap8.b %d\n", OFF(gap8, b));
    return l_outer4.c == 7 ? 0 : 1;
}
