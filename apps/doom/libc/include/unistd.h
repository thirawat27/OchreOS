#ifndef _OCHRE_UNISTD_H
#define _OCHRE_UNISTD_H
#include <sys/types.h>
int isatty(int fd);
int unlink(const char *path);
int access(const char *path, int mode);
#define F_OK 0
#define R_OK 4
#define W_OK 2
#define X_OK 1
#endif
