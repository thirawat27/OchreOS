/* System log (POSIX): messages go to the kernel log as "ident: message"
 * (dmesg, the serial port). Facilities and options are accepted and
 * change nothing; setlogmask filters by priority. %m is strerror(errno). */
#ifndef _SYSLOG_H
#define _SYSLOG_H
#include <_ochre.h>
#include <stdarg.h>
_OCHRE_BEGIN
#define LOG_EMERG 0
#define LOG_ALERT 1
#define LOG_CRIT 2
#define LOG_ERR 3
#define LOG_WARNING 4
#define LOG_NOTICE 5
#define LOG_INFO 6
#define LOG_DEBUG 7
#define LOG_MASK(p) (1 << (p))
#define LOG_UPTO(p) ((1 << ((p) + 1)) - 1)
#define LOG_PID 0x01
#define LOG_CONS 0x02
#define LOG_NDELAY 0x08
#define LOG_NOWAIT 0x10
#define LOG_PERROR 0x20
#define LOG_KERN (0 << 3)
#define LOG_USER (1 << 3)
#define LOG_DAEMON (3 << 3)
#define LOG_LOCAL0 (16 << 3)
void openlog(const char *ident, int option, int facility);
void closelog(void);
int setlogmask(int mask);
void syslog(int priority, const char *fmt, ...) _OCHRE_PRINTF(2, 3);
void vsyslog(int priority, const char *fmt, va_list ap) _OCHRE_PRINTF(2, 0);
_OCHRE_END
#endif
