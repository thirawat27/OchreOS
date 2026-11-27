/* Test of Ochre's C library, run by the boot self-test (selftest spawns it
 * and expects exit status 0). Every area has refusals too: bad input must
 * give an error and errno, never a crash or a hang.
 *
 * Children (started by this program itself): "child N" exits with N,
 * "echo" writes a line to stdout, "crash" writes through a null pointer,
 * "abort" calls abort, "assert" fails an assertion. "tty" (run from the
 * Terminal by tests/cases/libc.test) asks for a word on its terminal and
 * reports through syslog what it saw. */
/* The refusals below pass bad formats and sizes on purpose. */
#pragma clang diagnostic ignored "-Wformat"
#pragma clang diagnostic ignored "-Wformat-truncation"
#pragma clang diagnostic ignored "-Wnon-power-of-two-alignment"
#include <assert.h>
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <locale.h>
#include <math.h>
#include <setjmp.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <syslog.h>
#include <sys/time.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <libgen.h>
#include <ochre.h>

static int checks, fails;
static const char *self;

#define CHECK(cond)                                                              \
    do {                                                                         \
        checks++;                                                                \
        if (!(cond)) {                                                           \
            fails++;                                                             \
            printf("ctest: FAILED line %d: %s (errno %d)\n", __LINE__, #cond, errno); \
        }                                                                        \
    } while (0)

/* An error with errno e. */
#define REFUSED(expr, bad, e) (errno = 0, (expr) == (bad) && errno == (e))

static int str_is(const char *a, const char *b) { return a && strcmp(a, b) == 0; }

static int fmt_is(const char *want, const char *fmt, ...) {
    char buf[256];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    if (strcmp(buf, want) != 0 || n != (int)strlen(want)) {
        printf("ctest: format \"%s\" gave \"%s\" (%d), wanted \"%s\"\n", fmt, buf, n, want);
        return 0;
    }
    return 1;
}

/* A value the compiler cannot see through. */
static double v(double x) {
    volatile double y = x;
    return y;
}

static int near(double a, double b) { return fabs(a - b) <= 1e-15 * fabs(b) + 1e-300; }

static void strings(void) {
    char b[64];
    CHECK(strlen("") == 0 && strlen("abc") == 3);
    CHECK(strcmp("abc", "abd") < 0 && strcmp("b", "a") > 0 && strcmp("x", "x") == 0);
    CHECK(strncmp("abcdef", "abcxyz", 3) == 0);
    CHECK(strcasecmp("HeLLo", "hello") == 0);
    strcpy(b, "foo");
    strcat(b, "bar");
    CHECK(str_is(b, "foobar"));
    CHECK(strchr(b, 'b') == b + 3 && strrchr(b, 'o') == b + 2 && strchr(b, 'z') == NULL);
    CHECK(strchr(b, '\0') == b + 6);
    CHECK(strstr(b, "oba") == b + 2 && strstr(b, "") == b && strstr(b, "xyz") == NULL);
    CHECK(strspn("aabbc", "ab") == 4 && strcspn("hello", "lo") == 2);
    CHECK(strpbrk("hello", "xyl") != NULL && *strpbrk("hello", "xyl") == 'l');
    memset(b, 'x', 10);
    strncpy(b, "ab", 5);
    CHECK(b[0] == 'a' && b[2] == 0 && b[4] == 0 && b[5] == 'x');
    CHECK(strlcpy(b, "truncated text", 5) == 14 && str_is(b, "trun"));
    char t[] = "a,b,,c";
    char *save, *tok = strtok_r(t, ",", &save);
    CHECK(str_is(tok, "a"));
    CHECK(str_is(strtok_r(NULL, ",", &save), "b") && str_is(strtok_r(NULL, ",", &save), "c"));
    CHECK(strtok_r(NULL, ",", &save) == NULL);
    char *d = strdup("copy");
    CHECK(str_is(d, "copy"));
    free(d);
    d = strndup("abcdef", 3);
    CHECK(str_is(d, "abc"));
    free(d);
    CHECK(memcmp("abc", "abd", 2) == 0 && memchr("abc", 'c', 3) != NULL && memchr("abc", 'c', 2) == NULL);
    CHECK(str_is(strerror(ENOENT), "No such file or directory"));
    CHECK(strncmp(strerror(9999), "Unknown error", 13) == 0);
    CHECK(strerror_r(ENOENT, b, 4) == ERANGE && strlen(b) == 3);
    CHECK(isalpha('a') && !isalpha('1') && isdigit('7') && isspace('\t') && !isspace('x'));
    CHECK(toupper('q') == 'Q' && tolower('Q') == 'q' && toupper('1') == '1');
    /* Outside unsigned char and EOF: no class, no crash. */
    CHECK(!isalpha(1000) && !isdigit(-5) && toupper(-1) == -1 && !isalpha(EOF));
    char path[] = "/usr/lib/";
    CHECK(str_is(basename(path), "lib"));
    char path2[] = "/usr/lib/";
    CHECK(str_is(dirname(path2), "/usr"));
    CHECK(str_is(basename(NULL), "."));
}

static void conversions(void) {
    char *end;
    errno = 0;
    CHECK(strtol("  -42xyz", &end, 10) == -42 && *end == 'x' && errno == 0);
    CHECK(strtol("0x1F", NULL, 16) == 31 && strtol("0x1F", NULL, 0) == 31 && strtol("017", NULL, 0) == 15);
    CHECK(strtol("zz", NULL, 36) == 35 * 36 + 35);
    CHECK(strtoul("-1", NULL, 10) == ULONG_MAX);
    /* Overflow: clamped, ERANGE. */
    CHECK(REFUSED(strtol("99999999999999999999", &end, 10), LONG_MAX, ERANGE) && *end == 0);
    CHECK(REFUSED(strtol("-99999999999999999999", NULL, 10), LONG_MIN, ERANGE));
    CHECK(REFUSED(strtoull("999999999999999999999", NULL, 10), ULLONG_MAX, ERANGE));
    /* No number: 0 and end at the start. */
    const char *junk = "  junk";
    CHECK(strtol(junk, &end, 10) == 0 && end == junk);
    CHECK(strtol("0x", &end, 16) == 0 && *end == 'x');
    /* Bad base. */
    CHECK(REFUSED(strtol("10", &end, 1), 0, EINVAL) && REFUSED(strtol("10", NULL, 37), 0, EINVAL));
    CHECK(atoi("123abc") == 123 && atoi("junk") == 0 && atol("-7") == -7);
    CHECK(strtod("1.5e3", &end) == 1500.0 && *end == 0);
    CHECK(strtod("  -0.25", NULL) == -0.25 && strtod(".5", NULL) == 0.5);
    CHECK(strtod("0x1.8p1", NULL) == 3.0 && strtod("0x10", NULL) == 16.0 && strtod("0xAp-2", NULL) == 2.5);
    CHECK(isinf(strtod("inf", NULL)) && isinf(strtod("-Infinity", NULL)) && isnan(strtod("nan", NULL)));
    CHECK(strtod("0.1", NULL) == 0.1 && strtod("2.2250738585072014e-308", NULL) == 2.2250738585072014e-308);
    CHECK(REFUSED(strtod("1e999", NULL), HUGE_VAL, ERANGE));
    CHECK(REFUSED(strtod("1e-999", NULL), 0.0, ERANGE));
    CHECK(strtod("1e", &end) == 1.0 && *end == 'e');
    CHECK(strtod("junk", &end) == 0.0 && *end == 'j');
    CHECK(strtof("3.5", NULL) == 3.5f && REFUSED(strtof("1e40", NULL), HUGE_VALF, ERANGE));
    CHECK(abs(-3) == 3 && labs(-4L) == 4 && div(7, 2).quot == 3 && div(7, 2).rem == 1 && ldiv(-7, 2).rem == -1);
}

static int cmp_int(const void *a, const void *b) { return *(const int *)a - *(const int *)b; }

static void memory(void) {
    char *p = malloc(100);
    CHECK(p != NULL);
    memset(p, 7, 100);
    p = realloc(p, 100000);
    CHECK(p != NULL && p[99] == 7);
    p = realloc(p, 10);
    CHECK(p != NULL && p[9] == 7);
    free(p);
    free(NULL);
    int *z = calloc(1000, sizeof(int));
    int zero = 1;
    for (int i = 0; i < 1000; i++) zero &= z[i] == 0;
    CHECK(z && zero);
    free(z);
    void *a = aligned_alloc(4096, 100);
    CHECK(a && ((uintptr_t)a & 4095) == 0);
    free(a);
    void *m = NULL;
    CHECK(posix_memalign(&m, 64, 10) == 0 && ((uintptr_t)m & 63) == 0);
    free(m);
    /* Refusals: impossible sizes and alignments give NULL and an error.
     * (Called through pointers: the compiler may assume a malloc it can
     * see succeeds when its result is only compared.) */
    void *(*volatile m_alloc)(size_t) = malloc;
    void *(*volatile c_alloc)(size_t, size_t) = calloc;
    CHECK(REFUSED(m_alloc(SIZE_MAX), NULL, ENOMEM) && REFUSED(m_alloc(SIZE_MAX / 2), NULL, ENOMEM));
    CHECK(REFUSED(c_alloc(SIZE_MAX / 2, 4), NULL, ENOMEM));
    CHECK(posix_memalign(&m, 3, 10) == EINVAL && REFUSED(aligned_alloc(3, 8), NULL, EINVAL));
    char *keep = malloc(8);
    strcpy(keep, "kept");
    CHECK(REFUSED(realloc(keep, SIZE_MAX), NULL, ENOMEM) && str_is(keep, "kept"));
    free(keep);
    int v[] = {5, 3, 9, 1, 7, 3, 0, 8};
    qsort(v, 8, sizeof(int), cmp_int);
    int sorted = 1;
    for (int i = 1; i < 8; i++) sorted &= v[i - 1] <= v[i];
    CHECK(sorted);
    int key = 7, missing = 4;
    CHECK(bsearch(&key, v, 8, sizeof(int), cmp_int) != NULL && bsearch(&missing, v, 8, sizeof(int), cmp_int) == NULL);
    qsort(v, 0, sizeof(int), cmp_int);
    srand(1);
    int r1 = rand();
    srand(1);
    CHECK(rand() == r1 && r1 >= 0 && r1 <= RAND_MAX);
}

static void formatting(void) {
    char b[16];
    int n = -1;
    CHECK(fmt_is("42|-42|+42| 42|00042|42   |   42", "%d|%i|%+d|% d|%05d|%-5d|%5d", 42, -42, 42, 42, 42, 42, 42));
    CHECK(fmt_is("ff|FF|0xff|377|0377|4294967295", "%x|%X|%#x|%o|%#o|%u", 255, 255, 255, 255, 255, -1));
    CHECK(fmt_is("-9223372036854775808|18446744073709551615", "%lld|%llu", LLONG_MIN, ULLONG_MAX));
    CHECK(fmt_is("12|-1|255|65535", "%hhd|%hhd|%hhu|%hu", 12, 255, 255, 65535));
    CHECK(fmt_is("00042|  042", "%.5d|%5.3d", 42, 42));
    CHECK(fmt_is("|", "%.0d|", 0));
    CHECK(fmt_is("abc|  abc|abc  |ab", "%s|%5s|%-5s|%.2s", "abc", "abc", "abc", "abc"));
    CHECK(fmt_is("(null)", "%s", (char *)NULL));
    CHECK(fmt_is("x|%|A", "%c|%%|%c", 'x', 65));
    CHECK(fmt_is("3.141593|3.14|3|3.|  3.1", "%f|%.2f|%.0f|%#.0f|%5.1f", M_PI, M_PI, M_PI, M_PI, M_PI));
    CHECK(fmt_is("1.500000e+00|1.5E-10|1e+100", "%e|%.1E|%.0e", 1.5, 1.5e-10, 1e100));
    CHECK(fmt_is("0.0001|1e-05|100000|1e+06|1.5|3.14159", "%g|%g|%g|%g|%g|%g", 1e-4, 1e-5, 1e5, 1e6, 1.5, M_PI));
    CHECK(fmt_is("2.50000|0.000", "%#g|%.3f", 2.5, 0.0004));
    CHECK(fmt_is("0x1p+0|0x1.8p+1|-0x0.0000000000001p-1022|0x0p+0", "%a|%a|%a|%a", 1.0, 3.0, -4.9406564584124654e-324, 0.0));
    CHECK(fmt_is("inf|-inf|nan|INF", "%f|%f|%f|%F", INFINITY, -INFINITY, NAN, INFINITY));
    CHECK(fmt_is("-0.000000|0.1000000000000000055511151231257827", "%f|%.34f", -0.0, 0.1));
    CHECK(fmt_is("1.500000|2.5", "%Lf|%Lg", 1.5L, 2.5L));
    CHECK(fmt_is("   7|7   ", "%*d|%-*d", 4, 7, 4, 7));
    CHECK(fmt_is("0x1234", "%p", (void *)0x1234));
    CHECK(fmt_is("ab%y", "ab%y"));
    CHECK(fmt_is("abc", "abc%n", &n) && n == 3);
    /* Truncation: the length the whole output would have. */
    CHECK(snprintf(b, 4, "hello") == 5 && str_is(b, "hel"));
    CHECK(snprintf(NULL, 0, "%d", 12345) == 5);
    CHECK(REFUSED(snprintf(b, sizeof b, "%99999999d", 1), -1, EOVERFLOW));
    CHECK(REFUSED(snprintf(b, sizeof b, NULL), -1, EINVAL));
    char *s = NULL;
    CHECK(asprintf(&s, "%s-%d", "a", 1) == 3 && str_is(s, "a-1"));
    free(s);
}

static void scanning(void) {
    int a = 0, b = 0, n = 0;
    unsigned u = 0;
    double d = 0;
    long double ld = 0;
    char w[16] = "", set[16] = "";
    float f = 0;
    CHECK(sscanf("12 -7 0x1f", "%d %d %x", &a, &b, &u) == 3 && a == 12 && b == -7 && u == 31);
    CHECK(sscanf("3.25e1 2.5 1.5", "%lf %f %Lf", &d, &f, &ld) == 3 && d == 32.5 && f == 2.5f && ld == 1.5L);
    CHECK(sscanf("hello world", "%15s %n", w, &n) == 1 && str_is(w, "hello") && n == 6);
    CHECK(sscanf("abc123", "%[a-z]%d", set, &a) == 2 && str_is(set, "abc") && a == 123);
    CHECK(sscanf("key=value", "%[^=]=%s", set, w) == 2 && str_is(set, "key") && str_is(w, "value"));
    CHECK(sscanf("12345", "%3d%d", &a, &b) == 2 && a == 123 && b == 45);
    CHECK(sscanf("x:5", "x:%d", &a) == 1 && a == 5);
    CHECK(sscanf("10 20", "%*d %d", &a) == 1 && a == 20);
    CHECK(sscanf("0x10 010 10", "%i %i %i", &a, &b, &n) == 3 && a == 16 && b == 8 && n == 10);
    CHECK(sscanf("ab", "%c%c", &w[0], &w[1]) == 2 && w[0] == 'a' && w[1] == 'b');
    /* Failures: no match gives the count so far, no input gives EOF. */
    CHECK(sscanf("abc", "%d", &a) == 0);
    CHECK(sscanf("5 abc", "%d %d", &a, &b) == 1);
    CHECK(sscanf("", "%d", &a) == EOF && sscanf("   ", "%d", &a) == EOF);
    CHECK(sscanf("y:5", "x:%d", &a) == 0);
    CHECK(sscanf("12", "%d%", &a) == 1);
    CHECK(REFUSED(sscanf(NULL, "%d", &a), EOF, EINVAL));
}

static void files(void) {
    const char *p = "/tmp/ctest.txt";
    FILE *f = fopen(p, "w");
    CHECK(f != NULL);
    CHECK(fprintf(f, "line one\nline %d\n", 2) == 16 && fputs("third", f) >= 0 && fputc('\n', f) == '\n');
    CHECK(fclose(f) == 0);
    f = fopen(p, "r");
    char buf[64];
    CHECK(f && fgets(buf, sizeof buf, f) && str_is(buf, "line one\n"));
    CHECK(fgetc(f) == 'l' && ungetc('L', f) == 'L' && fgetc(f) == 'L');
    CHECK(fgets(buf, 5, f) && str_is(buf, "ine "));
    long pos = ftell(f);
    CHECK(pos == 14);
    char *line = NULL;
    size_t cap = 0;
    CHECK(getline(&line, &cap, f) == 2 && str_is(line, "2\n"));
    CHECK(getline(&line, &cap, f) == 6 && str_is(line, "third\n"));
    CHECK(getline(&line, &cap, f) == -1 && feof(f));
    free(line);
    CHECK(fseek(f, 5, SEEK_SET) == 0 && fread(buf, 1, 3, f) == 3 && memcmp(buf, "one", 3) == 0);
    CHECK(fseek(f, -6, SEEK_END) == 0 && fgets(buf, sizeof buf, f) && str_is(buf, "third\n"));
    rewind(f);
    CHECK(fread(buf, 1, 1000, f) == 22 && feof(f) && !ferror(f));
    /* Writing to a stream opened for reading fails and marks the error. */
    CHECK(fputc('x', f) == EOF && ferror(f));
    clearerr(f);
    CHECK(!ferror(f) && !feof(f));
    CHECK(fclose(f) == 0);
    f = fopen(p, "a+");
    CHECK(f && fputs("more\n", f) >= 0 && fseek(f, 0, SEEK_SET) == 0 && fgets(buf, sizeof buf, f) && str_is(buf, "line one\n"));
    fclose(f);
    struct stat st;
    CHECK(stat(p, &st) == 0 && S_ISREG(st.st_mode) && st.st_size == 27);
    CHECK(REFUSED(fopen(p, "wx"), NULL, EEXIST));
    CHECK(rename(p, "/tmp/ctest2.txt") == 0 && REFUSED(fopen(p, "r"), NULL, ENOENT));
    CHECK(remove("/tmp/ctest2.txt") == 0 && REFUSED(remove("/tmp/ctest2.txt"), -1, ENOENT));
    /* Bad modes and names. */
    CHECK(REFUSED(fopen(p, "z"), NULL, EINVAL) && REFUSED(fopen(p, ""), NULL, EINVAL) && REFUSED(fopen(p, "rw+q"), NULL, EINVAL));
    CHECK(REFUSED(fopen("", "r"), NULL, ENOENT) && REFUSED(fopen("/no/such/dir/x", "w"), NULL, ENOENT));
    CHECK(REFUSED(fopen("/tmp/ctest-missing", "r"), NULL, ENOENT));
    CHECK(REFUSED(fclose(NULL), EOF, EBADF) && REFUSED(fgetc(NULL), EOF, EBADF) && REFUSED(fflush((FILE *)buf), EOF, EBADF));
    FILE *t = tmpfile();
    CHECK(t && fputs("temp", t) >= 0 && fseek(t, 0, SEEK_SET) == 0 && fgets(buf, sizeof buf, t) && str_is(buf, "temp"));
    fclose(t);
    CHECK(fflush(NULL) == 0);
}

static void posix_files(void) {
    const char *p = "/tmp/ctest.bin";
    char buf[32];
    int fd = open(p, O_WRONLY | O_CREAT | O_TRUNC, 0640);
    CHECK(fd >= 0 && write(fd, "0123456789", 10) == 10);
    CHECK(lseek(fd, 0, SEEK_CUR) == 10 && close(fd) == 0);
    CHECK(REFUSED(open(p, O_WRONLY | O_CREAT | O_EXCL, 0600), -1, EEXIST));
    fd = open(p, O_RDWR);
    CHECK(fd >= 0 && pread(fd, buf, 3, 4) == 3 && memcmp(buf, "456", 3) == 0 && lseek(fd, 0, SEEK_CUR) == 0);
    CHECK(read(fd, buf, sizeof buf) == 10 && read(fd, buf, sizeof buf) == 0);
    CHECK(ftruncate(fd, 4) == 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 4 && S_ISREG(st.st_mode));
    int fd2 = dup(fd);
    CHECK(fd2 >= 0 && fd2 != fd && lseek(fd2, 0, SEEK_END) == 4 && close(fd2) == 0);
    CHECK((fcntl(fd, F_GETFL) & O_ACCMODE) == O_RDWR);
    CHECK(close(fd) == 0);
    /* Descriptors that are not open, bad arguments. */
    CHECK(REFUSED(read(fd, buf, 1), -1, EBADF) && REFUSED(write(-1, "x", 1), -1, EBADF) && REFUSED(close(-1), -1, EBADF));
    CHECK(REFUSED(close(9999), -1, EBADF) && REFUSED(lseek(9999, 0, SEEK_SET), -1, EBADF));
    CHECK(REFUSED(open(p, O_RDONLY | 0x40000000), -1, EINVAL) && REFUSED(open(p, 3), -1, EINVAL));
    CHECK(REFUSED(open(NULL, O_RDONLY), -1, EFAULT) && REFUSED(open("", O_RDONLY), -1, ENOENT));
    fd = open(p, O_RDONLY);
    CHECK(REFUSED(lseek(fd, 0, 7), -1, EINVAL) && REFUSED(lseek(fd, -100, SEEK_SET), -1, EINVAL));
    CHECK(REFUSED(lseek(fd, LLONG_MAX, SEEK_END), -1, EINVAL) && REFUSED(lseek(fd, LLONG_MIN, SEEK_CUR), -1, EINVAL));
    CHECK(REFUSED(write(fd, "x", 1), -1, EBADF) && REFUSED(ftruncate(fd, -1), -1, EINVAL));
    CHECK(REFUSED(fcntl(fd, 12345), -1, EINVAL) && REFUSED(dup2(fd, -1), -1, EBADF));
    close(fd);
    int pfd[2];
    CHECK(pipe(pfd) == 0 && write(pfd[1], "ping", 4) == 4 && read(pfd[0], buf, 4) == 4 && memcmp(buf, "ping", 4) == 0);
    CHECK(close(pfd[1]) == 0 && read(pfd[0], buf, 4) == 0 && close(pfd[0]) == 0);
    struct stat sp;
    CHECK(pipe(pfd) == 0 && fstat(pfd[0], &sp) == 0 && S_ISFIFO(sp.st_mode));
    close(pfd[0]);
    close(pfd[1]);
    /* Directories. */
    CHECK(mkdir("/tmp/ctestdir", 0755) == 0 && REFUSED(mkdir("/tmp/ctestdir", 0755), -1, EEXIST));
    CHECK(stat("/tmp/ctestdir", &st) == 0 && S_ISDIR(st.st_mode));
    CHECK(REFUSED(rmdir(p), -1, ENOTDIR) && REFUSED(unlink("/tmp/ctestdir"), -1, EISDIR));
    CHECK(symlink(p, "/tmp/ctestdir/link") == 0);
    ssize_t k = readlink("/tmp/ctestdir/link", buf, sizeof buf);
    CHECK(k == (ssize_t)strlen(p) && memcmp(buf, p, k) == 0);
    CHECK(lstat("/tmp/ctestdir/link", &st) == 0 && S_ISLNK(st.st_mode) && stat("/tmp/ctestdir/link", &st) == 0 && S_ISREG(st.st_mode));
    char rp[PATH_MAX];
    CHECK(realpath("/tmp/ctestdir/../ctestdir/link", rp) && str_is(rp, p));
    CHECK(REFUSED(realpath("/tmp/no-such", rp), NULL, ENOENT));
    DIR *d = opendir("/tmp/ctestdir");
    struct dirent *e;
    int seen = 0;
    while (d && (e = readdir(d))) seen += str_is(e->d_name, "link");
    CHECK(d && seen == 1 && closedir(d) == 0);
    CHECK(REFUSED(opendir("/tmp/no-such-dir"), NULL, ENOENT) && REFUSED(opendir(p), NULL, ENOTDIR));
    CHECK(REFUSED(rmdir("/tmp/ctestdir"), -1, ENOTEMPTY));
    CHECK(unlink("/tmp/ctestdir/link") == 0 && rmdir("/tmp/ctestdir") == 0 && unlink(p) == 0);
    /* Working directory. */
    char cwd[PATH_MAX];
    CHECK(chdir("/tmp") == 0 && getcwd(cwd, sizeof cwd) && str_is(cwd, "/tmp"));
    CHECK(REFUSED(getcwd(cwd, 2), NULL, ERANGE) && REFUSED(getcwd(cwd, 0), NULL, EINVAL));
    char *dyn = getcwd(NULL, 0);
    CHECK(str_is(dyn, "/tmp"));
    free(dyn);
    CHECK(REFUSED(chdir("/no/such"), -1, ENOENT) && REFUSED(chdir(""), -1, ENOENT));
    CHECK(access("/tmp", R_OK | W_OK | X_OK) == 0 && REFUSED(access("/no/such", F_OK), -1, ENOENT));
    CHECK(REFUSED(access("/tmp", 99), -1, EINVAL));
    char tmpl[] = "/tmp/ctestXXXXXX";
    int t = mkstemp(tmpl);
    CHECK(t >= 0 && strncmp(tmpl, "/tmp/ctest", 10) == 0 && strcmp(tmpl + 10, "XXXXXX") != 0);
    close(t);
    unlink(tmpl);
    char bad[] = "/tmp/ctestXXXX";
    CHECK(REFUSED(mkstemp(bad), -1, EINVAL));
}

static void times(void) {
    time_t zero = 0;
    struct tm m;
    CHECK(gmtime_r(&zero, &m) && m.tm_year == 70 && m.tm_mon == 0 && m.tm_mday == 1 && m.tm_wday == 4 && m.tm_yday == 0);
    time_t leap = 951782400; /* 2000-02-29 00:00:00 UTC */
    CHECK(gmtime_r(&leap, &m) && m.tm_year == 100 && m.tm_mon == 1 && m.tm_mday == 29 && m.tm_wday == 2);
    time_t before = -86400;
    CHECK(gmtime_r(&before, &m) && m.tm_year == 69 && m.tm_mon == 11 && m.tm_mday == 31);
    struct tm in = {0};
    in.tm_year = 124;
    in.tm_mon = 13; /* February of the next year */
    in.tm_mday = 1;
    CHECK(timegm(&in) == 1738368000 && in.tm_year == 125 && in.tm_mon == 1);
    char b[64];
    CHECK(gmtime_r(&leap, &m) && strftime(b, sizeof b, "%Y-%m-%d %H:%M:%S %a %b %j %%", &m) > 0);
    CHECK(str_is(b, "2000-02-29 00:00:00 Tue Feb 060 %"));
    CHECK(strftime(b, sizeof b, "%F %T %G-W%V-%u", &m) && str_is(b, "2000-02-29 00:00:00 2000-W09-2"));
    CHECK(strftime(b, 5, "%Y-%m-%d", &m) == 0);
    CHECK(str_is(asctime(&m), "Tue Feb 29 00:00:00 2000\n"));
    time_t now = time(NULL);
    CHECK(now > 1600000000);
    struct tm lt;
    CHECK(localtime_r(&now, &lt) && mktime(&lt) == now);
    struct timespec a, c;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &a) == 0);
    struct timespec nap = {0, 20 * 1000 * 1000};
    CHECK(nanosleep(&nap, NULL) == 0);
    CHECK(clock_gettime(CLOCK_MONOTONIC, &c) == 0 && (c.tv_sec - a.tv_sec) * 1000000000L + (c.tv_nsec - a.tv_nsec) >= 19000000L);
    struct timespec bad = {0, 1000000000L}, neg = {-1, 0};
    CHECK(REFUSED(nanosleep(&bad, NULL), -1, EINVAL) && REFUSED(nanosleep(&neg, NULL), -1, EINVAL));
    CHECK(REFUSED(clock_gettime(99, &a), -1, EINVAL));
    struct timeval tv;
    CHECK(gettimeofday(&tv, NULL) == 0 && tv.tv_sec >= now - 5);
    CHECK(clock() >= 0 && difftime(10, 4) == 6.0);
}

