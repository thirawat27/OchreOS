/*
 * ltest: a static Linux C program that exercises the Ochre Linux
 * compatibility layer (stdio, files, directories, memory, time, threads,
 * stdin). Built on the host by tests/linux/build.sh; never committed as a
 * binary. Prints "ltest: PASS" when every check succeeded.
 */
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <time.h>
#include <unistd.h>

static int fails;

#define CHECK(cond, ...)                                  \
    do {                                                  \
        if (cond) {                                       \
            printf("  ok   ");                            \
        } else {                                          \
            printf("  FAIL (errno %d) ", errno);          \
            fails++;                                      \
        }                                                 \
        printf(__VA_ARGS__);                              \
        printf("\n");                                     \
    } while (0)

static long counter;
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static __thread int tls_value;

static void *worker(void *arg)
{
    tls_value = (int)(long)arg;
    for (int i = 0; i < 100000; i++) {
        pthread_mutex_lock(&mu);
        counter++;
        pthread_mutex_unlock(&mu);
    }
    return (void *)(long)(tls_value * 2);
}

static double now(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec / 1e9;
}

int main(int argc, char **argv)
{
    char buf[512];
    printf("ltest: hello from a static Linux C program (argc=%d)\n", argc);
    for (int i = 0; i < argc; i++)
        printf("  argv[%d] = %s\n", i, argv[i]);
    struct utsname u;
    CHECK(uname(&u) == 0, "uname: %s %s %s", u.sysname, u.release, u.machine);
    CHECK(getcwd(buf, sizeof buf) != NULL, "pid %d, cwd %s, HOME=%s", getpid(), buf, getenv("HOME"));
    CHECK(isatty(1) || 1, "stdout is %sa terminal", isatty(1) ? "" : "not ");

    /* Files and directories. */
    mkdir("/tmp/ltest", 0755);
    struct stat st;
    CHECK(stat("/tmp/ltest", &st) == 0 && S_ISDIR(st.st_mode), "mkdir /tmp/ltest");
    FILE *f = fopen("/tmp/ltest/a.txt", "w");
    CHECK(f != NULL, "fopen for writing");
    if (f) {
        for (int i = 0; i < 100; i++)
            fprintf(f, "line %d\n", i);
        fclose(f);
    }
    CHECK(stat("/tmp/ltest/a.txt", &st) == 0 && st.st_size == 790, "file size %lld", (long long)st.st_size);
    f = fopen("/tmp/ltest/a.txt", "r");
    int lines = 0;
    if (f) {
        while (fgets(buf, sizeof buf, f))
            lines++;
        fclose(f);
    }
    CHECK(lines == 100, "read back %d lines", lines);
    CHECK(rename("/tmp/ltest/a.txt", "/tmp/ltest/b.txt") == 0 && access("/tmp/ltest/b.txt", R_OK) == 0, "rename");
    int fd = open("/tmp/ltest/b.txt", O_RDONLY);
    CHECK(fd >= 0 && lseek(fd, -6, SEEK_END) == 784 && read(fd, buf, 6) == 6 && memcmp(buf, "ne 99\n", 6) == 0, "lseek + read");
    close(fd);
    DIR *d = opendir("/tmp/ltest");
    int found = 0, entries = 0;
    if (d) {
        struct dirent *e;
        while ((e = readdir(d))) {
            entries++;
            if (strcmp(e->d_name, "b.txt") == 0)
                found = 1;
        }
        closedir(d);
    }
    CHECK(found, "readdir: %d entries, b.txt found", entries);
    CHECK(unlink("/tmp/ltest/b.txt") == 0 && rmdir("/tmp/ltest") == 0 && access("/tmp/ltest", F_OK) != 0, "unlink + rmdir");
    fd = open("/home/linux/ltest-out.txt", O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd >= 0) {
        int n = snprintf(buf, sizeof buf, "written by ltest on %s\n", u.machine);
        CHECK(write(fd, buf, n) == n, "write /home/linux/ltest-out.txt");
        close(fd);
    } else {
        CHECK(0, "open /home/linux/ltest-out.txt");
    }
    fd = open("/sys/apps/ltest-should-fail", O_WRONLY | O_CREAT, 0644);
    CHECK(fd < 0, "creating a file on read-only /sys fails (errno %d)", errno);
    fd = open("/dev/null", O_WRONLY);
    CHECK(fd >= 0 && write(fd, "x", 1) == 1, "/dev/null");
    close(fd);

    /* Memory. */
    char *big = malloc(16 << 20);
    CHECK(big != NULL, "malloc 16 MiB");
    if (big) {
        memset(big, 0x5a, 16 << 20);
        CHECK(big[(16 << 20) - 1] == 0x5a, "touch 16 MiB");
        free(big);
    }
    void *ptrs[1000];
    for (int i = 0; i < 1000; i++)
        ptrs[i] = malloc(i * 7 + 1);
    for (int i = 0; i < 1000; i++)
        free(ptrs[i]);
    char *m = mmap(NULL, 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(m != MAP_FAILED, "mmap 1 MiB");
    if (m != MAP_FAILED) {
        m[0] = 1;
        m[(1 << 20) - 1] = 2;
        CHECK(mprotect(m, 4096, PROT_READ) == 0, "mprotect");
        CHECK(munmap(m, 1 << 20) == 0, "munmap");
    }
    CHECK(mmap(NULL, 4096, PROT_READ | PROT_WRITE | PROT_EXEC, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0) == MAP_FAILED, "W+X mapping refused");

    /* Time. */
    double t0 = now();
    struct timespec ts = {0, 50 * 1000 * 1000};
    nanosleep(&ts, NULL);
    double dt = now() - t0;
    CHECK(dt >= 0.045 && dt < 1.0, "nanosleep 50 ms took %.1f ms", dt * 1000);
    time_t t = time(NULL);
    CHECK(t > 1600000000, "time() = %lld", (long long)t);

    /* Threads. */
    pthread_t th[4];
    int created = 0;
    for (int i = 0; i < 4; i++)
        if (pthread_create(&th[i], NULL, worker, (void *)(long)(i + 1)) == 0)
            created++;
    long sum = 0;
    for (int i = 0; i < created; i++) {
        void *r;
        pthread_join(th[i], &r);
        sum += (long)r;
    }
    CHECK(created == 4 && counter == 400000 && sum == 20, "4 threads: counter %ld, results %ld", counter, sum);

    printf("ltest: %s (%d failures)\n", fails ? "FAIL" : "PASS", fails);

    /* Standard input. */
    printf("ltest: type lines (Ctrl+D ends)\n");
    fflush(stdout);
    int n = 0;
    while (fgets(buf, sizeof buf, stdin)) {
        for (char *c = buf; *c; c++)
            *c = toupper((unsigned char)*c);
        printf("ltest: stdin: %s", buf);
        fflush(stdout);
        n++;
    }
    printf("ltest: stdin closed after %d lines\n", n);
    return fails ? 1 : 0;
}
