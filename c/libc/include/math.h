#ifndef AOMLIBC_MATH_H
#define AOMLIBC_MATH_H
#include "aomlibc.h"
typedef float float_t;
typedef double double_t;
#define INFINITY __builtin_inff()
#define NAN __builtin_nanf("")
#define HUGE_VAL __builtin_huge_val()
#define M_LN2 0.69314718055994530942
#define M_LN10 2.30258509299404568402
#define M_LOG2E 1.4426950408889634074
#define M_PI 3.14159265358979323846
#define M_PI_2 1.57079632679489661923
#define M_SQRT2 1.41421356237309504880
#define M_SQRT1_2 0.70710678118654752440
#define isnan(x) __builtin_isnan(x)
#define isinf(x) __builtin_isinf(x)
#define isfinite(x) __builtin_isfinite(x)
/* Exact operations that the compiler turns into instructions. */
double fabs(double);
float fabsf(float);
double sqrt(double);
float sqrtf(float);
double floor(double);
float floorf(float);
double ceil(double);
float ceilf(float);
double trunc(double);
double rint(double);
/* The rest are Rust's libm crate (src/libc.rs): the same code on every target. */
double round(double) AOMLIBC(round);
float roundf(float) AOMLIBC(roundf);
long lrint(double) AOMLIBC(lrint);
double fmax(double, double) AOMLIBC(fmax);
double exp(double) AOMLIBC(exp);
float expf(float) AOMLIBC(expf);
double log(double) AOMLIBC(log);
double log2(double) AOMLIBC(log2);
double log10(double) AOMLIBC(log10);
double log1p(double) AOMLIBC(log1p);
float log1pf(float) AOMLIBC(log1pf);
double pow(double, double) AOMLIBC(pow);
double cos(double) AOMLIBC(cos);
double tanh(double) AOMLIBC(tanh);
#endif
