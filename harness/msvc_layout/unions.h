/* Shapes of unions with unsized arrays, for comparing layouts between hcc
 * and Microsoft's compiler (scripts/ci-windows-library.sh layout).
 * This file is part of this repository (MIT licence). */
typedef struct elem { int v; void *p; } elem;
typedef union only1 { char a[]; char b[]; } only1;
typedef union only2 { short a[]; } only2;
typedef union only4 { int a[]; char b[]; } only4;
typedef union only8 { elem a[]; double b[]; } only8;
typedef union mixed1 { long long a[]; char c; } mixed1;
typedef union mixed2 { char c; int a[]; short s; } mixed2;
typedef struct outer8 { int v; int n; union { elem a[]; double b[]; }; } outer8;
typedef struct outer1 { char c; union { char a[]; }; } outer1;
typedef struct outer4 { char c; union { int a[]; } inner; } outer4;
typedef struct gap8 { long long c; int n; union { double a[]; char b[]; }; } gap8;
