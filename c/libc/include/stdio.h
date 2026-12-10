#ifndef AOMLIBC_STDIO_H
#define AOMLIBC_STDIO_H
#include <stdarg.h>
#include <stddef.h>
#include "aomlibc.h"
/* There are no files: fopen fails, and what is written to stderr is discarded. libaom uses files
 * only behind debugging options, and stderr for warnings. */
typedef struct aomlibc_file FILE;
extern FILE *const stderr AOMLIBC(stderr);
#define EOF (-1)
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
int snprintf(char *restrict, size_t, const char *restrict, ...) AOMLIBC(snprintf);
int vsnprintf(char *restrict, size_t, const char *restrict, va_list) AOMLIBC(vsnprintf);
int fprintf(FILE *restrict, const char *restrict, ...) AOMLIBC(fprintf);
FILE *fopen(const char *restrict, const char *restrict) AOMLIBC(fopen);
int fclose(FILE *) AOMLIBC(fclose);
size_t fread(void *restrict, size_t, size_t, FILE *restrict) AOMLIBC(fread);
size_t fwrite(const void *restrict, size_t, size_t, FILE *restrict) AOMLIBC(fwrite);
int fseek(FILE *, long, int) AOMLIBC(fseek);
int fscanf(FILE *restrict, const char *restrict, ...) AOMLIBC(fscanf);
int fgetc(FILE *) AOMLIBC(fgetc);
int ungetc(int, FILE *) AOMLIBC(ungetc);
int feof(FILE *) AOMLIBC(feof);
#endif