static void mathematics(void) {
    CHECK(sqrt(2.0) == M_SQRT2 && near(exp(1.0), M_E) && near(log(M_E), 1.0) && near(pow(2.0, 0.5), M_SQRT2));
    CHECK(near(sin(M_PI / 6), 0.5) && near(cos(M_PI / 3), 0.5) && near(tan(M_PI / 4), 1.0));
    CHECK(near(atan2(1.0, 1.0), M_PI_4) && near(asin(1.0), M_PI_2) && acos(1.0) == 0.0);
    CHECK(log10(1000.0) == 3.0 && log2(8.0) == 3.0 && pow(2.0, 10.0) == 1024.0 && cbrt(27.0) == 3.0);
    CHECK(floor(-2.5) == -3.0 && ceil(-2.5) == -2.0 && round(2.5) == 3.0 && trunc(-2.7) == -2.0 && rint(2.5) == 2.0);
    CHECK(fmod(7.5, 2.0) == 1.5 && fabs(-3.0) == 3.0 && hypot(3.0, 4.0) == 5.0);
    int e;
    CHECK(frexp(8.0, &e) == 0.5 && e == 4 && ldexp(0.5, 4) == 8.0);
    double ip;
    CHECK(modf(3.25, &ip) == 0.25 && ip == 3.0);
    CHECK(near(tgamma(5.0), 24.0) && near(lgamma(10.0), log(362880.0)) && near(erf(0.0) + erfc(0.0), 1.0));
    CHECK(near(sinh(1.0), (M_E - 1 / M_E) / 2) && near(tanh(0.5), (exp(1.0) - 1) / (exp(1.0) + 1)));
    CHECK(sqrtf(4.0f) == 2.0f && powf(2.0f, 3.0f) == 8.0f && fabsf(-1.5f) == 1.5f);
    CHECK(fpclassify(0.0) == FP_ZERO && fpclassify(1.0) == FP_NORMAL && isnan(NAN) && isinf(INFINITY) && signbit(-0.0));
    /* Domain errors give NaN and EDOM; poles and overflow give HUGE_VAL and
     * ERANGE. The arguments are read at run time (v): the compiler folds
     * calls with constant arguments, errno and all. */
    errno = 0;
    CHECK(isnan(sqrt(v(-1.0))) && errno == EDOM);
    errno = 0;
    CHECK(isnan(log(v(-1.0))) && errno == EDOM);
    errno = 0;
    CHECK(isnan(acos(v(2.0))) && errno == EDOM);
    errno = 0;
    CHECK(isnan(fmod(v(1.0), v(0.0))) && errno == EDOM);
    errno = 0;
    CHECK(isnan(pow(v(-2.0), v(0.5))) && errno == EDOM);
    errno = 0;
    CHECK(isnan(sin(v(INFINITY))) && errno == EDOM);
    CHECK(REFUSED(log(v(0.0)), -HUGE_VAL, ERANGE) && REFUSED(exp(v(1000.0)), HUGE_VAL, ERANGE));
    CHECK(REFUSED(pow(v(0.0), v(-1.0)), HUGE_VAL, ERANGE) && REFUSED(pow(v(10.0), v(400.0)), HUGE_VAL, ERANGE));
    CHECK(REFUSED(exp(v(-1000.0)), 0.0, ERANGE) && REFUSED(expf((float)v(100.0)), HUGE_VALF, ERANGE));
    CHECK(REFUSED(atanh(v(1.0)), HUGE_VAL, ERANGE) && REFUSED(tgamma(v(0.0)), HUGE_VAL, ERANGE));
    errno = 0;
    CHECK(isnan(tgamma(v(-2.0))) && errno == EDOM);
    /* No error for NaN in, NaN out. */
    errno = 0;
    CHECK(isnan(sqrt(v(NAN))) && errno == 0);
    long double x = 2.0L;
    CHECK(sqrtl(x * x) == 2.0L);
}

