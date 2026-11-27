/* Date and time (C11 7.27, POSIX). Local time is UTC plus the offset set
 * in Settings; there are no daylight saving time rules. */
#ifndef _TIME_H
#define _TIME_H
#include <_ochre.h>
#include <stddef.h>
#include <sys/types.h>
_OCHRE_BEGIN
#define CLOCKS_PER_SEC 1000000L
#define TIME_UTC 1
#define CLOCK_REALTIME 0
#define CLOCK_MONOTONIC 1
#define CLOCK_PROCESS_CPUTIME_ID 2
#define CLOCK_THREAD_CPUTIME_ID 3
#define CLOCK_MONOTONIC_RAW 4
#define CLOCK_BOOTTIME 7
#ifndef _OCHRE_TIMESPEC
#define _OCHRE_TIMESPEC
struct timespec { time_t tv_sec; long tv_nsec; };
#endif
struct tm {
    int tm_sec, tm_min, tm_hour, tm_mday, tm_mon, tm_year, tm_wday, tm_yday, tm_isdst;
    long tm_gmtoff;
    const char *tm_zone;
};
time_t time(time_t *t);
clock_t clock(void);
double difftime(time_t a, time_t b);
time_t mktime(struct tm *m);
time_t timegm(struct tm *m);
struct tm *gmtime(const time_t *t);
struct tm *gmtime_r(const time_t *restrict t, struct tm *restrict out);
struct tm *localtime(const time_t *t);
struct tm *localtime_r(const time_t *restrict t, struct tm *restrict out);
char *asctime(const struct tm *m);
char *asctime_r(const struct tm *restrict m, char *restrict buf);
char *ctime(const time_t *t);
char *ctime_r(const time_t *t, char *buf);
size_t strftime(char *restrict buf, size_t max, const char *restrict fmt, const struct tm *restrict m);
int clock_gettime(clockid_t id, struct timespec *ts);
int clock_getres(clockid_t id, struct timespec *ts);
int nanosleep(const struct timespec *req, struct timespec *rem);
void tzset(void);
extern int daylight;
extern long timezone;
static inline int timespec_get(struct timespec *ts, int base) { return base == TIME_UTC && clock_gettime(CLOCK_REALTIME, ts) == 0 ? base : 0; }
_OCHRE_END
#endif
