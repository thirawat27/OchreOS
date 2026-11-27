/* Directories (POSIX). */
#ifndef _DIRENT_H
#define _DIRENT_H
#include <_ochre.h>
#include <sys/types.h>
_OCHRE_BEGIN
typedef struct _OchreDir DIR;
struct dirent {
    ino_t d_ino;
    off_t d_off;
    unsigned short d_reclen;
    unsigned char d_type;
    char d_name[256];
};
#define DT_UNKNOWN 0
#define DT_DIR 4
#define DT_REG 8
#define DT_LNK 10
DIR *opendir(const char *path);
DIR *fdopendir(int fd);
struct dirent *readdir(DIR *d);
int closedir(DIR *d);
void rewinddir(DIR *d);
long telldir(DIR *d);
int dirfd(DIR *d);
_OCHRE_END
#endif
