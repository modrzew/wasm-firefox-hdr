#ifndef AOMLIBC_STDLIB_H
#define AOMLIBC_STDLIB_H
#include <stddef.h>
#include "aomlibc.h"
#define RAND_MAX 0x7fff
void *malloc(size_t) AOMLIBC(malloc);
void *calloc(size_t, size_t) AOMLIBC(calloc);
void *realloc(void *, size_t) AOMLIBC(realloc);
void free(void *) AOMLIBC(free);
_Noreturn void abort(void) AOMLIBC(abort);
void qsort(void *, size_t, size_t, int (*)(const void *, const void *)) AOMLIBC(qsort);
int rand(void) AOMLIBC(rand);
long strtol(const char *, char **, int) AOMLIBC(strtol);
unsigned long strtoul(const char *, char **, int) AOMLIBC(strtoul);
/* The compiler turns these into instructions. */
int abs(int);
long labs(long);
long long llabs(long long);
#endif