static jmp_buf jb;
static int depth;
static void jump_from_deep(int n) {
    if (n == 0) longjmp(jb, 42);
    depth++;
    jump_from_deep(n - 1);
}

static volatile sig_atomic_t got;
static void on_usr1(int s) { got = s; }

static void control(void) {
    volatile int count = 0;
    int r = setjmp(jb);
    if (r == 0) {
        count++;
        jump_from_deep(10);
    }
    CHECK(r == 42 && count == 1 && depth == 10);
    r = setjmp(jb);
    if (r == 0) longjmp(jb, 0);
    CHECK(r == 1);
    sigjmp_buf sj;
    sigset_t mask, old;
    sigemptyset(&mask);
    sigaddset(&mask, SIGUSR2);
    if (sigsetjmp(sj, 1) == 0) {
        sigprocmask(SIG_BLOCK, &mask, &old);
        siglongjmp(sj, 1);
    }
    sigset_t now;
    CHECK(sigprocmask(SIG_BLOCK, NULL, &now) == 0 && !sigismember(&now, SIGUSR2));
    /* Signals. */
    CHECK(signal(SIGUSR1, on_usr1) != SIG_ERR && raise(SIGUSR1) == 0 && got == SIGUSR1);
    got = 0;
    sigemptyset(&mask);
    sigaddset(&mask, SIGUSR1);
    CHECK(sigprocmask(SIG_BLOCK, &mask, &old) == 0 && raise(SIGUSR1) == 0 && got == 0);
    CHECK(sigprocmask(SIG_SETMASK, &old, NULL) == 0 && got == SIGUSR1);
    struct sigaction sa = {0}, prev;
    sa.sa_handler = SIG_IGN;
    CHECK(sigaction(SIGUSR1, &sa, &prev) == 0 && prev.sa_handler == on_usr1 && raise(SIGUSR1) == 0);
    signal(SIGUSR1, SIG_DFL);
    CHECK(signal(0, on_usr1) == SIG_ERR && errno == EINVAL && signal(99, on_usr1) == SIG_ERR);
    CHECK(REFUSED((long)signal(SIGKILL, on_usr1), (long)SIG_ERR, EINVAL));
    CHECK(REFUSED(sigaddset(&mask, 0), -1, EINVAL) && REFUSED(sigprocmask(9, &mask, NULL), -1, EINVAL));
    CHECK(REFUSED(kill(999999, SIGTERM), -1, ESRCH) && REFUSED(kill(getpid(), 77), -1, EINVAL) && kill(getpid(), 0) == 0);
}

