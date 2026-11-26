/* files.c: command line, malloc, qsort and file I/O through the C runtime and kernel32. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static int cmp(const void *a, const void *b)
{
    return *(const int *)a - *(const int *)b;
}

int main(int argc, char **argv)
{
    printf("command line: %s\n", GetCommandLineA());
    for (int i = 0; i < argc; i++)
        printf("argv[%d] = %s\n", i, argv[i]);

    int n = 20;
    int *v = malloc(n * sizeof(int));
    for (int i = 0; i < n; i++)
        v[i] = (i * 7919) % 101;
    qsort(v, n, sizeof(int), cmp);
    printf("sorted:");
    for (int i = 0; i < n; i++)
        printf(" %d", v[i]);
    printf("\n");
    v = realloc(v, 1000 * sizeof(int));
    free(v);

    FILE *f = fopen("C:\\home\\wintest.txt", "w");
    if (!f) {
        printf("fopen for writing failed\n");
        return 1;
    }
    fprintf(f, "line one %d\nline two %s\n", 1, "two");
    fclose(f);

    char buf[128];
    f = fopen("/home/wintest.txt", "r");
    if (!f) {
        printf("fopen for reading failed\n");
        return 2;
    }
    while (fgets(buf, sizeof buf, f))
        printf("read back: %s", buf);
    fclose(f);

    HANDLE h = CreateFileA("wintest2.txt", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD written = 0;
    WriteFile(h, "kernel32 file\n", 14, &written, NULL);
    CloseHandle(h);
    h = CreateFileA("wintest2.txt", GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD size = GetFileSize(h, NULL), got = 0;
    memset(buf, 0, sizeof buf);
    ReadFile(h, buf, sizeof buf - 1, &got, NULL);
    CloseHandle(h);
    printf("CreateFile/ReadFile: %lu bytes (size %lu): %s", got, size, buf);

    WIN32_FIND_DATAA fd;
    HANDLE fh = FindFirstFileA("*.txt", &fd);
    if (fh != INVALID_HANDLE_VALUE) {
        do
            printf("found %s (%lu bytes)\n", fd.cFileName, fd.nFileSizeLow);
        while (FindNextFileA(fh, &fd));
        FindClose(fh);
    }
    DeleteFileA("wintest2.txt");

    SYSTEMTIME st;
    GetLocalTime(&st);
    printf("local time %04d-%02d-%02d, tick %s, pid %lu\n", st.wYear, st.wMonth, st.wDay, GetTickCount() > 0 ? "ok" : "zero",
           GetCurrentProcessId());
    printf("done\n");
    return 0;
}
