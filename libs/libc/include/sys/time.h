#ifndef _SYS_TIME_H
#define _SYS_TIME_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
struct timeval { time_t tv_sec; suseconds_t tv_usec; };
struct timezone { int tz_minuteswest; int tz_dsttime; };
int gettimeofday(struct timeval *restrict tv, void *restrict tz);
_OCHRE_END
#endif
