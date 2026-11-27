/* assert (C11 7.2). This header may be included again with NDEBUG changed. */
#include <_ochre.h>
#undef assert
#ifdef NDEBUG
#define assert(e) ((void)0)
#else
_OCHRE_BEGIN
_OCHRE_NORETURN void __assert_fail(const char *expr, const char *file, int line, const char *func);
_OCHRE_END
#define assert(e) ((e) ? (void)0 : __assert_fail(#e, __FILE__, __LINE__, __func__))
#endif
#if !defined(__cplusplus) && !defined(static_assert)
#define static_assert _Static_assert
#endif
