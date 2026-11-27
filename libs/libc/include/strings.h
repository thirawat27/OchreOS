#ifndef _STRINGS_H
#define _STRINGS_H
#include <_ochre.h>
#include <stddef.h>
_OCHRE_BEGIN
int strcasecmp(const char *a, const char *b);
int strncasecmp(const char *a, const char *b, size_t n);
void bzero(void *d, size_t n);
int bcmp(const void *a, const void *b, size_t n);
_OCHRE_END
#endif
