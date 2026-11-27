/* Input and output (C11 7.21, POSIX). */
#ifndef _STDIO_H
#define _STDIO_H
#include <_ochre.h>
#include <stdarg.h>
#include <stddef.h>
#include <sys/types.h>
_OCHRE_BEGIN
typedef struct _OchreFile FILE;
typedef long long fpos_t;
#define EOF (-1)
#define BUFSIZ 4096
#define FILENAME_MAX 4096
#define FOPEN_MAX 64
#define L_tmpnam 32
#define TMP_MAX 238328
#define P_tmpdir "/tmp"
#define _IOFBF 0
#define _IOLBF 1
#define _IONBF 2
#ifndef SEEK_SET
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#endif
extern FILE *stdin;
extern FILE *stdout;
extern FILE *stderr;
#define stdin stdin
#define stdout stdout
#define stderr stderr

FILE *fopen(const char *restrict path, const char *restrict mode);
FILE *fdopen(int fd, const char *mode);
FILE *freopen(const char *restrict path, const char *restrict mode, FILE *restrict f);
int fclose(FILE *f);
int fflush(FILE *f);
int fileno(FILE *f);
int setvbuf(FILE *restrict f, char *restrict buf, int mode, size_t size);
void setbuf(FILE *restrict f, char *restrict buf);
void setlinebuf(FILE *f);
int feof(FILE *f);
int ferror(FILE *f);
void clearerr(FILE *f);
void flockfile(FILE *f);
void funlockfile(FILE *f);

int fgetc(FILE *f);
int getc(FILE *f);
int getc_unlocked(FILE *f);
int getchar(void);
int ungetc(int c, FILE *f);
int fputc(int c, FILE *f);
int putc(int c, FILE *f);
int putc_unlocked(int c, FILE *f);
int putchar(int c);
int fputs(const char *restrict s, FILE *restrict f);
int puts(const char *s);
char *fgets(char *restrict buf, int n, FILE *restrict f);
ssize_t getline(char **restrict line, size_t *restrict cap, FILE *restrict f);
ssize_t getdelim(char **restrict line, size_t *restrict cap, int delim, FILE *restrict f);
size_t fread(void *restrict buf, size_t size, size_t n, FILE *restrict f);
size_t fwrite(const void *restrict buf, size_t size, size_t n, FILE *restrict f);

int fseek(FILE *f, long off, int whence);
int fseeko(FILE *f, off_t off, int whence);
long ftell(FILE *f);
off_t ftello(FILE *f);
void rewind(FILE *f);
int fgetpos(FILE *restrict f, fpos_t *restrict pos);
int fsetpos(FILE *f, const fpos_t *pos);

int printf(const char *restrict fmt, ...) _OCHRE_PRINTF(1, 2);
int fprintf(FILE *restrict f, const char *restrict fmt, ...) _OCHRE_PRINTF(2, 3);
int sprintf(char *restrict buf, const char *restrict fmt, ...) _OCHRE_PRINTF(2, 3);
int snprintf(char *restrict buf, size_t n, const char *restrict fmt, ...) _OCHRE_PRINTF(3, 4);
int dprintf(int fd, const char *restrict fmt, ...) _OCHRE_PRINTF(2, 3);
int asprintf(char **restrict out, const char *restrict fmt, ...) _OCHRE_PRINTF(2, 3);
int vprintf(const char *restrict fmt, va_list ap) _OCHRE_PRINTF(1, 0);
int vfprintf(FILE *restrict f, const char *restrict fmt, va_list ap) _OCHRE_PRINTF(2, 0);
int vsprintf(char *restrict buf, const char *restrict fmt, va_list ap) _OCHRE_PRINTF(2, 0);
int vsnprintf(char *restrict buf, size_t n, const char *restrict fmt, va_list ap) _OCHRE_PRINTF(3, 0);
int vdprintf(int fd, const char *restrict fmt, va_list ap) _OCHRE_PRINTF(2, 0);
int vasprintf(char **restrict out, const char *restrict fmt, va_list ap) _OCHRE_PRINTF(2, 0);
int scanf(const char *restrict fmt, ...) _OCHRE_SCANF(1, 2);
int fscanf(FILE *restrict f, const char *restrict fmt, ...) _OCHRE_SCANF(2, 3);
int sscanf(const char *restrict s, const char *restrict fmt, ...) _OCHRE_SCANF(2, 3);
int vscanf(const char *restrict fmt, va_list ap) _OCHRE_SCANF(1, 0);
int vfscanf(FILE *restrict f, const char *restrict fmt, va_list ap) _OCHRE_SCANF(2, 0);
int vsscanf(const char *restrict s, const char *restrict fmt, va_list ap) _OCHRE_SCANF(2, 0);

void perror(const char *s);
int remove(const char *path);
int rename(const char *from, const char *to);
FILE *tmpfile(void);
char *tmpnam(char *buf);
FILE *popen(const char *cmd, const char *mode);
int pclose(FILE *f);
_OCHRE_END
#endif
