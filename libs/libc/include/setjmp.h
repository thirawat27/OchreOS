/* Non-local jumps (C11 7.13, POSIX sigsetjmp). */
#ifndef _SETJMP_H
#define _SETJMP_H
#include <_ochre.h>
_OCHRE_BEGIN
typedef long jmp_buf[24];
typedef long sigjmp_buf[24];
int setjmp(jmp_buf env) __attribute__((__returns_twice__));
int _setjmp(jmp_buf env) __attribute__((__returns_twice__));
_OCHRE_NORETURN void longjmp(jmp_buf env, int v);
_OCHRE_NORETURN void _longjmp(jmp_buf env, int v);
int __ochre_sigsave(sigjmp_buf env, int save);
_OCHRE_NORETURN void siglongjmp(sigjmp_buf env, int v);
#define setjmp setjmp
#define sigsetjmp(env, save) (__ochre_sigsave((env), (save)), setjmp(env))
_OCHRE_END
#endif
