#ifndef AOMLIBC_STRING_H
#define AOMLIBC_STRING_H
#include <stddef.h>
#include "aomlibc.h"
/* The compiler lowers these to instructions (wasm bulk memory) or to its own runtime's
 * functions; they are exact, so whichever is used does not change the output. */
void *memcpy(void *restrict, const void *restrict, size_t);
void *memmove(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
size_t strlen(const char *) AOMLIBC(strlen);
int strcmp(const char *, const char *) AOMLIBC(strcmp);
int strncmp(const char *, const char *, size_t) AOMLIBC(strncmp);
#endif
