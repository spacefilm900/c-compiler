/* Milestone M2: global variables, string constants and static
   initializers, with addresses in the data. */
int printf(const char *format, ...);
int puts(const char *s);

int counter = 7;                         /* .data */
static int hidden;                       /* .bss */
long long big_zero[1000];                /* .bss, larger than a page */
const int primes[] = { 2, 3, 5, 7, 11, 13 };   /* .rodata */
static const char greeting[] = "hello, globals";
const char *const words[] = { "alpha", "beta", "gamma" };   /* .data.rel.ro */
char *mutable_words[] = { "one", "two" };                   /* .data with relocations */
int *into_primes = (int *)&primes[3];
const int *before_end = primes + 6;
long long mixed[4] = { -1, 0, 0x123456789abcdefll };
unsigned char bytes[40] = { 1, 2, 3, [30] = 9 };
short shorts[3] = { -2, 300 };

struct point { char tag; int x, y; const char *name; };
struct point points[2] = { { 'a', 1, 2, "first" }, { 'b', -3, -4, "second" } };
struct point *last_point = &points[1];
const char *inner = &"abcdef"[2];

static int add(int a, int b) { return a + b; }
static int sub(int a, int b) { return a - b; }
int (*const ops[2])(int, int) = { add, sub };
int (*chosen)(int, int) = sub;

static int next_id(void) {
    static int id = 100;
    return id++;
}

int main(void) {
    puts(greeting);
    printf("%d %d %d\n", counter, hidden, (int)big_zero[999]);
    counter += 5;
    hidden = counter * 2;
    big_zero[999] = hidden;
    printf("%d %d %lld\n", counter, hidden, big_zero[999]);
    int sum = 0;
    for (int i = 0; i < 6; i++)
        sum += primes[i];
    printf("primes %d %d %d\n", sum, *into_primes, before_end[-1]);
    for (int i = 0; i < 3; i++)
        printf("%s%c", words[i], i == 2 ? '\n' : ' ');
    mutable_words[1] = "deux";
    printf("%s %s\n", mutable_words[0], mutable_words[1]);
    printf("%lld %lld %llx %lld\n", mixed[0], mixed[1], mixed[2], mixed[3]);
    printf("%d %d %d %d %d\n", bytes[0], bytes[2], bytes[3], bytes[30], bytes[39]);
    printf("%d %d %d\n", shorts[0], shorts[1], shorts[2]);
    printf("%c %d %d %s / ", points[0].tag, points[0].x, points[0].y, points[0].name);
    printf("%c %s\n", last_point->tag, last_point->name);
    printf("%s\n", inner);
    printf("%d %d %d\n", ops[0](40, 2), ops[1](40, 2), chosen(1, 2));
    int a = next_id();
    int b = next_id();
    printf("%d %d\n", a, b);
    return (counter + sum) & 0x7f;
}
