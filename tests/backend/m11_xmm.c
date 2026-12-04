int printf(const char *, ...);

float addf(float a, float b) { return a + b; }

double addd(double a, double b) { return a + b; }

float crossf(float a, float b) {
    float x = a + b;
    /* x must survive the call. */
    printf("");
    return x + 1.0f;
}

double many(double a, double b, double c, double d, double e, double f, double g, double h) {
    printf("");
    return a + b + c + d + e + f + g + h;
}

float phi_f(int c, float a, float b) {
    float x;
    if (c) {
        x = a + 1.0f;
    } else {
        x = b + 2.0f;
    }
    printf("");
    return x;
}

int main(void) {
    printf("%.2f\n", addf(1.5f, 2.25f));
    printf("%.2f\n", addd(1.5, 2.25));
    printf("%.2f\n", crossf(1.0f, 2.0f));
    printf("%.2f\n", many(1, 2, 3, 4, 5, 6, 7, 8));
    printf("%.2f\n", phi_f(1, 3.0f, 4.0f));
    printf("%.2f\n", phi_f(0, 3.0f, 4.0f));
    return 0;
}
