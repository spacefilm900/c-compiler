/* M30: block layout by estimated branch frequency. Error paths that end
   in a noreturn call, null and zero tests, loops with early exits, a
   switch, recursion and calls in branches, so the reordered blocks must
   still reach the right successors and phis. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int fails;
static void die(const char *why) __attribute__((noreturn));
static void die(const char *why) {
  printf("die: %s\n", why);
  exit(3);
}

struct node { int v; struct node *next; };

long checked_sum(const int *a, int n) {
  if (!a) die("null array");
  if (n < 0) die("negative length");
  long s = 0;
  for (int i = 0; i < n; i++) {
    if (a[i] == -1) { fails++; continue; }
    if (a[i] > 1000000) die("value too large");
    s += a[i];
  }
  return s;
}

int list_len(const struct node *p) {
  int n = 0;
  while (p) {
    if (p->v == 0) break;
    n++;
    p = p->next;
  }
  return n;
}

int find_first(const char *s, char c) {
  for (int i = 0; s[i]; i++)
    if (s[i] == c) return i;
  return -1;
}

int classify(int x) {
  switch (x & 7) {
  case 0: return x * 3;
  case 1: return x - 9;
  case 2: if (x > 100) return 1; /* fall through */
  case 3: return -x;
  case 5: return x ^ 0x55;
  default: return x == 0 ? 42 : x / 2;
  }
}

static int depth(int n, int *calls) {
  ++*calls;
  if (n <= 1) return 1;
  if (n % 3 == 0) return depth(n / 3, calls) + 1;
  return depth(n - 1, calls) + (n & 1);
}

unsigned hash(const char *s) {
  unsigned h = 2166136261u;
  while (*s) {
    unsigned char c = (unsigned char)*s++;
    if (c >= 'A' && c <= 'Z') c += 32;
    h = (h ^ c) * 16777619u;
  }
  return h;
}

long nested(int n) {
  long t = 0;
  for (int i = 0; i < n; i++) {
    for (int j = 0; j < n; j++) {
      if ((i ^ j) & 4) continue;
      if (i * j > 900) goto out;
      t += i * j - (j > i ? j : i);
    }
    if (t < 0) t = -t;
  }
out:
  return t;
}

int main(int argc, char **argv) {
  (void)argv;
  int a[300];
  for (int i = 0; i < 300; i++) a[i] = (i * 7919) % 1001 - (i % 17 == 0 ? 1001 : 0);
  for (int i = 0; i < 300; i++) if (a[i] < 0) a[i] = -1;
  long sum = checked_sum(a, 300);
  printf("sum %ld fails %d\n", sum, fails);
  struct node ns[10];
  for (int i = 0; i < 10; i++) { ns[i].v = 9 - i; ns[i].next = i < 9 ? &ns[i + 1] : NULL; }
  printf("len %d %d\n", list_len(ns), list_len(NULL));
  printf("find %d %d\n", find_first("block layout", 'l'), find_first("abc", 'z'));
  long c = 0;
  for (int i = -50; i < 200; i++) c += classify(i);
  printf("classify %ld\n", c);
  int calls = 0;
  int d = depth(1000, &calls);
  printf("depth %d calls %d\n", d, calls);
  printf("hash %u %u\n", hash("Pettis-Hansen"), hash(""));
  printf("nested %ld %ld\n", nested(10), nested(40));
  if (argc > 5) checked_sum(NULL, 1);
  int big[2] = {1, 2000000};
  checked_sum(big, 2);
  return 0;
}
