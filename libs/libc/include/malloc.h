#ifndef _MALLOC_H
#define _MALLOC_H
#include <_ochre.h>
#include <stddef.h>
_OCHRE_BEGIN
void *malloc(size_t size);
void *calloc(size_t n, size_t size);
void *realloc(void *p, size_t size);
void free(void *p);
void *memalign(size_t align, size_t size);
size_t malloc_usable_size(void *p);
_OCHRE_END
#endif
