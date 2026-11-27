/* The compiler's limits.h (C11 5.2.4.2.1) and the POSIX limits. */
#ifndef _OCHRE_LIMITS_H
#define _OCHRE_LIMITS_H
#include_next <limits.h>
#define PATH_MAX 4096
#define NAME_MAX 255
#define PIPE_BUF 4096
#define ARG_MAX 4096
#define LINE_MAX 4096
#define HOST_NAME_MAX 64
#define LOGIN_NAME_MAX 64
#define OPEN_MAX 256
#define IOV_MAX 1024
#define NGROUPS_MAX 1
#define SSIZE_MAX LONG_MAX
#define PAGESIZE 4096
#define PAGE_SIZE 4096
#define _POSIX_PATH_MAX 256
#define _POSIX_NAME_MAX 14
#endif