static void environment(void) {
    CHECK(str_is(getenv("HOME"), "/home") && getenv("NO_SUCH_VAR") == NULL);
    CHECK(setenv("CTEST", "one", 1) == 0 && str_is(getenv("CTEST"), "one"));
    CHECK(setenv("CTEST", "two", 0) == 0 && str_is(getenv("CTEST"), "one"));
    CHECK(unsetenv("CTEST") == 0 && getenv("CTEST") == NULL);
    char pe[] = "CTEST2=x";
    CHECK(putenv(pe) == 0 && str_is(getenv("CTEST2"), "x"));
    int found = 0;
    for (char **e = environ; *e; e++) found |= strncmp(*e, "CTEST2=", 7) == 0;
    CHECK(found);
    CHECK(REFUSED(setenv("A=B", "x", 1), -1, EINVAL) && REFUSED(setenv("", "x", 1), -1, EINVAL) && REFUSED(unsetenv(NULL), -1, EINVAL));
    CHECK(str_is(setlocale(LC_ALL, ""), "C") && str_is(setlocale(LC_NUMERIC, "C"), "C") && setlocale(LC_ALL, "th_TH") == NULL);
    CHECK(str_is(localeconv()->decimal_point, "."));
    char *argv[] = {"prog", "-a", "-b", "val", "-cxyz", "-q", "rest", NULL};
    int argc = 7, c, seen_a = 0;
    const char *b = NULL, *cx = NULL;
    int unknown = 0;
    opterr = 0;
    optind = 1;
    while ((c = getopt(argc, argv, "ab:c:")) != -1) {
        if (c == 'a') seen_a = 1;
        else if (c == 'b') b = optarg;
        else if (c == 'c') cx = optarg;
        else if (c == '?') unknown = optopt;
    }
    CHECK(seen_a && str_is(b, "val") && str_is(cx, "xyz") && unknown == 'q' && optind == 6 && str_is(argv[optind], "rest"));
    char *argv2[] = {"prog", "-b", NULL};
    optind = 1;
    CHECK(getopt(2, argv2, ":b:") == ':' && optopt == 'b');
    struct utsname u;
    CHECK(uname(&u) == 0 && str_is(u.sysname, "Ochre"));
    CHECK(sysconf(_SC_PAGESIZE) == 4096 && sysconf(_SC_NPROCESSORS_ONLN) >= 1 && REFUSED(sysconf(-5), -1, EINVAL));
    CHECK(getuid() == geteuid() && getpid() > 0 && getppid() > 0);
}

