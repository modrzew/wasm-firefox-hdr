/* The C library behind c/libc/include, for libaom and c/encode.c. Compiled with -fno-builtin, so
 * that the compiler does not turn these loops back into calls to the functions being defined.
 *
 * Memory allocation and the transcendental functions come from Rust (src/libc.rs) through a
 * table of function pointers that Rust installs with aomlibc_init() before calling into C: the
 * C code then shares Rust's heap, and gets the same maths on every target. Everything else is
 * here: exact maths, strings, number parsing, formatting, a stable sort, and file functions that
 * always fail (there are no files). */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <setjmp.h>

struct aomlibc_hooks {
  void *(*malloc)(size_t size);
  void *(*calloc)(size_t count, size_t size);
  void *(*realloc)(void *ptr, size_t size);
  void (*free)(void *ptr);
  /* Stops the program; does not return. */
  void (*fatal)(void);
  double (*exp)(double);
  float (*expf)(float);
  double (*log)(double);
  double (*log2)(double);
  double (*log10)(double);
  double (*log1p)(double);
  float (*log1pf)(float);
  double (*pow)(double, double);
  double (*cos)(double);
  double (*tanh)(double);
};

static const struct aomlibc_hooks *hooks;

void aomlibc_init(const struct aomlibc_hooks *h);
void aomlibc_init(const struct aomlibc_hooks *h) { hooks = h; }

/* Memory. */

void *malloc(size_t size) { return hooks->malloc(size); }
void *calloc(size_t count, size_t size) { return hooks->calloc(count, size); }
void *realloc(void *ptr, size_t size) { return hooks->realloc(ptr, size); }
void free(void *ptr) { hooks->free(ptr); }

_Noreturn void abort(void) {
  hooks->fatal();
  __builtin_unreachable();
}

/* libaom's error path (see setjmp.h). */
_Noreturn void longjmp(jmp_buf env, int value) {
  (void)env;
  (void)value;
  abort();
}

/* Maths: transcendental functions from Rust, exact ones here. */

double exp(double x) { return hooks->exp(x); }
float expf(float x) { return hooks->expf(x); }
double log(double x) { return hooks->log(x); }
double log2(double x) { return hooks->log2(x); }
double log10(double x) { return hooks->log10(x); }
double log1p(double x) { return hooks->log1p(x); }
float log1pf(float x) { return hooks->log1pf(x); }
double pow(double x, double y) { return hooks->pow(x, y); }
double cos(double x) { return hooks->cos(x); }
double tanh(double x) { return hooks->tanh(x); }

/* Halfway cases away from zero. x - trunc(x) is exact. */
double round(double x) {
  double t = __builtin_trunc(x);
  if (__builtin_fabs(x - t) >= 0.5) t += __builtin_copysign(1.0, x);
  return t;
}

float roundf(float x) {
  float t = __builtin_truncf(x);
  if (__builtin_fabsf(x - t) >= 0.5f) t += __builtin_copysignf(1.0f, x);
  return t;
}

/* Halfway cases to even, the default rounding mode. */
long lrint(double x) { return (long)__builtin_rint(x); }

double fmax(double x, double y) {
  if (x != x) return y;
  if (y != y) return x;
  return x > y ? x : y;
}

/* Strings. */

size_t strlen(const char *s) {
  const char *p = s;
  while (*p) p++;
  return (size_t)(p - s);
}

int strcmp(const char *a, const char *b) {
  while (*a && *a == *b) a++, b++;
  return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n) {
  for (; n; n--, a++, b++) {
    if (*a != *b || !*a) return (unsigned char)*a - (unsigned char)*b;
  }
  return 0;
}

/* Number parsing: whitespace, sign, base prefix, digits. Out-of-range values are clamped. */

static int digit_value(char c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'z') return c - 'a' + 10;
  if (c >= 'A' && c <= 'Z') return c - 'A' + 10;
  return 99;
}

