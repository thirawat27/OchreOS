#ifndef _SYS_RANDOM_H
#define _SYS_RANDOM_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
#define GRND_NONBLOCK 1
#define GRND_RANDOM 2
ssize_t getrandom(void *buf, size_t n, unsigned flags);
int getentropy(void *buf, size_t n);
_OCHRE_END
#endif
