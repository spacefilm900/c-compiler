/*
 * Included ahead of every DOOM source in the MSVC build of the harness.
 * The C runtime headers that declare or define the allocator's names are
 * read first, so that renaming those calls to dg_alloc.c's changes only
 * DOOM's own calls. This file is part of this repository (MIT licence).
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <malloc.h>

void *dg_malloc(size_t size);
void *dg_calloc(size_t count, size_t size);
void *dg_realloc(void *p, size_t size);
void dg_free(void *p);
char *dg_strdup(const char *s);

#undef malloc
#undef calloc
#undef realloc
#undef free
#undef strdup
#define malloc dg_malloc
#define calloc dg_calloc
#define realloc dg_realloc
#define free dg_free
#define strdup dg_strdup