static unsigned long long parse_unsigned(const char *s, char **end, int base, int *negative,
                                         unsigned long long limit) {
  const char *p = s;
  while (*p == ' ' || (*p >= '\t' && *p <= '\r')) p++;
  *negative = 0;
  if (*p == '+' || *p == '-') *negative = *p++ == '-';
  if ((base == 0 || base == 16) && p[0] == '0' && (p[1] == 'x' || p[1] == 'X') &&
      digit_value(p[2]) < 16) {
    p += 2;
    base = 16;
  } else if (base == 0) {
    base = p[0] == '0' ? 8 : 10;
  }
  unsigned long long value = 0;
  int any = 0, overflow = 0;
  for (int d; (d = digit_value(*p)) < base; p++) {
    any = 1;
    if (value > (limit - (unsigned)d) / (unsigned)base) overflow = 1;
    else value = value * (unsigned)base + (unsigned)d;
  }
  if (end) *end = (char *)(any ? p : s);
  return overflow ? limit : value;
}

long strtol(const char *s, char **end, int base) {
  int negative;
  unsigned long long limit = (unsigned long long)__LONG_MAX__ + 1;
  unsigned long long value = parse_unsigned(s, end, base, &negative, limit);
  if (!negative && value == limit) return __LONG_MAX__;
  return negative ? (long)(0 - value) : (long)value;
}

unsigned long strtoul(const char *s, char **end, int base) {
  int negative;
  unsigned long long value =
      parse_unsigned(s, end, base, &negative, 2ULL * __LONG_MAX__ + 1);
  return negative ? (unsigned long)(0 - value) : (unsigned long)value;
}

/* The C standard's example generator; libaom uses rand only to seed film grain. */
static uint32_t rand_state = 1;
int rand(void) {
  rand_state = rand_state * 1103515245u + 12345u;
  return (int)((rand_state / 65536u) % 32768u);
}

/* A stable merge sort, so that elements that compare equal keep their order whatever the
 * target. Falls back to insertion sort (also stable) if there is no memory for a buffer. */

static void copy_bytes(char *to, const char *from, size_t n) {
  while (n--) *to++ = *from++;
}

static void insertion_sort(char *base, size_t count, size_t size,
                           int (*compare)(const void *, const void *)) {
  for (size_t i = 1; i < count; i++) {
    for (size_t j = i; j > 0 && compare(base + (j - 1) * size, base + j * size) > 0; j--) {
      char *a = base + (j - 1) * size, *b = base + j * size;
      for (size_t k = 0; k < size; k++) {
        char t = a[k];
        a[k] = b[k];
        b[k] = t;
      }
    }
  }
}

static void merge_sort(char *base, char *buffer, size_t count, size_t size,
                       int (*compare)(const void *, const void *)) {
  if (count <= 8) {
    insertion_sort(base, count, size, compare);
    return;
  }
  size_t left = count / 2;
  merge_sort(base, buffer, left, size, compare);
  merge_sort(base + left * size, buffer, count - left, size, compare);
  copy_bytes(buffer, base, left * size);
  char *a = buffer, *a_end = buffer + left * size;
  char *b = base + left * size, *b_end = base + count * size;
  char *out = base;
  while (a < a_end && b < b_end) {
    /* Take from the right only when strictly smaller: that keeps the sort stable. */
    if (compare(b, a) < 0) {
      copy_bytes(out, b, size);
      b += size;
    } else {
      copy_bytes(out, a, size);
      a += size;
    }
    out += size;
  }
  copy_bytes(out, a, (size_t)(a_end - a));
}

void qsort(void *base, size_t count, size_t size, int (*compare)(const void *, const void *)) {
  if (count < 2 || size == 0) return;
  char *buffer = count > 8 ? malloc((count / 2) * size) : NULL;
  if (buffer) {
    merge_sort(base, buffer, count, size, compare);
    free(buffer);
  } else {
    insertion_sort(base, count, size, compare);
  }
}

/* Formatting: enough of printf for libaom's error messages. Flags, width and precision are
 * honoured; %e and %g are printed like %f. */

struct output {
  char *buffer;
  size_t size;
  size_t length;
};

static void put_char(struct output *o, char c) {
  if (o->length + 1 < o->size) o->buffer[o->length] = c;
  o->length++;
}