static int run(char *mode, char *arg, int *status) {
    pid_t pid;
    char *argv[] = {"ctest", mode, arg, NULL};
    int r = posix_spawn(&pid, self, NULL, NULL, argv, environ);
    if (r != 0) return r;
    return waitpid(pid, status, 0) == pid ? 0 : errno;
}

static void processes(void) {
    int st = -1;
    CHECK(run("child", "7", &st) == 0 && WIFEXITED(st) && WEXITSTATUS(st) == 7);
    CHECK(run("child", "300", &st) == 0 && WIFEXITED(st) && WEXITSTATUS(st) == 300 % 256);
    CHECK(run("crash", NULL, &st) == 0 && WIFSIGNALED(st) && WTERMSIG(st) == SIGSEGV);
    CHECK(run("abort", NULL, &st) == 0 && WIFSIGNALED(st) && WTERMSIG(st) == SIGABRT);
    CHECK(run("assert", NULL, &st) == 0 && WIFSIGNALED(st) && WTERMSIG(st) == SIGABRT);
    /* A child's standard output through a pipe. */
    int p[2];
    CHECK(pipe(p) == 0);
    posix_spawn_file_actions_t fa;
    posix_spawn_file_actions_init(&fa);
    CHECK(posix_spawn_file_actions_adddup2(&fa, p[1], 1) == 0);
    CHECK(posix_spawn_file_actions_adddup2(&fa, p[1], 7) == EINVAL && posix_spawn_file_actions_adddup2(&fa, -1, 1) == EBADF);
    pid_t pid;
    char *argv[] = {"ctest", "echo", NULL};
    CHECK(posix_spawn(&pid, self, &fa, NULL, argv, NULL) == 0);
    close(p[1]);
    char buf[64] = "";
    ssize_t n, got = 0;
    while ((n = read(p[0], buf + got, sizeof buf - 1 - got)) > 0) got += n;
    buf[got] = 0;
    close(p[0]);
    CHECK(str_is(buf, "hello from the child\n") && waitpid(pid, &st, 0) == pid && WEXITSTATUS(st) == 0);
    posix_spawn_file_actions_destroy(&fa);
    /* wait for any child; WNOHANG. */
    char *argv2[] = {"ctest", "child", "3", NULL};
    CHECK(posix_spawn(&pid, self, NULL, NULL, argv2, NULL) == 0);
    CHECK(wait(&st) == pid && WEXITSTATUS(st) == 3);
    CHECK(REFUSED(wait(&st), -1, ECHILD) && REFUSED(waitpid(999999, &st, 0), -1, ECHILD));
    CHECK(REFUSED(waitpid(-5, &st, 0), -1, ECHILD) && REFUSED(waitpid(1, &st, 77), -1, EINVAL));
    /* Programs that do not exist; what Ochre does not have. */
    CHECK(posix_spawn(&pid, "/sys/apps/no-such-program", NULL, NULL, argv, NULL) == ENOENT);
    CHECK(posix_spawnp(&pid, "", NULL, NULL, argv, NULL) == ENOENT);
    CHECK(REFUSED(fork(), -1, ENOSYS) && REFUSED(execv(self, argv), -1, ENOSYS));
    CHECK(system(NULL) == 0 && REFUSED(system("ls"), -1, ENOSYS));
}

