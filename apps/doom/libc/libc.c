/*
 * A small C library for running doomgeneric on Ochre.
 *
 * Only what DOOM needs: strings, ctype, a stdio subset on top of Ochre file
 * descriptors, printf/scanf, strtol & friends, qsort. Memory allocation,
 * memcpy/memset/memmove/memcmp and the OS calls live on the Rust side
 * (apps/doom/src/libc.rs).
 */
#include <stddef.h>
#include <stdint.h>
#include <stdarg.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <ctype.h>
#include <errno.h>
#include <math.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/time.h>

/* ---- provided by Rust (src/libc.rs) ------------------------------------- */
extern long ochre_open(const char *path, size_t len, int flags);
extern long ochre_read(long fd, void *buf, size_t n);
extern long ochre_write(long fd, const void *buf, size_t n);
extern long ochre_seek(long fd, long off, int whence);
extern void ochre_close(long fd);
extern void ochre_console(int stream, const char *s, size_t n);
extern long ochre_mkdir(const char *path, size_t len);
extern long ochre_remove(const char *path, size_t len);
extern long ochre_rename(const char *from, size_t flen, const char *to, size_t tlen);
extern long ochre_is_dir(const char *path, size_t len);
extern void ochre_exit(int code) __attribute__((noreturn));
extern unsigned long ochre_time_ms(void);

/* Ochre open flags (abi::open) */
#define O_READ 1
#define O_WRITE 2
#define O_CREATE 4
#define O_TRUNCATE 8
#define O_APPEND_ 16

int errno;

/* ---- string.h ----------------------------------------------------------- */

void *memchr(const void *s, int c, size_t n)
{
    const unsigned char *p = s;
    for (size_t i = 0; i < n; i++)
        if (p[i] == (unsigned char)c)
            return (void *)(p + i);
    return NULL;
}

size_t strlen(const char *s)
{
    const char *p = s;
    while (*p)
        p++;
    return p - s;
}

size_t strnlen(const char *s, size_t n)
{
    size_t i = 0;
    while (i < n && s[i])
        i++;
    return i;
}

char *strcpy(char *d, const char *s)
{
    char *r = d;
    while ((*d++ = *s++))
        ;
    return r;
}

char *strncpy(char *d, const char *s, size_t n)
{
    size_t i = 0;
    for (; i < n && s[i]; i++)
        d[i] = s[i];
    for (; i < n; i++)
        d[i] = 0;
    return d;
}

char *strcat(char *d, const char *s)
{
    strcpy(d + strlen(d), s);
    return d;
}

char *strncat(char *d, const char *s, size_t n)
{
    char *p = d + strlen(d);
    size_t i = 0;
    for (; i < n && s[i]; i++)
        p[i] = s[i];
    p[i] = 0;
    return d;
}

int strcmp(const char *a, const char *b)
{
    while (*a && *a == *b)
        a++, b++;
    return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, size_t n)
{
    for (size_t i = 0; i < n; i++) {
        if (a[i] != b[i] || !a[i])
            return (unsigned char)a[i] - (unsigned char)b[i];
    }
    return 0;
}

int strcoll(const char *a, const char *b) { return strcmp(a, b); }

char *strchr(const char *s, int c)
{
    for (;; s++) {
        if (*s == (char)c)
            return (char *)s;
        if (!*s)
            return NULL;
    }
}

char *strrchr(const char *s, int c)
{
    const char *r = NULL;
    for (;; s++) {
        if (*s == (char)c)
            r = s;
        if (!*s)
            return (char *)r;
    }
}

char *strstr(const char *h, const char *n)
{
    size_t ln = strlen(n);
    if (!ln)
        return (char *)h;
    for (; *h; h++)
        if (*h == *n && !strncmp(h, n, ln))
            return (char *)h;
    return NULL;
}

char *strdup(const char *s)
{
    size_t n = strlen(s) + 1;
    char *d = malloc(n);
    if (d)
        memcpy(d, s, n);
    return d;
}

char *strndup(const char *s, size_t n)
{
    size_t l = strnlen(s, n);
    char *d = malloc(l + 1);
    if (d) {
        memcpy(d, s, l);
        d[l] = 0;
    }
    return d;
}

size_t strspn(const char *s, const char *a)
{
    size_t i = 0;
    while (s[i] && strchr(a, s[i]))
        i++;
    return i;
}

size_t strcspn(const char *s, const char *r)
{
    size_t i = 0;
    while (s[i] && !strchr(r, s[i]))
        i++;
    return i;
}

char *strpbrk(const char *s, const char *a)
{
    s += strcspn(s, a);
    return *s ? (char *)s : NULL;
}

char *strtok(char *s, const char *delim)
{
    static char *last;
    if (!s)
        s = last;
    if (!s)
        return NULL;
    s += strspn(s, delim);
    if (!*s) {
        last = NULL;
        return NULL;
    }
    char *e = s + strcspn(s, delim);
    if (*e) {
        *e = 0;
        last = e + 1;
    } else {
        last = NULL;
    }
    return s;
}