static void put_padded(struct output *o, const char *prefix, const char *digits, size_t count,
                       int width, int left, char pad) {
  size_t prefix_length = strlen(prefix);
  int padding = width - (int)(prefix_length + count);
  if (!left && pad == ' ') while (padding-- > 0) put_char(o, ' ');
  while (*prefix) put_char(o, *prefix++);
  if (!left && pad == '0') while (padding-- > 0) put_char(o, '0');
  for (size_t i = 0; i < count; i++) put_char(o, digits[i]);
  if (left) while (padding-- > 0) put_char(o, ' ');
}

/* Writes the digits of value to the end of digits[24], returning the first one. */
static char *to_digits(unsigned long long value, unsigned base, int upper, char *end) {
  const char *alphabet = upper ? "0123456789ABCDEF" : "0123456789abcdef";
  char *p = end;
  do {
    *--p = alphabet[value % base];
    value /= base;
  } while (value);
  return p;
}

int vsnprintf(char *restrict buffer, size_t size, const char *restrict format, va_list args) {
  struct output o = { buffer, size, 0 };
  for (const char *f = format; *f; f++) {
    if (*f != '%') {
      put_char(&o, *f);
      continue;
    }
    f++;
    int left = 0, plus = 0, space = 0, alternate = 0;
    char pad = ' ';
    for (;; f++) {
      if (*f == '-') left = 1;
      else if (*f == '0') pad = '0';
      else if (*f == '+') plus = 1;
      else if (*f == ' ') space = 1;
      else if (*f == '#') alternate = 1;
      else break;
    }
    int width = 0, precision = -1;
    if (*f == '*') {
      width = va_arg(args, int);
      if (width < 0) left = 1, width = -width;
      f++;
    } else {
      while (*f >= '0' && *f <= '9') width = width * 10 + (*f++ - '0');
    }
    if (*f == '.') {
      f++;
      precision = 0;
      if (*f == '*') {
        precision = va_arg(args, int);
        f++;
      } else {
        while (*f >= '0' && *f <= '9') precision = precision * 10 + (*f++ - '0');
      }
    }
    int longs = 0; /* 0: int, 1: long, 2: long long, 3: size_t, 4: intmax_t, 5: ptrdiff_t */
    if (*f == 'h') {
      f++;
      if (*f == 'h') f++;
    } else if (*f == 'l') {
      longs = 1;
      if (*++f == 'l') longs = 2, f++;
    } else if (*f == 'z') {
      longs = 3, f++;
    } else if (*f == 'j') {
      longs = 4, f++;
    } else if (*f == 't') {
      longs = 5, f++;
    } else if (*f == 'L') {
      f++;
    }
    if (left) pad = ' ';
    char digits[24];
    char *end = digits + sizeof digits;
    switch (*f) {
      case 'd':
      case 'i': {
        long long value = longs == 1   ? va_arg(args, long)
                          : longs == 2 ? va_arg(args, long long)
                          : longs == 3 ? (long long)va_arg(args, size_t)
                          : longs == 4 ? (long long)va_arg(args, intmax_t)
                          : longs == 5 ? (long long)va_arg(args, ptrdiff_t)
                                       : va_arg(args, int);
        unsigned long long magnitude = value < 0 ? 0 - (unsigned long long)value : (unsigned long long)value;
        char *start = to_digits(magnitude, 10, 0, end);
        const char *sign = value < 0 ? "-" : plus ? "+" : space ? " " : "";
        put_padded(&o, sign, start, (size_t)(end - start), width, left, pad);
        break;
      }
      case 'u':
      case 'x':
      case 'X':
      case 'o': {
        unsigned long long value = longs == 1   ? va_arg(args, unsigned long)
                                   : longs == 2 ? va_arg(args, unsigned long long)
                                   : longs == 3 ? va_arg(args, size_t)
                                   : longs == 4 ? (unsigned long long)va_arg(args, uintmax_t)
                                   : longs == 5 ? (unsigned long long)va_arg(args, ptrdiff_t)
                                                : va_arg(args, unsigned);
        unsigned base = *f == 'o' ? 8 : *f == 'u' ? 10 : 16;
        char *start = to_digits(value, base, *f == 'X', end);
        const char *prefix = alternate && value && base == 16 ? (*f == 'X' ? "0X" : "0x") : "";
        put_padded(&o, prefix, start, (size_t)(end - start), width, left, pad);
        break;
      }
      case 'p': {
        char *start = to_digits((uintptr_t)va_arg(args, void *), 16, 0, end);
        put_padded(&o, "0x", start, (size_t)(end - start), width, left, ' ');
        break;
      }
      case 'c': {
        char c = (char)va_arg(args, int);
        put_padded(&o, "", &c, 1, width, left, ' ');
        break;
      }
      case 's': {
        const char *s = va_arg(args, const char *);
        if (!s) s = "(null)";
        size_t length = 0;
        while (s[length] && (precision < 0 || length < (size_t)precision)) length++;
        put_padded(&o, "", s, length, width, left, ' ');
        break;
      }
      case 'f':
      case 'F':
      case 'e':
      case 'E':
      case 'g':
      case 'G': {
        double value = va_arg(args, double);
        const char *sign = __builtin_signbit(value) ? "-" : plus ? "+" : space ? " " : "";
        value = __builtin_fabs(value);
        if (value != value || value > 1e18) {
          const char *text = value != value ? "nan" : value > 1e308 ? "inf" : "big";
          put_padded(&o, sign, text, 3, width, left, ' ');
          break;
        }
        if (precision < 0) precision = 6;
        if (precision > 9) precision = 9;
        unsigned long long scale = 1;
        for (int i = 0; i < precision; i++) scale *= 10;
        unsigned long long whole = (unsigned long long)value;
        unsigned long long fraction =
            (unsigned long long)((value - (double)whole) * (double)scale + 0.5);
        if (fraction >= scale) whole++, fraction -= scale;
        char text[32];
        char *start = to_digits(whole, 10, 0, end);
        size_t length = (size_t)(end - start);
        copy_bytes(text, start, length);
        if (precision > 0) {
          text[length++] = '.';
          char *fraction_digits = to_digits(fraction, 10, 0, end);
          for (int i = (int)(end - fraction_digits); i < precision; i++) text[length++] = '0';
          copy_bytes(text + length, fraction_digits, (size_t)(end - fraction_digits));
          length += (size_t)(end - fraction_digits);
        }
        put_padded(&o, sign, text, length, width, left, pad);
        break;
      }
      case '%':
        put_char(&o, '%');
        break;
      default:
        if (!*f) f--;
        break;
    }
  }
  if (size) buffer[o.length < size ? o.length : size - 1] = '\0';
  return (int)o.length;
}