static int child(int argc, char **argv) {
    const char *m = argv[1];
    if (str_is(m, "child")) return argc > 2 ? atoi(argv[2]) : 0;
    if (str_is(m, "echo")) {
        printf("hello from the child\n");
        return 0;
    }
    if (str_is(m, "crash")) {
        ochre_expect_crash();
        volatile int *p = NULL;
        *p = 1;
        return 0;
    }
    if (str_is(m, "abort")) abort();
    if (str_is(m, "tty")) {
        openlog("ctest", LOG_PID, LOG_USER);
        printf("Type a word: ");
        char line[64] = "";
        char *got = fgets(line, sizeof line, stdin);
        line[strcspn(line, "\n")] = 0;
        printf("You typed '%s'\n", line);
        syslog(LOG_INFO, "tty: stdin %s, stdout %s, read '%s'", isatty(0) ? "terminal" : "not a terminal",
               isatty(1) ? "terminal" : "not a terminal", got ? line : "(nothing)");
        errno = ENOENT;
        syslog(LOG_ERR, "tty: %%m gives '%m'");
        setlogmask(LOG_UPTO(LOG_ERR));
        syslog(LOG_DEBUG, "tty: this is filtered out");
        closelog();
        return 0;
    }
    if (str_is(m, "assert")) {
        assert(argc == 99);
        return 0;
    }
    return 100;
}

int main(int argc, char **argv) {
    /* The full path, so children can be started from any directory. */
    self = "/sys/apps/ctest";
    if (argc > 1) return child(argc, argv);
    CHECK(argc == 1 && str_is(argv[0], "ctest") && argv[1] == NULL);
    static const struct { const char *name; void (*run)(void); } parts[] = {
        {"strings", strings}, {"conversions", conversions}, {"memory", memory}, {"formatting", formatting},
        {"scanning", scanning}, {"files", files}, {"posix files", posix_files}, {"time", times},
        {"mathematics", mathematics}, {"control", control}, {"environment", environment}, {"processes", processes},
    };
    for (size_t i = 0; i < sizeof parts / sizeof parts[0]; i++) {
        int before = fails;
        parts[i].run();
        printf("ctest: %-12s %s\n", parts[i].name, fails == before ? "ok" : "FAILED");
    }
    printf("ctest: %s (%d checks, %d failed)\n", fails ? "FAILED" : "PASS", checks, fails);
    return fails ? 1 : 0;
}