char *strerror(int e)
{
    switch (e) {
    case 0: return "Success";
    case ENOENT: return "No such file or directory";
    case EIO: return "I/O error";
    case ENOMEM: return "Out of memory";
    case EEXIST: return "File exists";
    case EISDIR: return "Is a directory";
    case EINVAL: return "Invalid argument";
    case ENOSPC: return "No space left on device";
    default: return "Error";
    }
}

int strcasecmp(const char *a, const char *b)
{
    while (*a && tolower((unsigned char)*a) == tolower((unsigned char)*b))
        a++, b++;
    return tolower((unsigned char)*a) - tolower((unsigned char)*b);
}

int strncasecmp(const char *a, const char *b, size_t n)
{
    for (size_t i = 0; i < n; i++) {
        int x = tolower((unsigned char)a[i]), y = tolower((unsigned char)b[i]);
        if (x != y || !x)
            return x - y;
    }
    return 0;
}

/* ---- ctype.h ------------------------------------------------------------ */

int isdigit(int c) { return c >= '0' && c <= '9'; }
int islower(int c) { return c >= 'a' && c <= 'z'; }
int isupper(int c) { return c >= 'A' && c <= 'Z'; }
int isalpha(int c) { return islower(c) || isupper(c); }
int isalnum(int c) { return isalpha(c) || isdigit(c); }
int isxdigit(int c) { return isdigit(c) || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F'); }
int isspace(int c) { return c == ' ' || (c >= '\t' && c <= '\r'); }
int isblank(int c) { return c == ' ' || c == '\t'; }
int iscntrl(int c) { return (c >= 0 && c < 32) || c == 127; }
int isprint(int c) { return c >= 32 && c < 127; }
int isgraph(int c) { return c > 32 && c < 127; }
int ispunct(int c) { return isgraph(c) && !isalnum(c); }
int tolower(int c) { return isupper(c) ? c + 32 : c; }
int toupper(int c) { return islower(c) ? c - 32 : c; }

/* ---- stdlib.h ----------------------------------------------------------- */

int abs(int x) { return x < 0 ? -x : x; }
long labs(long x) { return x < 0 ? -x : x; }
long long llabs(long long x) { return x < 0 ? -x : x; }

static unsigned long long rand_state = 1;
int rand(void)
{
    rand_state = rand_state * 6364136223846793005ULL + 1442695040888963407ULL;
    return (int)((rand_state >> 33) & RAND_MAX);
}
void srand(unsigned seed) { rand_state = seed; }

char *getenv(const char *name) { (void)name; return NULL; }
int system(const char *cmd) { (void)cmd; return -1; }

#define MAX_ATEXIT 32
static void (*atexit_fns[MAX_ATEXIT])(void);
static int atexit_count;

int atexit(void (*fn)(void))
{
    if (atexit_count >= MAX_ATEXIT)
        return -1;
    atexit_fns[atexit_count++] = fn;
    return 0;
}

void exit(int code)
{
    while (atexit_count > 0)
        atexit_fns[--atexit_count]();
    fflush(stdout);
    fflush(stderr);
    ochre_exit(code);
}

void _Exit(int code) { ochre_exit(code); }

void abort(void)
{
    fputs("abort()\n", stderr);
    exit(134);
}

void __ochre_assert_fail(const char *expr, const char *file, int line)
{
    fprintf(stderr, "assertion failed: %s at %s:%d\n", expr, file, line);
    exit(134);
}

static int digit_val(int c)
{
    if (isdigit(c))
        return c - '0';
    if (c >= 'a' && c <= 'z')
        return c - 'a' + 10;
    if (c >= 'A' && c <= 'Z')
        return c - 'A' + 10;
    return 99;
}

unsigned long long strtoull(const char *s, char **end, int base)
{
    const char *p = s;
    int neg = 0;
    unsigned long long v = 0;
    int any = 0;
    while (isspace((unsigned char)*p))
        p++;
    if (*p == '+' || *p == '-')
        neg = *p++ == '-';
    if ((base == 0 || base == 16) && p[0] == '0' && (p[1] == 'x' || p[1] == 'X') && isxdigit((unsigned char)p[2])) {
        p += 2;
        base = 16;
    } else if (base == 0 && p[0] == '0') {
        base = 8;
    } else if (base == 0) {
        base = 10;
    }
    for (;; p++) {
        int d = digit_val((unsigned char)*p);
        if (d >= base)
            break;
        v = v * base + d;
        any = 1;
    }
    if (end)
        *end = (char *)(any ? p : s);
    return neg ? -v : v;
}

long long strtoll(const char *s, char **end, int base) { return (long long)strtoull(s, end, base); }
long strtol(const char *s, char **end, int base) { return (long)strtoull(s, end, base); }
unsigned long strtoul(const char *s, char **end, int base) { return (unsigned long)strtoull(s, end, base); }
int atoi(const char *s) { return (int)strtol(s, NULL, 10); }
long atol(const char *s) { return strtol(s, NULL, 10); }
long long atoll(const char *s) { return strtoll(s, NULL, 10); }

double strtod(const char *s, char **end)
{
    const char *p = s;
    double v = 0, scale = 1;
    int neg = 0, any = 0;
    while (isspace((unsigned char)*p))
        p++;
    if (*p == '+' || *p == '-')
        neg = *p++ == '-';
    while (isdigit((unsigned char)*p)) {
        v = v * 10 + (*p++ - '0');
        any = 1;
    }
    if (*p == '.') {
        p++;
        while (isdigit((unsigned char)*p)) {
            scale /= 10;
            v += (*p++ - '0') * scale;
            any = 1;
        }
    }
    if (any && (*p == 'e' || *p == 'E')) {
        const char *q = p + 1;
        int eneg = 0, e = 0;
        if (*q == '+' || *q == '-')
            eneg = *q++ == '-';
        if (isdigit((unsigned char)*q)) {
            while (isdigit((unsigned char)*q))
                e = e * 10 + (*q++ - '0');
            while (e-- > 0)
                v = eneg ? v / 10 : v * 10;
            p = q;
        }
    }
    if (end)
        *end = (char *)(any ? p : s);
    return neg ? -v : v;
}

float strtof(const char *s, char **end) { return (float)strtod(s, end); }
double atof(const char *s) { return strtod(s, NULL); }

static void swap_bytes(char *a, char *b, size_t n)
{
    while (n--) {
        char t = *a;
        *a++ = *b;
        *b++ = t;
    }
}

/* Heapsort: O(n log n), no recursion, no extra memory. */
static void sift_down(char *base, size_t start, size_t n, size_t size, int (*cmp)(const void *, const void *))
{
    size_t root = start;
    while (2 * root + 1 < n) {
        size_t child = 2 * root + 1;
        if (child + 1 < n && cmp(base + child * size, base + (child + 1) * size) < 0)
            child++;
        if (cmp(base + root * size, base + child * size) >= 0)
            return;
        swap_bytes(base + root * size, base + child * size, size);
        root = child;
    }
}

void qsort(void *b, size_t n, size_t size, int (*cmp)(const void *, const void *))
{
    char *base = b;
    if (n < 2)
        return;
    for (size_t i = n / 2; i-- > 0;)
        sift_down(base, i, n, size, cmp);
    for (size_t end = n - 1; end > 0; end--) {
        swap_bytes(base, base + end * size, size);
        sift_down(base, 0, end, size, cmp);
    }
}

void *bsearch(const void *key, const void *base, size_t n, size_t size, int (*cmp)(const void *, const void *))
{
    size_t lo = 0, hi = n;
    while (lo < hi) {
        size_t mid = (lo + hi) / 2;
        const char *p = (const char *)base + mid * size;
        int c = cmp(key, p);
        if (c == 0)
            return (void *)p;
        if (c < 0)
            hi = mid;
        else
            lo = mid + 1;
    }
    return NULL;
}

/* ---- math.h ------------------------------------------------------------- */

double fabs(double x) { return __builtin_fabs(x); }
float fabsf(float x) { return __builtin_fabsf(x); }
double sqrt(double x) { return __builtin_sqrt(x); }
float sqrtf(float x) { return __builtin_sqrtf(x); }
double floor(double x)
{
    if (x >= 9007199254740992.0 || x <= -9007199254740992.0)
        return x;
    long long i = (long long)x;
    double d = (double)i;
    return d > x ? d - 1 : d;
}
double ceil(double x) { return -floor(-x); }
double fmod(double x, double y)
{
    if (y == 0)
        return 0;
    double q = x / y;
    q = q < 0 ? ceil(q) : floor(q);
    return x - q * y;
}

/* ---- misc POSIX ---------------------------------------------------------- */

int isatty(int fd) { return fd <= 2; }

int mkdir(const char *path, mode_t mode)
{
    (void)mode;
    long r = ochre_mkdir(path, strlen(path));
    if (r < 0) {
        errno = ochre_is_dir(path, strlen(path)) ? EEXIST : EIO;
        return -1;
    }
    return 0;
}

int remove(const char *path)
{
    if (ochre_remove(path, strlen(path)) < 0) {
        errno = ENOENT;
        return -1;
    }
    return 0;
}

int unlink(const char *path) { return remove(path); }

int rename(const char *from, const char *to)
{
    /* Ochre's rename does not replace an existing target. */
    ochre_remove(to, strlen(to));
    if (ochre_rename(from, strlen(from), to, strlen(to)) < 0) {
        errno = EIO;
        return -1;
    }
    return 0;
}

int access(const char *path, int mode)
{
    (void)mode;
    long fd = ochre_open(path, strlen(path), O_READ);
    if (fd < 0) {
        if (ochre_is_dir(path, strlen(path)))
            return 0;
        errno = ENOENT;
        return -1;
    }
    ochre_close(fd);
    return 0;
}

int gettimeofday(struct timeval *tv, void *tz)
{
    (void)tz;
    unsigned long ms = ochre_time_ms();
    tv->tv_sec = ms / 1000;
    tv->tv_usec = (ms % 1000) * 1000;
    return 0;
}

/* ---- stdio: files ------------------------------------------------------- */

#define FBUF 4096

struct _ochre_file {
    long fd;      /* -1 for console streams */
    int console;  /* 1 = stdout, 2 = stderr */
    int eof, err;
    int ungot;    /* -1 if none */
    unsigned char *rbuf;
    size_t rpos, rlen;
    /* console line buffer */
    char line[512];
    size_t llen;
};

static FILE f_stdin = { -1, 0, 1, 0, -1 };
static FILE f_stdout = { -1, 1, 0, 0, -1 };
static FILE f_stderr = { -1, 2, 0, 0, -1 };
FILE *stdin = &f_stdin;
FILE *stdout = &f_stdout;
FILE *stderr = &f_stderr;

FILE *fopen(const char *path, const char *mode)
{
    int flags = 0;
    switch (mode[0]) {
    case 'r': flags = O_READ; break;
    case 'w': flags = O_WRITE | O_CREATE | O_TRUNCATE; break;
    case 'a': flags = O_WRITE | O_CREATE | O_APPEND_; break;
    default: errno = EINVAL; return NULL;
    }
    if (strchr(mode, '+'))
        flags |= O_READ | O_WRITE;
    size_t len = strlen(path);
    if ((flags & O_READ) && !(flags & O_CREATE) && ochre_is_dir(path, len)) {
        errno = EISDIR;
        return NULL;
    }
    long fd = ochre_open(path, len, flags);
    if (fd < 0) {
        errno = ochre_is_dir(path, len) ? EISDIR : ENOENT;
        return NULL;
    }
    FILE *f = calloc(1, sizeof(FILE));
    if (!f) {
        ochre_close(fd);
        errno = ENOMEM;
        return NULL;
    }
    f->fd = fd;
    f->ungot = -1;
    return f;
}

static void console_flush(FILE *f)
{
    if (f->llen) {
        ochre_console(f->console, f->line, f->llen);
        f->llen = 0;
    }
}

static void console_write(FILE *f, const char *s, size_t n)
{
    for (size_t i = 0; i < n; i++) {
        if (s[i] == '\n') {
            console_flush(f);
            continue;
        }
        if (f->llen == sizeof(f->line))
            console_flush(f);
        f->line[f->llen++] = s[i];
    }
}

/* Drop read-ahead so the kernel file offset matches the logical one. */
static void drop_rbuf(FILE *f)
{
    long ahead = (long)(f->rlen - f->rpos) + (f->ungot >= 0 ? 1 : 0);
    if (ahead != 0 && f->fd >= 0)
        ochre_seek(f->fd, -ahead, SEEK_CUR);
    f->rpos = f->rlen = 0;
    f->ungot = -1;
}

int fflush(FILE *f)
{
    if (!f) {
        console_flush(stdout);
        console_flush(stderr);
        return 0;
    }
    if (f->console)
        console_flush(f);
    return 0;
}

int fclose(FILE *f)
{
    if (!f || f->console || f == stdin)
        return 0;
    ochre_close(f->fd);
    free(f->rbuf);
    free(f);
    return 0;
}

size_t fread(void *ptr, size_t size, size_t n, FILE *f)
{
    size_t want = size * n, got = 0;
    unsigned char *out = ptr;
    if (!want || f->fd < 0)
        return 0;
    if (f->ungot >= 0) {
        out[got++] = (unsigned char)f->ungot;
        f->ungot = -1;
    }
    if (f->rpos < f->rlen) {
        size_t k = f->rlen - f->rpos;
        if (k > want - got)
            k = want - got;
        memcpy(out + got, f->rbuf + f->rpos, k);
        f->rpos += k;
        got += k;
    }
    while (got < want) {
        long r = ochre_read(f->fd, out + got, want - got);
        if (r < 0) {
            f->err = 1;
            break;
        }
        if (r == 0) {
            f->eof = 1;
            break;
        }
        got += r;
    }
    return got / size;
}

size_t fwrite(const void *ptr, size_t size, size_t n, FILE *f)
{
    size_t len = size * n;
    if (!len)
        return 0;
    if (f->console) {
        console_write(f, ptr, len);
        return n;
    }
    if (f->fd < 0)
        return 0;
    drop_rbuf(f);
    const char *p = ptr;
    size_t done = 0;
    while (done < len) {
        long r = ochre_write(f->fd, p + done, len - done);
        if (r <= 0) {
            f->err = 1;
            break;
        }
        done += r;
    }
    return done / size;
}

int fseek(FILE *f, long off, int whence)
{
    if (f->fd < 0)
        return -1;
    if (whence == SEEK_CUR)
        off -= (long)(f->rlen - f->rpos) + (f->ungot >= 0 ? 1 : 0);
    f->rpos = f->rlen = 0;
    f->ungot = -1;
    f->eof = 0;
    if (ochre_seek(f->fd, off, whence) < 0) {
        errno = EINVAL;
        return -1;
    }
    return 0;
}

long ftell(FILE *f)
{
    if (f->fd < 0)
        return -1;
    long pos = ochre_seek(f->fd, 0, SEEK_CUR);
    if (pos < 0)
        return -1;
    return pos - (long)(f->rlen - f->rpos) - (f->ungot >= 0 ? 1 : 0);
}

void rewind(FILE *f)
{
    fseek(f, 0, SEEK_SET);
    f->err = 0;
}

int feof(FILE *f) { return f->eof && f->ungot < 0 && f->rpos >= f->rlen; }
int ferror(FILE *f) { return f->err; }
void clearerr(FILE *f) { f->eof = f->err = 0; }
int fileno(FILE *f) { return f == stdin ? 0 : f == stdout ? 1 : f == stderr ? 2 : (int)f->fd + 3; }
void setbuf(FILE *f, char *buf) { (void)f; (void)buf; }
int setvbuf(FILE *f, char *buf, int mode, size_t size) { (void)f; (void)buf; (void)mode; (void)size; return 0; }

int fgetc(FILE *f)
{
    if (f->ungot >= 0) {
        int c = f->ungot;
        f->ungot = -1;
        return c;
    }
    if (f->rpos >= f->rlen) {
        if (f->fd < 0 || f->eof)
            return EOF;
        if (!f->rbuf) {
            f->rbuf = malloc(FBUF);
            if (!f->rbuf)
                return EOF;
        }
        long r = ochre_read(f->fd, f->rbuf, FBUF);
        if (r <= 0) {
            if (r < 0)
                f->err = 1;
            f->eof = 1;
            f->rpos = f->rlen = 0;
            return EOF;
        }
        f->rpos = 0;
        f->rlen = r;
    }
    return f->rbuf[f->rpos++];
}

int getc(FILE *f) { return fgetc(f); }
int getchar(void) { return EOF; }

int ungetc(int c, FILE *f)
{
    if (c == EOF || f->ungot >= 0)
        return EOF;
    f->ungot = (unsigned char)c;
    return c;
}

char *fgets(char *s, int n, FILE *f)
{
    int i = 0;
    if (n <= 0)
        return NULL;
    while (i < n - 1) {
        int c = fgetc(f);
        if (c == EOF)
            break;
        s[i++] = (char)c;
        if (c == '\n')
            break;
    }
    if (i == 0)
        return NULL;
    s[i] = 0;
    return s;
}

int fputc(int c, FILE *f)
{
    unsigned char b = (unsigned char)c;
    return fwrite(&b, 1, 1, f) == 1 ? b : EOF;
}

int putc(int c, FILE *f) { return fputc(c, f); }
int putchar(int c) { return fputc(c, stdout); }

int fputs(const char *s, FILE *f)
{
    size_t n = strlen(s);
    return fwrite(s, 1, n, f) == n ? 0 : EOF;
}

int puts(const char *s)
{
    fputs(s, stdout);
    return fputc('\n', stdout) == EOF ? EOF : 0;
}

void perror(const char *s)
{
    if (s && *s)
        fprintf(stderr, "%s: %s\n", s, strerror(errno));
    else
        fprintf(stderr, "%s\n", strerror(errno));
}

/* ---- printf ------------------------------------------------------------- */

struct out {
    char *buf;
    size_t cap; /* bytes we may store (excluding the terminator) */
    size_t len; /* total length that would have been written */
};

static void out_c(struct out *o, char c)
{
    if (o->len < o->cap)
        o->buf[o->len] = c;
    o->len++;
}

static void out_pad(struct out *o, char c, int n)
{
    while (n-- > 0)
        out_c(o, c);
}

static void out_s(struct out *o, const char *s, size_t n)
{
    for (size_t i = 0; i < n; i++)
        out_c(o, s[i]);
}

#define F_LEFT 1
#define F_PLUS 2
#define F_SPACE 4
#define F_ALT 8
#define F_ZERO 16

static void fmt_int(struct out *o, unsigned long long v, int neg, int base, int upper, int flags, int width, int prec)
{
    char tmp[72];
    int n = 0;
    const char *digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
    if (prec < 0)
        prec = 1;
    else
        flags &= ~F_ZERO;
    while (v) {
        tmp[n++] = digits[v % base];
        v /= base;
    }
    int ndig = n < prec ? prec : n;
    char sign = neg ? '-' : (flags & F_PLUS) ? '+' : (flags & F_SPACE) ? ' ' : 0;
    const char *prefix = "";
    if ((flags & F_ALT) && base == 16 && n)
        prefix = upper ? "0X" : "0x";
    if ((flags & F_ALT) && base == 8 && ndig <= n)
        ndig = n + 1;
    int total = ndig + (sign ? 1 : 0) + (int)strlen(prefix);
    if (!(flags & F_LEFT) && !(flags & F_ZERO))
        out_pad(o, ' ', width - total);
    if (sign)
        out_c(o, sign);
    out_s(o, prefix, strlen(prefix));
    if (!(flags & F_LEFT) && (flags & F_ZERO))
        out_pad(o, '0', width - total);
    out_pad(o, '0', ndig - n);
    while (n)
        out_c(o, tmp[--n]);
    if (flags & F_LEFT)
        out_pad(o, ' ', width - total);
}

static void fmt_float(struct out *o, double v, int flags, int width, int prec, char conv)
{
    char tmp[64];
    int n = 0;
    int neg = v < 0 || (v == 0 && 1 / v < 0);
    if (neg)
        v = -v;
    if (prec < 0)
        prec = 6;
    if (prec > 17)
        prec = 17;
    if (v != v) {
        out_s(o, "nan", 3);
        return;
    }
    if (v > 1e18) {
        out_s(o, neg ? "-inf" : "inf", neg ? 4 : 3);
        return;
    }
    (void)conv;
    double scale = 1;
    for (int i = 0; i < prec; i++)
        scale *= 10;
    double r = v * scale + 0.5;
    unsigned long long ip = (unsigned long long)v;
    unsigned long long fp = (unsigned long long)(r - (double)ip * scale);
    if (fp >= (unsigned long long)scale) {
        ip++;
        fp -= (unsigned long long)scale;
    }
    /* fraction digits */
    for (int i = 0; i < prec; i++) {
        tmp[n++] = '0' + fp % 10;
        fp /= 10;
    }
    if (prec || (flags & F_ALT))
        tmp[n++] = '.';
    do {
        tmp[n++] = '0' + ip % 10;
        ip /= 10;
    } while (ip && n < 60);
    char sign = neg ? '-' : (flags & F_PLUS) ? '+' : (flags & F_SPACE) ? ' ' : 0;
    int total = n + (sign ? 1 : 0);
    if (!(flags & F_LEFT) && !(flags & F_ZERO))
        out_pad(o, ' ', width - total);
    if (sign)
        out_c(o, sign);
    if (!(flags & F_LEFT) && (flags & F_ZERO))
        out_pad(o, '0', width - total);
    while (n)
        out_c(o, tmp[--n]);
    if (flags & F_LEFT)
        out_pad(o, ' ', width - total);
}

static size_t do_printf(char *buf, size_t size, const char *fmt, va_list ap)
{
    struct out o = { buf, size ? size - 1 : 0, 0 };
    for (const char *p = fmt; *p; p++) {
        if (*p != '%') {
            out_c(&o, *p);
            continue;
        }
        p++;
        int flags = 0, width = 0, prec = -1;
        for (;; p++) {
            if (*p == '-') flags |= F_LEFT;
            else if (*p == '+') flags |= F_PLUS;
            else if (*p == ' ') flags |= F_SPACE;
            else if (*p == '#') flags |= F_ALT;
            else if (*p == '0') flags |= F_ZERO;
            else break;
        }
        if (*p == '*') {
            width = va_arg(ap, int);
            if (width < 0) {
                flags |= F_LEFT;
                width = -width;
            }
            p++;
        } else {
            while (isdigit((unsigned char)*p))
                width = width * 10 + (*p++ - '0');
        }
        if (*p == '.') {
            p++;
            prec = 0;
            if (*p == '*') {
                prec = va_arg(ap, int);
                p++;
            } else {
                while (isdigit((unsigned char)*p))
                    prec = prec * 10 + (*p++ - '0');
            }
        }
        int lng = 0; /* 0 int, 1 long, 2 long long, -1 short, -2 char, 3 size_t */
        for (;; p++) {
            if (*p == 'l') lng = lng == 1 ? 2 : 1;
            else if (*p == 'h') lng = lng == -1 ? -2 : -1;
            else if (*p == 'z' || *p == 't' || *p == 'j') lng = 2;
            else if (*p == 'L' || *p == 'q') lng = 2;
            else break;
        }
        char c = *p;
        if (!c)
            break;
        switch (c) {
        case 'd':
        case 'i': {
            long long v;
            if (lng >= 2) v = va_arg(ap, long long);
            else if (lng == 1) v = va_arg(ap, long);
            else v = va_arg(ap, int);
            if (lng == -1) v = (short)v;
            if (lng == -2) v = (signed char)v;
            fmt_int(&o, v < 0 ? -(unsigned long long)v : (unsigned long long)v, v < 0, 10, 0, flags, width, prec);
            break;
        }
        case 'u':
        case 'x':
        case 'X':
        case 'o': {
            unsigned long long v;
            if (lng >= 2) v = va_arg(ap, unsigned long long);
            else if (lng == 1) v = va_arg(ap, unsigned long);
            else v = va_arg(ap, unsigned int);
            if (lng == -1) v = (unsigned short)v;
            if (lng == -2) v = (unsigned char)v;
            fmt_int(&o, v, 0, c == 'u' ? 10 : c == 'o' ? 8 : 16, c == 'X', flags & ~(F_PLUS | F_SPACE), width, prec);
            break;
        }
        case 'p': {
            uintptr_t v = (uintptr_t)va_arg(ap, void *);
            fmt_int(&o, v, 0, 16, 0, flags | F_ALT, width, prec);
            break;
        }
        case 'c': {
            char ch = (char)va_arg(ap, int);
            if (!(flags & F_LEFT))
                out_pad(&o, ' ', width - 1);
            out_c(&o, ch);
            if (flags & F_LEFT)
                out_pad(&o, ' ', width - 1);
            break;
        }
        case 's': {
            const char *s = va_arg(ap, const char *);
            if (!s)
                s = "(null)";
            size_t n = prec >= 0 ? strnlen(s, prec) : strlen(s);
            if (!(flags & F_LEFT))
                out_pad(&o, ' ', width - (int)n);
            out_s(&o, s, n);
            if (flags & F_LEFT)
                out_pad(&o, ' ', width - (int)n);
            break;
        }
        case 'f':
        case 'F':
        case 'g':
        case 'G':
        case 'e':
        case 'E':
            fmt_float(&o, va_arg(ap, double), flags, width, prec, c);
            break;
        case 'n':
            *va_arg(ap, int *) = (int)o.len;
            break;
        case '%':
            out_c(&o, '%');
            break;
        default:
            out_c(&o, '%');
            out_c(&o, c);
            break;
        }
    }
    if (size)
        buf[o.len < o.cap ? o.len : o.cap] = 0;
    return o.len;
}

int vsnprintf(char *s, size_t n, const char *fmt, va_list ap) { return (int)do_printf(s, n, fmt, ap); }

int vsprintf(char *s, const char *fmt, va_list ap) { return (int)do_printf(s, (size_t)INT_MAX, fmt, ap); }

int snprintf(char *s, size_t n, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vsnprintf(s, n, fmt, ap);
    va_end(ap);
    return r;
}

int sprintf(char *s, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vsprintf(s, fmt, ap);
    va_end(ap);
    return r;
}

int vfprintf(FILE *f, const char *fmt, va_list ap)
{
    char small[512];
    va_list ap2;
    va_copy(ap2, ap);
    size_t n = do_printf(small, sizeof(small), fmt, ap);
    if (n < sizeof(small)) {
        fwrite(small, 1, n, f);
    } else {
        char *big = malloc(n + 1);
        if (big) {
            do_printf(big, n + 1, fmt, ap2);
            fwrite(big, 1, n, f);
            free(big);
        }
    }
    va_end(ap2);
    return (int)n;
}

int vprintf(const char *fmt, va_list ap) { return vfprintf(stdout, fmt, ap); }

int fprintf(FILE *f, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vfprintf(f, fmt, ap);
    va_end(ap);
    return r;
}

int printf(const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vfprintf(stdout, fmt, ap);
    va_end(ap);
    return r;
}

/* ---- scanf -------------------------------------------------------------- */

struct in {
    const char *s; /* string source, or NULL */
    FILE *f;       /* file source */
    int count;     /* characters consumed */
};

static int in_get(struct in *in)
{
    int c;
    if (in->s) {
        c = *in->s ? (unsigned char)*in->s++ : EOF;
    } else {
        c = fgetc(in->f);
    }
    if (c != EOF)
        in->count++;
    return c;
}

static void in_unget(struct in *in, int c)
{
    if (c == EOF)
        return;
    in->count--;
    if (in->s)
        in->s--;
    else
        ungetc(c, in->f);
}

static int do_scanf(struct in *in, const char *fmt, va_list ap)
{
    int assigned = 0;
    for (const char *p = fmt; *p; p++) {
        if (isspace((unsigned char)*p)) {
            int c;
            while ((c = in_get(in)) != EOF && isspace(c))
                ;
            in_unget(in, c);
            continue;
        }
        if (*p != '%' || p[1] == '%') {
            if (*p == '%')
                p++;
            int c = in_get(in);
            if (c != (unsigned char)*p) {
                in_unget(in, c);
                return c == EOF && assigned == 0 ? EOF : assigned;
            }
            continue;
        }
        p++;
        int suppress = 0, width = 0, lng = 0;
        if (*p == '*') {
            suppress = 1;
            p++;
        }
        while (isdigit((unsigned char)*p))
            width = width * 10 + (*p++ - '0');
        for (;; p++) {
            if (*p == 'l') lng++;
            else if (*p == 'h') lng--;
            else if (*p == 'z' || *p == 'j' || *p == 't') lng = 2;
            else break;
        }
        char conv = *p;
        if (!conv)
            break;
        if (width <= 0)
            width = INT_MAX;
        if (conv != 'c' && conv != '[' && conv != 'n') {
            int c;
            while ((c = in_get(in)) != EOF && isspace(c))
                ;
            if (c == EOF)
                return assigned ? assigned : EOF;
            in_unget(in, c);
        }
        switch (conv) {
        case 'd':
        case 'i':
        case 'u':
        case 'x':
        case 'X':
        case 'o': {
            int base = conv == 'x' || conv == 'X' ? 16 : conv == 'o' ? 8 : conv == 'i' ? 0 : 10;
            char num[80];
            int n = 0, c;
            c = in_get(in);
            if ((c == '-' || c == '+') && n < width) {
                num[n++] = (char)c;
                c = in_get(in);
            }
            if (base == 0 || base == 16) {
                if (c == '0' && n < width) {
                    num[n++] = (char)c;
                    c = in_get(in);
                    if ((c == 'x' || c == 'X') && n < width) {
                        num[n++] = (char)c;
                        c = in_get(in);
                        base = 16;
                    } else if (base == 0) {
                        base = 8;
                    }
                } else if (base == 0) {
                    base = 10;
                }
            }
            while (c != EOF && n < width && n < 78 && digit_val(c) < base) {
                num[n++] = (char)c;
                c = in_get(in);
            }
            in_unget(in, c);
            num[n] = 0;
            char *end;
            unsigned long long v = strtoull(num, &end, base);
            if (end == num) {
                /* a lone "0" before a failed 'x' still counts */
                return assigned;
            }
            if (!suppress) {
                if (lng >= 2) *va_arg(ap, long long *) = (long long)v;
                else if (lng == 1) *va_arg(ap, long *) = (long)v;
                else if (lng == -1) *va_arg(ap, short *) = (short)v;
                else if (lng <= -2) *va_arg(ap, char *) = (char)v;
                else *va_arg(ap, int *) = (int)v;
                assigned++;
            }
            break;
        }
        case 'f':
        case 'g':
        case 'e':
        case 'F':
        case 'G':
        case 'E': {
            char num[80];
            int n = 0, c;
            while ((c = in_get(in)) != EOF && n < width && n < 78 && (isdigit(c) || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E'))
                num[n++] = (char)c;
            in_unget(in, c);
            num[n] = 0;
            if (!n)
                return assigned;
            double v = strtod(num, NULL);
            if (!suppress) {
                if (lng >= 1) *va_arg(ap, double *) = v;
                else *va_arg(ap, float *) = (float)v;
                assigned++;
            }
            break;
        }
        case 's': {
            char *out = suppress ? NULL : va_arg(ap, char *);
            int n = 0, c;
            while (n < width && (c = in_get(in)) != EOF && !isspace(c)) {
                if (out)
                    out[n] = (char)c;
                n++;
            }
            if (n < width)
                in_unget(in, c);
            if (!n)
                return assigned;
            if (out) {
                out[n] = 0;
                assigned++;
            }
            break;
        }
        case 'c': {
            char *out = suppress ? NULL : va_arg(ap, char *);
            if (width == INT_MAX)
                width = 1;
            for (int i = 0; i < width; i++) {
                int c = in_get(in);
                if (c == EOF)
                    return assigned ? assigned : EOF;
                if (out)
                    out[i] = (char)c;
            }
            if (out)
                assigned++;
            break;
        }
        case '[': {
            p++;
            int invert = 0;
            if (*p == '^') {
                invert = 1;
                p++;
            }
            const char *set = p;
            if (*p == ']')
                p++;
            while (*p && *p != ']')
                p++;
            size_t setlen = p - set;
            char *out = suppress ? NULL : va_arg(ap, char *);
            int n = 0, c = EOF;
            while (n < width && (c = in_get(in)) != EOF) {
                int found = 0;
                for (size_t i = 0; i < setlen; i++) {
                    if (i + 2 < setlen && set[i + 1] == '-') {
                        if (c >= (unsigned char)set[i] && c <= (unsigned char)set[i + 2])
                            found = 1;
                        i += 2;
                    } else if (c == (unsigned char)set[i]) {
                        found = 1;
                    }
                }
                if (found == invert)
                    break;
                if (out)
                    out[n] = (char)c;
                n++;
                c = EOF;
            }
            in_unget(in, c);
            if (!n)
                return assigned;
            if (out) {
                out[n] = 0;
                assigned++;
            }
            break;
        }
        case 'n':
            if (!suppress)
                *va_arg(ap, int *) = in->count;
            break;
        default:
            return assigned;
        }
    }
    return assigned;
}

int vsscanf(const char *s, const char *fmt, va_list ap)
{
    struct in in = { s, NULL, 0 };
    return do_scanf(&in, fmt, ap);
}

int sscanf(const char *s, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vsscanf(s, fmt, ap);
    va_end(ap);
    return r;
}

int vfscanf(FILE *f, const char *fmt, va_list ap)
{
    struct in in = { NULL, f, 0 };
    return do_scanf(&in, fmt, ap);
}

int fscanf(FILE *f, const char *fmt, ...)
{
    va_list ap;
    va_start(ap, fmt);
    int r = vfscanf(f, fmt, ap);
    va_end(ap);
    return r;
}
