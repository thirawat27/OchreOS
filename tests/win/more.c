/* more.c: formatting, scanning, threads, synchronisation, memory, time and
 * console colours. Prints "ALL OK" at the end when every check passed. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>
#include <process.h>
#include <windows.h>

static int failures;

static void check(int ok, const char *what)
{
    printf("%-34s %s\n", what, ok ? "ok" : "FAILED");
    if (!ok)
        failures++;
}

static CRITICAL_SECTION cs;
static volatile long counter;
static DWORD tls_slot;
static __thread int per_thread = 5;

static DWORD WINAPI worker(LPVOID arg)
{
    int n = (int)(INT_PTR)arg;
    TlsSetValue(tls_slot, (LPVOID)(INT_PTR)(n * 10));
    per_thread = n;
    for (int i = 0; i < 1000; i++) {
        EnterCriticalSection(&cs);
        counter++;
        LeaveCriticalSection(&cs);
    }
    return (DWORD)(INT_PTR)TlsGetValue(tls_slot) + per_thread;
}

static unsigned __stdcall crt_worker(void *arg)
{
    SetEvent((HANDLE)arg);
    return 42;
}

int main(void)
{
    char buf[128];

    snprintf(buf, sizeof buf, "%e|%g|%.3f|%10.2e|%G", 12345.678, 0.0001, -2.5, 6.02e23, 1e-10);
    check(strcmp(buf, "1.234568e+04|0.0001|-2.500|  6.02e+23|1E-10") == 0, "printf floats");
    printf("  %s\n", buf);
    snprintf(buf, sizeof buf, "[%-5d|%05d|%+d|%x|%#o|%c|%.2s|%5s|%lld]", 42, -42, 7, 255, 8, 'Z', "abc", "r", -9000000000LL);
    check(strcmp(buf, "[42   |-0042|+7|ff|010|Z|ab|    r|-9000000000]") == 0, "printf integers");
    printf("  %s\n", buf);

    int a = 0, b = 0;
    double d = 0;
    char word[16];
    int n = sscanf("17 0x1f 2.5e3 hello", "%d %i %lf %15s", &a, &b, &d, word);
    check(n == 4 && a == 17 && b == 31 && d == 2500.0 && strcmp(word, "hello") == 0, "sscanf");
    check(strtod("  -1.5e2xyz", NULL) == -150.0 && strtol("-123abc", NULL, 10) == -123 && atoi("  56") == 56, "strtod / strtol / atoi");
    check(fabs(sqrt(2.0) - 1.41421356) < 1e-6 && fabs(sin(M_PI / 2) - 1.0) < 1e-12 && pow(2, 10) == 1024.0, "math");

    InitializeCriticalSection(&cs);
    tls_slot = TlsAlloc();
    TlsSetValue(tls_slot, (LPVOID)7);
    HANDLE th[4];
    for (int i = 0; i < 4; i++)
        th[i] = CreateThread(NULL, 0, worker, (LPVOID)(INT_PTR)(i + 1), 0, NULL);
    WaitForMultipleObjects(4, th, TRUE, INFINITE);
    DWORD sum = 0;
    for (int i = 0; i < 4; i++) {
        DWORD code = 0;
        GetExitCodeThread(th[i], &code);
        sum += code;
        CloseHandle(th[i]);
    }
    check(counter == 4000, "threads + critical section");
    check(sum == (10 + 20 + 30 + 40) + (1 + 2 + 3 + 4), "TlsGetValue / __thread per thread");
    check((INT_PTR)TlsGetValue(tls_slot) == 7, "TLS slot of main thread kept");

    HANDLE ev = CreateEventA(NULL, TRUE, FALSE, NULL);
    HANDLE t2 = (HANDLE)_beginthreadex(NULL, 0, crt_worker, ev, 0, NULL);
    DWORD w = WaitForSingleObject(ev, 5000);
    DWORD code = 0;
    WaitForSingleObject(t2, 5000);
    GetExitCodeThread(t2, &code);
    check(w == WAIT_OBJECT_0 && code == 42, "_beginthreadex + event");
    check(WaitForSingleObject(CreateEventA(NULL, FALSE, FALSE, NULL), 50) == WAIT_TIMEOUT, "wait timeout");

    char *v = VirtualAlloc(NULL, 1 << 20, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    memset(v, 0xab, 1 << 20);
    check(v && v[12345] == (char)0xab && VirtualFree(v, 0, MEM_RELEASE), "VirtualAlloc / VirtualFree");
    HANDLE heap = HeapCreate(0, 0, 0);
    int *p = HeapAlloc(heap, HEAP_ZERO_MEMORY, 400);
    p = HeapReAlloc(heap, 0, p, 8000);
    check(p && p[50] == 0 && HeapSize(heap, 0, p) == 8000 && HeapFree(heap, 0, p), "HeapAlloc / HeapReAlloc");

    time_t now = time(NULL);
    struct tm *tm = localtime(&now);
    strftime(buf, sizeof buf, "%Y-%m-%d %H:%M:%S", tm);
    check(tm->tm_year >= 124, "time / localtime / strftime");
    printf("  now: %s\n", buf);

    check(getenv("USERPROFILE") != NULL, "getenv");
    char cwd[MAX_PATH];
    GetCurrentDirectoryA(sizeof cwd, cwd);
    printf("  cwd: %s, temp: %s\n", cwd, getenv("TEMP"));

    HANDLE out = GetStdHandle(STD_OUTPUT_HANDLE);
    SetConsoleTextAttribute(out, FOREGROUND_RED | FOREGROUND_INTENSITY);
    printf("red ");
    SetConsoleTextAttribute(out, FOREGROUND_GREEN | FOREGROUND_INTENSITY);
    printf("green ");
    SetConsoleTextAttribute(out, FOREGROUND_BLUE | FOREGROUND_GREEN | FOREGROUND_INTENSITY | BACKGROUND_BLUE);
    printf("cyan on blue");
    SetConsoleTextAttribute(out, FOREGROUND_RED | FOREGROUND_GREEN | FOREGROUND_BLUE);
    printf("\n");

    /* An import winrun does not implement: logged, returns 0. */
    FILETIME idle, kern, user;
    BOOL r = GetSystemTimes(&idle, &kern, &user);
    check(!r, "unimplemented import returns 0");

    printf(failures ? "%d FAILED\n" : "ALL OK\n", failures);
    return failures;
}
