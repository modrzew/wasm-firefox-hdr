/* Always built with NDEBUG. */
#undef assert
#define assert(x) ((void)0)
#ifndef __cplusplus
#define static_assert _Static_assert
#endif
