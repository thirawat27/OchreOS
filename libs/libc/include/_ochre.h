/* Shared by the headers of Ochre's C library (not for programs). */
#ifndef _OCHRE_H
#define _OCHRE_H
#ifdef __cplusplus
#define _OCHRE_BEGIN extern "C" {
#define _OCHRE_END }
#else
#define _OCHRE_BEGIN
#define _OCHRE_END
#endif
#define _OCHRE_NORETURN __attribute__((__noreturn__))
#define _OCHRE_PRINTF(f, a) __attribute__((__format__(__printf__, f, a)))
#define _OCHRE_SCANF(f, a) __attribute__((__format__(__scanf__, f, a)))
#endif
