#ifndef AOMLIBC_SETJMP_H
#define AOMLIBC_SETJMP_H
#include "aomlibc.h"
/* libaom reports internal errors by longjmp to a setjmp in its API functions. There is no
 * setjmp/longjmp on wasm32-unknown-unknown, so setjmp always returns 0 and longjmp aborts:
 * an internal error in the encoder stops the program (in wasm, a trap). */
typedef int jmp_buf[1];
#define setjmp(env) ((void)(env), 0)
_Noreturn void longjmp(jmp_buf, int) AOMLIBC(longjmp);
#endif
