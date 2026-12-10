/* A minimal C library for libaom and c/encode.c, used on every target: wasm32-unknown-unknown
 * has no C library, and using the same one natively keeps native and wasm output identical.
 * It has only what libaom uses; something new fails to compile and goes here and in
 * c/libc/libc.c. The functions it implements are renamed at the symbol level to
 * aomlibc_<name>, so that in a native build they cannot clash with the platform's C library. */
#ifndef AOMLIBC_H
#define AOMLIBC_H
#define AOMLIBC_STR_(x) #x
#define AOMLIBC_STR(x) AOMLIBC_STR_(x)
#define AOMLIBC(name) __asm__(AOMLIBC_STR(__USER_LABEL_PREFIX__) "aomlibc_" #name)
#endif
