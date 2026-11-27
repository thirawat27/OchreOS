/* Waiting for programs (POSIX). A status says how the program ended: an
 * exit status, or the signal that ended it (faults count as SIGSEGV,
 * SIGILL, SIGFPE; a crash of the runtime as SIGABRT). */
#ifndef _SYS_WAIT_H
#define _SYS_WAIT_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
#define WNOHANG 1
#define WUNTRACED 2
#define WEXITSTATUS(s) (((s) >> 8) & 0xff)
#define WTERMSIG(s) ((s) & 0x7f)
#define WIFEXITED(s) (WTERMSIG(s) == 0)
#define WIFSIGNALED(s) (WTERMSIG(s) != 0 && WTERMSIG(s) != 0x7f)
#define WIFSTOPPED(s) 0
#define WSTOPSIG(s) 0
#define WCOREDUMP(s) 0
pid_t wait(int *status);
pid_t waitpid(pid_t pid, int *status, int options);
_OCHRE_END
#endif