int snprintf(char *restrict buffer, size_t size, const char *restrict format, ...) {
  va_list args;
  va_start(args, format);
  int length = vsnprintf(buffer, size, format, args);
  va_end(args);
  return length;
}

/* Files: there are none. */

static char stderr_placeholder;
FILE *const stderr = (FILE *)&stderr_placeholder;

int fprintf(FILE *restrict file, const char *restrict format, ...) {
  (void)file;
  (void)format;
  return 0;
}

FILE *fopen(const char *restrict path, const char *restrict mode) {
  (void)path;
  (void)mode;
  return NULL;
}

int fclose(FILE *file) {
  (void)file;
  return EOF;
}

size_t fread(void *restrict data, size_t size, size_t count, FILE *restrict file) {
  (void)data, (void)size, (void)count, (void)file;
  return 0;
}

size_t fwrite(const void *restrict data, size_t size, size_t count, FILE *restrict file) {
  (void)data, (void)size, (void)count, (void)file;
  return 0;
}

int fseek(FILE *file, long offset, int origin) {
  (void)file, (void)offset, (void)origin;
  return -1;
}

int fscanf(FILE *restrict file, const char *restrict format, ...) {
  (void)file, (void)format;
  return EOF;
}

int fgetc(FILE *file) {
  (void)file;
  return EOF;
}

int ungetc(int c, FILE *file) {
  (void)c, (void)file;
  return EOF;
}

int feof(FILE *file) {
  (void)file;
  return 1;
}
