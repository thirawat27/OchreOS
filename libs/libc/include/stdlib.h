/* General utilities (C11 7.22, POSIX). */
#ifndef _STDLIB_H
#define _STDLIB_H
#include <_ochre.h>
#include <stddef.h>
_OCHRE_BEGIN
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1
#define RAND_MAX 32767
#define MB_CUR_MAX 1
typedef struct { int quot, rem; } div_t;
typedef struct { long quot, rem; } ldiv_t;
typedef struct { long long quot, rem; } lldiv_t;

void *malloc(size_t size);
void *calloc(size_t n, size_t size);
void *realloc(void *p, size_t size);
void *reallocarray(void *p, size_t n, size_t size);
void free(void *p);
void *aligned_alloc(size_t align, size_t size);
int posix_memalign(void **out, size_t align, size_t size);

double atof(const char *s);
int atoi(const char *s);
long atol(const char *s);
long long atoll(const char *s);
double strtod(const char *restrict s, char **restrict end);
float strtof(const char *restrict s, char **restrict end);
static inline long double strtold(const char *restrict s, char **restrict end) { return strtod(s, end); }
long strtol(const char *restrict s, char **restrict end, int base);
long long strtoll(const char *restrict s, char **restrict end, int base);
unsigned long strtoul(const char *restrict s, char **restrict end, int base);
unsigned long long strtoull(const char *restrict s, char **restrict end, int base);

int rand(void);
void srand(unsigned seed);
int rand_r(unsigned *seed);
long random(void);
void srandom(unsigned seed);
unsigned int arc4random(void);
void arc4random_buf(void *buf, size_t n);

void qsort(void *base, size_t n, size_t size, int (*cmp)(const void *, const void *));
void *bsearch(const void *key, const void *base, size_t n, size_t size, int (*cmp)(const void *, const void *));

int abs(int x);
long labs(long x);
long long llabs(long long x);
div_t div(int a, int b);
ldiv_t ldiv(long a, long b);
lldiv_t lldiv(long long a, long long b);

int atexit(void (*f)(void));
_OCHRE_NORETURN void exit(int status);
_OCHRE_NORETURN void _Exit(int status);
_OCHRE_NORETURN void quick_exit(int status);
_OCHRE_NORETURN void abort(void);
int system(const char *cmd);
char *getenv(const char *name);
int setenv(const char *name, const char *value, int overwrite);
int unsetenv(const char *name);
int putenv(char *s);
int clearenv(void);

int mkstemp(char *t);
int mkstemps(char *t, int suffix);
char *mkdtemp(char *t);
char *realpath(const char *restrict path, char *restrict out);
_OCHRE_END
#endif
